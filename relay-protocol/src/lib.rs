//! Delade meddelandetyper mellan robotd och klienten.
//!
//! **Arkitekturändring 2026-09-19:** Tidigare byggde det här på en egen
//! reläserver med Ed25519-parkoppling för att lösa NAT-genomgång och
//! autentisering. Det behövs inte — ni har redan en fungerande, beprövad
//! WireGuard-VPN (fast IP-schema `192.168.200.x`, se PROJECT_SPEC.md §14)
//! som redan löser exakt det: kryptering, autentisering via nycklar,
//! NAT-genomgång. `robotd` lyssnar nu direkt på sin VPN-IP, och klienten
//! ansluter direkt till den — ingen mellanhand.
//!
//! Kvar i det här protokollet: bara applikationslogiken (styrkommandon,
//! status, VESC-mappning, en-förare-i-taget). Ingen kryptografi här längre
//! — WireGuard-tunneln är redan krypterad och autentiserad på nätverksnivå.

pub mod video;

use serde::{Deserialize, Serialize};

/// `Connect.client` för Robotstyrning (desktop och webbsidan) och för SentinAnt.
pub const KLIENT_ROBOTSTYRNING: &str = "robotstyrning";
pub const KLIENT_SENTINANT: &str = "sentinant";
/// Avvisningstexter när roboten är i det andra läget (lägesknappen, autorobot LAGESKNAPP_PLAN.md).
/// Samma texter i båda robotd, så att klienterna kan visa dem rakt av.
pub const TEXT_SENTINANT_LAGE: &str = "Roboten är i SentinAnt-läge: håll in lägesknappen 3 s";
pub const TEXT_RCS_LAGE: &str = "Roboten är i RCS/RS-läge: håll in lägesknappen 3 s";

/// Skickas av klienten när den ansluter.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum ClientMessage {
    /// Första meddelandet. `view_code` krävs bara om `as_viewer` är true
    /// OCH robotd är konfigurerad att kräva kod för åskådare (se spec §4:
    /// tillfälliga titta-koder). En förar-anslutning (as_viewer=false)
    /// litar på att WireGuard redan avgjort att du får vara på nätverket;
    /// robotd nekar bara om någon annan redan kör (en förare i taget).
    /// `client` säger vilket program som ansluter ([`KLIENT_ROBOTSTYRNING`] eller
    /// [`KLIENT_SENTINANT`]). Saknas fältet (äldre klienter, webbsidan) räknas det som
    /// Robotstyrning. Robotar med lägesknapp (MP101) kör antingen robot-controls robotd
    /// eller SentinAnts; fel klient nekas då med [`TEXT_RCS_LAGE`] / [`TEXT_SENTINANT_LAGE`].
    Connect {
        as_viewer: bool,
        view_code: Option<String>,
        #[serde(default)]
        client: Option<String>,
    },
    Control(ControlCommand),
    ScanVescBus,
    SaveVescProfile(VescProfileMsg),
    VideoSignal(String),
    /// Klienten begär en ny tillfällig titta-kod att dela vidare.
    RequestViewCode,
    /// Skickas periodiskt av klienten. `sent_ms` ekas tillbaka oförändrad i
    /// `RobotMessage::Pong` så klienten kan räkna ut en riktig
    /// tur-och-retur-tid, istället för den tidigare hårdkodade `Pong(0)`.
    /// Fungerar också som ett levnadstecken för framtida
    /// timeout/keepalive-logik på robotd-sidan.
    Ping { sent_ms: u64 },
    /// Läs styrkortets aktuatorinställningar (som Read i RControlStation:s Confcommon).
    ReadActuators,
    /// Skriv aktuatorinställningarna till styrkortet (som Write). Bara förare.
    WriteActuators(ActuatorConfig),
    /// Lista körloggarna på roboten.
    ListDriveLogs,
    /// Hämta en körlogg (namn från `DriveLogs`).
    GetDriveLog { name: String },
    /// Provsnurra en VESC (30 % i 1 s) för att se vilken motor det är.
    /// Maskinen ska vara upphissad. Bara förare.
    TestSpinVesc { can_id: u8 },
    /// Knappen Autocentrering (firmware 30.18): på/av, sparas i styrkortet. Bara förare.
    SetAutocenter { on: bool },
    /// STOPP när en annan dator styr ([`StatusUpdate::stoppkanal`], A6): robotd skickar
    /// CMD_EMERGENCY_STOP (76) till Car_Client, som stoppar allt tills föraren där återställer.
    /// Går fram från alla anslutna (stopp är alltid tillåtet).
    Stopp,
    /// Styrkortets firmware: sök ny, uppdatera, återställ. Bara föraren. Roboten hämtar och
    /// kontrollerar allt själv; läget kommer i `StatusUpdate::firmware`, ett nej som
    /// `RobotMessage::FirmwareSvar`. Skickas bara till en robotd som har fältet i sin status
    /// (äldre robotd känner inte till meddelandet).
    Firmware(firmware::FirmwareKommando),
    /// Robotens eget program (robotd): sök ny version, uppdatera. Bara föraren. Roboten hämtar
    /// och kontrollerar allt själv; läget kommer i `StatusUpdate::program`, ett nej som
    /// `RobotMessage::ProgramSvar`. Skickas bara till en robotd som har fältet i sin status
    /// (äldre robotd känner inte till meddelandet).
    Program(firmware::ProgramKommando),
    /// Kalibrering av vinkelgivaren i styrkortet (rakt fram, fullt höger, fullt vänster), som
    /// förut bara gick i RControlStations terminal. Bara föraren, roboten stilla.
    /// Svar: `RobotMessage::Styrvinkel`. Skickas bara till en robotd som har
    /// `StatusUpdate::styrvinkel` i sin status (äldre robotd känner inte till meddelandet).
    Styrvinkel(StyrvinkelKommando),
}

