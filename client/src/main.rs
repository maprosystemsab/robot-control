//! SentinAnt Lite — klientprogrammet (hette Robotstyrning till 2026-11-27; paketet,
//! repot och inställningsmappen heter fortfarande så).
//!
//! Flöde (beslutat i spec): svart anslutningsskärm med loggan och ett textfält i
//! mitten (robotnamn eller IP), versionen och uppdateringsknappen längst ned
//! (se uppdatering.rs) -> helskärm med kamerabild -> AKTIVERA-knapp
//! ovanpå bilden -> färgad ram runt hela fönstret (grön/gul/röd, lila vid
//! dosa-tapp) -> statusinfo i hörnet (hastighet, signal, ping, batteri).
//! Kan minimeras/flyttas som ett vanligt fönster, tvingar inte helskärm.
//! Språk: svenska.

// Windows: ett fönsterprogram, utan svart konsolruta bakom.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod ateranslutning;
mod firmware;
mod gamepad;
mod hud;
mod net;
mod settings;
mod styrvinkel;
mod video;
mod guide;
mod lidarvy;
mod robotnamn;
mod robotprogram;
mod karta;
mod loggaut;
mod uppdatering;
mod version;

use std::time::{Duration, Instant};

use eframe::egui;
use gamepad::GamepadReader;
use net::{ConnectionState, NetLink};
use relay_protocol::{ControlCommand, LinkQuality};

const ACTIVATE_IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// Namnet kunden ser: fönstrets titel och genvägen.
const PROGRAMNAMN: &str = "SentinAnt Lite";

fn main() -> eframe::Result<()> {
    // `--version`, rester efter en uppdatering och överlämningen till en nyare kopia (Linux).
    uppdatering::fore_start();
    let rt = tokio::runtime::Runtime::new().expect("kunde inte starta tokio-runtime");
    let rt_handle = rt.handle().clone();
    // Håll runtimen vid liv i bakgrunden så länge appen kör.
    std::thread::spawn(move || rt.block_on(std::future::pending::<()>()));

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 800.0])
            .with_title(PROGRAMNAMN)
            .with_app_id("sentinant-lite")
            .with_icon(eframe::icon_data::from_png_bytes(include_bytes!("../assets/ikon.png")).unwrap_or_default()),
        // Alltid mörkt, som på Linux. På Windows följer eframe annars systemets tema, och i
        // ljust tema blir fälten vita med vit text (programmet är ritat för mörkt).
        follow_system_theme: false,
        default_theme: eframe::Theme::Dark,
        ..Default::default()
    };
    eframe::run_native(
        PROGRAMNAMN,
        options,
        Box::new(move |_cc| {
            let mut app = App::new(rt_handle);
            // `robotstyrning <adress>` ansluter direkt (t.ex. 127.0.0.1 mot mock-robotd).
            if let Some(target) = std::env::args().nth(1) {
                app.connect_to(target);
            }
            Box::new(app)
        }),
    )
}

enum Screen {
    Connect,
    Driving,
    Settings,
}

/// Styr bara vilka krav som gäller för att AKTIVERA ska gå att trycka —
/// INTE vad som visas på skärmen. Kamerabild (eller en framtida
/// VR-ström) renderas oavsett läge; se draw_driving_screen. VESC-kravet
/// (drift/styr svarar på bussen) gäller i båda lägena — det handlar om
/// att roboten mekaniskt går att styra alls, inte om föraren ser den.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DrivingMode {
    /// Kräver kamerabild för att AKTIVERA ska gå att trycka.
    Cam,
    /// "Line of sight" — föraren ser roboten direkt, kamerakravet släpps.
    Los,
}

impl Default for DrivingMode {
    fn default() -> Self {
        DrivingMode::Cam
    }
}

struct App {
    screen: Screen,
    name_input: String,
    known_robots: Vec<String>, // laddas/sparas via `directories`-mappen
    /// Robotarnas namn från serverns robotlista (visas i stället för bara IP).
    robotnamn: robotnamn::RobotNamn,
    net: NetLink,
    gamepad: Option<GamepadReader>,
    activated: bool,
    last_activity: Instant,
    gamepad_connected: bool,
    settings: settings::SettingsView,
    lights_on: bool,
    rt_handle: tokio::runtime::Handle,
    /// Standardporten robotd lyssnar på (se robotd:s config.json, `bind_addr`).
    robot_port: u16,
    /// Sätts när ett anslutningsförsök pågår; flyttas till `known_robots`
    /// bara vid lyckad anslutning (Fel 6, testrapport 2026-09-19 — sparades
    /// tidigare direkt vid försök, så felstavningar hamnade i listan).
    pending_target: Option<String>,
    /// Visas på anslutningsskärmen efter en nekad/avbruten anslutning
    /// (Fel 5 — syntes tidigare ingenstans i UI:t).
    connect_error: Option<String>,
    /// Robotens adress för den senaste anslutningen (återanslutningen använder den).
    mal: Option<String>,
    /// Återanslutning när en uppkopplad länk bryts (ateranslutning.rs).
    ateranslutning: ateranslutning::Ateranslutning,
    driving_mode: DrivingMode,
    /// Kameraströmmen (egen TCP-anslutning + egen tråd, se video.rs).
    video: video::VideoReceiver,
    /// robotd:s videoport (`video.port` i robotd:s config.json).
    video_port: u16,
    video_texture: Option<egui::TextureHandle>,
    /// Röd färdlinje i kamerabilden och bakhjulsvyn (knappen "Färdlinje").
    show_guide: bool,
    /// Kartan som visas i LOS-läge när det inte finns någon kamerabild.
    karta: karta::Karta,
    /// LOS med kamerabild: visa kartan i stället för bilden (knappen Karta).
    los_karta: bool,
    /// Gräsläget (knappen "Gräs"): lidarn räknar bara det som är högre än 1 m som hinder
    /// och Car_Client kör sakta. Sparas inte; av från start.
    gras: bool,
    /// Lidarvyn i nedre vänstra hörnet: stor (klick växlar).
    lidar_stor: bool,
    /// Förarens Max (0..1) som i RControlStation, sparas mellan körningar.
    max_output: f32,
    /// Körloggsfönstret: öppet, listan från roboten och senaste meddelande.
    logs_open: bool,
    logs: Vec<relay_protocol::DriveLogInfo>,
    logs_message: String,
    /// Loggan på anslutningsskärmen (laddas första gången den ritas).
    logo: Option<egui::TextureHandle>,
    /// Versionen och uppdateringsknappen längst ned på anslutningsskärmen.
    uppdatering: uppdatering::Uppdatering,
    /// För tester (`ROBOTSTYRNING_SKARMBILD`): när appen startade och om skärmbilden begärts.
    started: Instant,
    screenshot_requested: bool,
    /// Logga ut: frågan "Roboten kör – vill du logga ut?" visas (loggaut.rs).
    logga_ut_fraga: bool,
    /// Anslutningsskärmen efter en utloggning: "Utloggad från …" (grått, inget fel).
    utloggad: Option<String>,
}

