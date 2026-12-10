//! Tolkningen av styrkortets svar (samma kod som i SentinAnt, board-protocol/src/styrvinkel.rs).
//!
//! Styrkortet (firmware byggd med vinkelgivare) har terminalkommandona `vinkel` (avläsning),
//! `vinkel_noll` (hjulen rakt fram nu), `vinkel_hoger` och `vinkel_vanster` (ändlägena nu).
//! Värdena sparas i styrkortet. Svaren kommer som textutskrifter (`CMD_PRINTF`); här tolkas
//! de. Texterna är styrkortets gränssnitt: ändras de i firmwaren måste tolkningen här följa
//! med (proven nedan visar hur de ser ut). Proven i styrvinkel.rs skriver samma rader med
//! [`avlasningsrad`] och [`kalibreringsrad`].

use relay_protocol::StyrvinkelAvlasning;

/// Terminalkommandot som läser av givaren.
pub const LAS: &str = "vinkel";
/// Spaken styr styrmotorn direkt (autocentreringen tillfälligt av, bara i kortets minne).
pub const STYRLAGE_DUTY: &str = "styrlage duty";
/// Autocentreringen gäller igen.
pub const STYRLAGE_VINKEL: &str = "styrlage vinkel";

/// Början på avläsningsraden (svaret på `vinkel`).
const AVLASNING: &str = "Vinkelgivare:";
/// Början på svaret när ett kalibreringssteg sparats.
const SPARAT: &str = "Vinkelgivaren kalibrerad";
/// Svaren när ett kalibreringssteg inte sparats.
const EJ_SPARAT: [&str; 2] = ["Vinkelgivaren svarar inte", "Hjulen står nästan rakt"];
/// Styrkortets svar på ett kommando det inte har (firmware utan vinkelgivare).
const OKANT: &str = "Invalid command";

/// Är raden svaret på `vinkel`? (Också "okänt kommando", som betyder att kortet saknar givare.)
pub fn ar_avlasningssvar(rad: &str) -> bool {
    let r = rad.trim_start();
    r.starts_with(AVLASNING) || r.starts_with(OKANT)
}

/// Är raden svaret på `vinkel_noll`, `vinkel_hoger` eller `vinkel_vanster`?
pub fn ar_kalibreringssvar(rad: &str) -> bool {
    kalibrering_sparad(rad).is_some()
}

/// Svaret på ett kalibreringssteg: `Some(true)` = sparat i kortet, `Some(false)` = inte
/// sparat (givaren svarar inte, hjulen stod nästan rakt, eller kortet saknar kommandot).
/// `None` = raden är inte ett sådant svar.
pub fn kalibrering_sparad(rad: &str) -> Option<bool> {
    let r = rad.trim_start();
    if r.starts_with(SPARAT) {
        Some(true)
    } else if EJ_SPARAT.iter().any(|b| r.starts_with(b)) || r.starts_with(OKANT) {
        Some(false)
    } else {
        None
    }
}

/// Saknar kortet kommandot (firmware utan vinkelgivare)?
pub fn okant_kommando(rad: &str) -> bool {
    rad.trim_start().starts_with(OKANT)
}