/// Ett steg i kalibreringen av vinkelgivaren (`ClientMessage::Styrvinkel`). Föraren styr
/// hjulen med dosan; robotd skickar bara styrkortets terminalkommando och läser av.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StyrvinkelKommando {
    /// Läs av givaren (styrkortets `vinkel`). Ändrar ingenting.
    Las,
    /// Börja: spaken styr styrmotorn direkt (`styrlage duty`, bara i kortets minne) så att
    /// hjulen går att ställa i ändlägena. Kontrollerar först att kortet har en vinkelgivare.
    Borja,
    /// Hjulen står rakt fram nu (`vinkel_noll`). Sparas i styrkortet.
    RaktFram,
    /// Hjulen står fullt åt höger nu (`vinkel_hoger`). Sparas i styrkortet.
    FulltHoger,
    /// Hjulen står fullt åt vänster nu (`vinkel_vanster`). Sparas i styrkortet.
    FulltVanster,
    /// Klar eller avbryt: autocentreringen gäller igen (`styrlage vinkel`) och givaren läses av.
    Avsluta,
}

impl StyrvinkelKommando {
    /// Styrkortets terminalrad som sparar steget, om steget sparar något.
    pub fn terminalrad(self) -> Option<&'static str> {
        match self {
            StyrvinkelKommando::RaktFram => Some("vinkel_noll"),
            StyrvinkelKommando::FulltHoger => Some("vinkel_hoger"),
            StyrvinkelKommando::FulltVanster => Some("vinkel_vanster"),
            _ => None,
        }
    }
}

/// Svaret på `ClientMessage::Styrvinkel`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StyrvinkelSvar {
    pub kommando: StyrvinkelKommando,
    /// Steget gick igenom (för ett kalibreringssteg: styrkortet sparade värdet).
    pub ok: bool,
    /// Styrkortets svar eller orsaken, i klartext.
    pub text: String,
    /// Givaren avläst efteråt (styrkortets `vinkel`). `None` = inget svar.
    #[serde(default)]
    pub avlasning: Option<StyrvinkelAvlasning>,
    /// Styrkortet har ingen vinkelgivare (svarar inte på `vinkel`).
    #[serde(default)]
    pub ingen_givare: bool,
}

/// Styrkortets avläsning av vinkelgivaren (svaret på terminalkommandot `vinkel`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StyrvinkelAvlasning {
    /// Givarens spänning (mV).
    pub mv: f32,
    /// Vinkeln som styrkortet räknar den, med kortets tecken: positiv = höger.
    pub vinkel_deg: f32,
    /// Givaren svarar (magnet och kabel).
    pub givare_ok: bool,
    /// Kalibrerat rakt fram (mV).
    pub rakt_fram_mv: f32,
    /// Kalibrerat fullt höger och fullt vänster (mV). `None` = inte kalibrerat.
    #[serde(default)]
    pub hoger_mv: Option<f32>,
    #[serde(default)]
    pub vanster_mv: Option<f32>,
    /// Hela raden från styrkortet.
    pub rad: String,
}

impl StyrvinkelAvlasning {
    /// Alla tre lägena är kalibrerade.
    pub fn kalibrerad(&self) -> bool {
        self.hoger_mv.is_some() && self.vanster_mv.is_some()
    }