impl App {
    fn new(rt_handle: tokio::runtime::Handle) -> Self {
        Self {
            screen: Screen::Connect,
            name_input: String::new(),
            known_robots: load_known_robots(),
            robotnamn: robotnamn::RobotNamn::starta(&rt_handle),
            net: NetLink::new(),
            gamepad: GamepadReader::new().ok(),
            activated: false,
            last_activity: Instant::now(),
            gamepad_connected: true,
            settings: settings::SettingsView::new(),
            lights_on: false,
            rt_handle,
            robot_port: 9000,
            pending_target: None,
            connect_error: None,
            mal: None,
            ateranslutning: ateranslutning::Ateranslutning::default(),
            driving_mode: DrivingMode::Cam,
            video: video::VideoReceiver::new(),
            video_port: 9001,
            video_texture: None,
            show_guide: true,
            karta: karta::Karta::default(),
            los_karta: false,
            gras: false,
            lidar_stor: false,
            max_output: load_max_output(),
            logs_open: false,
            logs: Vec::new(),
            logs_message: String::new(),
            logo: None,
            // De kända robotarna får frågas om uppdateringar när vår server inte nås (datorn i
            // en annan WireGuard). Robotar med SentinAnt Lite har ingen nyckel på styrporten.
            uppdatering: uppdatering::Uppdatering::starta(&load_known_robots().iter().map(|r| (if r.contains(':') { r.clone() } else { format!("{r}:9000") }, None)).collect::<Vec<_>>()),
            started: Instant::now(),
            screenshot_requested: false,
            logga_ut_fraga: false,
            utloggad: None,
        }
    }

    fn border_color(&self) -> egui::Color32 {
        if !self.gamepad_connected {
            return egui::Color32::from_rgb(180, 80, 220); // lila: dosa frånkopplad
        }
        match self.net.link_quality(Instant::now()) {
            LinkQuality::Green => egui::Color32::from_rgb(60, 200, 90),
            LinkQuality::Yellow => egui::Color32::from_rgb(230, 190, 40),
            LinkQuality::Red => egui::Color32::from_rgb(220, 60, 60),
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.test_screenshot(ctx);
        // Fel 1 (testrapport 2026-09-19): måste köras HÄR, inte bara i
        // draw_driving_screen, annars slutar klienten läsa nätverket så
        // fort en annan skärm (t.ex. Settings) visas — kön fylls och hela
        // nätverksuppgiften fastnar på `send().await`.
        self.net.poll_updates();

        let lage = match self.net.state {
            ConnectionState::ConnectedAsDriver | ConnectionState::ConnectedAsViewer => ateranslutning::Lage::Ansluten,
            ConnectionState::Connecting => ateranslutning::Lage::Ansluter,
            ConnectionState::Disconnected => ateranslutning::Lage::Bruten,
            ConnectionState::Denied => ateranslutning::Lage::Nekad,
        };
        let atgard = if matches!(self.screen, Screen::Connect) {
            ateranslutning::Atgard::Vanta
        } else {
            self.ateranslutning.steg(lage, self.mal.as_deref(), Instant::now())
        };
        let ateransluter = self.ateranslutning.pagar(Instant::now()).is_some();
        match self.net.state {
            ConnectionState::ConnectedAsDriver | ConnectionState::ConnectedAsViewer => {
                // Fel 6: robotnamnet sparas i listan först nu, vid bekräftat
                // lyckad anslutning — inte redan när användaren bara försökte.
                if let Some(target) = self.pending_target.take() {
                    if !self.known_robots.contains(&target) {
                        self.known_robots.push(target);
                        save_known_robots(&self.known_robots);
                    }
                }
                self.connect_error = None;
            }
            ConnectionState::Denied | ConnectionState::Disconnected => {
                if let ateranslutning::Atgard::Forsok(mal) = &atgard {
                    // Länken var uppe och bröts: försök igen med samma robot. AKTIVERA är av,
                    // roboten kör inte förrän föraren aktiverar igen. Videon återansluter själv.
                    self.activated = false;
                    self.net.connect(&self.rt_handle, mal.clone(), self.robot_port, false, None);
                } else if ateransluter {
                    // Väntar till nästa försök; körskärmen ligger kvar med rutan "Återansluter".
                    self.activated = false;
                } else if !matches!(self.screen, Screen::Connect) {
                    // Fel 5: nekad/avbruten anslutning gav tidigare ingen
                    // återkoppling i UI:t alls — fastnade på körskärmen utan
                    // text. Nu: tillbaka till anslutningsskärmen med orsaken.
                    self.video.stop();
                    self.video_texture = None;
                    let orsak = self.net.deny_reason.clone().unwrap_or_else(|| "Anslutningen bröts.".to_string());
                    self.connect_error = Some(match &atgard {
                        ateranslutning::Atgard::GeUpp(text) if !text.is_empty() => format!("{text} ({orsak})"),
                        _ => orsak,
                    });
                    self.screen = Screen::Connect;
                    self.pending_target = None;
                    self.ateranslutning.avbryt();
                }
            }
            ConnectionState::Connecting => {}
        }
        if let Some((forsok, sek)) = self.ateranslutning.pagar(Instant::now()) {
            let mut avbryt = false;
            egui::Window::new("Återansluter")
                .collapsible(false)
                .resizable(false)
                .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 60.0))
                .show(ctx, |ui| {
                    ui.label(format!(
                        "Anslutningen till roboten bröts för {sek} s sedan. Återansluter (försök {forsok})…"
                    ));
                    if let Some(orsak) = &self.net.deny_reason {
                        ui.label(egui::RichText::new(orsak).small().weak());
                    }
                    ui.label("Roboten står still. Slå på AKTIVERA igen när anslutningen är tillbaka.");
                    if ui.button("Avbryt").clicked() {
                        avbryt = true;
                    }
                });
            if avbryt {
                self.ateranslutning.avbryt();
                self.video.stop();
                self.video_texture = None;
                self.connect_error = Some("Återanslutningen avbröts.".to_string());
                self.screen = Screen::Connect;
                self.pending_target = None;
            }
        }

