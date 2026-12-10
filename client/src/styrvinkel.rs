//! Kalibreringen av vinkelgivaren (styrvinkeln) utan RControlStation.
//!
//! Under Inställningar finns avläsningen och knappen som börjar. Själva stegen görs i en ruta
//! på körskärmen, för det är där dosan styr: föraren styr hjulen till rakt fram, fullt höger
//! och fullt vänster och trycker på knappen i varje läge. robotd skickar styrkortets
//! terminalkommando genom Car_Client och svarar med kortets text och en ny avläsning (se
//! robotd/src/styrvinkel.rs). Värdena sparas i styrkortet. Samma flöde som i SentinAnt.

use std::time::{Duration, Instant};

use eframe::egui;
use relay_protocol::{StyrvinkelAvlasning, StyrvinkelKommando as K, StyrvinkelSvar};

use crate::net::{ConnectionState, NetLink};

/// Så länge väntar rutan på robotens svar innan den säger att inget kom.
const SVAR_INOM: Duration = Duration::from_secs(8);
/// Rakt fram räknas som bra i kontrollen om kortet visar högst så här många grader.
pub const KONTROLL_GRANS_DEG: f32 = 2.0;

const GRON: egui::Color32 = egui::Color32::from_rgb(110, 220, 120);
const ROD: egui::Color32 = egui::Color32::from_rgb(255, 120, 120);
const GUL: egui::Color32 = egui::Color32::from_rgb(255, 190, 90);

/// Stegen i kalibreringen, i ordning.
const STEG: [(K, &str, &str); 3] = [
    (K::RaktFram, "1. Rakt fram", "Styr hjulen rakt fram med spaken och släpp den. Tryck sedan på knappen."),
    (K::FulltHoger, "2. Fullt höger", "Styr hjulen fullt åt höger tills de tar stopp och släpp spaken. Tryck sedan på knappen."),
    (K::FulltVanster, "3. Fullt vänster", "Styr hjulen fullt åt vänster tills de tar stopp och släpp spaken. Tryck sedan på knappen."),
];

#[derive(Default)]
pub struct StyrvinkelVy {
    /// Rutan på körskärmen är öppen.
    oppen: bool,
    /// Kvittensen efter varje steg (samma ordning som [`STEG`]): (sparat, kortets text).
    kvitto: [Option<(bool, String)>; 3],
    /// Kontrollen på slutet: avläsningen när föraren ställt hjulen rakt fram igen.
    kontroll: Option<StyrvinkelAvlasning>,
    /// Väntar på svar på det här kommandot sedan …
    vantar: Option<(K, Instant)>,
    /// Senaste avläsningen.
    avlasning: Option<StyrvinkelAvlasning>,
    /// Senaste beskedet: (lyckades, text).
    besked: Option<(bool, String)>,
    /// Styrkortet har ingen vinkelgivare (det sade robotd).
    ingen_givare: bool,
}

struct Lage {
    /// robotd kan kalibrera vinkelgivaren (har `StatusUpdate::styrvinkel`).
    stod: bool,
    pagar: bool,
    forare: bool,
    /// Givaren nu (från statusen): (mV, grader med kortets tecken, positiv = höger).
    nu: Option<(Option<f32>, f32)>,
}

fn lage(net: &NetLink) -> Lage {
    let s = net.fresh_status();
    Lage {
        stod: s.is_some_and(|s| s.styrvinkel.is_some()),
        pagar: s.and_then(|s| s.styrvinkel).is_some_and(|v| v.pagar),
        forare: s.is_some() && net.state == ConnectionState::ConnectedAsDriver,
        nu: s.and_then(|s| s.steering_deg.map(|d| (s.steering_mv, d))),
    }
}

/// "2412 mV, 1,3° vänster".
fn nu_text(mv: Option<f32>, deg: f32) -> String {
    let v = relay_protocol::vinkel_i_ord(deg);
    match mv {
        Some(mv) => format!("{mv:.0} mV, {v}"),
        None => v,
    }
}

