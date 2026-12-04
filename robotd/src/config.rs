//! Robotens sparade konfiguration: namn/ID, VESC-rollmappning, adressen
//! robotd lyssnar på (över WireGuard-VPN:et, se PROJECT_SPEC.md §14).
//! Sparas som JSON på disk (t.ex. /etc/robotd/config.json), läses in vid
//! start, kan skrivas om av Settings-vyn i klienten (via robotd).

use std::collections::HashMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum VescRole {
    DriftVanster,
    DriftHoger,
    Styrning,
    /// Fri roll, t.ex. lastarm/tilt. `input` beskriver vilken kontrollindata
    /// (t.ex. "l1_l2" eller "r1_r2") som styr den, plus gränser.
    Annat {
        namn: String,
        input: String,
        min: f32,
        max: f32,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VescProfile {
    /// VESC CAN-ID -> roll
    pub roller: HashMap<u8, VescRole>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)] // Se RobotConfig::las: saknade fält fylls från Default
                   // istället för att hela filen kastas — viktigt för
                   // framtida fält som läggs till efter att ett SD-kort
                   // redan flashats med en äldre config.json.
pub struct RobotConfig {
    pub robot_id: String,
    /// Adress robotd lyssnar på, t.ex. robotens WireGuard-IP + port
    /// ("192.168.200.8:9000"), eller "0.0.0.0:9000" med en brandväggsregel
    /// som bara släpper in trafik på wg0 (se PROJECT_SPEC.md §14).
    pub bind_addr: String,
    pub vesc_profile: VescProfile,
    /// ms utan giltigt kommando innan mjuk nedbromsning påbörjas.
    pub watchdog_soft_ms: u64,
    /// ms utan giltigt kommando innan hård nollställning.
    pub watchdog_hard_ms: u64,
    pub lighting_gpio_pin: u8,
    /// Adress till det redan körande Car_Client-processens TCP-port på
    /// samma maskin (localhost). Se car_client_link.rs för bakgrund till
    /// varför vi bygger ovanpå den istället för att ta över /dev/car direkt.
    pub car_client_addr: String,
    /// Bil-ID som Car_Client kör med (`--setid`), första byten i varje paket
    /// mot Car_Client. Bekräftat 4 på riktiga roboten 2026-09-21.
    pub car_client_id: u8,
    /// VESC-ID:n som är kända på den här roboten (VESC Tool). Visas alltid i
    /// Settings-vyn efter en skanning — "svarar" om skanningen hittade dem,
    /// annars "svarar inte" — så att roller kan sättas även när skanningen
    /// via Car_Client inte når dem (se PROJECT_SPEC.md §13).
    pub known_vesc_ids: Vec<u8>,
    /// Sökvägen till CarController-kortets USB-enhet (t.ex. "/dev/vehicle"
    /// eller "/dev/car", se PROJECT_SPEC.md §11/§13 för vilken som gäller
    /// hos er). Används bara för OLED-displayens "USB: OK/SAKNAS"-kontroll
    /// — en enkel `finns filen`-koll, inget djupare.
    pub usb_device_path: String,
    /// Kameraströmmen till klienten, se `video.rs`.
    pub video: VideoConfig,
    /// Hur spakvärdena skickas till styrkortet, se `DriveConfig`.
    pub drive: DriveConfig,
    /// Fordonsdata till klienten: batteri, styrvinkel, router, körlogg.
    pub vehicle: VehicleConfig,
    /// Uppdateringen av styrkortets firmware från Robotstyrning, se `firmware.rs`.
    pub firmware: crate::firmware::FirmwareConfig,
    /// Uppdateringen av robotd själv från SentinAnt Lite, se `robotprogram.rs`. Bara för prov.
    pub program: crate::robotprogram::ProgramConfig,
}

/// Fordonsdata som visas i Robotstyrning (2026-10-05, kundens önskemål).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VehicleConfig {
    /// "lifepo4": procent ur LiFePO4-cellernas vilospänning (`battery_series_cells`).
    /// "linear": linjärt mellan `battery_empty_v` och `battery_full_v`.
    /// Standard: 4 st Pro Supply 12,8 V 80 Ah LiFePO4 i serie = 16 celler, 51,2 V, 4096 Wh.
    pub battery_type: String,
    pub battery_series_cells: u32,
    pub battery_empty_v: f32,
    pub battery_full_v: f32,
    /// Batteriets energi (Wh). Krävs för räckvidden; `None` = ingen räckvidd.
    pub battery_capacity_wh: Option<f32>,
    /// Största styrvinkel åt varje håll (grader), för styrningen i procent.
    pub steering_max_deg: f32,
    /// Läs styrvinkeln från vinkelgivaren (terminalkommandot `vinkel`, RobAnt-firmware).
    pub steering_sensor: bool,
    /// Robotens Teltonika-router (RutOS 7, REST över HTTPS) för mobilnätets signal.
    /// `router_url` tom = ingen signalstyrka (standard: av, klienten visar ping).
    pub router_url: String,
    pub router_user: String,
    pub router_password: String,
    /// Mapp för körloggar (en CSV per körning). Tom = ingen körlogg.
    pub drive_log_dir: String,
    /// Körloggar äldre än så tas bort (dagar).
    pub drive_log_keep_days: u32,
}