        self.logga_ut_ruta(ctx);

        // Uppdateringen hör till anslutningsskärmen: med en robot ansluten avbryts en pågående
        // hämtning, och programmet startas aldrig om.
        if !matches!(self.screen, Screen::Connect) {
            self.uppdatering.avbryt();
        }

        match self.screen {
            Screen::Connect => self.draw_connect_screen(ctx),
            Screen::Driving => self.draw_driving_screen(ctx),
            Screen::Settings => {
                let mut close = false;
                self.settings.draw(ctx, &mut self.net, &mut || close = true);
                if close {
                    self.screen = Screen::Driving;
                }
            }
        }
        ctx.request_repaint_after(Duration::from_millis(33)); // ~30fps UI-loop
    }
}

impl App {
    /// Kopplar ner från roboten och visar anslutningsskärmen (robotvalet). Som att stänga
    /// programmet, men avsiktligt och rent: AKTIVERA av och spakarna i mitten skickas sist,
    /// och robotd ser direkt att föraren gått (se `NetLink::logga_ut` och loggaut.rs).
    fn logga_ut(&mut self) {
        let mal = self.mal.clone().unwrap_or_default();
        let fran = self.robotnamn.namn_for(&mal).unwrap_or(mal);
        tracing::info!("Loggar ut från {fran}.");
        self.activated = false;
        self.net.logga_ut();
        self.video.stop();
        self.video_texture = None;
        self.ateranslutning.avbryt();
        self.screen = Screen::Connect;
        self.pending_target = None;
        self.connect_error = None;
        self.logs_open = false;
        self.logga_ut_fraga = false;
        self.utloggad = (!fran.is_empty()).then(|| format!("Utloggad från {fran}. Välj robot för att ansluta igen."));
    }