fn avlasning_text(a: &StyrvinkelAvlasning) -> String {
    let andlagen = match (a.hoger_mv, a.vanster_mv) {
        (Some(h), Some(v)) => format!("höger {h:.0} mV, vänster {v:.0} mV"),
        _ => "höger/vänster inte kalibrerat".to_string(),
    };
    format!(
        "{:.0} mV, {}{}. Kalibrerat: rakt fram {:.0} mV, {andlagen}.",
        a.mv,
        a.vinkel_text(),
        if a.givare_ok { "" } else { " (givaren svarar inte: magnet eller kabel?)" },
        a.rakt_fram_mv
    )
}

/// Var kontrollen godkänd? (Rakt fram visar nu högst [`KONTROLL_GRANS_DEG`].)
pub fn kontroll_ok(a: &StyrvinkelAvlasning) -> bool {
    a.givare_ok && a.kalibrerad() && a.vinkel_deg.abs() <= KONTROLL_GRANS_DEG
}

impl StyrvinkelVy {
    fn skicka(&mut self, net: &NetLink, k: K) {
        if net.send_styrvinkel(k) {
            self.vantar = Some((k, Instant::now()));
            self.besked = None;
        } else {
            self.besked = Some((false, "Gick inte att skicka till roboten.".into()));
        }
    }

    fn ta_emot(&mut self, net: &mut NetLink) {
        if let Some(svar) = net.styrvinkel_svar.take() {
            self.svar(svar);
        }
        if self.vantar.is_some_and(|(_, t)| t.elapsed() > SVAR_INOM) {
            self.vantar = None;
            self.besked = Some((false, "Inget svar från roboten.".into()));
        }
    }

    fn svar(&mut self, s: StyrvinkelSvar) {
        if self.vantar.is_some_and(|(k, _)| k == s.kommando) {
            self.vantar = None;
        }
        self.ingen_givare = s.ingen_givare;
        if s.avlasning.is_some() {
            self.avlasning = s.avlasning.clone();
        }
        if let Some(i) = STEG.iter().position(|(k, _, _)| *k == s.kommando) {
            self.kvitto[i] = Some((s.ok, s.text.clone()));
            self.kontroll = None;
        }
        match s.kommando {
            K::Borja if s.ok => {
                self.kvitto = Default::default();
                self.kontroll = None;
                self.besked = None;
            }
            K::Las if self.oppen && s.ok => self.kontroll = s.avlasning.clone(),
            K::Avsluta => {
                self.oppen = false;
                self.besked = Some((true, s.text.clone()));
            }
            _ if !s.ok => self.besked = Some((false, s.text.clone())),
            _ => {}
        }
    }

    /// Avsnittet i Inställningar. `true` = föraren tryckte på Kalibrera: stäng inställningarna,
    /// stegen görs på körskärmen.
    pub fn draw_installningar(&mut self, ui: &mut egui::Ui, net: &mut NetLink) -> bool {
        self.ta_emot(net);
        let l = lage(net);
        ui.heading("Vinkelgivaren (styrvinkeln)");
        ui.label(
            "Kalibrera styrkortets vinkelgivare: rakt fram, fullt höger och fullt vänster. Görs när givaren \
             eller styrningen bytts eller justerats, eller när rakt fram inte längre visar 0°. Värdena sparas i styrkortet.",
        );
        if !l.stod {
            ui.colored_label(GUL, "Robotens program kan inte kalibrera vinkelgivaren härifrån (äldre robotd), eller så har ingen status kommit än.");
            return false;
        }
        if let Some((mv, deg)) = l.nu {
            ui.label(format!("Givaren nu: {}", nu_text(mv, deg)));
        }
        if self.ingen_givare {
            ui.colored_label(GUL, "Styrkortet har ingen vinkelgivare.");
        }
        if let Some(a) = &self.avlasning {
            ui.label(format!("Senaste avläsning: {}", avlasning_text(a)));
        }
        if let Some((ok, t)) = &self.besked {
            ui.colored_label(if *ok { GRON } else { ROD }, t);
        }
        let mut borja = false;
        ui.horizontal(|ui| {
            if ui.add_enabled(l.forare && self.vantar.is_none(), egui::Button::new("Läs av givaren")).clicked() {
                self.skicka(net, K::Las);
            }
            let text = if l.pagar { "Fortsätt kalibreringen" } else { "Kalibrera vinkelgivaren …" };
            if ui
                .add_enabled(l.forare && self.vantar.is_none() && !self.ingen_givare, egui::Button::new(text))
                .on_hover_text("Stegen görs på körskärmen, där du styr hjulen med dosan.")
                .clicked()
            {
                if !l.pagar {
                    self.skicka(net, K::Borja);
                }
                self.oppen = true;
                borja = true;
            }
        });
        if !l.forare {
            ui.label("Bara föraren kan kalibrera.");
        }
        borja
    }

