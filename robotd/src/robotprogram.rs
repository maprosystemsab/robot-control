//! Uppdateringen av robotens eget program (robotd) från SentinAnt Lite (Inställningar →
//! Robotens program).
//!
//! Själva arbetet (listan, hämtningen, kontrollerna, bytet, övervakaren och återgången) gör
//! den gemensamma `robotuppdatering::robot::program`. Här finns det bara den här robotd
//! kan: sitt paket, sina inställningar och vad som hindrar en uppdatering.
//!
//! Det här repot är öppet: programfilen ligger okrypterad på servern, och det finns ingen
//! nyckel här. Car_Client uppdateras inte den här vägen (den byggs på roboten).

use std::path::PathBuf;
use std::time::Duration;

use relay_protocol::firmware::{FirmwareLage, FirmwareStatus};
use robotuppdatering::robot::program::{Installning, Programuppdaterare};
use serde::{Deserialize, Serialize};

use crate::firmware::{FirmwareConfig, Lage, VERSION};

/// Den här robotd:s paket i uppdateringslistan (robotar med SentinAnt Lite).
pub const PAKET: &str = robotuppdatering::program::PAKET_LITE;

/// Inställningar som bara behövs vid prov: på en riktig robot står ingenting av det här i
/// config.json. Källan och mappen är firmwarens (`firmware.kalla`, `firmware.mapp`).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct ProgramConfig {
    /// Eget program i stället för `systemctl` (prov utan systemd).
    pub systemctl: Option<PathBuf>,
    /// Tjänstens namn. Annars läses det ur `/proc/self/cgroup`.
    pub enhet: Option<String>,
    /// Annan rot för systemd-enheterna och spärrfilen (prov).
    pub rot: Option<PathBuf>,
    /// Sekunder den nya versionen får på sig att bekräfta (standard 180).
    pub tidsgrans_s: Option<u64>,
    /// Sekunder den nya versionen ska ha varit frisk innan den bekräftar (standard 20).
    pub frisk_s: Option<u64>,
}

/// Startar uppdateraren. `bind_addr` är adressen robotd:s server lyssnar på: den nya
/// versionen ska ta emot anslutningar där innan den bekräftas.
pub fn starta(cfg: &ProgramConfig, fw: &FirmwareConfig, bind_addr: &str) -> Programuppdaterare {
    let mut inst = Installning::ny(PAKET, VERSION);
    inst.styrport = Some(bind_addr.to_string());
    if let Some(k) = fw.kalla.as_deref().filter(|k| !k.trim().is_empty()) {
        inst.kalla = k.to_string();
    }
    if let Some(m) = &fw.mapp {
        inst.mapp = m.clone();
    }
    if let Some(s) = &cfg.systemctl {
        tracing::warn!("Programuppdateringen använder {} i stället för systemctl (bara för prov).", s.display());
        inst.systemctl = s.clone();
    }
    if let Some(r) = &cfg.rot {
        inst.rot = r.clone();
    }
    inst.enhet = cfg.enhet.clone().filter(|e| !e.trim().is_empty());
    if let Some(s) = cfg.tidsgrans_s {
        inst.tidsgrans = Duration::from_secs(s.max(1));
    }
    if let Some(s) = cfg.frisk_s {
        inst.frisk_tid = Duration::from_secs(s);
    }
    let u = Programuppdaterare::starta(inst);
    let s = u.status();
    if s.version_okand {
        tracing::warn!("robotd har version {VERSION} utan byggnummer (byggd utan git): den räknas som äldre än allt på uppdateringsservern.");
    }
    tracing::info!("Robotens program: version {VERSION}, paket {PAKET}, plattform {}, läge {:?}.", s.plattform.as_deref().unwrap_or("okänd"), s.lage);
    u
}

/// Det som hindrar en uppdatering av robotens program just nu: samma som för styrkortet
/// (stilla, inte aktiverad, föraren ensam, batteri), och att styrkortet inte uppdateras
/// eller väntar på att få sin förra firmware tillbaka. Kortvarianten och märkfilerna hör
/// bara till styrkortet och hindrar inte.
pub fn sparrar(l: &Lage, firmware: Option<&FirmwareStatus>) -> Vec<String> {
    let mut s = crate::firmware::sparrar(&Lage { markfel: None, ..l.clone() });
    match firmware.map(|f| &f.lage) {
        Some(FirmwareLage::Pagar { .. }) => s.push("Styrkortet uppdateras. Vänta tills det är klart.".into()),
        Some(FirmwareLage::Misslyckad { kan_aterstallas: true, .. }) => s.push("Uppdateringen av styrkortet misslyckades och den förra firmwaren är inte tillbaka. Gör klart det först.".into()),
        _ => {}
    }
    s
}

#[cfg(test)]
mod tester {
    use super::*;

    fn redo() -> Lage {
        Lage { stilla: Some(Duration::from_secs(10)), fart_ms: Some(0.0), batteri_procent: Some(80.0), ..Default::default() }
    }

    #[test]
    fn samma_sparrar_som_for_styrkortet_och_inte_under_en_firmwareuppdatering() {
        let fw = |lage| FirmwareStatus { lage, ..Default::default() };
        assert!(sparrar(&redo(), None).is_empty());
        assert!(sparrar(&redo(), Some(&fw(FirmwareLage::Vilar))).is_empty());
        for (del, lage) in [
            ("AKTIVERA", Lage { aktiverad: true, ..redo() }),
            ("rör sig", Lage { fart_ms: Some(0.3), ..redo() }),
            ("rör sig", Lage { styr: true, ..redo() }),
            ("tillräckligt länge", Lage { stilla: Some(Duration::from_secs(1)), ..redo() }),
            ("anslutna", Lage { andra_anslutna: 2, ..redo() }),
            ("Batteriet", Lage { batteri_procent: Some(5.0), ..redo() }),
        ] {
            let s = sparrar(&lage, None);
            assert!(s.len() == 1 && s[0].contains(del), "{del}: {s:?}");
        }
        // Märkfilerna gäller styrkortets firmware, inte robotens program.
        assert!(sparrar(&Lage { markfel: Some("… märkfilen …".into()), ..redo() }, None).is_empty());
        // Styrkortet får inte hålla på att uppdateras, eller vänta på sin förra firmware.
        let pagar = FirmwareLage::Pagar { version: "31.3".into(), steg: 2, steg_antal: 8, text: String::new(), procent: None };
        assert!(sparrar(&redo(), Some(&fw(pagar)))[0].contains("Styrkortet uppdateras"));
        let trasig = |kan| FirmwareLage::Misslyckad { version: "31.3".into(), text: String::new(), aterstalld: Some(false), kan_aterstallas: kan };
        assert!(sparrar(&redo(), Some(&fw(trasig(true))))[0].contains("förra firmwaren är inte tillbaka"));
        assert!(sparrar(&redo(), Some(&fw(trasig(false)))).is_empty());
        assert_eq!(PAKET, "robotd-lite");
    }
}
