//! Inställningar → Robotens program: sök en ny version av programmet i robotens dator
//! (robotd) och uppdatera det.
//!
//! Klienten visar bara vad roboten säger och skickar två kommandon: sök och uppdatera.
//! Roboten hämtar och kontrollerar själv (signatur, kontrollsumma, provstart), byter
//! programmet och startar om det. Den nya versionen ska sedan själv bekräfta att den
//! fungerar; gör den inte det går roboten tillbaka till den förra versionen utan att någon
//! behöver göra något. Anslutningen bryts under omstarten, och resultatet står här när
//! klienten har anslutit igen.
//!
//! Samma fil finns i SentinAnt Lite (robot-control, client/src/robotprogram.rs).

use std::time::{Duration, Instant};

use eframe::egui;
use relay_protocol::firmware::{ProgramKommando, ProgramLage, ProgramStatus};

const ROD: egui::Color32 = egui::Color32::from_rgb(235, 60, 60);
const GRON: egui::Color32 = egui::Color32::from_rgb(60, 200, 90);
const ORANGE: egui::Color32 = egui::Color32::from_rgb(255, 170, 90);
/// Så länge ska knappen hållas in.
const HALL_IN: Duration = Duration::from_millis(2000);

/// Det föraren ska intyga före en uppdatering.
const INTYG: [&str; 2] = ["Roboten står stilla och är parkerad", "Jag har roboten under uppsikt"];

#[derive(Default)]
pub struct ProgramVy {
    /// Varningsrutan är öppen, för den här versionen.
    fraga: Option<String>,
    intyg: [bool; 2],
    hall_sedan: Option<Instant>,
}

/// Versionen som den visas: `0.1.0 (2026-12-03 11:18)` när bygget är en tid.
fn visa(version: &str) -> String {
    crate::version::Version::tolka(version).map_or_else(|| version.to_string(), |v| v.visning())
}

/// Raden om versionen som kör.
fn versionsrad(s: &ProgramStatus) -> String {
    if s.version.is_empty() {
        return "Robotens program uppger ingen version.".into();
    }
    if s.version_okand {
        return format!("Robotens program har version {} utan byggnummer (det är byggt på roboten). Det går inte att säga hur gammalt det är, så alla versioner på servern räknas som nyare.", s.version);
    }
    format!("Robotens program har version {}.", visa(&s.version))
}

/// Texten för läget, färgen, och om "Sök ny version" ska gå att trycka på.
fn lagesrad(s: &ProgramStatus) -> (String, egui::Color32, bool) {
    let datum = if s.listans_datum.is_empty() { String::new() } else { format!(" Listan på servern är från {}.", s.listans_datum) };
    match &s.lage {
        ProgramLage::Vilar => ("Tryck på Sök ny version för att fråga servern.".into(), egui::Color32::GRAY, true),
        ProgramLage::Soker => ("Roboten frågar servern …".into(), egui::Color32::GRAY, false),
        ProgramLage::Aktuell => (format!("Roboten har den senaste versionen.{datum}"), GRON, true),
        ProgramLage::NyFinns { version, nyheter } => {
            let nytt = if nyheter.is_empty() { String::new() } else { format!("\n{nyheter}") };
            (format!("Ny version finns: {}.{nytt}", visa(version)), GRON, true)
        }
        ProgramLage::Hinder { text } => (text.clone(), ORANGE, true),
        ProgramLage::Pagar { version, steg, steg_antal, text, procent } => {
            let p = procent.map(|p| format!(" ({p} %)")).unwrap_or_default();
            (format!("Uppdaterar robotens program till {} – steg {steg} av {steg_antal}: {text}{p}", visa(version)), ORANGE, false)
        }
        ProgramLage::Vantar { version, text, .. } => (format!("Version {} väntar på att bekräftas. {text}", visa(version)), ORANGE, false),
        ProgramLage::Klar { version, fran } => {
            let fran = if fran.is_empty() { String::new() } else { format!(" från {}", visa(fran)) };
            (format!("Klart. Robotens program är uppdaterat{fran} till {} och den nya versionen fungerar.", visa(version)), GRON, true)
        }
        ProgramLage::Misslyckad { version, text } => (format!("Uppdateringen till {} blev inte gjord. {text}", visa(version)), ROD, true),
        ProgramLage::GickTillbaka { text, .. } => (text.clone(), ROD, true),
    }
}