impl Default for VehicleConfig {
    fn default() -> Self {
        Self {
            battery_type: "lifepo4".to_string(),
            battery_series_cells: 16,
            battery_empty_v: 48.0,
            battery_full_v: 54.4,
            battery_capacity_wh: Some(4096.0),
            steering_max_deg: 25.0,
            steering_sensor: true,
            router_url: String::new(),
            router_user: "admin".to_string(),
            router_password: String::new(),
            drive_log_dir: "/var/lib/robotd/korloggar".to_string(),
            drive_log_keep_days: 90,
        }
    }
}

/// Körning via styrkortet (`CMD_RC_CONTROL_ADV`). Kortet väljer självt vilka
/// VESC som hör till en aktivitet (aktuatorerna i Confcommon-fliken), så här
/// anges bara aktivitets-ID:n och hur stora värden som skickas.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct DriveConfig {
    /// Aktivitet för gas/broms ("Speed Control" i RControlStation = 10).
    pub speed_activity: u8,
    /// Aktivitet för styrning ("Steering Control" = 11).
    pub steering_activity: u8,
    /// Aktivitet för bandvagnsvändning (firmware 30.6, RobAnt) = 22.
    pub pivot_activity: u8,
    /// Farten vid fullt spakutslag när klienten inte skickar eget Max.
    /// Motsvarar "Max" (throttleMaxBox) i RControlStation. Hur det tolkas
    /// (duty, ström, rpm) bestäms av aktuatorns läge på kortet.
    pub speed_max: f32,
    /// Styrningen vid fullt spakutslag. Påverkas inte av förarens Max
    /// (som i RControlStation, där styrningen alltid går på 0,8).
    pub steering_max: f32,
    /// Tak för förarens Max-reglage i klienten (0..1). 1.0 = samma frihet
    /// som i RControlStation; sänk för en robot som inte ska gå fortare.
    pub max_cap: f32,
    /// Byt tecken om roboten kör/svänger åt fel håll.
    pub invert_speed: bool,
    pub invert_steering: bool,
}

impl Default for DriveConfig {
    fn default() -> Self {
        Self {
            speed_activity: 10,
            steering_activity: 11,
            pivot_activity: 22,
            speed_max: 0.30,
            steering_max: 0.8,
            max_cap: 1.0,
            invert_speed: false,
            invert_steering: false,
        }
    }
}