    /// Frågan när roboten kör.
    fn logga_ut_ruta(&mut self, ctx: &egui::Context) {
        if matches!(self.screen, Screen::Connect) {
            self.logga_ut_fraga = false;
        }
        if !self.logga_ut_fraga {
            return;
        }
        let mut ut = false;
        let mut avbryt = false;
        let aktiverad = self.activated;
        egui::Window::new("Logga ut")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                ui.set_max_width(460.0);
                ui.label(egui::RichText::new("Roboten kör – vill du logga ut?").strong().size(18.0));
                ui.add_space(6.0);
                ui.label(if aktiverad {
                    "AKTIVERA slås av och spakarna släpps innan anslutningen stängs: roboten bromsar in och står."
                } else {
                    "Roboten rullar fortfarande. Spakarna släpps innan anslutningen stängs."
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new("Logga ut").min_size(egui::vec2(150.0, 28.0))).clicked() {
                        ut = true;
                    }
                    if ui.add(egui::Button::new("Avbryt").min_size(egui::vec2(150.0, 28.0))).clicked() {
                        avbryt = true;
                    }
                });
            });
        if ut {
            self.logga_ut();
        } else if avbryt {
            self.logga_ut_fraga = false;
        }
    }

    fn draw_connect_screen(&mut self, ctx: &egui::Context) {
        // Längst ned: versionen och uppdateringsknappen.
        if self.uppdatering.visas() {
            egui::TopBottomPanel::bottom("uppdatering")
                .frame(egui::Frame::none().fill(egui::Color32::BLACK).inner_margin(egui::Margin::symmetric(8.0, 10.0)))
                .show_separator_line(false)
                .show(ctx, |ui| ui.vertical_centered(|ui| self.uppdatering.ui(ui)));
        }
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(egui::Color32::BLACK))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space((ui.available_height() / 2.0 - 200.0).max(8.0));
                    // Loggan: SentinAnts, med "Lite" snett över (client/assets/gor_bilder.py).
                    let logo = self.logo.get_or_insert_with(|| {
                        let img = image::load_from_memory(include_bytes!("../assets/logga.png"))
                            .map(|i| i.to_rgba8())
                            .unwrap_or_default();
                        let size = [img.width() as usize, img.height() as usize];
                        ctx.load_texture("logga", egui::ColorImage::from_rgba_unmultiplied(size, &img), Default::default())
                    });
                    let w = 377.0_f32.min(ui.available_width() - 32.0).max(120.0);
                    let h = w * logo.size()[1] as f32 / logo.size()[0].max(1) as f32;
                    ui.add(egui::Image::new((logo.id(), egui::vec2(w, h))));
                    ui.add_space(40.0);

                    let field = egui::TextEdit::singleline(&mut self.name_input)
                        .hint_text("Robotnamn eller IP-adress")
                        .desired_width(320.0)
                        .text_color(egui::Color32::WHITE);
                    let response = ui.add(field);

                    if response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                        self.connect_to(self.name_input.clone());
                    }

                    if let Some(err) = &self.connect_error {
                        ui.add_space(12.0);
                        ui.colored_label(egui::Color32::from_rgb(220, 90, 90), err);
                    } else if let Some(text) = &self.utloggad {
                        ui.add_space(12.0);
                        ui.colored_label(egui::Color32::GRAY, text);
                    }

                    ui.add_space(20.0);

                    if !self.known_robots.is_empty() {
                        ui.label(
                            egui::RichText::new("Tidigare anslutna").color(egui::Color32::GRAY),
                        );
                        let mut ta_bort: Option<String> = None;
                        // Bokstavsordning efter det som visas (namnet, annars adressen).
                        let mut rader: Vec<(Option<String>, String)> = self
                            .known_robots
                            .iter()
                            .map(|a| (self.robotnamn.namn_for(a), a.clone()))
                            .collect();
                        rader.sort_by_cached_key(|(n, a)| {
                            robotnamn::sorteringsnyckel(n.as_deref().unwrap_or(a))
                        });
                        for (namn, adress) in rader {
                            ui.allocate_ui_with_layout(
                                egui::vec2(360.0, 30.0),
                                egui::Layout::left_to_right(egui::Align::Center),
                                |ui| {
                                    let mut text = egui::text::LayoutJob::default();
                                    let vit = egui::TextFormat {
                                        font_id: egui::FontId::proportional(15.0),
                                        color: egui::Color32::WHITE,
                                        ..Default::default()
                                    };
                                    let gra = egui::TextFormat {
                                        font_id: egui::FontId::proportional(12.0),
                                        color: egui::Color32::GRAY,
                                        valign: egui::Align::Center,
                                        ..Default::default()
                                    };
                                    match &namn {
                                        Some(n) => {
                                            text.append(n, 0.0, vit);
                                            text.append(&adress, 10.0, gra);
                                        }
                                        None => text.append(&adress, 0.0, vit),
                                    }
                                    if ui
                                        .add(egui::Button::new(text).min_size(egui::vec2(320.0, 28.0)))
                                        .clicked()
                                    {
                                        self.connect_to(adress.clone());
                                    }
                                    // Krysset ritas med streck: tecknet ✕ finns inte i
                                    // programmets typsnitt (blev en tom ruta).
                                    let kryss = ui
                                        .add(egui::Button::new("").min_size(egui::vec2(28.0, 28.0)))
                                        .on_hover_text("Ta bort ur listan");
                                    let farg = if kryss.hovered() {
                                        egui::Color32::from_rgb(220, 90, 90)
                                    } else {
                                        egui::Color32::GRAY
                                    };
                                    let (m, d) = (kryss.rect.center(), 5.0);
                                    let streck = egui::Stroke::new(1.5_f32, farg);
                                    ui.painter().line_segment(
                                        [m - egui::vec2(d, d), m + egui::vec2(d, d)],
                                        streck,
                                    );
                                    ui.painter().line_segment(
                                        [m + egui::vec2(-d, d), m + egui::vec2(d, -d)],
                                        streck,
                                    );
                                    if kryss.clicked() {
                                        ta_bort = Some(adress.clone());
                                    }
                                },
                            );
                        }
                        if let Some(bort) = ta_bort {
                            self.known_robots.retain(|a| a != &bort);
                            save_known_robots(&self.known_robots);
                        }
                    }
                });
            });
    }

    fn connect_to(&mut self, target: String) {
        if target.trim().is_empty() {
            return;
        }
        // Ett robotnamn från serverns lista ("FMV 2") blir robotens adress.
        let target = self.robotnamn.adress_for(&target).unwrap_or_else(|| target.trim().to_string());
        self.connect_error = None;
        self.utloggad = None;
        self.logga_ut_fraga = false;
        self.pending_target = Some(target.clone());
        self.mal = Some(target.clone());
        self.ateranslutning.avbryt();
        // Alltid CAM som startläge vid varje ny anslutning — medvetet
        // vald standard, minns inte senast använda läget (spec-diskussion
        // 2026-09-19).
        self.driving_mode = DrivingMode::Cam;
        // Direktanslutning över WireGuard-tunneln — inget relä, ingen
        // parkopplingskod. `target` är robotens VPN-IP eller ett namn som
        // löses via klientens /etc/hosts (se PROJECT_SPEC.md §14).
        self.net.connect(&self.rt_handle, target.clone(), self.robot_port, false, None);
        // Videon på en egen anslutning till samma värd, så en tung bildruta
        // aldrig kan fördröja styrkommandon på styr-anslutningen.
        self.video_texture = None;
        self.karta.ny_anslutning();
        self.video.start(target, self.video_port);
        self.screen = Screen::Driving;
    }

    fn draw_driving_screen(&mut self, ctx: &egui::Context) {
        // Poll gamepad varje bildruta.
        let mut gp_state = gamepad::GamepadState::default();
        if let Some(gp) = &mut self.gamepad {
            gp_state = gp.poll();
            self.gamepad_connected = gp_state.connected;
            if gp_state.connected
                && (gp_state.throttle.abs() > 0.02 || gp_state.steering.abs() > 0.02)
            {
                self.last_activity = Instant::now();
            }
        }

        // (poll_updates() körs nu centralt i App::update(), oavsett skärm —
        // se Fel 1 i testrapporten 2026-09-19: den fick tidigare bara köras
        // härifrån, vilket gjorde att nätverket slutade läsas så fort
        // Settings-vyn var öppen.)

        if self.activated && self.last_activity.elapsed() > ACTIVATE_IDLE_TIMEOUT {
            self.activated = false;
        }
        if !self.gamepad_connected {
            self.activated = false;
        }
        // Nödstopp på roboten: lås, föraren måste aktivera igen när knappen är ute.
        if self
            .net
            .fresh_status()
            .is_some_and(|st| hud::estop_text(st.estop.as_deref()).is_some())
        {
            self.activated = false;
        }
        // Roboten vägrar köra (styrkortet uppdateras): lås, och säg varför vid AKTIVERA.
        if self.net.fresh_status().is_some_and(|st| st.kor_sparr.is_some()) {
            self.activated = false;
        }
        // Esc låser också, snabbare än att sikta på knappen.
        if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.activated = false;
        }

        // Skicka styrkommando varje bildruta. Gas/styr nollställs om vi
        // inte är aktiverade (dosan låst), men tillval (lastarm/tilt) och
        // belysning skickas alltid, precis som beslutat (accessoarer är
        // inte låsta bakom AKTIVERA).
        let cmd = ControlCommand {
            throttle: if self.activated { gp_state.throttle } else { 0.0 },
            steering: if self.activated { gp_state.steering } else { 0.0 },
            accessory_a: gp_state.accessory_a,
            accessory_b: gp_state.accessory_b,
            lights: self.lights_on,
            activated: self.activated,
            timestamp_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            max_output: Some(self.max_output),
            pivot: self.activated && gp_state.pivot,
            gras: self.gras,
        };
        let pivot_now = cmd.pivot;
        let pivot_dir = gp_state.steering;
        self.net.send_control(cmd);
        // Kalibreringen av vinkelgivaren: stegen görs här, där dosan styr.
        self.settings.styrvinkel.draw_fonster(ctx, &mut self.net, self.activated);

        let border = self.border_color();

        // Ny kamerabild -> textur. Bara den senaste bilden uppdateras; om
        // avkodningen ligger före UI:t visas alltid den färskaste.
        if let Some(f) = self.video.take_new_frame() {
            let img = egui::ColorImage::from_rgb([f.width, f.height], &f.rgb);
            match &mut self.video_texture {
                Some(tex) => tex.set(img, egui::TextureOptions::LINEAR),
                None => {
                    self.video_texture =
                        Some(ctx.load_texture("kamera", img, egui::TextureOptions::LINEAR))
                }
            }
        }
        let video_live = self.video.is_live();
        // LOS utan kamerabild: karta i stället för svart skärm. Med kamerabild
        // väljer man själv med knappen Karta.
        let visa_karta = self.driving_mode == DrivingMode::Los && (self.video_texture.is_none() || self.los_karta);
        let position = self.net.fresh_status().and_then(karta::Position::fran_status);

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(egui::Color32::from_gray(20)))
            .show(ctx, |ui| {
                let rect = ui.max_rect();
                ui.painter().rect_filled(rect, 0.0, egui::Color32::from_gray(10));
                match &self.video_texture {
                    _ if visa_karta => {
                        self.karta.visa(ui, rect, position);
                        self.karta.visa_reglage(ctx, position);
                    }
                    Some(tex) => {
                        // Rita bilden så stor som möjligt utan att förvränga den.
                        let tex_size = tex.size_vec2();
                        let scale = (rect.width() / tex_size.x).min(rect.height() / tex_size.y);
                        let dest = egui::Rect::from_center_size(rect.center(), tex_size * scale);
                        ui.painter().image(
                            tex.id(),
                            dest,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            egui::Color32::WHITE,
                        );
                        if self.show_guide && pivot_now {
                            // O: vänder på stället, färdlinjerna vore fel.
                            let dir = if pivot_dir.abs() > 0.05 { pivot_dir } else { 0.0 };
                            guide::draw_pivot(ui.painter(), dest, dir);
                        } else if self.show_guide {
                            if let Some(deg) = guide::steering_deg(self.net.fresh_status()) {
                                guide::draw_path(ui.painter(), dest, deg);
                            }
                        }
                        if !video_live {
                            // En stillastående bild ser levande ut — säg det
                            // rakt ut när strömmen fryst eller brutits.
                            ui.painter().rect_filled(
                                dest,
                                0.0,
                                egui::Color32::from_rgba_unmultiplied(0, 0, 0, 140),
                            );
                            ui.painter().text(
                                rect.center() + egui::vec2(0.0, 90.0),
                                egui::Align2::CENTER_CENTER,
                                "BILDEN FRUSEN – ingen ny bild från roboten",
                                egui::FontId::proportional(26.0),
                                egui::Color32::from_rgb(255, 120, 120),
                            );
                        }
                    }
                    None => {
                        ui.painter().text(
                            rect.center() + egui::vec2(0.0, 90.0),
                            egui::Align2::CENTER_CENTER,
                            format!("Ingen bild ännu ({})", self.video.status_line()),
                            egui::FontId::proportional(24.0),
                            egui::Color32::GRAY,
                        );
                    }
                }

                // Statusinfo, övre vänstra hörnet.
                if self.driving_mode == DrivingMode::Los {
                    // Ren visuell markör om aktivt läge — påverkar inte
                    // kamerabilden/videoströmmen alls, den renderas oavsett
                    // (spec-diskussion 2026-09-19: kameran ska kunna
                    // strömmas/spelas in även när man själv kör LOS, t.ex.
                    // med VR-glasögon på).
                    egui::Area::new("los_badge".into())
                        .anchor(egui::Align2::CENTER_TOP, egui::vec2(0.0, 16.0))
                        .show(ctx, |ui| {
                            egui::Frame::none()
                                .fill(egui::Color32::from_rgba_unmultiplied(180, 80, 220, 220))
                                .inner_margin(egui::Margin::symmetric(14.0, 6.0))
                                .rounding(6.0)
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new("LOS-läge").color(egui::Color32::WHITE).strong());
                                });
                        });
                }

                // Ljusgrön text på mörk, halvgenomskinlig botten — läsbar även
                // när kamerabilden bakom är ljus (dagsljus, himmel).
                egui::Area::new("status".into())
                    .fixed_pos(rect.left_top() + egui::vec2(16.0, 16.0))
                    .show(ctx, |ui| {
                        egui::Frame::none()
                            .fill(egui::Color32::from_rgba_unmultiplied(0, 0, 0, 175))
                            .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                            .rounding(8.0)
                            .show(ui, |ui| {
                                // Blinkar ungefär en gång per sekund vid låg batterinivå.
                                let blink = (ui.input(|i| i.time) * 2.0) as i64 % 2 == 0;
                                hud::show(
                                    ui,
                                    self.net.fresh_status(),
                                    self.net.last_ping_ms,
                                    &self.video.status_line(),
                                    blink,
                                );
                                // En annan dator styr (A6): bara STOPP går fram härifrån.
                                if let Some(text) = self.net.fresh_status().and_then(hud::stoppkanal_text) {
                                    ui.label(egui::RichText::new(text).color(egui::Color32::WHITE).size(16.0).strong());
                                    if hud::stoppknapp(ui) {
                                        self.net.stopp();
                                    }
                                }
                            });
                    });

                // Belysningsknapp + körläge + inställningar, övre högra hörnet.
                // Förankrad i övre högra hörnet: raden växer åt vänster när
                // Lås-knappen dyker upp, kugghjulet ligger alltid ytterst.
                egui::Area::new("lighting".into())
                    .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-16.0, 16.0))
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            // Lås = slå av AKTIVERA direkt. Gas/styr nollas i nästa
                            // kommando och robotd rampar ner; AKTIVERA krävs igen.
                            if self.activated
                                && ui
                                    .add(
                                        egui::Button::new(
                                            egui::RichText::new("🔒 Lås").color(egui::Color32::WHITE).strong(),
                                        )
                                        .fill(egui::Color32::from_rgb(170, 40, 40)),
                                    )
                                    .on_hover_text("Lås körningen (samma som att AKTIVERA slås av). Tangent: Esc")
                                    .clicked()
                            {
                                self.activated = false;
                            }
                            let lights_label = if self.lights_on { "💡 Belysning PÅ" } else { "💡 Belysning" };
                            if ui.button(lights_label).clicked() {
                                self.lights_on = !self.lights_on;
                            }

                            // Läget låst medan AKTIVERAD — ska inte gå att
                            // byta mitt i körning, bara innan/efter.
                            let mode_label = match self.driving_mode {
                                DrivingMode::Cam => "📷 CAM",
                                DrivingMode::Los => "👁 LOS",
                            };
                            if ui
                                .add_enabled(!self.activated, egui::Button::new(mode_label))
                                .on_hover_text("Växla mellan CAM (kräver kamerabild) och LOS (fri sikt, inget kamerakrav)")
                                .clicked()
                            {
                                self.driving_mode = match self.driving_mode {
                                    DrivingMode::Cam => DrivingMode::Los,
                                    DrivingMode::Los => DrivingMode::Cam,
                                };
                            }

                            // Visas i procent (Jonte 2026-11-11: 0,80 var svårt att förklara);
                            // sparas och skickas som förut, 0..1.
                            let mut procent = (self.max_output * 100.0).round();
                            let resp = ui
                                .add(
                                    egui::DragValue::new(&mut procent)
                                        .clamp_range(5.0..=100.0)
                                        .speed(0.5)
                                        .fixed_decimals(0)
                                        .prefix("Max: ")
                                        .suffix(" %"),
                                )
                                .on_hover_text(
                                    "Farten vid fullt spakutslag, i procent av full kraft (som Max i RControlStation). \
                                     Styrningen går alltid på 80 %. Dra eller dubbelklicka och skriv. Gäller direkt, även under körning.",
                                );
                            if resp.changed() {
                                self.max_output = procent / 100.0;
                                save_max_output(self.max_output);
                            }

                            let gras_text = egui::RichText::new("Gräs");
                            let gras_text = if self.gras { gras_text.color(egui::Color32::BLACK).strong() } else { gras_text };
                            if ui
                                .add(egui::Button::new(gras_text).fill(if self.gras { egui::Color32::from_rgb(120, 200, 80) } else { ui.visuals().widgets.inactive.weak_bg_fill }))
                                .on_hover_text("Gräsläge: kör genom högt gräs. Lidarn räknar bara det som är högre än 1 m som hinder (personer, fordon) och roboten kör sakta. Slå av när gräset är slut.")
                                .clicked()
                            {
                                self.gras = !self.gras;
                            }
                            if self.driving_mode == DrivingMode::Los
                                && self.video_texture.is_some()
                                && ui
                                    .selectable_label(self.los_karta, "Karta")
                                    .on_hover_text("Visa kartan i stället för kamerabilden (LOS-läge)")
                                    .clicked()
                            {
                                self.los_karta = !self.los_karta;
                            }
                            if ui
                                .selectable_label(self.show_guide, "Färdlinje")
                                .on_hover_text("Röd linje i bilden som visar vart roboten är på väg, och hur bakhjulen står")
                                .clicked()
                            {
                                self.show_guide = !self.show_guide;
                            }

                            // Autocentrering (firmware 30.18): grön = på, grå = av,
                            // låst när roboten saknar kalibrerad vinkelgivare.
                            let auto = self.net.fresh_status().and_then(|s| s.autocenter);
                            let (text, tip) = match auto {
                                Some(1) => ("Autocentrering", "PÅ: spaken = hjulens vinkel, hjulen går tillbaka rakt fram själva. Klicka för att slå av (sparas i roboten)."),
                                Some(2) => ("Autocentrering", "AV: spaken styr styrmotorn direkt. Klicka för att slå på (sparas i roboten)."),
                                Some(3) => ("Autocentrering (fel)", "AV p.g.a. fel på vinkelgivaren eller styrningen. Klicka för att slå på igen."),
                                Some(0) => ("Autocentrering", "Roboten har ingen kalibrerad vinkelgivare."),
                                _ => ("Autocentrering", "Okänt läge (ingen vinkelgivare, eller firmware äldre än 30.18)."),
                            };
                            let mut knapp = egui::Button::new(if auto == Some(1) {
                                egui::RichText::new(text).color(egui::Color32::WHITE).strong()
                            } else {
                                egui::RichText::new(text)
                            });
                            if auto == Some(1) {
                                knapp = knapp.fill(egui::Color32::from_rgb(46, 157, 58));
                            }
                            if ui
                                .add_enabled(matches!(auto, Some(1..=3)), knapp)
                                .on_hover_text(tip)
                                .on_disabled_hover_text(tip)
                                .clicked()
                            {
                                self.net.set_autocenter(auto != Some(1));
                            }

                            if ui.button("Loggar").on_hover_text("Körloggar: hämta loggar från roboten").clicked() {
                                self.logs_open = true;
                                self.logs_message = "Hämtar listan…".to_string();
                                self.net.list_drive_logs();
                            }
                            if ui.button("⚙").on_hover_text("Inställningar").clicked() {
                                self.screen = Screen::Settings;
                            }
                            // Logga ut ytterst till höger, efter Inställningar (Jonte 2026-12-10).
                            if loggaut::knapp(ui).clicked() {
                                if loggaut::kor(self.activated, self.net.fresh_status().and_then(|s| s.speed_kmh)) {
                                    self.logga_ut_fraga = true;
                                } else {
                                    self.logga_ut();
                                }
                            }
                        });
                    });

                // Lidarstoppet: säg varför gasen framåt försvinner.
                let lidar = self.net.fresh_status().map(|s| (lidarvy::stopp_text(s), s.lidar_vy.clone()));
                if let Some((Some((text, rod)), _)) = &lidar {
                    egui::Area::new("lidarstopp".into())
                        .anchor(egui::Align2::CENTER_BOTTOM, egui::vec2(0.0, -40.0))
                        .show(ctx, |ui| {
                            let fill = if *rod { egui::Color32::from_rgb(200, 0, 0) } else { egui::Color32::from_rgba_unmultiplied(200, 120, 0, 230) };
                            egui::Frame::none()
                                .fill(fill)
                                .rounding(6.0)
                                .inner_margin(egui::Margin::symmetric(14.0, 8.0))
                                .show(ui, |ui| {
                                    ui.label(egui::RichText::new(text).color(egui::Color32::WHITE).size(if *rod { 22.0 } else { 18.0 }).strong());
                                });
                        });
                }
                // Vad lidarn ser, ovanifrån: nedre vänstra hörnet. Klick = större.
                if let Some((stopp, Some(vy))) = &lidar {
                    let storlek = lidarvy::size(vy, if self.lidar_stor { 7.0 } else { 3.0 });
                    egui::Area::new("lidarvy".into())
                        .anchor(egui::Align2::LEFT_BOTTOM, egui::vec2(16.0, -16.0))
                        .show(ctx, |ui| {
                            let (r, svar) = ui.allocate_exact_size(storlek, egui::Sense::click());
                            lidarvy::draw(ui.painter(), r, vy, stopp.as_ref().is_some_and(|(_, rod)| *rod));
                            if svar.on_hover_text("Lidarn ovanifrån (framåt uppåt). Klicka för större/mindre.").clicked() {
                                self.lidar_stor = !self.lidar_stor;
                            }
                        });
                }

                if !self.activated {
                    egui::Area::new("activate".into())
                        .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
                        .show(ctx, |ui| {
                            if !self.gamepad_connected {
                                // Fix efter regressionstest 2026-09-19 (Dator
                                // 2): utan det här visade knappen bara
                                // AKTIVERA, gick att trycka, men föll
                                // omedelbart tillbaka varje bildruta eftersom
                                // `activated` nollställs utan dosa (spec §6)
                                // — kändes trasigt istället för avsiktligt.
                                ui.vertical_centered(|ui| {
                                    let frame = egui::Frame::none()
                                        .fill(egui::Color32::from_rgba_unmultiplied(0, 0, 0, 180))
                                        .inner_margin(egui::Margin::symmetric(24.0, 16.0))
                                        .rounding(8.0);
                                    frame.show(ui, |ui| {
                                        ui.colored_label(
                                            egui::Color32::from_rgb(200, 140, 220),
                                            egui::RichText::new("Ingen dosa ansluten").size(20.0).strong(),
                                        );
                                    });
                                });
                                return;
                            }
                            let btn = egui::Button::new(
                                egui::RichText::new("AKTIVERA").size(32.0).strong(),
                            )
                            .fill(egui::Color32::from_rgb(40, 140, 60))
                            .min_size(egui::vec2(220.0, 70.0));
                            if ui.add_enabled(self.can_activate(), btn).clicked() {
                                self.activated = true;
                                self.last_activity = Instant::now();
                            }
                            if let Some(why) = self.activate_blocker() {
                                ui.colored_label(egui::Color32::from_rgb(255, 170, 90), why);
                            }
                        });
                }
            });

        self.draw_logs_window(ctx);

        // Rita ramen SIST, på ett eget lager ovanpå allt annat innehåll.
        // Tidigare låg den som Frame-stroke bakom kamerabildens
        // rect_filled, så den syntes aldrig (Fel 2, testrapport 2026-09-19).
        ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("border")))
            .rect_stroke(ctx.screen_rect(), 0.0, egui::Stroke::new(6.0_f32, border));
    }

    /// För tester: `ROBOTSTYRNING_SKARMBILD=fil.ppm` sparar en skärmbild av fönstret
    /// efter 10 s (eller `ROBOTSTYRNING_SKARMBILD_S`) och avslutar programmet.
    /// `ROBOTSTYRNING_LOGGFONSTER=1` öppnar körloggsfönstret direkt.
    fn test_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = std::env::var_os("ROBOTSTYRNING_SKARMBILD") else { return };
        let secs = std::env::var("ROBOTSTYRNING_SKARMBILD_S").ok().and_then(|v| v.parse().ok()).unwrap_or(10u64);
        if std::env::var_os("ROBOTSTYRNING_LOGGFONSTER").is_some()
            && !self.logs_open
            && self.started.elapsed() > Duration::from_secs(secs / 2)
            && matches!(self.screen, Screen::Driving)
        {
            self.logs_open = true;
            self.net.list_drive_logs();
        }
        let image = ctx.input(|i| {
            i.raw.events.iter().find_map(|e| match e {
                egui::Event::Screenshot { image, .. } => Some(image.clone()),
                _ => None,
            })
        });
        if let Some(img) = image {
            let mut ppm = format!("P6\n{} {}\n255\n", img.size[0], img.size[1]).into_bytes();
            for p in &img.pixels {
                ppm.extend([p.r(), p.g(), p.b()]);
            }
            let _ = std::fs::write(path, ppm);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else if !self.screenshot_requested && self.started.elapsed() > Duration::from_secs(secs) {
            self.screenshot_requested = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot);
        }
        ctx.request_repaint_after(Duration::from_millis(200));
    }

    /// Körloggarna på roboten: lista, hämta och spara som CSV i Hämtningar.
    fn draw_logs_window(&mut self, ctx: &egui::Context) {
        if let Some(reply) = self.net.drive_log_reply.take() {
            match reply {
                net::DriveLogReply::List(l) => {
                    self.logs_message = if l.is_empty() {
                        "Inga körloggar på roboten ännu.".to_string()
                    } else {
                        format!("{} körloggar (nyaste först).", l.len())
                    };
                    self.logs = l;
                }
                net::DriveLogReply::File { name, csv } => {
                    self.logs_message = match save_drive_log(&name, &csv) {
                        Ok(path) => format!("Sparad: {}", path.display()),
                        Err(e) => format!("Kunde inte spara {name}: {e}"),
                    };
                }
                net::DriveLogReply::Error(e) => self.logs_message = format!("Fel: {e}"),
            }
        }
        if !self.logs_open {
            return;
        }
        let mut open = true;
        egui::Window::new("Körloggar")
            .open(&mut open)
            .collapsible(false)
            .resizable(true)
            .default_width(420.0)
            .show(ctx, |ui| {
                ui.label("En logg per körning, en rad per sekund (fart, batteri, styrning, lutning, fel, signal).");
                ui.horizontal(|ui| {
                    if ui.button("Uppdatera").clicked() {
                        self.logs_message = "Hämtar listan…".to_string();
                        self.net.list_drive_logs();
                    }
                    if ui.button("Öppna mappen").clicked() {
                        if let Some(dir) = drive_log_dir() {
                            let _ = std::fs::create_dir_all(&dir);
                            let _ = std::process::Command::new(if cfg!(windows) { "explorer" } else { "xdg-open" }).arg(dir).spawn();
                        }
                    }
                });
                ui.label(egui::RichText::new(&self.logs_message).weak());
                ui.separator();
                egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                    let mut fetch: Option<String> = None;
                    for log in &self.logs {
                        ui.horizontal(|ui| {
                            ui.monospace(&log.name);
                            ui.label(egui::RichText::new(format!("{:.0} kB", log.bytes as f64 / 1024.0)).weak());
                            if ui.button("Spara").clicked() {
                                fetch = Some(log.name.clone());
                            }
                        });
                    }
                    if let Some(name) = fetch {
                        self.logs_message = format!("Hämtar {name}…");
                        self.net.get_drive_log(&name);
                    }
                });
            });
        self.logs_open = open;
    }

    /// Kamerabild + drift-/styr-VESC måste vara OK innan Aktivera går att
    /// trycka. GPS/temp/övrigt varnar bara, blockerar inte.
    /// VESC-kravet (drift/styr svarar) gäller ALLTID, oavsett läge — det
    /// handlar om att roboten mekaniskt går att styra, inte om föraren ser
    /// den. Kamerakravet gäller bara i CAM-läge; i LOS-läge släpps det,
    /// eftersom föraren då litar på egen sikt istället för skärmen.
    fn can_activate(&self) -> bool {
        self.activate_blocker().is_none()
    }

    /// Varför AKTIVERA inte går att trycka, eller `None` om allt är OK.
    fn activate_blocker(&self) -> Option<String> {
        // VESC-kravet gäller i båda lägena: alla VESC som ska finnas på
        // roboten måste ha skickat CAN-status nyss (enligt färsk status från robotd).
        let Some(status) = self.net.fresh_status() else {
            return Some("Väntar på status från roboten…".to_string());
        };
        if let Some(text) = hud::stoppkanal_text(status) {
            return Some(text.to_string());
        }
        if let Some(text) = hud::estop_text(status.estop.as_deref()) {
            return Some(text.to_string());
        }
        if let Some(text) = &status.kor_sparr {
            return Some(text.clone());
        }
        if let Some(err) = &status.last_error {
            if status.vescs_responding.is_empty() {
                return Some(err.clone());
            }
        }
        let missing: Vec<u8> = status
            .vescs_expected
            .iter()
            .copied()
            .filter(|id| !status.vescs_responding.contains(id))
            .collect();
        if !missing.is_empty() {
            return Some(format!("VESC svarar inte: {missing:?}"));
        }
        if status.vescs_expected.is_empty() && status.vescs_responding.is_empty() {
            return Some("Ingen VESC svarar".to_string());
        }
        // Kamerakravet gäller bara i CAM-läge: en NY bild måste ha kommit nyligen.
        if self.driving_mode == DrivingMode::Cam && !self.video.is_live() {
            return Some("Ingen kamerabild – byt till LOS för att köra utan".to_string());
        }
        None
    }
}