    /// Vinkeln i ord, t.ex. "3,2° höger", "1,0° vänster" eller "0,0° rakt fram".
    pub fn vinkel_text(&self) -> String {
        vinkel_i_ord(self.vinkel_deg)
    }
}

/// En vinkel med styrkortets tecken (positiv = höger) i ord, t.ex. "3,2° höger".
pub fn vinkel_i_ord(deg: f32) -> String {
    let tal = format!("{:.1}", deg.abs()).replace('.', ",");
    if deg.abs() < 0.05 {
        format!("{tal}° rakt fram")
    } else if deg > 0.0 {
        format!("{tal}° höger")
    } else {
        format!("{tal}° vänster")
    }
}

/// Kalibreringen av vinkelgivaren i statusen: finns fältet kan robotd ta emot
/// `ClientMessage::Styrvinkel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct StyrvinkelStatus {
    /// Kalibreringen pågår: spaken styr styrmotorn direkt (autocentreringen tillfälligt av).
    pub pagar: bool,
}

/// Firmwareuppdateringens meddelanden (gemensamma med SentinAnt, se `robotuppdatering`).
pub use robotuppdatering::protokoll as firmware;

/// Skickas av robotd till en ansluten klient.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RobotMessage {
    ConnectedAsDriver,
    ConnectedAsViewer,
    /// "Roboten körs redan av någon annan" eller ogiltig/utgången titta-kod.
    ConnectDenied { reason: String },
    Status(StatusUpdate),
    VescBusResult(Vec<VescSighting>),
    VescProfileSaved,
    VideoSignal(String),
    ViewCode { code: String, ttl_secs: u32 },
    Pong { sent_ms: u64 },
    /// Svar på ReadActuators.
    Actuators(ActuatorConfig),
    /// Svar på WriteActuators: skrivet och kontrolläst från styrkortet.
    ActuatorsWritten(ActuatorConfig),
    /// Läsning/skrivning av aktuatorer misslyckades; inget ändrat om inget annat sägs.
    ActuatorError(String),
    /// Svar på ListDriveLogs, nyaste först.
    DriveLogs(Vec<DriveLogInfo>),
    /// Svar på GetDriveLog: hela CSV-filen.
    DriveLog { name: String, csv: String },
    /// Körloggarna gick inte att läsa.
    DriveLogError(String),
    /// Svar på TestSpinVesc: `ok` om styrkortet startade provsnurret.
    VescTestSpin { can_id: u8, ok: bool, message: String },
    /// Svar på `ClientMessage::Firmware` när roboten inte gör det som begärdes, med orsaken.
    FirmwareSvar { ok: bool, text: String },
    /// Svar på `ClientMessage::Program` när roboten inte gör det som begärdes, med orsaken.
    /// Skickas bara som svar på det meddelandet, alltså bara till klienter som känner till det.
    ProgramSvar { ok: bool, text: String },
    /// Svar på `ClientMessage::Styrvinkel` (kalibreringen av vinkelgivaren). Skickas bara som
    /// svar på det meddelandet, alltså bara till klienter som känner till det.
    Styrvinkel(StyrvinkelSvar),
}

/// En aktuator på styrkortet: vilken motor som styrs av vilken aktivitet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActuatorSlot {
    /// 0 = VESC-motor, 1 = hydraulik.
    pub kind: u16,
    /// VESC:ns CAN-ID.
    pub vesc_id: u16,
    /// Aktivitet: 10 = fart ("Speed Control"), 11 = styrning ("Steering Control") m.fl.
    pub activity: u16,
    /// 0 = duty, 1 = ström, 3 = rpm.
    pub mode: u16,
}