/// Inställningar för kameraströmmen. Standardvärdena är valda för en länk på
/// ~1–2 Mbit/s uppåt (5G via WireGuard, uppmätt 2026-09-21 till 1–5 Mbit/s
/// med stora svängningar), inte för ett labbnät. Höj `bitrate_kbps` om länken
/// tål det.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct VideoConfig {
    pub enabled: bool,
    /// TCP-port för videon. Lyssnar på samma adress som `bind_addr`.
    pub port: u16,
    /// V4L2-enhet för kameran (Logitech C922 = /dev/video0).
    pub device: String,
    /// Upplösning kameran levererar som MJPEG. Måste vara ett läge kameran
    /// stödjer (`v4l2-ctl -d /dev/video0 --list-formats-ext`); 1024x576 är
    /// 16:9 och delbart med 16, vilket hårdvarukodaren gillar.
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    /// Mål-bitrate för H.264. Nyckelbild varje sekund (GOP = fps).
    pub bitrate_kbps: u32,
    /// `h264_v4l2m2m` (Pi 4:s hårdvarukodare, nästan ingen CPU) eller
    /// `libx264` (mjukvara, som reserv om hårdvarukodaren krånglar).
    pub encoder: String,
    /// Kamerans bildformat för V4L2: `mjpeg` (vanliga webbkameror) eller
    /// `yuyv422` (t.ex. ZED 2, som bara skickar okomprimerat).
    pub input_format: String,
    /// Stereokamera (ZED 2): bilden har båda ögonen bredvid varandra, skicka
    /// bara vänstra halvan. `width` är då hela bredden (t.ex. 2560 för 2×1280).
    pub stereo_left_only: bool,
}

impl Default for VideoConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            port: 9001,
            device: "/dev/video0".to_string(),
            width: 1024,
            height: 576,
            fps: 15,
            bitrate_kbps: 900,
            encoder: "h264_v4l2m2m".to_string(),
            input_format: "mjpeg".to_string(),
            stereo_left_only: false,
        }
    }
}

impl Default for RobotConfig {
    fn default() -> Self {
        Self {
            robot_id: "robot-1".to_string(),
            bind_addr: "0.0.0.0:9000".to_string(),
            vesc_profile: VescProfile {
                roller: HashMap::new(),
            },
            watchdog_soft_ms: 150,
            watchdog_hard_ms: 400,
            lighting_gpio_pin: 17,
            car_client_addr: "127.0.0.1:8300".to_string(),
            car_client_id: 4,
            // RobAnt: bekräftat av användaren 2026-09-21 (VESC Tool).
            known_vesc_ids: vec![28, 36, 76],
            usb_device_path: "/dev/vehicle".to_string(),
            video: VideoConfig::default(),
            drive: DriveConfig::default(),
            vehicle: VehicleConfig::default(),
            firmware: Default::default(),
            program: Default::default(),
        }
    }
}

/// Konvertera från det delade nätverksprotokollets `VescRoleMsg`
/// (relay-protocol) till robotd:s interna `VescRole`.
pub fn from_msg_role(msg: relay_protocol::VescRoleMsg) -> VescRole {
    use relay_protocol::VescRoleMsg;
    match msg {
        VescRoleMsg::DriftVanster => VescRole::DriftVanster,
        VescRoleMsg::DriftHoger => VescRole::DriftHoger,
        VescRoleMsg::Styrning => VescRole::Styrning,
        VescRoleMsg::Annat { namn, input, min, max } => {
            VescRole::Annat { namn, input, min, max }
        }
    }
}

impl RobotConfig {
    /// VESC som måste svara för att AKTIVERA ska gå: drift- och styr-VESC:erna.
    /// Lastarmar, laddning och tillval får vara tysta (Jonte 2026-11-17, FMV:s
    /// VESC 2 och 105 skickar ingen CAN-status). Saknas sådana roller: alla kända.
    pub fn kravda_vesc(&self) -> Vec<u8> {
        let mut ids: Vec<u8> = self
            .vesc_profile
            .roller
            .iter()
            .filter(|(_, r)| matches!(r, VescRole::DriftVanster | VescRole::DriftHoger | VescRole::Styrning))
            .map(|(id, _)| *id)
            .collect();
        if ids.is_empty() {
            return self.known_vesc_ids.clone();
        }
        ids.sort_unstable();
        ids
    }