/// Mappen där hämtade körloggar sparas: Hämtningar/SentinAnt Lite-körloggar (den som redan
/// har den äldre mappen Robotstyrning-körloggar fortsätter i den), eller på
/// kontorsdatorn (som har projektmappen ~/Robotstyrning, sedan 2026-10-31)
/// ~/Robotstyrning/blandade projektfiler/korloggar.
fn drive_log_dir() -> Option<std::path::PathBuf> {
    if let Some(home) = directories::BaseDirs::new().map(|b| b.home_dir().join("Robotstyrning").join("blandade projektfiler")) {
        if home.is_dir() {
            return Some(home.join("korloggar"));
        }
    }
    let base = directories::UserDirs::new()
        .and_then(|u| u.download_dir().map(|d| d.to_path_buf()))
        .or_else(|| directories::BaseDirs::new().map(|b| b.home_dir().to_path_buf()))?;
    let gammal = base.join("Robotstyrning-körloggar");
    Some(if gammal.is_dir() { gammal } else { base.join("SentinAnt Lite-körloggar") })
}

fn save_drive_log(name: &str, csv: &str) -> Result<std::path::PathBuf, String> {
    // Namnet kommer från roboten: bara filnamnet, aldrig en sökväg.
    let file = std::path::Path::new(name).file_name().ok_or("ogiltigt namn")?;
    let dir = drive_log_dir().ok_or("hittar ingen Hämtningar-mapp")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(file);
    std::fs::write(&path, csv).map_err(|e| e.to_string())?;
    Ok(path)
}

/// Inställningsmappen. Namnet är kvar från Robotstyrning, så att sparade robotar och
/// inställningar följer med över namnbytet.
pub(crate) fn config_dir() -> Option<std::path::PathBuf> {
    directories::ProjectDirs::from("se", "robot-control", "robotstyrning").map(|d| d.config_dir().to_path_buf())
}

fn max_output_path() -> Option<std::path::PathBuf> {
    config_dir().map(|d| d.join("max.json"))
}

/// Förarens Max (bara farten), 0.30 om inget sparats.
fn load_max_output() -> f32 {
    max_output_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<f32>(&s).ok())
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.05, 1.0))
        .unwrap_or(0.30)
}

fn save_max_output(v: f32) {
    if let Some(path) = max_output_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(path, format!("{v:.2}"));
    }
}

fn known_robots_path() -> Option<std::path::PathBuf> {
    config_dir().map(|d| d.join("kanda_robotar.json"))
}

fn load_known_robots() -> Vec<String> {
    known_robots_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_known_robots(names: &[String]) {
    if let Some(path) = known_robots_path() {
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(names) {
            let _ = std::fs::write(path, json);
        }
    }
}