impl ProgramVy {
    /// Ritar delen under Inställningar. `status` är robotens besked (`None` = roboten kan
    /// inte uppdatera sitt program härifrån), `forare` om den här klienten har kontrollen.
    /// Ger kommandot som ska skickas till roboten, om föraren bad om något.
    pub fn draw(&mut self, ui: &mut egui::Ui, status: Option<&ProgramStatus>, forare: bool) -> Option<ProgramKommando> {
        ui.heading("Robotens program");
        ui.label(
            egui::RichText::new("Programmet i robotens dator. Roboten hämtar en ny version från vår server och kontrollerar den själv. Fungerar den nya versionen inte går roboten tillbaka till den förra.")
                .small()
                .color(egui::Color32::GRAY),
        );
        let Some(s) = status else {
            self.fraga = None;
            ui.colored_label(egui::Color32::GRAY, "Roboten kan inte uppdatera sitt program härifrån ännu (det måste först uppdateras av Mapro en gång).");
            return None;
        };
        if s.provbygge {
            ui.colored_label(ROD, "PROVBYGGE: robotens program godkänner provsignerade listor. Det får inte användas på en riktig robot.");
        }
        ui.label(versionsrad(s));
        let (text, farg, kan_soka) = lagesrad(s);
        let mut kommando = None;
        match &s.lage {
            ProgramLage::Pagar { steg, steg_antal, .. } => {
                self.fraga = None;
                ui.add_space(6.0);
                ui.label(egui::RichText::new(text).size(18.0).strong().color(farg));
                ui.add(egui::ProgressBar::new(*steg as f32 / (*steg_antal).max(1) as f32).desired_width(420.0).animate(true));
                ui.label(egui::RichText::new("BRYT INTE STRÖMMEN TILL ROBOTEN.").size(18.0).strong().color(ROD));
                ui.label("Robotens program startar om när den nya versionen är på plats. Anslutningen bryts då en stund; resultatet visas här när du har anslutit igen.");
                ui.ctx().request_repaint_after(Duration::from_millis(250));
                return None;
            }
            ProgramLage::Vantar { .. } => {
                self.fraga = None;
                ui.add_space(6.0);
                ui.label(egui::RichText::new(text).size(18.0).strong().color(farg));
                ui.add(egui::Spinner::new());
                ui.label("Roboten går inte att köra förrän den nya versionen är kontrollerad (ungefär en halv minut). Fungerar den inte går roboten själv tillbaka till den förra versionen inom några minuter.");
                ui.ctx().request_repaint_after(Duration::from_millis(250));
                return None;
            }
            ProgramLage::GickTillbaka { version, fran, .. } => {
                // Ett eget, tydligt utfall: uppdateringen blev inte av, men roboten fungerar.
                ui.add_space(6.0);
                egui::Frame::group(ui.style()).stroke(egui::Stroke::new(2.0, ROD)).show(ui, |ui| {
                    ui.label(egui::RichText::new("ROBOTEN GICK TILLBAKA TILL DEN FÖRRA VERSIONEN").size(18.0).strong().color(ROD));
                    ui.label(text);
                    let fran = if fran.is_empty() { String::new() } else { format!(" ({})", visa(fran)) };
                    ui.label(format!("Roboten fungerar som före uppdateringen{fran}. Version {} fungerade inte på den här roboten: kontakta Mapro innan du försöker igen.", visa(version)));
                });
            }
            _ => {
                ui.colored_label(farg, text);
            }
        }
        let erbjuden = match &s.lage {
            ProgramLage::NyFinns { version, .. } => Some(version.clone()),
            _ => None,
        };
        if let (Some(v), Some(avvisad)) = (&erbjuden, &s.avvisad) {
            if v == avvisad {
                ui.colored_label(ORANGE, "OBS: den här versionen har redan provats på roboten och fungerade inte (roboten gick tillbaka). Kontakta Mapro innan du försöker igen.");
            }
        }
        if erbjuden.is_some() && !s.sparrar.is_empty() {
            ui.label("Det här hindrar just nu:");
            for sp in &s.sparrar {
                ui.colored_label(ORANGE, format!("  •  {sp}"));
            }
        }
        ui.horizontal(|ui| {
            if ui
                .add_enabled(forare && kan_soka, egui::Button::new("Sök ny version"))
                .on_disabled_hover_text(if forare { "Vänta tills roboten är klar." } else { "Bara den som kör roboten kan söka och uppdatera." })
                .clicked()
            {
                kommando = Some(ProgramKommando::Sok);
            }
            let fritt = forare && s.sparrar.is_empty();
            if let Some(version) = &erbjuden {
                let knapp = egui::Button::new(egui::RichText::new("Uppdatera robotens program").color(egui::Color32::WHITE).strong()).fill(if fritt { egui::Color32::from_rgb(34, 150, 60) } else { egui::Color32::from_gray(70) });
                if ui.add_enabled(fritt, knapp).on_disabled_hover_text(if forare { "Roboten är inte redo, se ovan." } else { "Bara den som kör roboten kan uppdatera." }).clicked() {
                    self.fraga = Some(version.clone());
                    self.intyg = [false; 2];
                    self.hall_sedan = None;
                }
            }
        });
        // Rutan stängs om det den gällde inte längre finns (ny sökning, annan version).
        if self.fraga.is_some() && self.fraga != erbjuden {
            self.fraga = None;
        }
        if let Some(version) = self.fraga.clone() {
            if let Some(k) = self.varningsruta(ui.ctx(), &version, s, forare) {
                kommando = Some(k);
            }
        }
        kommando
    }