    /// Rutan med stegen på körskärmen. Öppnas också av sig själv när roboten säger att
    /// kalibreringen pågår (t.ex. efter en återanslutning), så att den går att avsluta.
    pub fn draw_fonster(&mut self, ctx: &egui::Context, net: &mut NetLink, aktiverad: bool) {
        self.ta_emot(net);
        let l = lage(net);
        if l.pagar && l.forare && !self.oppen && self.vantar.is_none() {
            self.oppen = true;
        }
        if !self.oppen {
            return;
        }
        let knapp = egui::vec2(160.0, 32.0);
        let mut stang = false;
        egui::Window::new("Kalibrera vinkelgivaren")
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::RIGHT_TOP, egui::vec2(-12.0, 48.0))
            .default_width(480.0)
            .show(ctx, |ui| {
                let vantar = self.vantar.is_some();
                let kan = l.forare && l.pagar && !vantar;
                match l.nu {
                    Some((mv, deg)) => ui.label(egui::RichText::new(format!("Givaren nu: {}", nu_text(mv, deg))).size(17.0).strong()),
                    None => ui.colored_label(GUL, "Ingen styrvinkel i statusen just nu (givaren svarar inte?)."),
                };
                if !l.forare {
                    ui.colored_label(GUL, "Bara föraren kan kalibrera.");
                } else if !l.pagar && !vantar {
                    ui.colored_label(GUL, "Kalibreringen pågår inte på roboten (avslutad, eller roboten tystnade).");
                    if self.ingen_givare {
                        ui.colored_label(ROD, "Styrkortet har ingen vinkelgivare.");
                    } else if ui.add_sized(knapp, egui::Button::new("Börja igen")).clicked() {
                        self.skicka(net, K::Borja);
                    }
                } else {
                    ui.label("Spaken styr nu styrmotorn direkt (autocentreringen är av): hjulen stannar där du släpper spaken.");
                    if aktiverad {
                        ui.label("Rör inte gasen: roboten ska stå still.");
                    } else {
                        ui.colored_label(GUL, "Slå på AKTIVERA för att styra hjulen. Rör inte gasen.");
                    }
                }
                ui.separator();
                let nasta = self.kvitto.iter().position(|k| !k.as_ref().is_some_and(|(ok, _)| *ok));
                for (i, (k, namn, hjalp)) in STEG.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let vantar_har = self.vantar.is_some_and(|(v, _)| v == *k);
                        let mut text = egui::RichText::new(if vantar_har { "Sparar …" } else { namn });
                        if nasta == Some(i) {
                            text = text.strong().color(GUL);
                        }
                        if ui.add_enabled(kan, egui::Button::new(text).min_size(knapp)).clicked() {
                            self.skicka(net, *k);
                        }
                        match &self.kvitto[i] {
                            Some((true, t)) => ui.colored_label(GRON, format!("✔ {t}")),
                            Some((false, t)) => ui.colored_label(ROD, format!("✘ {t}")),
                            None => ui.label(*hjalp),
                        };
                    });
                }
                ui.separator();
                let alla = self.kvitto.iter().all(|k| k.as_ref().is_some_and(|(ok, _)| *ok));
                ui.horizontal(|ui| {
                    if ui.add_enabled(l.forare && !vantar, egui::Button::new("4. Kontrollera").min_size(knapp)).clicked() {
                        self.skicka(net, K::Las);
                    }
                    match &self.kontroll {
                        Some(a) if kontroll_ok(a) => ui.colored_label(GRON, format!("✔ Rakt fram visar nu {}. Bra!", a.vinkel_text())),
                        Some(a) if !a.kalibrerad() => ui.colored_label(ROD, "✘ Styrkortet säger att höger/vänster inte är kalibrerat. Gör om steg 2 och 3."),
                        Some(a) => ui.colored_label(GUL, format!("Rakt fram visar {} (ska vara ca 0°). Står hjulen rakt? Gör annars om steg 1.", a.vinkel_text())),
                        None => ui.label("Styr hjulen rakt fram igen och tryck: kortet ska visa ca 0°."),
                    };
                });
                if let Some((ok, t)) = &self.besked {
                    ui.colored_label(if *ok { GRON } else { ROD }, t);
                }
                ui.separator();
                ui.horizontal(|ui| {
                    let etikett = if alla { "Klar" } else { "Avbryt" };
                    if ui.add_enabled(!vantar, egui::Button::new(etikett).min_size(knapp)).clicked() {
                        if l.pagar && net.send_styrvinkel(K::Avsluta) {
                            self.vantar = Some((K::Avsluta, Instant::now()));
                        }
                        stang = true;
                    }
                    ui.label(if alla { "Autocentreringen gäller igen." } else { "Det som redan sparats ligger kvar i styrkortet." });
                });
            });
        if stang {
            self.oppen = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn avl(deg: f32, kal: bool) -> StyrvinkelAvlasning {
        StyrvinkelAvlasning {
            mv: 3472.0,
            vinkel_deg: deg,
            givare_ok: true,
            rakt_fram_mv: 3472.0,
            hoger_mv: kal.then_some(3924.0),
            vanster_mv: kal.then_some(3046.0),
            rad: String::new(),
        }
    }

    fn svar(k: K, ok: bool) -> StyrvinkelSvar {
        StyrvinkelSvar { kommando: k, ok, text: format!("{k:?}"), avlasning: Some(avl(0.3, true)), ingen_givare: false }
    }

    #[test]
    fn kontrollen() {
        assert!(kontroll_ok(&avl(1.5, true)));
        assert!(!kontroll_ok(&avl(2.5, true)));
        assert!(!kontroll_ok(&avl(0.0, false)));
    }

    #[test]
    fn stegen_kvitteras() {
        let mut v = StyrvinkelVy { oppen: true, ..Default::default() };
        v.svar(svar(K::Borja, true));
        v.svar(svar(K::RaktFram, true));
        v.svar(svar(K::FulltHoger, false));
        assert_eq!(v.kvitto[1], Some((false, "FulltHoger".into())));
        assert_eq!(v.besked, Some((false, "FulltHoger".into())));
        v.svar(svar(K::FulltHoger, true));
        v.svar(svar(K::FulltVanster, true));
        v.svar(svar(K::Las, true));
        assert!(v.kontroll.as_ref().is_some_and(kontroll_ok));
        v.svar(svar(K::Avsluta, true));
        assert!(!v.oppen);
    }

    #[test]
    fn texterna() {
        assert_eq!(nu_text(Some(3472.4), 1.26), "3472 mV, 1,3° höger");
        assert!(avlasning_text(&avl(0.0, false)).contains("inte kalibrerat"));
    }
}
