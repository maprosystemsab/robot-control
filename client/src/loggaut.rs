//! Logga ut (Jonte 2026-12-10): en liten knapp med en öppen dörr ytterst i övre högra hörnet,
//! till höger om Inställningar (⚙), kopplar ner från roboten och visar anslutningsskärmen, där
//! man kan välja robot igen.
//!
//! Utloggningen är en avsiktlig frånkoppling (se `NetLink::logga_ut`): ett sista styrkommando
//! med AKTIVERA av och spakarna i mitten går iväg och sist en stängningsram, så att robotd ser
//! att föraren gått direkt i stället för efter sin tystnadsgräns (5 s). Roboten bromsar då som
//! när programmet stängs (vakten: mjuk inbromsning efter 0,15 s, nolla efter 0,4 s), och robotd
//! släpper Car_Client när ingen klient är ansluten. Kör roboten (AKTIVERA på eller fart)
//! frågar knappen först.
//!
//! Ikonen ritas med streck: alla typsnitt har inte dörrtecknet.

use eframe::egui::{self, Color32, Stroke};
use relay_protocol::ControlCommand;

/// Ritar en öppen dörr i `rect`: karmen, dörrbladet som står öppet in mot rummet och en pil
/// som går ut genom öppningen.
pub fn rita_dorr(malare: &egui::Painter, rect: egui::Rect, farg: Color32) {
    let s = rect.width().min(rect.height());
    let c = rect.center();
    let p = |x: f32, y: f32| egui::pos2(c.x + x * s, c.y + y * s);
    let tjock = (s * 0.085).max(1.5);
    let streck = Stroke::new(tjock, farg);
    // Karmen: vänster, topp och höger kant (golvet öppet), åt vänster om mitten.
    let (v, h, topp, golv) = (-0.40, 0.06, -0.42, 0.42);
    malare.line_segment([p(v, golv), p(v, topp)], streck);
    malare.line_segment([p(v, topp), p(h, topp)], streck);
    malare.line_segment([p(h, topp), p(h, -0.10)], streck);
    malare.line_segment([p(h, 0.10), p(h, golv)], streck);
    // Dörrbladet: hängt i karmens vänstra kant och uppslaget mot betraktaren (ett parallellogram).
    let blad = vec![p(v, topp), p(-0.14, topp + 0.10), p(-0.14, golv + 0.10), p(v, golv)];
    malare.add(egui::Shape::convex_polygon(blad, farg.gamma_multiply(0.55), Stroke::new(tjock * 0.7, farg)));
    // Handtaget.
    malare.circle_filled(p(-0.20, 0.04), tjock * 0.6, farg);
    // Pilen ut genom öppningen.
    malare.line_segment([p(-0.02, 0.0), p(0.44, 0.0)], streck);
    malare.line_segment([p(0.46, 0.0), p(0.28, -0.16)], streck);
    malare.line_segment([p(0.46, 0.0), p(0.28, 0.16)], streck);
}

/// Logga ut-knappen, lika hög som de andra knapparna i övre raden.
pub fn knapp(ui: &mut egui::Ui) -> egui::Response {
    let h = ui.spacing().interact_size.y;
    let svar = ui.add(egui::Button::new("").min_size(egui::vec2(h * 1.6, h)));
    let farg = if svar.hovered() { Color32::WHITE } else { Color32::from_gray(225) };
    rita_dorr(ui.painter(), svar.rect.shrink2(egui::vec2(3.0, 1.5)), farg);
    svar.on_hover_text("Logga ut: koppla ner från roboten och välj robot igen")
}

/// Roboten rör sig långsammare än så här (km/h) räknas som stilla.
const STILLA_KMH: f32 = 0.5;

/// Kör roboten (AKTIVERA på, eller fart enligt senaste status)? Då frågar knappen först.
pub fn kor(aktiverad: bool, fart_kmh: Option<f32>) -> bool {
    aktiverad || fart_kmh.is_some_and(|v| v.abs() >= STILLA_KMH)
}

/// Det sista styrkommandot före utloggningen: spakarna i mitten och AKTIVERA av, som när
/// föraren släpper. Belysning, Max och Gräs som förut.
pub fn sista_kommando(forut: ControlCommand, nu_ms: u64) -> ControlCommand {
    ControlCommand { throttle: 0.0, steering: 0.0, accessory_a: 0.0, accessory_b: 0.0, activated: false, pivot: false, timestamp_ms: nu_ms, ..forut }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fragar_bara_nar_roboten_kor() {
        assert!(!kor(false, None));
        assert!(!kor(false, Some(0.2)), "krypande mätbrus räknas som stilla");
        assert!(kor(true, None));
        assert!(kor(false, Some(-1.5)), "backar");
    }

    #[test]
    fn sista_kommandot_slapper_spakarna() {
        let forut = ControlCommand {
            throttle: 0.8,
            steering: -0.4,
            accessory_a: 1.0,
            accessory_b: -1.0,
            lights: true,
            activated: true,
            timestamp_ms: 1,
            max_output: Some(0.6),
            pivot: true,
            gras: true,
        };
        let c = sista_kommando(forut, 99);
        assert_eq!((c.throttle, c.steering, c.accessory_a, c.accessory_b), (0.0, 0.0, 0.0, 0.0));
        assert!(!c.activated && !c.pivot);
        assert_eq!(c.timestamp_ms, 99);
        assert!(c.lights && c.gras && c.max_output == Some(0.6));
    }
}