    /// Varningen före bytet: två rutor att bocka i och en knapp att hålla in.
    fn varningsruta(&mut self, ctx: &egui::Context, version: &str, s: &ProgramStatus, forare: bool) -> Option<ProgramKommando> {
        let mut kommando = None;
        let mut stang = false;
        egui::Window::new(format!("Uppdatera robotens program till {}", visa(version))).collapsible(false).resizable(false).anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0]).show(ctx, |ui| {
            ui.set_max_width(620.0);
            ui.label(egui::RichText::new("ROBOTENS PROGRAM BYTS UT").size(26.0).strong().color(ROD));
            ui.add_space(6.0);
            for rad in ["Roboten ska stå helt stilla.", "Du ska ha roboten under uppsikt."] {
                ui.label(egui::RichText::new(rad).size(20.0).strong().color(ROD));
            }
            ui.add_space(8.0);
            ui.label("Robotens program startar om, och anslutningen bryts en stund. Roboten går inte att köra förrän den nya versionen är kontrollerad.");
            ui.label("Fungerar den nya versionen inte går roboten själv tillbaka till den förra inom några minuter. Resultatet visas här när du har anslutit igen.");
            ui.label(egui::RichText::new("Bryt inte strömmen till roboten.").strong());
            ui.add_space(8.0);
            for (i, text) in INTYG.iter().enumerate() {
                ui.checkbox(&mut self.intyg[i], egui::RichText::new(*text).size(17.0));
            }
            if !s.sparrar.is_empty() {
                ui.add_space(4.0);
                for sp in &s.sparrar {
                    ui.colored_label(ORANGE, format!("Roboten är inte redo: {sp}"));
                }
            }
            ui.add_space(10.0);
            let klart = forare && s.sparrar.is_empty() && self.intyg.iter().all(|b| *b);
            ui.horizontal(|ui| {
                let knapp = egui::Button::new(egui::RichText::new("Håll in för att uppdatera robotens program").size(18.0).color(egui::Color32::WHITE).strong())
                    .min_size(egui::vec2(400.0, 46.0))
                    // click_and_drag: med bara click() släpper egui en knapp som hållits 0,8 s.
                    .sense(egui::Sense::click_and_drag())
                    .fill(if klart { egui::Color32::from_rgb(170, 40, 40) } else { egui::Color32::from_gray(70) });
                let svar = ui.add_enabled(klart, knapp).on_disabled_hover_text("Bocka i de två rutorna först.");
                if klart && svar.is_pointer_button_down_on() {
                    let sedan = *self.hall_sedan.get_or_insert_with(Instant::now);
                    let del = (sedan.elapsed().as_secs_f32() / HALL_IN.as_secs_f32()).min(1.0);
                    let mut fylld = svar.rect;
                    fylld.set_width(svar.rect.width() * del);
                    ui.painter().rect_filled(fylld, 3.0, egui::Color32::from_rgba_unmultiplied(255, 255, 255, 70));
                    ui.ctx().request_repaint();
                    if del >= 1.0 {
                        kommando = Some(ProgramKommando::Uppdatera { version: version.to_string() });
                        stang = true;
                    }
                } else {
                    self.hall_sedan = None;
                    // Trycket och pekarens läge kan komma i samma bild: rita en gång till
                    // medan en knapp är nere, så att hållningen börjar räknas.
                    if ui.input(|i| i.pointer.any_down()) {
                        ui.ctx().request_repaint();
                    }
                }
                if ui.add(egui::Button::new(egui::RichText::new("Avbryt").size(18.0)).min_size(egui::vec2(120.0, 46.0))).clicked() {
                    stang = true;
                }
            });
        });
        if stang {
            self.fraga = None;
            self.hall_sedan = None;
        }
        kommando
    }
}

