//! systemd-vakthunden (A2b, 2026-12-06): hänger robotd:s huvudloop startar systemd om robotd.
//!
//! Livstecknet i car_client_link (A2) ser redan till att styrkortet stoppar inom en sekund när
//! huvudloopen hänger sig. Det här ser till att robotd också kommer tillbaka av sig själv.
//!
//! Vakthunden slås på av robotd själv under körning (`WATCHDOG_USEC=` till systemd), inte med
//! `WatchdogSec=` i enhetsfilen. Enhetsfilen får bara `NotifyAccess=main` (tillägget nedan), som
//! inte gör något med ett program som aldrig skickar något. Därför kan robotens självuppdatering
//! gå tillbaka till en äldre robotd utan att systemd dödar den gång på gång.

use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Så länge huvudloopen får vara tyst innan systemd startar om robotd.
pub const VAKT_TID: Duration = Duration::from_secs(5);
/// Hur ofta huvudloopen säger till systemd att den lever.
const MATA_VAR: Duration = Duration::from_secs(1);

/// Tillägget till enhetsfilen: robotd får skicka meddelanden till systemd, inget mer.
pub const TILLAGG: &str = "# Skrivs av robotd (systemd_vakt.rs). Låter robotd slå på systemds vakthund\n\
# själv under körning. Gör inget med en äldre robotd som inte skickar något.\n\
[Service]\n\
NotifyAccess=main\n";

/// Var tillägget ligger för enheten `enhet` (t.ex. `robotd.service`) under `rot`.
pub fn tillagg_fil(rot: &Path, enhet: &str) -> PathBuf {
    rot.join("etc/systemd/system").join(format!("{enhet}.d")).join("vakthund.conf")
}

/// Skriver tillägget om det saknas eller är annorlunda. `Ok(true)` = skrivet nu (systemd måste
/// läsa om sina filer, och vakthunden gäller från nästa start).
pub fn installera_tillagg(rot: &Path, enhet: &str) -> std::io::Result<bool> {
    let fil = tillagg_fil(rot, enhet);
    if std::fs::read_to_string(&fil).is_ok_and(|t| t == TILLAGG) {
        return Ok(false);
    }
    std::fs::create_dir_all(fil.parent().expect("har mapp"))?;
    let tmp = fil.with_extension("conf.ny");
    std::fs::write(&tmp, TILLAGG)?;
    std::fs::rename(&tmp, &fil)?;
    Ok(true)
}

/// systemd-tjänsten programmet kör i, ur `/proc/self/cgroup` under `rot`. `None` = startat för hand.
pub fn egen_enhet(rot: &Path) -> Option<String> {
    let text = std::fs::read_to_string(rot.join("proc/self/cgroup")).ok()?;
    text.lines()
        .filter_map(|rad| rad.rsplit('/').next())
        .map(str::trim)
        .find(|n| n.ends_with(".service") && n.len() > ".service".len())
        .map(str::to_string)
}

pub struct Vakt {
    uttag: UnixDatagram,
    adress: String,
    paslagen: bool,
    senast: Option<Instant>,
}

impl Vakt {
    /// Vakten om systemd lyssnar (`NOTIFY_SOCKET` finns, dvs. enheten har `NotifyAccess`).
    pub fn fran_miljo() -> Option<Vakt> {
        Vakt::till(&std::env::var("NOTIFY_SOCKET").ok()?)
    }

    /// Vakten mot uttaget `adress` (`@namn` = abstrakt uttag, annars en sökväg).
    pub fn till(adress: &str) -> Option<Vakt> {
        if adress.is_empty() {
            return None;
        }
        Some(Vakt { uttag: UnixDatagram::unbound().ok()?, adress: adress.to_string(), paslagen: false, senast: None })
    }

    fn skicka(&self, text: &str) -> bool {
        if let Some(namn) = self.adress.strip_prefix('@') {
            use std::os::linux::net::SocketAddrExt;
            match std::os::unix::net::SocketAddr::from_abstract_name(namn.as_bytes()) {
                Ok(a) => self.uttag.send_to_addr(text.as_bytes(), &a).is_ok(),
                Err(_) => false,
            }
        } else {
            self.uttag.send_to(text.as_bytes(), &self.adress).is_ok()
        }
    }

