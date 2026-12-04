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
use robotuppdatering::robot::program::{Egenkontroll, Installning, Programuppdaterare};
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
/// versionen ska släppa in en riktig anslutning där innan den bekräftas. `config_fel` är
/// orsaken om config.json inte gick att tolka (se [`egenkontroll`]).
pub fn starta(cfg: &ProgramConfig, fw: &FirmwareConfig, bind_addr: &str, config_fel: Option<String>) -> Programuppdaterare {
    let mut inst = Installning::ny(PAKET, VERSION);
    inst.styrport = Some(bind_addr.to_string());
    inst.egenkontroll = Some(egenkontroll(bind_addr, config_fel));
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

/// Så länge får den egna styrporten på sig att svara på en anslutning.
const HANDSKAKNING_LANGST: Duration = Duration::from_secs(3);

/// En riktig anslutning till den egna styrporten, som SentinAnt Lite gör den: WebSocket och
/// `Connect`, och svaret ska vara att anslutningen är insläppt. `Err` med orsaken annars
/// (ingen lyssnar, inget svar, eller nekad).
///
/// Ansluter som tittare: förarplatsen tas aldrig, så föraren som ansluter igen efter
/// omstarten nekas inte. Anslutningen kopplas från direkt efter svaret.
async fn handskakning(adress: &str, langst: Duration) -> Result<(), String> {
    use futures_util::{SinkExt, StreamExt};
    use relay_protocol::{ClientMessage, RobotMessage};
    use tokio_tungstenite::tungstenite::Message;
    let prov = async {
        let (mut ws, _) = tokio_tungstenite::connect_async(format!("ws://{adress}/ws")).await.map_err(|e| format!("styrporten tog inte emot anslutningen: {e}"))?;
        let hej = ClientMessage::Connect { as_viewer: true, view_code: None, client: Some(relay_protocol::KLIENT_ROBOTSTYRNING.into()) };
        let hej = serde_json::to_string(&hej).map_err(|e| e.to_string())?;
        ws.send(Message::Text(hej)).await.map_err(|e| format!("styrporten tog inte emot anslutningen: {e}"))?;
        let svar = loop {
            match ws.next().await {
                Some(Ok(Message::Text(text))) => break text,
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
                Some(Ok(_)) | None => return Err("styrporten stängde anslutningen utan att svara".to_string()),
                Some(Err(e)) => return Err(format!("styrporten stängde anslutningen utan att svara: {e}")),
            }
        };
        let _ = ws.close(None).await;
        match serde_json::from_str::<RobotMessage>(&svar) {
            Ok(RobotMessage::ConnectedAsViewer | RobotMessage::ConnectedAsDriver) => Ok(()),
            Ok(RobotMessage::ConnectDenied { reason }) => Err(format!("styrporten nekade anslutningen: {reason}")),
            _ => Err("styrporten svarade med något annat än ett besked om anslutningen".to_string()),
        }
    };
    tokio::time::timeout(langst, prov).await.unwrap_or_else(|_| Err(format!("styrporten svarade inte inom {} s", langst.as_secs_f32())))
}

/// Adressen robotd når sin egen styrport på: lyssnar servern på alla adresser nås den på den
/// egna datorn.
fn egen_adress(bind_addr: &str) -> String {
    use std::net::ToSocketAddrs;
    match bind_addr.to_socket_addrs().ok().and_then(|mut a| a.next()) {
        Some(mut a) => {
            if a.ip().is_unspecified() {
                a.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
            }
            a.to_string()
        }
        None => bind_addr.to_string(),
    }
}

/// Den nya versionens egen kontroll innan den bekräftas (granskningen 2026-12-04): att porten
/// tar emot en anslutning räcker inte, en version som lyssnar men nekar alla klienter skulle
/// bekräftas och roboten sedan inte nås från SentinAnt Lite. Kontrollen gör en riktig
/// anslutning ([`handskakning`]).
///
/// `config_fel` är orsaken om config.json inte gick att tolka vid start (`RobotConfig::las`):
/// då kör robotd på standardvärden (annat namn, annan adress, ingen VESC-profil), och en
/// sådan version bekräftas aldrig, hur väl den än svarar. Övervakaren lägger då tillbaka den
/// förra versionen, som kunde läsa filen.
///
/// Måste skapas inifrån tokio (den lånar körmiljön); själva kontrollen körs från
/// uppdateringens egen tråd.
pub fn egenkontroll(bind_addr: &str, config_fel: Option<String>) -> Egenkontroll {
    let miljo = tokio::runtime::Handle::current();
    let adress = egen_adress(bind_addr);
    Egenkontroll::ny(move || match &config_fel {
        Some(fel) => Err(format!("config.json gick inte att tolka ({fel}), så robotens program kör på standardvärden")),
        None => miljo.block_on(handskakning(&adress, HANDSKAKNING_LANGST)),
    })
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

    /// En låtsad styrport som tar emot anslutningen och `Connect`, och svarar med `svar`.
    async fn latsasport(svar: relay_protocol::RobotMessage) -> String {
        use futures_util::{SinkExt, StreamExt};
        let lyssnare = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let adress = lyssnare.local_addr().unwrap().to_string();
        tokio::spawn(async move {
            while let Ok((strom, _)) = lyssnare.accept().await {
                let svar = serde_json::to_string(&svar).unwrap();
                tokio::spawn(async move {
                    let Ok(mut ws) = tokio_tungstenite::accept_async(strom).await else { return };
                    let _ = ws.next().await;
                    let _ = ws.send(tokio_tungstenite::tungstenite::Message::Text(svar)).await;
                    let _ = ws.close(None).await;
                });
            }
        });
        adress
    }

    /// Granskningen 2026-12-04 (fynd 2): att porten tar emot en anslutning räcker inte. En
    /// version som lyssnar men nekar alla klienter ska inte räknas som frisk.
    #[tokio::test(flavor = "multi_thread")]
    async fn handskakningen_kraver_att_styrporten_slapper_in_en_klient() {
        let port = 40_000 + (std::process::id() % 1000) as u16;
        let adress = format!("127.0.0.1:{port}");
        let handtag = crate::server::spawn(adress.clone());
        let langst = Duration::from_secs(3);
        let mut svar = Err(String::new());
        for _ in 0..50 {
            svar = handskakning(&adress, langst).await;
            if svar.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert_eq!(svar, Ok(()), "den riktiga styrporten släpper in kontrollen");
        // Kontrollen kopplar från igen: ingen står kvar som ansluten, och förarplatsen togs aldrig.
        for _ in 0..50 {
            if *handtag.antal_klienter.borrow() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(*handtag.antal_klienter.borrow(), 0);
        // Hela kontrollen, som uppdateraren kör den: från en egen tråd utanför tokio.
        let k = egenkontroll(&adress, None);
        assert_eq!(tokio::task::spawn_blocking(move || k.kor()).await.unwrap(), Ok(()));
        // En styrport som lyssnar och svarar, men nekar: inte frisk, och orsaken följer med.
        let nekar = latsasport(relay_protocol::RobotMessage::ConnectDenied { reason: "roboten släpper inte in någon".into() }).await;
        let fel = handskakning(&nekar, langst).await.unwrap_err();
        assert!(fel.contains("nekade anslutningen") && fel.contains("släpper inte in någon"), "{fel}");
        // Något tar emot anslutningen men är ingen styrport (svarar aldrig).
        let tyst = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let fel = handskakning(&tyst.local_addr().unwrap().to_string(), Duration::from_millis(300)).await.unwrap_err();
        assert!(fel.contains("svarade inte"), "{fel}");
        drop(tyst);
        // Ingenting lyssnar.
        let ledig = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let fel = handskakning(&ledig, langst).await.unwrap_err();
        assert!(fel.contains("tog inte emot"), "{fel}");
    }

    /// Granskningen 2026-12-04 (fynd 2): kunde den nya versionen inte tolka config.json kör den
    /// på standardvärden (annat namn, annan adress, ingen VESC-profil). Den får aldrig
    /// bekräftas, hur väl den än svarar: övervakaren ska lägga tillbaka den förra.
    #[tokio::test(flavor = "multi_thread")]
    async fn en_version_som_inte_kunde_lasa_installningarna_bekraftas_aldrig() {
        let slapper_in = latsasport(relay_protocol::RobotMessage::ConnectedAsViewer).await;
        let (utan_fel, med_fel) = (egenkontroll(&slapper_in, None), egenkontroll(&slapper_in, Some("expected value at line 1 column 1".into())));
        let (utan_fel, med_fel) = tokio::task::spawn_blocking(move || (utan_fel.kor(), med_fel.kor())).await.unwrap();
        assert_eq!(utan_fel, Ok(()));
        let fel = med_fel.unwrap_err();
        assert!(fel.contains("config.json") && fel.contains("standardvärden") && fel.contains("expected value"), "{fel}");
        assert_eq!(egen_adress("0.0.0.0:9000"), "127.0.0.1:9000");
        assert_eq!(egen_adress("192.168.200.8:9000"), "192.168.200.8:9000");
    }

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