/// Styrkortets aktuatorer: `count` första av de fyra platserna används.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActuatorConfig {
    pub count: u16,
    pub slots: Vec<ActuatorSlot>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct ControlCommand {
    /// -1.0..=1.0
    pub throttle: f32,
    /// -1.0..=1.0
    pub steering: f32,
    pub accessory_a: f32, // t.ex. lastarm (L1/L2)
    pub accessory_b: f32, // t.ex. tilt (R1/R2)
    pub lights: bool,
    pub activated: bool,
    /// Millisekunder sedan epoch när klienten skapade kommandot, för
    /// latensmätning och för watchdogens tidsbedömning.
    pub timestamp_ms: u64,
    /// Förarens max (0..1), som "Max"-rutan i RControlStation: värdet som
    /// skickas till styrkortet vid fullt spakutslag. robotd begränsar det
    /// till sitt eget tak (`drive.max_cap`). `None` = robotd:s config gäller.
    #[serde(default)]
    pub max_output: Option<f32>,
    /// Bandvagnsvändning (RobAnt, firmware 30.6): O hålls in, styrspaken
    /// vänder roboten på stället i stället för att styra. Gasen räknas inte.
    #[serde(default)]
    pub pivot: bool,
    /// Gräsläget (knappen Gräs): lidarn räknar bara det som är högre än 1 m som hinder,
    /// så att roboten kan köra genom högt gräs; Car_Client kör då sakta.
    #[serde(default)]
    pub gras: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct StatusUpdate {
    pub speed_kmh: Option<f32>,
    pub battery_percent: Option<f32>,
    pub gps_fix: bool,
    pub vesc_temps_c: Vec<f32>,
    pub last_error: Option<String>,
    pub link_quality: LinkQuality,
    /// Batterispänning i volt (styrkortets v_in).
    #[serde(default)]
    pub battery_voltage: Option<f32>,
    /// VESC-ID som skickat CAN-status de senaste sekunderna.
    #[serde(default)]
    pub vescs_responding: Vec<u8>,
    /// VESC-ID som ska finnas på roboten (robotd:s `known_vesc_ids`).
    #[serde(default)]
    pub vescs_expected: Vec<u8>,

    // --- Fordonsdata (2026-10-05). Alla är `Option`/`default`, så att en äldre
    // robotd eller klient fungerar som förut: saknade värden visas som "–".
    /// Laddas batteriet? `Some(true)` = spänningen stiger när roboten står still,
    /// `Some(false)` = den sjunker eller står still, `None` = går inte att avgöra (kör).
    #[serde(default)]
    pub battery_charging: Option<bool>,
    /// Effekt ur batteriet just nu (W), uppskattad från VESC:ernas ström och duty.
    #[serde(default)]
    pub power_w: Option<f32>,
    /// Förbrukning under körningen (Wh/km).
    #[serde(default)]
    pub wh_per_km: Option<f32>,
    /// Beräknad räckvidd med kvarvarande batteri (km). Kräver batterikapacitet i robotd:s config.
    #[serde(default)]
    pub range_km: Option<f32>,
    /// Styrvinkel i grader från vinkelgivaren (+ = höger).
    #[serde(default)]
    pub steering_deg: Option<f32>,
    /// Styrvinkel i procent av största utslag (−100 = fullt vänster, +100 = fullt höger).
    #[serde(default)]
    pub steering_percent: Option<f32>,
    /// Lutning åt sidan, framåt/bakåt och kurs (grader) från styrkortets IMU.
    #[serde(default)]
    pub roll_deg: Option<f32>,
    #[serde(default)]
    pub pitch_deg: Option<f32>,
    #[serde(default)]
    pub yaw_deg: Option<f32>,
    /// Robotens position (grader, WGS84) från GPS-mottagaren, för kartan i
    /// Robotstyrning. Saknas när mottagaren inte har någon position eller den är
    /// äldre än några sekunder.
    #[serde(default)]
    pub lat: Option<f64>,
    #[serde(default)]
    pub lon: Option<f64>,
    /// Positionens kvalitet enligt NMEA GGA: 1 = vanlig GPS, 2 = DGPS,
    /// 4 = RTK Fix, 5 = RTK Float.
    #[serde(default)]
    pub gps_quality: Option<u8>,
    /// Antal satelliter i positionen.
    #[serde(default)]
    pub gps_sats: Option<u8>,
    /// Kurs som kompassriktning (0 = norr, 90 = öster), räknad från `yaw_deg`.
    #[serde(default)]
    pub heading_deg: Option<f32>,
    /// Aktuell felkod från styrkortet/VESC i klartext (t.ex. "Underspänning").
    #[serde(default)]
    pub fault_text: Option<String>,
    /// Mobilnätets signalstyrka från robotens router (dBm).
    #[serde(default)]
    pub rssi_dbm: Option<i32>,
    /// Mer om mobilnätet, t.ex. "4G Telia · RSRP −95 dBm · SINR 12 dB".
    #[serde(default)]
    pub signal_info: Option<String>,
    /// Nödstoppet: "ok", "intryckt", "sparrad" (utdraget, väntar på stopp från föraren)
    /// eller "fel". `None` = inget nödstopp installerat på roboten.
    #[serde(default)]
    pub estop: Option<String>,
    /// Autocentrering (firmware 30.18): 0 ingen kalibrerad givare, 1 på, 2 av,
    /// 3 av p.g.a. givar-/styrfel. `None` = okänt (äldre firmware, ingen givare i config).
    #[serde(default)]
    pub autocenter: Option<u8>,
    /// Lidarstoppet i Car_Client (2026-10-29): andelen gas framåt som släpps igenom
    /// (1 = allt, 0 = ingen). `None` = inget lidarstopp på roboten.
    #[serde(default)]
    pub lidar_gas: Option<f32>,
    /// Varför gasen framåt begränsas, t.ex. "något 0,8 m framför roboten". `None` = fritt.
    #[serde(default)]
    pub lidar_text: Option<String>,
    /// Vad lidarn ser, ovanifrån. `None` = ingen lidar (eller den svarar inte).
    #[serde(default)]
    pub lidar_vy: Option<LidarVy>,
    /// Robotd vägrar köra just nu, med orsaken (styrkortet eller robotens program uppdateras). `None` = ingen spärr.
    #[serde(default)]
    pub kor_sparr: Option<String>,
    /// Styrkortets firmware och uppdateringen av den. `None` = robotd kan inte uppdatera
    /// kortet härifrån (äldre robotd).
    #[serde(default)]
    pub firmware: Option<firmware::FirmwareStatus>,
    /// Robotens eget program (robotd) och uppdateringen av det. `None` = robotd kan inte
    /// uppdatera sig själv härifrån (äldre robotd).
    #[serde(default)]
    pub program: Option<firmware::ProgramStatus>,
    /// En annan dator styr roboten genom Car_Client (2026-12-05, riskanalysen F10/A6): robotd
    /// är stoppklient och härifrån går bara STOPP fram ([`ClientMessage::Stopp`]).
    #[serde(default)]
    pub stoppkanal: bool,
    /// Vinkelgivarens spänning (mV) ur samma svar som `steering_deg` (`vinkel`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub steering_mv: Option<f32>,
    /// Kalibreringen av vinkelgivaren. `Some` = robotd tar emot `ClientMessage::Styrvinkel`
    /// (`None` = äldre robotd).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub styrvinkel: Option<StyrvinkelStatus>,
}

/// Lidarns vy ovanifrån i robotens koordinater (x framåt, y åt vänster, meter).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct LidarVy {
    /// Cellernas storlek (m).
    pub cell: f32,
    /// Rutan: bakre och främre kant längs x, halva bredden längs y.
    pub x0: f32,
    pub x1: f32,
    pub y: f32,
    /// Robotens kropp: [fram, bak, halv bredd] från samma nollpunkt.
    pub robot: [f32; 3],
    /// Närmaste hinder framför roboten (m).
    #[serde(default)]
    pub fram: Option<f32>,
    /// En rad per cell längs x, främsta först; ett tecken per cell från vänster till
    /// höger: ' ' = inget sett, '.' = mark, '#' = hinder.
    pub rader: Vec<String>,
}

