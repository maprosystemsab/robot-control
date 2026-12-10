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
use crate::server::RobotRequest;
use relay_protocol::RobotMessage;

/// Den här robotd:s paket i uppdateringslistan (robotar med SentinAnt Lite).
pub const PAKET: &str = robotuppdatering::program::PAKET_LITE;

/// Inställningar som bara behövs vid prov: på en riktig robot står ingenting av det här i
/// config.json. Källan och mappen är firmwarens (`firmware.kalla`, `firmware.mapp`).
///
/// De gäller BARA i ett provbygge (byggt med provnyckeln), se [`installning`]: ett vanligt
/// program använder dem inte, och säger det i loggen om de står i filen.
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

/// Uppdaterarens inställningar. `provbygge` = programmet är byggt med provnyckeln
/// (`robotuppdatering::PROVBYGGE`): bara då gäller [`ProgramConfig`]. I ett vanligt program
/// går varken systemctl, roten, tjänsten eller tiderna att ställa om från config.json
/// (med `frisk_s: 0` hade en ny version bekräftats utan någon kontroll alls).
fn installning(cfg: &ProgramConfig, fw: &FirmwareConfig, bind_addr: &str, provbygge: bool) -> Installning {
    let mut inst = Installning::ny(PAKET, VERSION);
    inst.styrport = Some(bind_addr.to_string());
    if let Some(k) = fw.kalla.as_deref().filter(|k| !k.trim().is_empty()) {
        inst.kalla = k.to_string();
    }
    if let Some(m) = &fw.mapp {
        inst.mapp = m.clone();
    }
    if !provbygge {
        if cfg.systemctl.is_some() || cfg.enhet.is_some() || cfg.rot.is_some() || cfg.tidsgrans_s.is_some() || cfg.frisk_s.is_some() {
            tracing::error!("\"program\" i config.json gäller bara provbyggen (byggda med provnyckeln) och används INTE: ta bort det ur filen.");
        }
        return inst;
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
    inst
}

/// Startar uppdateraren. `bind_addr` är adressen robotd:s server lyssnar på: den nya
/// versionen ska släppa in en riktig anslutning där innan den bekräftas (se [`egenkontroll`]).
pub fn starta(cfg: &ProgramConfig, fw: &FirmwareConfig, bind_addr: &str, config_fel: Option<String>) -> Programuppdaterare {
    let mut inst = installning(cfg, fw, bind_addr, robotuppdatering::PROVBYGGE);
    inst.egenkontroll = Some(egenkontroll(bind_addr, config_fel));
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

/// Medan robotens program byts (robotd ska strax avslutas) och tills den nya versionen är
/// kontrollerad (övervakaren kan döda den när som helst) görs ingenting som skriver till
/// styrkortet, snurrar en motor eller sparar inställningar. `sparrat` är
/// `Programuppdaterare::sparrar_korning`. En förfrågan som inte görs besvaras här med
/// [`TEXT_PROGRAM_BYTS`](relay_protocol::firmware::TEXT_PROGRAM_BYTS) och ger `None`; allt
/// annat ges tillbaka och görs som vanligt (det som bara läser, autocentreringen av,
/// sökningen efter ny firmware och uppdateringen av programmet själv).
pub fn sparra_under_bytet(req: RobotRequest, sparrat: bool) -> Option<RobotRequest> {
    use relay_protocol::firmware::FirmwareKommando;
    if !sparrat {
        return Some(req);
    }
    let text = || relay_protocol::firmware::TEXT_PROGRAM_BYTS.to_string();
    let (till, svar) = match req {
        RobotRequest::WriteActuators { respond_to, .. } => (respond_to, RobotMessage::ActuatorError(text())),
        RobotRequest::TestSpinVesc { can_id, respond_to } => (respond_to, RobotMessage::VescTestSpin { can_id, ok: false, message: text() }),
        // Skanningen pingar VESC:arna genom styrkortet. Den tomma listan gör att Inställningar
        // inte står kvar i "Skannar...".
        RobotRequest::ScanVescBus { respond_to } => {
            let _ = respond_to.try_send(RobotMessage::ProgramSvar { ok: false, text: text() });
            (respond_to, RobotMessage::VescBusResult(Vec::new()))
        }
        // config.json skrivs om på plats: det ska inte hända när programmet kan dödas mitt i.
        RobotRequest::SaveVescProfile { respond_to, .. } => (respond_to, RobotMessage::ProgramSvar { ok: false, text: text() }),
        // Styrkortets firmware uppdateras eller återställs inte: det vägras här direkt, inte bara
        // av en lägesbild som kan vara några sekunder gammal (granskningen 2026-12-04b, fynd 6).
        RobotRequest::Firmware { kommando: FirmwareKommando::Uppdatera { .. } | FirmwareKommando::Aterstall, respond_to } => (respond_to, RobotMessage::FirmwareSvar { ok: false, text: text() }),
        // Att slå AV autocentreringen stoppar något och går igenom. På har inget svar: den görs bara inte.
        // STOPP går alltid fram, även medan programmet byts.
        req @ RobotRequest::Stopp => return Some(req),
        req @ RobotRequest::SetAutocenter { on: false } => return Some(req),
        // Avläsningen och avslutet av vinkelgivarens kalibrering (autocentreringen tillbaka) går igenom.
        req @ RobotRequest::Styrvinkel { kommando: relay_protocol::StyrvinkelKommando::Las | relay_protocol::StyrvinkelKommando::Avsluta, .. } => return Some(req),
        RobotRequest::Styrvinkel { kommando, respond_to } => (respond_to, RobotMessage::Styrvinkel(crate::styrvinkel::svar(kommando, false, text()))),
        RobotRequest::SetAutocenter { .. } => return None,
        req @ (RobotRequest::ReadActuators { .. } | RobotRequest::ListDriveLogs { .. } | RobotRequest::GetDriveLog { .. } | RobotRequest::Firmware { kommando: FirmwareKommando::Sok, .. } | RobotRequest::Program { .. }) => return Some(req),
    };
    let _ = till.try_send(svar);
    None
}

#[cfg(test)]
mod tester {
    use super::*;

    /// Granskningen 2026-12-04 (fynd 8): provinställningarna lästes ur vanliga config.json
    /// också i ett skarpt program.
    #[test]
    fn provinstallningarna_galler_bara_i_ett_provbygge() {
        use robotuppdatering::robot::program::{FRISK_TID, TIDSGRANS};
        let cfg = ProgramConfig { systemctl: Some("/tmp/latsas-systemctl".into()), enhet: Some("nagon-annan.service".into()), rot: Some("/tmp/annan-rot".into()), tidsgrans_s: Some(5), frisk_s: Some(0) };
        let fw = FirmwareConfig::default();
        // Ett vanligt program: ingenting av det gäller. Tjänsten läses ur systemet och tiderna är de fasta.
        let skarp = installning(&cfg, &fw, "192.168.200.8:9000", false);
        assert_eq!(skarp.systemctl, std::path::PathBuf::from("systemctl"));
        assert_eq!(skarp.rot, std::path::PathBuf::from("/"));
        assert_eq!(skarp.enhet, None);
        assert_eq!((skarp.tidsgrans, skarp.frisk_tid), (TIDSGRANS, FRISK_TID));
        assert_eq!((skarp.komponent.as_str(), skarp.styrport.as_deref()), (PAKET, Some("192.168.200.8:9000")));
        // Ett provbygge (simulatorn, helhetsprovet): allt går att ställa om.
        let prov = installning(&cfg, &fw, "192.168.200.8:9000", true);
        assert_eq!(prov.systemctl, std::path::PathBuf::from("/tmp/latsas-systemctl"));
        assert_eq!(prov.rot, std::path::PathBuf::from("/tmp/annan-rot"));
        assert_eq!(prov.enhet.as_deref(), Some("nagon-annan.service"));
        assert_eq!((prov.tidsgrans, prov.frisk_tid), (Duration::from_secs(5), Duration::ZERO));
        // Utan inställningar är ett provbygge som ett vanligt program.
        let tomt = installning(&ProgramConfig::default(), &fw, "192.168.200.8:9000", true);
        assert_eq!((tomt.systemctl, tomt.rot, tomt.enhet, tomt.tidsgrans, tomt.frisk_tid), (skarp.systemctl, skarp.rot, None, TIDSGRANS, FRISK_TID));
    }

    /// Granskningen 2026-12-04 (fynd 5): ingenting vägrades under bytet. Provsnurr, skrivning
    /// av aktuatorer m.m. kunde komma sekunderna runt omstarten.
    #[test]
    fn under_bytet_gors_inget_som_ror_styrkortet_eller_sparar_nagot() {
        use relay_protocol::firmware::TEXT_PROGRAM_BYTS;
        let (tx, mut rx) = tokio::sync::mpsc::channel::<RobotMessage>(8);
        let t = || tx.clone();
        type Gor<'a> = Box<dyn Fn() -> RobotRequest + 'a>;
        let vagras: Vec<(&str, Gor)> = vec![
            ("provsnurr", Box::new(|| RobotRequest::TestSpinVesc { can_id: 28, respond_to: t() })),
            ("skriva aktuatorer", Box::new(|| RobotRequest::WriteActuators { config: Default::default(), respond_to: t() })),
            ("VESC-skanning", Box::new(|| RobotRequest::ScanVescBus { respond_to: t() })),
            ("spara VESC-profilen", Box::new(|| RobotRequest::SaveVescProfile { profile: relay_protocol::VescProfileMsg { roller: Default::default() }, respond_to: t() })),
            // Granskningen 2026-12-04b (fynd 6): skyddades förut bara av en upp till 5 s gammal lägesbild.
            ("uppdatera styrkortet", Box::new(|| RobotRequest::Firmware { kommando: relay_protocol::firmware::FirmwareKommando::Uppdatera { version: "30.29".into() }, respond_to: t() })),
            ("återställa styrkortet", Box::new(|| RobotRequest::Firmware { kommando: relay_protocol::firmware::FirmwareKommando::Aterstall, respond_to: t() })),
            ("börja kalibrera vinkelgivaren", Box::new(|| RobotRequest::Styrvinkel { kommando: relay_protocol::StyrvinkelKommando::Borja, respond_to: t() })),
            ("kalibrera vinkelgivaren", Box::new(|| RobotRequest::Styrvinkel { kommando: relay_protocol::StyrvinkelKommando::FulltHoger, respond_to: t() })),
        ];
        for (namn, gor) in &vagras {
            // Utan spärr görs allt som vanligt, och ingenting svaras härifrån.
            assert!(sparra_under_bytet(gor(), false).is_some(), "{namn}");
            assert!(rx.try_recv().is_err(), "{namn}");
            // Under bytet: görs inte, och föraren får veta varför.
            assert!(sparra_under_bytet(gor(), true).is_none(), "{namn} ska inte göras medan programmet byts");
            let text = match rx.try_recv() {
                Ok(RobotMessage::VescTestSpin { can_id: 28, ok: false, message }) => message,
                Ok(RobotMessage::ActuatorError(text)) | Ok(RobotMessage::ProgramSvar { ok: false, text }) | Ok(RobotMessage::FirmwareSvar { ok: false, text }) => text,
                Ok(RobotMessage::Styrvinkel(relay_protocol::StyrvinkelSvar { ok: false, text, .. })) => text,
                annat => panic!("{namn}: {annat:?}"),
            };
            assert_eq!(text, TEXT_PROGRAM_BYTS, "{namn}");
            while rx.try_recv().is_ok() {}
        }
        // Skanningen får också en tom lista, så att Inställningar inte står kvar i "Skannar...".
        assert!(sparra_under_bytet(RobotRequest::ScanVescBus { respond_to: t() }, true).is_none());
        assert!(matches!(rx.try_recv(), Ok(RobotMessage::ProgramSvar { ok: false, .. })));
        assert!(matches!(rx.try_recv(), Ok(RobotMessage::VescBusResult(l)) if l.is_empty()));
        // Autocentreringen har inget svar: den görs bara inte. Att slå AV den stoppar något och
        // går igenom (granskningen 2026-12-04b, fynd 6).
        assert!(sparra_under_bytet(RobotRequest::SetAutocenter { on: true }, true).is_none());
        assert!(sparra_under_bytet(RobotRequest::SetAutocenter { on: true }, false).is_some());
        assert!(sparra_under_bytet(RobotRequest::SetAutocenter { on: false }, true).is_some(), "autocentreringen ska gå att slå av också under bytet");
        assert!(rx.try_recv().is_err());
        // Det som bara läser, och uppdateringarna själva, går alltid igenom.
        let gar_igenom: Vec<(&str, Gor)> = vec![
            ("läsa aktuatorer", Box::new(|| RobotRequest::ReadActuators { respond_to: t() })),
            ("körloggarna", Box::new(|| RobotRequest::ListDriveLogs { respond_to: t() })),
            ("en körlogg", Box::new(|| RobotRequest::GetDriveLog { name: "a.csv".into(), respond_to: t() })),
            ("söka nytt program", Box::new(|| RobotRequest::Program { kommando: relay_protocol::firmware::ProgramKommando::Sok, respond_to: t() })),
            ("söka ny firmware", Box::new(|| RobotRequest::Firmware { kommando: relay_protocol::firmware::FirmwareKommando::Sok, respond_to: t() })),
            ("läsa vinkelgivaren", Box::new(|| RobotRequest::Styrvinkel { kommando: relay_protocol::StyrvinkelKommando::Las, respond_to: t() })),
            ("avsluta kalibreringen av vinkelgivaren", Box::new(|| RobotRequest::Styrvinkel { kommando: relay_protocol::StyrvinkelKommando::Avsluta, respond_to: t() })),
        ];
        for (namn, gor) in &gar_igenom {
            assert!(sparra_under_bytet(gor(), true).is_some(), "{namn} ska gå igenom också under bytet");
            assert!(rx.try_recv().is_err(), "{namn}");
        }
    }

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