/// Talet direkt efter `efter` i `rad` (första förekomsten), t.ex. `tal_efter(r, "rakt fram ")`.
fn tal_efter(rad: &str, efter: &str) -> Option<f32> {
    let start = rad.find(efter)? + efter.len();
    let resten = &rad[start..];
    let slut = resten.find(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.')).unwrap_or(resten.len());
    resten[..slut].parse().ok()
}

/// Tolkar svaret på `vinkel`, t.ex.
/// "Vinkelgivare: 2412 mV, vinkel -1.3 grader, OK (rakt fram 2450 mV, höger 1320 mV, vänster 3580 mV) [autocentrering 1]".
pub fn tolka_avlasning(rad: &str) -> Option<StyrvinkelAvlasning> {
    let rad = rad.trim();
    if !rad.starts_with(AVLASNING) {
        return None;
    }
    let mv = tal_efter(rad, "Vinkelgivare: ")?;
    let vinkel_deg = tal_efter(rad, "vinkel ")?;
    let givare_ok = rad.split("grader, ").nth(1).is_some_and(|r| r.starts_with("OK"));
    let rakt_fram_mv = tal_efter(rad, "rakt fram ")?;
    // "höger/vänster ej kalibrerat" ger inget tal och alltså `None`.
    let hoger_mv = tal_efter(rad, "höger ");
    let vanster_mv = tal_efter(rad, "vänster ");
    Some(StyrvinkelAvlasning { mv, vinkel_deg, givare_ok, rakt_fram_mv, hoger_mv, vanster_mv, rad: rad.to_string() })
}

/// Avläsningsraden som styrkortet skriver den (simulatorn). `andlagen` = (höger, vänster) i mV.
pub fn avlasningsrad(mv: f32, vinkel_deg: f32, givare_ok: bool, rakt_fram_mv: f32, andlagen: Option<(f32, f32)>, autocentrering: u8) -> String {
    let status = if givare_ok { "OK" } else { "FEL (ingen magnet/kabel?)" };
    let kal = match andlagen {
        Some((h, v)) => format!("rakt fram {rakt_fram_mv:.0} mV, höger {h:.0} mV, vänster {v:.0} mV"),
        None => format!("rakt fram {rakt_fram_mv:.0} mV, höger/vänster ej kalibrerat"),
    };
    format!("Vinkelgivare: {mv:.0} mV, vinkel {vinkel_deg:.1} grader, {status} ({kal}) [autocentrering {autocentrering}]")
}

/// Ett kalibreringsstegs svar som styrkortet skriver det (simulatorn).
pub enum Kalibreringssvar {
    RaktFram(f32),
    /// Fullt höger (`true`) eller vänster, mV och ändlägets vinkel (grader).
    Andlage(bool, f32, f32),
    GivarenSvararInte,
    /// Hjulen står nästan rakt: (mV nu, rakt fram mV, höger?).
    NastanRakt(f32, f32, bool),
}

pub fn kalibreringsrad(s: Kalibreringssvar) -> String {
    match s {
        Kalibreringssvar::RaktFram(mv) => format!("Vinkelgivaren kalibrerad: rakt fram = {mv:.0} mV. Sparat i styrkortet."),
        Kalibreringssvar::Andlage(hoger, mv, grader) => format!(
            "Vinkelgivaren kalibrerad: fullt {} = {mv:.0} mV ({}{grader:.0} grader). Sparat i styrkortet.",
            if hoger { "höger" } else { "vänster" },
            if hoger { "" } else { "-" }
        ),
        Kalibreringssvar::GivarenSvararInte => "Vinkelgivaren svarar inte (ingen magnet/kabel?) - inget sparat.".into(),
        Kalibreringssvar::NastanRakt(mv, c, hoger) => format!(
            "Hjulen står nästan rakt ({mv:.0} mV, rakt fram {c:.0} mV). Styr fullt {} och försök igen.",
            if hoger { "höger" } else { "vänster" }
        ),
    }
}

/// Styrkortets svar på ett okänt kommando (simulatorn utan vinkelgivare).
pub fn okant_rad(kommando: &str) -> String {
    format!("Invalid command: {kommando}\ntype help to list all available commands")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn avlasning_kalibrerad() {
        let r = "Vinkelgivare: 2412 mV, vinkel -1.3 grader, OK (rakt fram 2450 mV, höger 1320 mV, vänster 3580 mV) [autocentrering 1]\n";
        let a = tolka_avlasning(r).unwrap();
        assert_eq!(a.mv, 2412.0);
        assert_eq!(a.vinkel_deg, -1.3);
        assert!(a.givare_ok);
        assert_eq!(a.rakt_fram_mv, 2450.0);
        assert_eq!(a.hoger_mv, Some(1320.0));
        assert_eq!(a.vanster_mv, Some(3580.0));
        assert!(a.kalibrerad());
        assert_eq!(a.vinkel_text(), "1,3° vänster");
        assert!(ar_avlasningssvar(r));
        assert!(!ar_kalibreringssvar(r));
    }

    #[test]
    fn avlasning_okalibrerad_och_fel() {
        let r = "Vinkelgivare: 120 mV, vinkel 4.0 grader, FEL (ingen magnet/kabel?) (rakt fram 2500 mV, höger/vänster ej kalibrerat) [autocentrering 0]";
        let a = tolka_avlasning(r).unwrap();
        assert_eq!(a.mv, 120.0);
        assert!(!a.givare_ok);
        assert_eq!(a.rakt_fram_mv, 2500.0);
        assert_eq!(a.hoger_mv, None);
        assert_eq!(a.vanster_mv, None);
        assert!(!a.kalibrerad());
    }

    #[test]
    fn simulatorns_rader_tolkas() {
        let r = avlasningsrad(2600.4, 2.46, true, 2500.0, Some((3700.0, 1300.0)), 1);
        let a = tolka_avlasning(&r).unwrap();
        assert_eq!((a.mv, a.vinkel_deg, a.hoger_mv, a.vanster_mv), (2600.0, 2.5, Some(3700.0), Some(1300.0)));
        assert_eq!(tolka_avlasning(&avlasningsrad(2500.0, 0.0, true, 2500.0, None, 0)).unwrap().hoger_mv, None);
        assert_eq!(kalibrering_sparad(&kalibreringsrad(Kalibreringssvar::RaktFram(2500.0))), Some(true));
        assert_eq!(kalibrering_sparad(&kalibreringsrad(Kalibreringssvar::Andlage(false, 1300.0, 30.0))), Some(true));
        assert!(kalibreringsrad(Kalibreringssvar::Andlage(false, 1300.0, 30.0)).contains("(-30 grader)"));
        assert_eq!(kalibrering_sparad(&kalibreringsrad(Kalibreringssvar::GivarenSvararInte)), Some(false));
        assert_eq!(kalibrering_sparad(&kalibreringsrad(Kalibreringssvar::NastanRakt(2510.0, 2500.0, true))), Some(false));
    }

    #[test]
    fn kort_utan_givare() {
        let r = okant_rad("vinkel");
        assert!(ar_avlasningssvar(&r));
        assert!(okant_kommando(&r));
        assert!(tolka_avlasning(&r).is_none());
        assert_eq!(kalibrering_sparad(&okant_rad("vinkel_noll")), Some(false));
        // Andra utskrifter (aktiviteter, autopiloten) är inga svar.
        assert!(!ar_avlasningssvar("Activity 11: 0.20"));
        assert_eq!(kalibrering_sparad("Autopilot: kan inte styra"), None);
    }
}