/// En körlogg på roboten (CSV, en per körning).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DriveLogInfo {
    /// Filnamn, t.ex. "2026-10-05_14-03-22.csv".
    pub name: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum LinkQuality {
    Green,
    Yellow,
    #[default]
    Red,
}

/// En VESC som svarat på CAN-bussen, för Settings-vyn i klienten.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VescSighting {
    pub can_id: u8,
    pub responding: bool,
}

/// Roll tilldelad en VESC i Settings-vyn (spec §5).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VescRoleMsg {
    DriftVanster,
    DriftHoger,
    Styrning,
    Annat {
        namn: String,
        input: String, // "l1_l2" eller "r1_r2"
        min: f32,
        max: f32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VescProfileMsg {
    pub roller: std::collections::HashMap<u8, VescRoleMsg>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A6 (2026-12-05): stoppkanalen. En äldre robotd skickar inte fältet (falskt), och
    /// klientens STOPP går som `"Stopp"`.
    #[test]
    fn stoppkanalen_i_protokollet() {
        let s: StatusUpdate = serde_json::from_str(&serde_json::to_string(&StatusUpdate::default()).unwrap().replace(",\"stoppkanal\":false", "")).unwrap();
        assert!(!s.stoppkanal);
        let s = StatusUpdate { stoppkanal: true, ..Default::default() };
        let t: StatusUpdate = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert!(t.stoppkanal);
        assert_eq!(serde_json::to_string(&ClientMessage::Stopp).unwrap(), "\"Stopp\"");
    }
}