    /// Anropas varje varv i huvudloopen. Första gången slås vakthunden på; sedan högst en gång
    /// per sekund `WATCHDOG=1`.
    pub fn mata(&mut self, nu: Instant) {
        if self.senast.is_some_and(|s| nu.duration_since(s) < MATA_VAR) {
            return;
        }
        let text = if self.paslagen {
            "WATCHDOG=1".to_string()
        } else {
            format!("WATCHDOG_USEC={}\nWATCHDOG=1", VAKT_TID.as_micros())
        };
        if self.skicka(&text) {
            if !self.paslagen {
                tracing::info!("systemd-vakthunden på: tyst huvudloop i {} s → robotd startas om", VAKT_TID.as_secs());
            }
            self.paslagen = true;
        }
        self.senast = Some(nu);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapp(namn: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("robotd_vakt_{namn}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn las(u: &UnixDatagram) -> Option<String> {
        let mut b = [0u8; 256];
        u.recv(&mut b).ok().map(|n| String::from_utf8_lossy(&b[..n]).to_string())
    }

    /// Första varvet slår på vakthunden med 5 s; sedan bara WATCHDOG=1, högst en gång per sekund.
    #[test]
    fn vakten_slas_pa_och_matas_en_gang_per_sekund() {
        let d = mapp("uttag");
        let sokvag = d.join("notify");
        let systemd = UnixDatagram::bind(&sokvag).unwrap();
        systemd.set_nonblocking(true).unwrap();
        let mut v = Vakt::till(sokvag.to_str().unwrap()).unwrap();
        let t0 = Instant::now();

        v.mata(t0);
        assert_eq!(las(&systemd).as_deref(), Some("WATCHDOG_USEC=5000000\nWATCHDOG=1"));
        v.mata(t0 + Duration::from_millis(20));
        assert_eq!(las(&systemd), None, "inte varje varv");
        v.mata(t0 + Duration::from_millis(1000));
        assert_eq!(las(&systemd).as_deref(), Some("WATCHDOG=1"));
    }

    /// Det abstrakta uttaget (`@…`) som systemd brukar ge.
    #[test]
    fn abstrakt_uttag() {
        use std::os::linux::net::SocketAddrExt;
        let namn = format!("robotd_vakt_prov_{}", std::process::id());
        let a = std::os::unix::net::SocketAddr::from_abstract_name(namn.as_bytes()).unwrap();
        let systemd = UnixDatagram::bind_addr(&a).unwrap();
        systemd.set_nonblocking(true).unwrap();
        let mut v = Vakt::till(&format!("@{namn}")).unwrap();
        v.mata(Instant::now());
        assert!(las(&systemd).unwrap().starts_with("WATCHDOG_USEC=5000000"));
    }

    /// Lyssnar ingen systemd är vakten avslagen.
    #[test]
    fn utan_uttag_ingen_vakt() {
        assert!(Vakt::till("").is_none());
    }

    /// Tillägget ger bara NotifyAccess, aldrig WatchdogSec (en äldre robotd skulle annars dödas
    /// gång på gång), och skrivs bara när det saknas.
    #[test]
    fn tillagget_skrivs_en_gang_och_tal_aldre_robotd() {
        let rot = mapp("rot");
        assert!(installera_tillagg(&rot, "robotd.service").unwrap());
        let fil = rot.join("etc/systemd/system/robotd.service.d/vakthund.conf");
        let text = std::fs::read_to_string(&fil).unwrap();
        assert!(text.contains("NotifyAccess=main"));
        assert!(!text.contains("Watchdog"), "ingen WatchdogSec i enhetsfilen");
        assert!(!installera_tillagg(&rot, "robotd.service").unwrap(), "redan på plats");
    }

    #[test]
    fn egen_enhet_ur_cgroup() {
        let rot = mapp("cg");
        std::fs::create_dir_all(rot.join("proc/self")).unwrap();
        std::fs::write(rot.join("proc/self/cgroup"), "0::/system.slice/robotd.service\n").unwrap();
        assert_eq!(egen_enhet(&rot).as_deref(), Some("robotd.service"));
        std::fs::write(rot.join("proc/self/cgroup"), "0::/user.slice/user-1000.slice/session-3.scope\n").unwrap();
        assert_eq!(egen_enhet(&rot), None);
    }
}