    /// Läser inställningarna. Finns filen inte (första starten) gäller standardvärdena och
    /// det är inget fel. Går filen inte att tolka gäller också standardvärdena, men då följer
    /// orsaken med: den som startar robotd ska veta att inställningarna inte är robotens (en
    /// ny version av robotd som startar så bekräftas aldrig, se `robotprogram::egenkontroll`).
    pub fn las(path: &Path) -> (Self, Option<String>) {
        match std::fs::read_to_string(path) {
            Ok(s) => match serde_json::from_str(&s) {
                Ok(cfg) => (cfg, None),
                Err(e) => {
                    // VIKTIGT: utan den här loggraden skulle en config.json
                    // som saknar ett fält (t.ex. efter en uppgradering av
                    // robotd som lade till ett nytt fält i RobotConfig)
                    // tyst kastas bort i sin helhet — inte bara det trasiga
                    // fältet, HELA filen, inklusive robot_id/bind_addr/
                    // VESC-profil man satt manuellt. Hittat vid genomgång
                    // 2026-09-20 inför SD-kortsflashning. Nu varnas det
                    // högt istället för att tyst falla tillbaka.
                    tracing::error!(
                        "KUNDE INTE TOLKA {path:?} ({e}) — faller tillbaka på \
                         STANDARDVÄRDEN och kastar alltså bort alla era \
                         anpassade inställningar i den filen (robotnamn, \
                         VESC-profil, bind-adress, allt). Kontrollera filen \
                         och starta om robotd.",
                        path = path
                    );
                    (RobotConfig::default(), Some(e.to_string()))
                }
            },
            Err(_) => {
                // Filen finns helt enkelt inte än (normalt vid första
                // körning) — inget att larma om.
                (RobotConfig::default(), None)
            }
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let s = serde_json::to_string_pretty(self).unwrap();
        std::fs::write(path, s)
    }

    /// Sparar en ny VESC-profil (rollerna från Inställningar) i filen, och låter den gälla direkt
    /// i det körande programmet. Förut skrevs bara filen: statusradens "VESC x/y" och kravet för
    /// AKTIVERA räknade med de gamla rollerna tills robotprogrammet startades om.
    /// Går filen inte att skriva ändras ingenting.
    pub fn spara_vescprofil(&mut self, profil: relay_protocol::VescProfileMsg, path: &Path) -> std::io::Result<()> {
        let mut ny = self.clone();
        ny.vesc_profile.roller = profil.roller.into_iter().map(|(id, roll)| (id, from_msg_role(roll))).collect();
        ny.save(path)?;
        *self = ny;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Granskningen 2026-12-04 (fynd 2): den som startar robotd ska få veta om inställningarna
    /// föll tillbaka på standardvärden (då bekräftas en ny version av robotd aldrig).
    #[test]
    fn en_fil_som_inte_gar_att_tolka_ger_standardvarden_och_ett_besked() {
        let d = std::env::temp_dir().join(format!("robotd-config-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let fil = d.join("config.json");
        // Filen finns inte (första starten): standardvärden, och det är inget fel.
        let (cfg, fel) = RobotConfig::las(&fil);
        assert_eq!((cfg.bind_addr, fel), (RobotConfig::default().bind_addr, None));
        // En riktig fil läses, utan besked.
        std::fs::write(&fil, r#"{"robot_id":"provrobot","bind_addr":"192.168.200.20:9000"}"#).unwrap();
        let (cfg, fel) = RobotConfig::las(&fil);
        assert_eq!((cfg.robot_id.as_str(), cfg.bind_addr.as_str(), fel), ("provrobot", "192.168.200.20:9000", None));
        // En fil som inte går att tolka (avhuggen, eller ett fält av fel sort): standardvärden, med orsaken.
        for trasig in [r#"{"robot_id":"provrobot","bind_addr":"192.168."#, r#"{"robot_id":"provrobot","watchdog_soft_ms":"snabbt"}"#] {
            std::fs::write(&fil, trasig).unwrap();
            let (cfg, fel) = RobotConfig::las(&fil);
            assert_eq!(cfg.robot_id, RobotConfig::default().robot_id);
            assert!(fel.is_some_and(|f| !f.is_empty()), "{trasig}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Samma form som scripts/install_pi.sh skriver (via ny_robot.sh).
    #[test]
    fn config_fran_installationsskriptet_las_ratt() {
        let json = r#"{
          "robot_id": "test",
          "bind_addr": "192.168.200.20:9000",
          "vesc_profile": { "roller": {} },
          "watchdog_soft_ms": 150,
          "watchdog_hard_ms": 400,
          "lighting_gpio_pin": 17,
          "car_client_addr": "127.0.0.1:8300",
          "car_client_id": 7,
          "known_vesc_ids": [28, 36, 76],
          "usb_device_path": "/dev/vehicle",
          "drive": { "speed_max": 0.5, "steering_max": 0.5 }
        }"#;
        let cfg: RobotConfig = serde_json::from_str(json).unwrap();
        assert_eq!(cfg.car_client_id, 7);
        assert_eq!(cfg.known_vesc_ids, vec![28, 36, 76]);
        assert_eq!(cfg.drive.speed_max, 0.5);
        // Fält som inte står i filen får standardvärden.
        assert_eq!(cfg.drive.speed_activity, 10);
        assert_eq!(cfg.drive.max_cap, 1.0);
        assert!(cfg.video.enabled);
    }

    #[test]
    fn bara_drift_och_styr_kravs_for_aktivera() {
        let mut cfg = RobotConfig::default();
        cfg.known_vesc_ids = vec![2, 16, 94, 105, 113, 125];
        cfg.vesc_profile.roller = [
            (125, VescRole::DriftVanster),
            (94, VescRole::DriftHoger),
            (113, VescRole::Styrning),
            (2, VescRole::Annat { namn: "Lyftarm".into(), input: "l1_l2".into(), min: -1.0, max: 1.0 }),
        ]
        .into_iter()
        .collect();
        assert_eq!(cfg.kravda_vesc(), vec![94, 113, 125]);
        cfg.vesc_profile.roller.clear();
        assert_eq!(cfg.kravda_vesc(), vec![2, 16, 94, 105, 113, 125]);
    }

    /// RobAnt 3 hos kund 3/12-2026: rollerna sparades i Inställningar men statusraden visade
    /// "VESC 0/3" tills robotprogrammet startades om. Den sparade profilen ska gälla direkt.
    #[test]
    fn sparad_vescprofil_galler_direkt_utan_omstart() {
        use relay_protocol::{VescProfileMsg, VescRoleMsg};
        let fil = std::env::temp_dir().join(format!("robotd_vescprofil_{}.json", std::process::id()));
        let mut cfg = RobotConfig::default();
        cfg.known_vesc_ids = vec![28, 36, 76];
        assert_eq!(cfg.kravda_vesc(), vec![28, 36, 76], "utan roller krävs de kända");

        let profil = VescProfileMsg {
            roller: [(90, VescRoleMsg::DriftVanster), (87, VescRoleMsg::DriftHoger), (42, VescRoleMsg::Styrning)].into_iter().collect(),
        };
        cfg.spara_vescprofil(profil, &fil).expect("ska gå att spara");
        assert_eq!(cfg.kravda_vesc(), vec![42, 87, 90], "nya rollerna ska gälla i det körande programmet");
        assert_eq!(RobotConfig::las(&fil).0.kravda_vesc(), vec![42, 87, 90], "och stå i filen");

        // Går det inte att spara ska det körande programmet inte låtsas om något annat än filen.
        let omojlig = std::path::Path::new("/finns/inte/robotd.json");
        let annan = VescProfileMsg { roller: [(1, VescRoleMsg::DriftVanster)].into_iter().collect() };
        assert!(cfg.spara_vescprofil(annan, omojlig).is_err());
        assert_eq!(cfg.kravda_vesc(), vec![42, 87, 90], "misslyckad sparning ändrar ingenting");
        let _ = std::fs::remove_file(&fil);
    }
}