#[cfg(test)]
mod tester {
    use super::*;

    fn status(lage: ProgramLage) -> ProgramStatus {
        ProgramStatus { version: "0.1.0+202612011000".into(), plattform: Some("linux-aarch64".into()), lage, listans_datum: "2026-12-03".into(), ..Default::default() }
    }

    #[test]
    fn raderna_sager_vad_som_galler() {
        assert_eq!(versionsrad(&status(ProgramLage::Vilar)), "Robotens program har version 0.1.0 (2026-12-01 10:00).");
        // En version utan byggnummer sägs rakt ut, och varför den räknas som äldre.
        let okand = ProgramStatus { version: "0.1.0".into(), version_okand: true, ..Default::default() };
        let rad = versionsrad(&okand);
        assert!(rad.contains("0.1.0 utan byggnummer") && rad.contains("räknas som nyare"), "{rad}");
        assert_eq!(versionsrad(&ProgramStatus::default()), "Robotens program uppger ingen version.");

        let (t, _, sok) = lagesrad(&status(ProgramLage::NyFinns { version: "0.1.0+202612031118".into(), nyheter: "Snabbare start".into() }));
        assert_eq!((t.as_str(), sok), ("Ny version finns: 0.1.0 (2026-12-03 11:18).\nSnabbare start", true));
        let (t, farg, sok) = lagesrad(&status(ProgramLage::Aktuell));
        assert_eq!((t.as_str(), farg, sok), ("Roboten har den senaste versionen. Listan på servern är från 2026-12-03.", GRON, true));
        // Under hämtningen, bytet och väntan på bekräftelsen går det inte att söka.
        let (t, _, sok) = lagesrad(&status(ProgramLage::Pagar { version: "0.1.0+202612031118".into(), steg: 2, steg_antal: 6, text: "Hämtar".into(), procent: Some(40) }));
        assert_eq!((t.as_str(), sok), ("Uppdaterar robotens program till 0.1.0 (2026-12-03 11:18) – steg 2 av 6: Hämtar (40 %)", false));
        let (t, _, sok) = lagesrad(&status(ProgramLage::Vantar { version: "0.1.0+202612031118".into(), fran: "0.1.0".into(), text: "Roboten kontrollerar att den fungerar.".into() }));
        assert_eq!((t.as_str(), sok), ("Version 0.1.0 (2026-12-03 11:18) väntar på att bekräftas. Roboten kontrollerar att den fungerar.", false));
        let (t, farg, _) = lagesrad(&status(ProgramLage::Klar { version: "0.1.0+202612031118".into(), fran: "0.1.0+202612011000".into() }));
        assert_eq!((t.as_str(), farg), ("Klart. Robotens program är uppdaterat från 0.1.0 (2026-12-01 10:00) till 0.1.0 (2026-12-03 11:18) och den nya versionen fungerar.", GRON));
        // Återgången är ett eget utfall: rött, robotens egen förklaring, och det går att söka igen.
        let tillbaka = ProgramLage::GickTillbaka { version: "0.1.0+202612031118".into(), fran: "0.1.0+202612011000".into(), text: "Den nya versionen bekräftade inte. Roboten kör den förra igen.".into() };
        assert_eq!(lagesrad(&status(tillbaka)), ("Den nya versionen bekräftade inte. Roboten kör den förra igen.".to_string(), ROD, true));
        let (t, farg, sok) = lagesrad(&status(ProgramLage::Misslyckad { version: "0.1.0+202612031118".into(), text: "Fel.".into() }));
        assert_eq!((t.as_str(), farg, sok), ("Uppdateringen till 0.1.0 (2026-12-03 11:18) blev inte gjord. Fel.", ROD, true));
    }
}
