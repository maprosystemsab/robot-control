mod board_config;
mod can_iface;
mod car_client_link;
mod config;
mod display;
mod drive_log;
mod estop;
mod firmware;
mod gpio_lighting;
mod lidar;
mod ramp;
mod robotprogram;
mod router;
mod serial_bridge;
mod styrvinkel;
mod styrvinkel_text;
mod server;
mod systemd_vakt;
mod video;
mod vehicle;
mod vesc_can;
mod watchdog;
mod webb;

use std::path::Path;
use std::time::{Duration, Instant};

use config::RobotConfig;
use ramp::RateLimiter;
use relay_protocol::{RobotMessage, StatusUpdate, VescSighting};
use server::RobotRequest;
use watchdog::{Watchdog, WatchdogState};

const CONFIG_PATH: &str = "/etc/robotd/config.json";
/// Gräsläget: filen som lidarenheten (autorobot) tittar efter, se lidar::detect::gras_aktivt.
const GRAS_FIL: &str = "/run/lidar_gras_robotstyrning";

#[tokio::main]
async fn main() {
    if std::env::args().any(|a| a == "--version") {
        println!("{}{}", firmware::VERSION, if robotuppdatering::PROVBYGGE { " PROVBYGGE" } else { "" });
        return;
    }
    // Övervakaren efter en uppdatering av robotd (en systemd-klocka kör den GAMLA programfilen
    // så här): har den nya versionen inte bekräftat att den fungerar läggs den gamla tillbaka
    // och tjänsten startas om. Ingenting annat i robotd startas, och inga inställningar läses.
    {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if let Some(i) = args.iter().position(|a| a == "--aterstall-om-obekraftad") {
            let Some(fil) = args.get(i + 1) else {
                eprintln!("Användning: robotd --aterstall-om-obekraftad TILLSTÅNDSFIL");
                std::process::exit(2);
            };
            let tillbaka = robotuppdatering::robot::program::aterstall_om_obekraftad(Path::new(fil));
            println!("{}", if tillbaka { "Den nya versionen bekräftade inte: roboten har gått tillbaka till den förra." } else { "Ingenting att gå tillbaka från." });
            return;
        }
    }
    tracing_subscriber::fmt::init();

    // ROBOTD_CONFIG: annan inställningsfil (prov utan hårdvara). Ändringar som robotd själv
    // sparar (VESC-profilen) skrivs fortfarande till den vanliga filen.
    let config_path = std::env::var_os("ROBOTD_CONFIG").map_or_else(|| std::path::PathBuf::from(CONFIG_PATH), Into::into);
    // Går filen inte att tolka kör robotd på standardvärden (det sägs högt i loggen), och
    // orsaken följer med till uppdateringen av robotd: en ny version som startar så bekräftas inte.
    // `mut`: en sparad VESC-profil gäller direkt (spara_vescprofil).
    let (mut cfg, config_fel) = RobotConfig::las(&config_path);
    tracing::info!("robotd startar som '{}'", cfg.robot_id);

    // Nätverket: robotd LYSSNAR direkt på sin WireGuard-IP (se
    // PROJECT_SPEC.md §14) — ingen central reläserver längre. `bind_addr`
    // sätts i /etc/robotd/config.json, t.ex. "192.168.200.8:9000".
    // Uppdateringsservern (samma som firmwareuppdateringen använder): roboten skickar också
    // vidare programmets uppdateringar därifrån, se `server::uppdatering_vidare`.
    let uppdateringskalla = cfg.firmware.kalla.clone().filter(|k| !k.trim().is_empty()).unwrap_or_else(|| robotuppdatering::beskrivning::STANDARDKALLA.to_string());
    let mut server = server::spawn_med_kalla(cfg.bind_addr.clone(), uppdateringskalla);

    // Länken till det redan körande Car_Client (se PROJECT_SPEC.md §13) i en
    // egen uppgift. Den tar Car_Client bara medan en klient är ansluten och
    // släpper den annars, så att RControlStation kan användas när ingen kör
    // med robotstyrning (Car_Client tar bara en klient åt gången).
    //
    // Länken hålls också medan styrkortet uppdateras, även om föraren tappar anslutningen:
    // uppdateraren behöver kortets svar för att göra klart, och utan länken skulle den efter
    // en lyckad skrivning tro att kortet är tyst och skriva tillbaka den gamla firmwaren
    // (sett vid provet på FMV 2 2026-11-27: uppdateringen stod still tills någon anslöt igen).
    //
    // Av samma skäl hålls länken medan en ny version av robotd väntar på att bekräftas (se
    // robotprogram.rs): svarade styrkortet före bytet ska det svara efteråt också, och det
    // ska inte bero på att föraren hunnit ansluta igen.
    let program = robotprogram::starta(&cfg.program, &cfg.firmware, &cfg.bind_addr, config_fel);
    let (fw_pagar_tx, fw_pagar_rx) = tokio::sync::watch::channel(program.vantar_pa_bekraftelse());
    let lank_onskas = {
        let (tx, rx) = tokio::sync::watch::channel(*fw_pagar_rx.borrow());
        let (mut klienter, mut fw) = (server.clients_connected.clone(), fw_pagar_rx);
        tokio::spawn(async move {
            loop {
                let onskas = *klienter.borrow_and_update() || *fw.borrow_and_update();
                tx.send_if_modified(|v| std::mem::replace(v, onskas) != onskas);
                tokio::select! {
                    r = klienter.changed() => if r.is_err() { break },
                    r = fw.changed() => if r.is_err() { break },
                }
            }
        });
        rx
    };
    // När robotd ska avsluta sig för att den nya versionen ska starta (eller för att roboten
    // gått tillbaka till den förra): tiden då det upptäcktes.
    let mut avslutas_sedan: Option<Instant> = None;
    // Kalibreringen av vinkelgivaren (styrvinkeln) från Robotstyrning, se styrvinkel.rs.
    let styrvinkel_lage = styrvinkel::Lage::default();
    let link = match cfg.car_client_addr.parse() {
        Ok(addr) => Some(car_client_link::spawn(
            car_client_link::LinkParams {
                addr,
                car_id: cfg.car_client_id,
                speed_activity: cfg.drive.speed_activity,
                steering_activity: cfg.drive.steering_activity,
                pivot_activity: cfg.drive.pivot_activity,
                steering_sensor: cfg.vehicle.steering_sensor,
                styrvinkel: styrvinkel_lage.clone(),
            },
            lank_onskas,
        )),
        Err(e) => {
            tracing::error!("Ogiltig car_client_addr i config: {e} — ingen körning möjlig.");
            None
        }
    };
    let car_client_ok = || link.as_ref().is_some_and(|l| l.status.borrow().connected);

    // Uppdateringen av styrkortets firmware (Inställningar i Robotstyrning), se firmware.rs.
    let firmware = link.as_ref().map(|l| firmware::starta(&cfg.firmware, l.config.clone()));
    let fw_pagar = || firmware.as_ref().is_some_and(|f| f.pagar());
    // För spärrarna: sedan när roboten stått still, och sedan när kortet svarat utan avbrott.
    let mut fw_stilla_sedan: Option<Instant> = None;
    let mut fw_kort_sedan: Option<Instant> = None;

    let mut lighting = match gpio_lighting::LightingRelay::new(cfg.lighting_gpio_pin, false) {
        Ok(l) => {
            tracing::info!("Belysningsrelä redo på GPIO{}.", cfg.lighting_gpio_pin);
            Some(l)
        }
        Err(e) => {
            tracing::warn!("Ingen belysningsstyrning tillgänglig ({e}) — fortsätter utan.");
            None
        }
    };
    let mut lights_on = false;

    let mut status_display = match display::StatusDisplay::new("/dev/i2c-1") {
        Ok(d) => {
            tracing::info!("OLED-display redo.");
            Some(d)
        }
        Err(e) => {
            tracing::warn!("Ingen OLED-display tillgänglig ({e}) — fortsätter utan.");
            None
        }
    };
    if let Some(d) = &mut status_display {
        let _ = d.show(&display::DisplayStatus {
            pairing_code: None,
            internet_ok: check_internet(),
            car_client_ok: car_client_ok(),
            usb_ok: check_usb(&cfg.usb_device_path),
            battery_percent: None, // väntar på §13
            last_error: None,
        });
    }

    // Kameraströmmen (egen port, se video.rs). Ett fel där får aldrig stoppa
    // styrningen, så den startas fristående och loggar bara.
    video::spawn(cfg.video.clone(), &cfg.bind_addr);
    // Telefon/iPad: kamerabilden i webbläsaren (https, port 9443, se webb.rs).
    webb::spawn(&cfg.bind_addr);

    // systemd-vakthunden (A2b): tillägget NotifyAccess=main läggs till robotd.service om det
    // saknas (gäller från nästa start), och vakthunden slås på här under körning om systemd
    // lyssnar. Se systemd_vakt.rs om varför den inte står som WatchdogSec i enhetsfilen.
    if systemd_vakt::egen_enhet(std::path::Path::new("/")).as_deref() == Some("robotd.service") {
        match systemd_vakt::installera_tillagg(std::path::Path::new("/"), "robotd.service") {
            Ok(true) => {
                tracing::info!("systemd-vakthundens tillägg skrivet; gäller från nästa start av robotd");
                std::thread::spawn(|| {
                    let _ = std::process::Command::new("systemctl").arg("daemon-reload").status();
                });
            }
            Ok(false) => {}
            Err(e) => tracing::warn!("Kunde inte skriva systemd-vakthundens tillägg: {e}"),
        }
    }
    let mut systemd_vakt = systemd_vakt::Vakt::fran_miljo();

    let mut throttle_ramp = RateLimiter::new(2.0);
    let mut steering_ramp = RateLimiter::new(4.0);
    let mut watchdog = Watchdog::new(cfg.watchdog_soft_ms, cfg.watchdog_hard_ms);

    let mut tick = tokio::time::interval(Duration::from_millis(20)); // 50Hz styrloop
    let mut last_tick = Instant::now();
    // OLED:en behöver inte uppdateras 50 ggr/s — den sitter bakom ett
    // stängt lock, var 2:a sekund räcker gott för att vara "levande" när
    // man väl öppnar den.
    let mut display_tick = tokio::time::interval(Duration::from_secs(2));
    // Senaste spakvärden från föraren (-1..1), nollade om AKTIVERA inte är på.
    let mut target_throttle = 0.0f32;
    let mut target_steering = 0.0f32;
    // O hålls in på dosan: styrspaken vänder roboten på stället.
    let mut target_pivot = false;
    let mut gras = false;
    let mut gras_skrivet: Option<Instant> = None;
    // För körloggen: senaste kommandots AKTIVERA-flagga, antal kommandon sedan
    // förra loggraden och watchdog-läget, så att det syns vad som händer.
    let mut last_activated = false;
    let mut cmds_since_log: u32 = 0;
    let mut last_wd_state = WatchdogState::HardStop;
    let mut last_drive_log = Instant::now();
    // Förarens max från klienten (Max-reglaget), om den skickar något.
    let mut client_max: Option<f32> = None;
    // Status till klienterna två gånger per sekund.
    let mut status_tick = tokio::time::interval(Duration::from_millis(500));
    // Fordonsdata (batteri, laddning, räckvidd), mobilnätets signal och körlogg.
    let mut vehicle_tracker =
        vehicle::VehicleTracker::new(vehicle::BatteryModel::from_config(&cfg.vehicle), cfg.vehicle.battery_capacity_wh);
    let router_signal = router::spawn(
        cfg.vehicle.router_url.clone(),
        cfg.vehicle.router_user.clone(),
        cfg.vehicle.router_password.clone(),
    );
    if router_signal.is_none() {
        tracing::info!("Ingen routerinloggning i config (vehicle.router_password) — ingen signalstyrka.");
    }
    let mut drive_log = drive_log::DriveLog::new(&cfg.vehicle.drive_log_dir, cfg.vehicle.drive_log_keep_days);
    let mut status_count: u64 = 0;
    // Nödstoppet (läses av Car_Client, se estop.rs). Efter ett nödstopp krävs att
    // föraren slår av AKTIVERA och sedan på igen innan robotd kör.
    let mut estop_state = estop::read();
    let mut estop_needs_reactivate = estop_state.is_some_and(|s| s != estop::Estop::Ok);
    let mut estop_tick: u32 = 0;
    // När ÅTERSTÄLL (76) senast skickades, så att det inte skickas med varje kommando.
    let mut aterstall_skickad: Option<Instant> = None;

    loop {
        tokio::select! {
            _ = tick.tick() => {
                let now = Instant::now();
                let dt = now.duration_since(last_tick).as_secs_f32();
                last_tick = now;
                // Livstecknet till länken (L1): slutar det komma skickar länken noll och inga
                // hjärtslag, så att styrkortet stoppar om huvudloopen hänger sig.
                if let Some(l) = &link {
                    l.liv.sla();
                }
                // systemd-vakthunden (A2b): tystnar huvudloopen i 5 s startar systemd om robotd.
                if let Some(v) = systemd_vakt.as_mut() {
                    v.mata(now);
                }

                // Robotens program är bytt (eller återställt): avsluta ordnat, så att systemd
                // startar programmet som nu ligger på plats. Spärrarna har redan sett till att
                // roboten står still; här nollas allt ändå, och statusen hinner gå ut till
                // klienten och noll till Car_Client innan robotd slutar.
                if program.dags_att_avsluta() {
                    target_throttle = 0.0;
                    target_steering = 0.0;
                    target_pivot = false;
                    throttle_ramp.reset(0.0);
                    steering_ramp.reset(0.0);
                    match avslutas_sedan {
                        None => {
                            tracing::warn!("Robotens program är bytt: robotd avslutas om en sekund så att systemd startar programmet som ligger på plats.");
                            avslutas_sedan = Some(now);
                        }
                        Some(t) if now.duration_since(t) > Duration::from_secs(1) => {
                            tracing::warn!("robotd avslutas (uppdatering av robotens program).");
                            std::process::exit(0);
                        }
                        Some(_) => {}
                    }
                }

                // Gräsläget: filen till lidarenheten varje sekund medan föraren har det på
                // och kommandona kommer (Car_Client kör då sakta, se /run/lidar).
                if gras && watchdog.state(now) == WatchdogState::Ok {
                    if gras_skrivet.is_none_or(|t| now.duration_since(t) >= Duration::from_secs(1)) {
                        let _ = std::fs::write(GRAS_FIL, "1");
                        gras_skrivet = Some(now);
                    }
                } else if gras_skrivet.take().is_some() {
                    let _ = std::fs::remove_file(GRAS_FIL);
                }

                estop_tick = estop_tick.wrapping_add(1);
                if estop_tick % 5 == 0 {
                    // Car_Clients knapp (filen) och paket 143 (Car_Client och styrkortets DI1,
                    // A3 2026-12-05): det värsta läget gäller.
                    let kortet = link.as_ref().and_then(|l| l.telemetry.borrow().kortets_nodstopp(tokio::time::Instant::now()));
                    let read = estop::varst(estop::read(), kortet);
                    if read != estop_state {
                        tracing::warn!(
                            "Nödstopp: {} -> {}",
                            estop_state.map_or("ej installerat", |s| s.as_str()),
                            read.map_or("ej installerat", |s| s.as_str())
                        );
                        estop_state = read;
                    }
                }
                // Länken är inte ansluten som förare (nere, Car_Client upptagen, stoppkanal): ny
                // AKTIVERA krävs, så att roboten inte kör på spakläget när länken kommer tillbaka.
                if link.as_ref().is_some_and(|l| kraver_ny_aktivera(&l.status.borrow())) {
                    estop_needs_reactivate = true;
                    target_throttle = 0.0;
                    target_steering = 0.0;
                    target_pivot = false;
                }
                let estop_active = estop_state.is_some_and(|s| s != estop::Estop::Ok);
                if estop_active {
                    estop_needs_reactivate = true;
                    target_throttle = 0.0;
                    target_steering = 0.0;
                    target_pivot = false;
                }

                let wd_state = watchdog.state(now);
                if wd_state != last_wd_state {
                    tracing::info!("Watchdog: {last_wd_state:?} -> {wd_state:?}");
                    last_wd_state = wd_state;
                }
                match wd_state {
                    _ if estop_active => {
                        throttle_ramp.reset(0.0);
                        steering_ramp.reset(0.0);
                    }
                    WatchdogState::Ok => {
                        throttle_ramp.step(target_throttle, dt);
                        steering_ramp.step(target_steering, dt);
                    }
                    WatchdogState::SoftBrake => {
                        throttle_ramp.step(0.0, dt);
                        steering_ramp.step(0.0, dt);
                    }
                    WatchdogState::HardStop => {
                        throttle_ramp.reset(0.0);
                        steering_ramp.reset(0.0);
                    }
                }

                if let Some(l) = &link {
                    let mut sp = drive_setpoint(&cfg.drive, client_max, throttle_ramp.current(), steering_ramp.current());
                    if target_pivot && wd_state == WatchdogState::Ok && !estop_active {
                        // Vändning: ingen gas, spaken direkt till vändningen (firmwaren rampar).
                        sp = pivot_setpoint(&cfg.drive, target_steering);
                    }
                    // Körlogg en gång per sekund medan någon är ansluten.
                    if now.duration_since(last_drive_log) >= Duration::from_secs(1) {
                        if cmds_since_log > 0 || !sp.is_zero() {
                            tracing::info!(
                                "Körning: {cmds_since_log} kommandon/s, AKTIVERA={last_activated}, \
                                 spak gas={target_throttle:.2} styr={target_steering:.2} -> \
                                 skickar fart={:.3} styr={:.3}, Car_Client {}",
                                sp.speed,
                                sp.steering,
                                if l.status.borrow().connected { "ansluten" } else { "EJ ansluten" },
                            );
                        }
                        cmds_since_log = 0;
                        last_drive_log = now;
                    }
                    l.setpoint.send_if_modified(|cur| {
                        let changed = *cur != sp;
                        *cur = sp;
                        changed
                    });
                }

                // TODO: bygg en riktig StatusUpdate från Car_Client-telemetri
                // (hastighet, batteri, GPS, VESC-temp) och skicka den via
                // server.status_broadcast, istället för att inte skicka
                // någon status alls just nu.
            }
            _ = status_tick.tick() => {
                if let Some(l) = &link {
                    let telemetry = l.telemetry.borrow().clone();
                    let figures = telemetry.board.map(|b| {
                        let power = vehicle::power_from_vescs(&telemetry.vescs, b.v_in);
                        vehicle_tracker.update(Instant::now(), b.v_in, b.speed_ms, power)
                    });
                    let signal = router_signal.as_ref().and_then(|r| r.borrow().clone());
                    let mut status = build_status(
                        &l.status.borrow(),
                        &telemetry,
                        &cfg.kravda_vesc(),
                        figures,
                        signal,
                        cfg.vehicle.steering_max_deg,
                    );

                    status.estop = estop_state.map(|s| s.as_str().to_string());
                    // Kalibreringen av vinkelgivaren: avslutas av sig själv efter för lång tid.
                    if styrvinkel_lage.for_lange(tokio::time::Instant::now()) {
                        styrvinkel_lage.avsluta_tyst(&l.config, "den har pågått för länge");
                    }
                    status.styrvinkel = Some(relay_protocol::StyrvinkelStatus { pagar: styrvinkel_lage.pagar() });
                    status.steering_mv = telemetry.steering_mv.filter(|_| status.steering_deg.is_some());
                    if let Some((gas, text)) = lidar::read_stopp() {
                        status.lidar_gas = Some(gas);
                        status.lidar_text = text;
                    }
                    status.lidar_vy = lidar::read_vy();

                    // Styrkortets firmware: säg till uppdateraren hur roboten står, och ta med läget.
                    if let Some(f) = &firmware {
                        let svarar = telemetry.board_at.is_some_and(|at| at.elapsed() < Duration::from_secs(3));
                        let fart = telemetry.board.filter(|_| svarar).map(|b| b.speed_ms);
                        let styr = throttle_ramp.current() != 0.0 || steering_ramp.current() != 0.0 || target_pivot;
                        fw_stilla_sedan = if styr || fart.is_some_and(|v| v.abs() > 0.05) { None } else { fw_stilla_sedan.or(Some(Instant::now())) };
                        fw_kort_sedan = if svarar { fw_kort_sedan.or(Some(Instant::now())) } else { None };
                        // Lägesknappens paket kommer varje sekund från en firmware byggd med den;
                        // okänt tills kortet svarat en stund.
                        let moget = fw_kort_sedan.is_some_and(|s| s.elapsed() > Duration::from_secs(10));
                        let lage = firmware::Lage {
                            aktiverad: last_activated,
                            styr,
                            fart_ms: fart,
                            stilla: fw_stilla_sedan.map(|s| s.elapsed()),
                            andra_anslutna: server.antal_klienter.borrow().saturating_sub(1),
                            batteri_procent: status.battery_percent.filter(|_| svarar),
                            markfel: firmware::markfel(cfg.firmware.variant.as_deref(), Path::new("/")),
                        };
                        let fw = telemetry.fw.zip(telemetry.board_at).filter(|_| svarar).map(|(v, nar)| (v, nar.into_std()));
                        // Styrkortet uppdateras inte medan robotens program byts, och tvärtom.
                        let mut fw_sparrar = firmware::sparrar(&lage);
                        if program.pagar() {
                            fw_sparrar.push("Robotens program uppdateras. Vänta tills det är klart.".into());
                        }
                        f.lagesbild(firmware::lagesbild(fw, fw_sparrar, telemetry.lagesknapp_at.map(|nar| nar.into_std()), moget));
                        let fw_status = f.status();
                        // Robotens eget program: samma spärrar (utom dem som bara gäller kortet).
                        // Att lägesbilden kommer är också den nya versionens tecken på att huvudloopen går.
                        program.lagesbild(robotuppdatering::robot::program::Bild {
                            sparrar: robotprogram::sparrar(&lage, Some(&fw_status)),
                            kort_svarar: svarar,
                            kortversion: fw.map(|((huvud, under), _)| format!("{huvud}.{under}")),
                        });
                        status.firmware = Some(fw_status);
                        let pagar = f.pagar();
                        // Länken till Car_Client hålls under firmwareuppdateringen, och medan en
                        // ny version av robotd väntar på att bekräftas.
                        let lank = pagar || program.vantar_pa_bekraftelse();
                        fw_pagar_tx.send_if_modified(|v| std::mem::replace(v, lank) != lank);
                        if pagar {
                            status.kor_sparr = Some(relay_protocol::firmware::TEXT_UPPDATERING_PAGAR.to_string());
                        }
                    }
                    status.program = Some(program.status());
                    if program.sparrar_korning() {
                        status.kor_sparr = Some(relay_protocol::firmware::TEXT_PROGRAM_BYTS.to_string());
                    }

                    // Körlogg: en fil per körning (medan länken till styrkortet är uppe,
                    // dvs. medan någon är ansluten), en rad per sekund.
                    let connected = l.status.borrow().connected;
                    if connected && !drive_log.is_open() {
                        drive_log.start();
                    } else if !connected && drive_log.is_open() {
                        drive_log.stop();
                    }
                    status_count += 1;
                    if drive_log.is_open() && status_count % 2 == 0 {
                        let now = chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
                        let vescs = drive_log::vesc_text(&telemetry.vescs);
                        drive_log.write(&drive_log::row(&now, last_activated, target_throttle, target_steering, &status, &vescs));
                    }

                    // Aldrig vänta på nätverket här — hellre tappa en status.
                    let _ = server.status_broadcast.try_send(status);
                } else {
                    // Ingen länk till styrkortet (fel adress i inställningarna): ingen status
                    // går ut, men uppdateraren ska ändå veta att huvudloopen går.
                    program.lagesbild(robotuppdatering::robot::program::Bild {
                        sparrar: vec!["Roboten har ingen länk till styrkortet (car_client_addr).".into()],
                        kort_svarar: false,
                        kortversion: None,
                    });
                }
            }
            _ = display_tick.tick() => {
                if let Some(d) = &mut status_display {
                    let _ = d.show(&display::DisplayStatus {
                        pairing_code: None,
                        internet_ok: check_internet(),
                        car_client_ok: car_client_ok(),
                        usb_ok: check_usb(&cfg.usb_device_path),
                        battery_percent: None, // väntar på §13
                        last_error: None,
                    });
                }
            }
            Some(cmd) = server.incoming_control.recv() => {
                watchdog.command_received(Instant::now());
                if cmd.gras != gras {
                    tracing::info!("Gräsläget {} (föraren).", if cmd.gras { "PÅ: hinder först över 1 m, sakta" } else { "av" });
                }
                gras = cmd.gras;
                cmds_since_log += 1;
                last_activated = cmd.activated;
                tracing::debug!("Kommando mottaget: throttle={} steering={}", cmd.throttle, cmd.steering);
                // Medan styrkortet uppdateras gäller ingen aktivering, och inte heller medan
                // robotens program byts eller den nya versionen ännu inte är kontrollerad.
                let aktiverad = cmd.activated && !fw_pagar() && !program.sparrar_korning();
                // Klienten nollar redan när AKTIVERA är av, men robotd litar inte på det.
                let clean = |v: f32| if aktiverad && v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 };
                target_throttle = clean(cmd.throttle);
                target_steering = clean(cmd.steering);
                target_pivot = aktiverad && cmd.pivot;
                if target_pivot {
                    // Gasen räknas inte under vändning, och ska inte ha rampat upp när O släpps.
                    target_throttle = 0.0;
                }
                if estop_needs_reactivate {
                    // Spärren släpps först när knappen är ute och föraren har slagit av AKTIVERA.
                    // Car_Clients och styrkortets spärrar släpps bara av ÅTERSTÄLL (76, A1
                    // 2026-12-05): det skickas då, och robotd:s egen spärr släpps när läget är OK.
                    match estop::kvittens(cmd.activated, estop_state) {
                        estop::Kvittens::Slapp => {
                            estop_needs_reactivate = false;
                            tracing::info!("Nödstopp: AKTIVERA av efter nödstoppet, körning tillåts igen");
                        }
                        estop::Kvittens::Skicka76 => {
                            if let Some(l) = &link {
                                if aterstall_skickad.is_none_or(|t: Instant| t.elapsed() >= Duration::from_millis(500)) {
                                    aterstall_skickad = Some(Instant::now());
                                    tracing::info!("Nödstopp: knappen ute och AKTIVERA av, skickar ÅTERSTÄLL.");
                                    let _ = l.config.try_send(car_client_link::ConfigRequest::Aterstall);
                                }
                            }
                        }
                        estop::Kvittens::Vanta => {}
                    }
                    target_throttle = 0.0;
                    target_steering = 0.0;
                    target_pivot = false;
                }
                client_max = cmd.max_output.filter(|m| m.is_finite());

                if cmd.lights != lights_on {
                    if let Some(l) = &mut lighting {
                        l.set(cmd.lights);
                    }
                    lights_on = cmd.lights;
                }
            }
            Some(req) = server.incoming_requests.recv() => {
                // Medan robotens program byts, och tills den nya versionen är kontrollerad, görs
                // ingenting som rör styrkortet eller sparar inställningar (se robotprogram.rs).
                let Some(req) = robotprogram::sparra_under_bytet(req, program.sparrar_korning()) else { continue };
                match req {
                    RobotRequest::Firmware { kommando, respond_to } => {
                        use relay_protocol::firmware::FirmwareKommando;
                        tracing::info!("Föraren: firmware {kommando:?}.");
                        let svar = match (&firmware, kommando) {
                            (None, _) => Some(Err("Roboten har ingen länk till styrkortet (car_client_addr).".to_string())),
                            (Some(f), FirmwareKommando::Sok) => {
                                f.sok();
                                None
                            }
                            (Some(f), FirmwareKommando::Uppdatera { version }) => Some(f.uppdatera(&version).map(|()| format!("Uppdateringen av styrkortet till {version} har börjat."))),
                            (Some(f), FirmwareKommando::Aterstall) => Some(f.aterstall().map(|()| "Återställningen av styrkortet har börjat.".to_string())),
                        };
                        match svar {
                            Some(Ok(t)) => tracing::warn!("{t}"),
                            // Bara ett nej skickas som svar: hur det går syns i statusen.
                            Some(Err(text)) => {
                                tracing::warn!("Firmware: gjordes inte: {text}");
                                let _ = respond_to.send(RobotMessage::FirmwareSvar { ok: false, text }).await;
                            }
                            None => {}
                        }
                    }
                    RobotRequest::Program { kommando, respond_to } => {
                        use relay_protocol::firmware::ProgramKommando;
                        tracing::info!("Föraren: robotens program {kommando:?}.");
                        match kommando {
                            ProgramKommando::Sok => program.sok(),
                            // Bara ett nej skickas som svar: hur det går syns i statusen.
                            ProgramKommando::Uppdatera { version } => match program.uppdatera(&version) {
                                Ok(()) => tracing::warn!("Uppdateringen av robotens program till {version} har börjat."),
                                Err(text) => {
                                    tracing::warn!("Robotens program: gjordes inte: {text}");
                                    let _ = respond_to.send(RobotMessage::ProgramSvar { ok: false, text }).await;
                                }
                            },
                        }
                    }
                    // Medan styrkortet uppdateras får ingenting annat läsa eller skriva i det.
                    RobotRequest::ReadActuators { respond_to } | RobotRequest::WriteActuators { respond_to, .. } if fw_pagar() => {
                        let _ = respond_to.send(RobotMessage::ActuatorError(relay_protocol::firmware::TEXT_UPPDATERING_PAGAR.to_string())).await;
                    }
                    RobotRequest::TestSpinVesc { can_id, respond_to } if fw_pagar() => {
                        let _ = respond_to.send(RobotMessage::VescTestSpin { can_id, ok: false, message: relay_protocol::firmware::TEXT_UPPDATERING_PAGAR.to_string() }).await;
                    }
                    RobotRequest::SetAutocenter { .. } if fw_pagar() => {}
                    RobotRequest::Styrvinkel { kommando, respond_to } if fw_pagar() => {
                        let _ = respond_to.send(RobotMessage::Styrvinkel(styrvinkel::svar(kommando, false, relay_protocol::firmware::TEXT_UPPDATERING_PAGAR))).await;
                    }
                    // Kalibreringens steg kräver att roboten står still: ingen gas och ingen fart.
                    // Spaken får vara utslagen (föraren håller hjulen i ändläget med den).
                    RobotRequest::Styrvinkel { kommando, respond_to } if styrvinkel::kraver_stilla(kommando)
                        && (throttle_ramp.current() != 0.0
                            || target_pivot
                            || link.as_ref().is_some_and(|l| l.telemetry.borrow().board.is_some_and(|b| b.speed_ms.abs() > 0.05))) =>
                    {
                        let _ = respond_to.send(RobotMessage::Styrvinkel(styrvinkel::svar(kommando, false, styrvinkel::TEXT_STA_STILLA))).await;
                    }
                    RobotRequest::Styrvinkel { kommando, respond_to } => match link.as_ref() {
                        Some(l) => {
                            let config = l.config.clone();
                            let lage = styrvinkel_lage.clone();
                            tokio::spawn(async move {
                                let svar = styrvinkel::utfor(kommando, config, lage).await;
                                let _ = respond_to.send(RobotMessage::Styrvinkel(svar)).await;
                            });
                        }
                        None => {
                            let _ = respond_to.send(RobotMessage::Styrvinkel(styrvinkel::svar(kommando, false, "Ingen länk till styrkortet."))).await;
                        }
                    },
                    // Skanningen pingar VESC:arna genom styrkortet: inte heller den under uppdateringen.
                    // Den tomma listan gör att Inställningar inte står kvar i "Skannar...".
                    RobotRequest::ScanVescBus { respond_to } if fw_pagar() => {
                        let _ = respond_to.send(RobotMessage::FirmwareSvar { ok: false, text: relay_protocol::firmware::TEXT_UPPDATERING_PAGAR.to_string() }).await;
                        let _ = respond_to.send(RobotMessage::VescBusResult(Vec::new())).await;
                    }
                    RobotRequest::ScanVescBus { respond_to } => {
                        // Egen uppgift med egen kortvarig anslutning: en skanning
                        // kan ta flera sekunder och ska inte blockera huvudloopen.
                        // Vid fel svarar vi med tom lista (så Settings-vyn inte
                        // hänger sig i "Skannar...") och loggar orsaken.
                        tracing::info!("Settings-vy begärde VESC-skanning — styrkortet pingar CAN-bussen.");
                        let known = cfg.known_vesc_ids.clone();
                        let scan = link.as_ref().map(|l| l.scan.clone());
                        tokio::spawn(async move {
                            let found: Vec<u8> = match scan_vesc_bus(scan).await {
                                Ok(ids) => {
                                    tracing::info!("VESC-skanning klar: {ids:?}");
                                    ids
                                }
                                Err(e) => {
                                    tracing::warn!("VESC-skanning misslyckades: {e}");
                                    Vec::new()
                                }
                            };
                            let sightings = merge_scan_with_known(&found, &known);
                            tracing::info!(
                                "Skickar {} VESC till Settings-vyn ({} svarade, resten är kända men svarade inte).",
                                sightings.len(),
                                found.len()
                            );
                            let _ = respond_to.send(RobotMessage::VescBusResult(sightings)).await;
                        });
                    }
                    RobotRequest::ReadActuators { respond_to } => {
                        let config = link.as_ref().map(|l| l.config.clone());
                        tokio::spawn(async move {
                            let r = config_request(config, car_client_link::ConfigRequest::Read).await;
                            let _ = respond_to.send(match r {
                                Ok(c) => RobotMessage::Actuators(c),
                                Err(e) => RobotMessage::ActuatorError(e),
                            }).await;
                        });
                    }
                    RobotRequest::WriteActuators { config: wanted, respond_to } => {
                        // Under skrivningen skickas inga styrvärden (några sekunder),
                        // så det får bara ske när roboten står still och inte är aktiverad.
                        let moving = throttle_ramp.current() != 0.0 || steering_ramp.current() != 0.0;
                        if last_activated || moving {
                            let _ = respond_to.send(RobotMessage::ActuatorError(
                                "Stäng av AKTIVERA och låt roboten stå still innan du skriver till styrkortet.".to_string(),
                            )).await;
                        } else {
                            tracing::info!("Klienten vill skriva aktuatorer: {wanted:?}");
                            let config = link.as_ref().map(|l| l.config.clone());
                            tokio::spawn(async move {
                                let r = config_request(config, |reply| {
                                    car_client_link::ConfigRequest::Write(wanted, reply)
                                }).await;
                                let _ = respond_to.send(match r {
                                    Ok(c) => RobotMessage::ActuatorsWritten(c),
                                    Err(e) => RobotMessage::ActuatorError(e),
                                }).await;
                            });
                        }
                    }
                    RobotRequest::Stopp => {
                        // Stoppkanalen (A6): en annan dator styr genom Car_Client, och därifrån
                        // stoppar Car_Client allt på 76 tills föraren där återställer. Bara i
                        // stoppkanalen (annars är AKTIVERA av stoppet, och en tittare ska inte
                        // kunna rycka i roboten med upprepade 76).
                        target_throttle = 0.0;
                        target_steering = 0.0;
                        target_pivot = false;
                        if let Some(l) = link.as_ref().filter(|l| l.status.borrow().stoppkanal) {
                            tracing::warn!("STOPP från klienten (stoppkanalen): skickar 76 till Car_Client.");
                            let _ = l.config.try_send(car_client_link::ConfigRequest::Stopp);
                        }
                    }
                    RobotRequest::SetAutocenter { on } => {
                        tracing::info!("Föraren slår {} autocentreringen.", if on { "på" } else { "av" });
                        if let Some(l) = link.as_ref() {
                            let cmd = if on { "autocentrering pa" } else { "autocentrering av" };
                            let _ = l.config.try_send(car_client_link::ConfigRequest::Terminal(cmd.to_string()));
                        }
                    }
                    RobotRequest::TestSpinVesc { can_id, respond_to } => {
                        // Samma regel som skrivning: inte under körning.
                        let moving = throttle_ramp.current() != 0.0 || steering_ramp.current() != 0.0;
                        if last_activated || moving {
                            let _ = respond_to.send(RobotMessage::VescTestSpin {
                                can_id,
                                ok: false,
                                message: "Stäng av AKTIVERA och låt roboten stå still innan du provsnurrar.".to_string(),
                            }).await;
                        } else {
                            let config = link.as_ref().map(|l| l.config.clone());
                            tokio::spawn(async move {
                                let r = test_spin(config, can_id).await;
                                let (ok, message) = match r {
                                    Ok(()) => (true, format!("VESC {can_id} snurrar 1 s.")),
                                    Err(e) => {
                                        tracing::warn!("Provsnurr VESC {can_id} misslyckades: {e}");
                                        (false, e)
                                    }
                                };
                                let _ = respond_to.send(RobotMessage::VescTestSpin { can_id, ok, message }).await;
                            });
                        }
                    }
                    RobotRequest::ListDriveLogs { respond_to } => {
                        let dir = std::path::PathBuf::from(&cfg.vehicle.drive_log_dir);
                        tokio::spawn(async move {
                            let r = tokio::task::spawn_blocking(move || drive_log::list(&dir)).await
                                .unwrap_or_else(|e| Err(e.to_string()));
                            let _ = respond_to.send(match r {
                                Ok(l) => RobotMessage::DriveLogs(l),
                                Err(e) => RobotMessage::DriveLogError(e),
                            }).await;
                        });
                    }
                    RobotRequest::GetDriveLog { name, respond_to } => {
                        let dir = std::path::PathBuf::from(&cfg.vehicle.drive_log_dir);
                        tokio::spawn(async move {
                            let n = name.clone();
                            let r = tokio::task::spawn_blocking(move || drive_log::read(&dir, &n)).await
                                .unwrap_or_else(|e| Err(e.to_string()));
                            let _ = respond_to.send(match r {
                                Ok(csv) => RobotMessage::DriveLog { name, csv },
                                Err(e) => RobotMessage::DriveLogError(e),
                            }).await;
                        });
                    }
                    RobotRequest::SaveVescProfile { profile, respond_to } => {
                        if let Err(e) = cfg.spara_vescprofil(profile, Path::new(CONFIG_PATH)) {
                            tracing::error!("Kunde inte spara VESC-profil: {e}");
                        } else {
                            tracing::info!("VESC-profil sparad ({} roller).", cfg.vesc_profile.roller.len());
                        }
                        let _ = respond_to.send(RobotMessage::VescProfileSaved).await;
                    }
                }
            }
        }
    }
}

/// Skanningsresultat + kända ID:n till en lista för Settings-vyn: de som
/// svarade märks `responding: true`, kända som inte svarade `false`.
fn merge_scan_with_known(found: &[u8], known: &[u8]) -> Vec<VescSighting> {
    let mut out: Vec<VescSighting> = found
        .iter()
        .map(|&can_id| VescSighting { can_id, responding: true })
        .collect();
    for &can_id in known {
        if !found.contains(&can_id) {
            out.push(VescSighting { can_id, responding: false });
        }
    }
    out
}

/// Ber länkuppgiften fråga styrkortet om VESC-status.
async fn scan_vesc_bus(
    scan: Option<tokio::sync::mpsc::Sender<car_client_link::ScanReply>>,
) -> Result<Vec<u8>, String> {
    let scan = scan.ok_or("ingen Car_Client-länk (ogiltig car_client_addr)")?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    scan.send(tx).await.map_err(|_| "Car_Client-länken har avslutats")?;
    rx.await.map_err(|_| "Car_Client-länken avbröt skanningen".to_string())?
}

/// Skickar en inställningsfråga till länkuppgiften och väntar på svaret.
async fn config_request(
    config: Option<tokio::sync::mpsc::Sender<car_client_link::ConfigRequest>>,
    make: impl FnOnce(car_client_link::ConfigReply) -> car_client_link::ConfigRequest,
) -> Result<relay_protocol::ActuatorConfig, String> {
    let config = config.ok_or("ingen Car_Client-länk (ogiltig car_client_addr)")?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    config.send(make(tx)).await.map_err(|_| "Car_Client-länken har avslutats")?;
    rx.await.map_err(|_| "Car_Client-länken avbröt".to_string())?
}

/// Ber länkuppgiften låta styrkortet provsnurra en VESC.
async fn test_spin(
    config: Option<tokio::sync::mpsc::Sender<car_client_link::ConfigRequest>>,
    can_id: u8,
) -> Result<(), String> {
    let config = config.ok_or("ingen Car_Client-länk (ogiltig car_client_addr)")?;
    let (tx, rx) = tokio::sync::oneshot::channel();
    config
        .send(car_client_link::ConfigRequest::TestSpin(can_id, tx))
        .await
        .map_err(|_| "Car_Client-länken har avslutats")?;
    rx.await.map_err(|_| "Car_Client-länken avbröt".to_string())?
}

/// Rampade spakvärden (-1..1) till värden för styrkortet. Förarens max från
/// klienten gäller bara farten (som Max-rutan i RControlStation), begränsat av
/// `max_cap`; utan det används config:ens `speed_max`. Styrningen går alltid på
/// config:ens `steering_max` (0,8), oberoende av förarens max.
fn drive_setpoint(
    d: &config::DriveConfig,
    client_max: Option<f32>,
    throttle: f32,
    steering: f32,
) -> car_client_link::DriveSetpoint {
    let cap = d.max_cap.clamp(0.0, 1.0);
    let scale = |v: f32, max: f32, invert: bool| {
        let v = v.clamp(-1.0, 1.0) * max.clamp(0.0, cap);
        if invert { -v } else { v }
    };
    car_client_link::DriveSetpoint {
        speed: scale(throttle, client_max.unwrap_or(d.speed_max), d.invert_speed),
        steering: scale(steering, d.steering_max, d.invert_steering),
        pivot: 0.0,
    }
}

/// Bandvagnsvändning: styrspaken (−1…1, + = höger = medurs) rakt till firmwaren,
/// som själv begränsar farten. Ingen gas och ingen styrning under tiden.
fn pivot_setpoint(d: &config::DriveConfig, steering: f32) -> car_client_link::DriveSetpoint {
    let v = if steering.is_finite() { steering.clamp(-1.0, 1.0) } else { 0.0 };
    car_client_link::DriveSetpoint { speed: 0.0, steering: 0.0, pivot: if d.invert_steering { -v } else { v } }
}

/// Enkel koll för OLED-displayen: är WireGuard-gränssnittet (`wg0`) uppe?
/// Ingen ping, ingen extern förfrågan — bara att gränssnittet självt
/// rapporterar "up" i kärnan. Räcker för "syns roboten på VPN:et alls",
/// inte en fullständig internetkontroll.
/// StatusUpdate till klienterna från länkens läge, styrkortets telemetri,
/// fordonsberäkningarna och routerns signal.
/// Ska robotd kräva ny AKTIVERA? Ja när länken till Car_Client inte är ansluten som förare.
fn kraver_ny_aktivera(s: &car_client_link::LinkStatus) -> bool {
    !s.connected
}

fn build_status(
    link: &car_client_link::LinkStatus,
    t: &car_client_link::Telemetry,
    expected: &[u8],
    figures: Option<vehicle::VehicleFigures>,
    signal: Option<router::RouterSignal>,
    steering_max_deg: f32,
) -> StatusUpdate {
    let board = t.board;
    let fault_text = board.and_then(|b| vesc_can::fault_text(b.fault_code));
    // Vinkelgivaren räknas bara när den själv säger OK.
    let steering = t.steering.filter(|(_, ok)| *ok).map(|(deg, _)| deg);
    let gps = t.gps.filter(|(_, at)| at.elapsed() < GPS_MAX_AGE).map(|(g, _)| g);
    StatusUpdate {
        speed_kmh: board.map(|b| b.speed_ms.abs() * 3.6),
        battery_percent: figures.map(|f| f.percent),
        gps_fix: gps.is_some(),
        vesc_temps_c: board.map(|b| vec![b.temp_mos]).unwrap_or_default(),
        last_error: link.error.clone().or(fault_text.clone()),
        stoppkanal: link.stoppkanal,
        link_quality: relay_protocol::LinkQuality::Green,
        battery_voltage: board.map(|b| b.v_in),
        vescs_responding: t.vescs.iter().filter(|e| e.is_fresh()).map(|e| e.can_id).collect(),
        vescs_expected: expected.to_vec(),
        battery_charging: figures.and_then(|f| f.charging),
        power_w: figures.map(|f| f.power_w),
        wh_per_km: figures.and_then(|f| f.wh_per_km),
        range_km: figures.and_then(|f| f.range_km),
        steering_deg: steering,
        steering_percent: steering
            .filter(|_| steering_max_deg > 0.0)
            .map(|d| (d / steering_max_deg * 100.0).clamp(-100.0, 100.0)),
        roll_deg: board.map(|b| b.roll_deg),
        pitch_deg: board.map(|b| b.pitch_deg),
        yaw_deg: board.map(|b| b.yaw_deg),
        fault_text,
        rssi_dbm: signal.as_ref().and_then(|s| s.rssi_dbm),
        signal_info: signal.and_then(|s| s.info),
        estop: None,
        autocenter: t.autocenter,
        lat: gps.map(|g| g.lat),
        lon: gps.map(|g| g.lon),
        gps_quality: gps.map(|g| g.quality),
        gps_sats: gps.map(|g| g.sats),
        heading_deg: board.map(|b| vesc_can::heading_from_yaw(b.yaw_deg)),
        ..Default::default()
    }
}

/// En GPS-position äldre än så här visas inte (mottagaren har tappat positionen
/// eller NMEA-raderna har slutat komma).
const GPS_MAX_AGE: Duration = Duration::from_secs(3);

fn check_internet() -> bool {
    std::fs::read_to_string("/sys/class/net/wg0/operstate")
        .map(|s| s.trim() == "up")
        .unwrap_or(false)
}

/// Enkel koll för OLED-displayen: finns den förväntade USB-enheten
/// (CarController-kortet) där den ska vara. Bara en "finns filen"-koll,
/// inget djupare (rör inte serieporten, konkurrerar inte med Car_Client).
fn check_usb(device_path: &str) -> bool {
    std::path::Path::new(device_path).exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Granskningen av A6: när länken inte är ansluten som förare (stoppkanal, nere, Car_Client
    /// upptagen) kräver robotd ny AKTIVERA. Annars körde roboten direkt på spakläget när
    /// stoppkanalen blev förare igen.
    #[test]
    fn ny_aktivera_kravs_nar_lanken_inte_ar_forare() {
        use car_client_link::LinkStatus;
        assert!(!kraver_ny_aktivera(&LinkStatus { connected: true, error: None, stoppkanal: false }));
        assert!(kraver_ny_aktivera(&LinkStatus { connected: false, error: None, stoppkanal: false }));
        assert!(kraver_ny_aktivera(&LinkStatus { connected: false, error: Some("x".into()), stoppkanal: true }));
    }

    #[test]
    fn status_med_fordonsdata() {
        let board = vesc_can::BoardState {
            roll_deg: 4.0, pitch_deg: -1.5, yaw_deg: 210.0,
            speed_ms: -1.0, v_in: 48.2, temp_mos: 35.0, fault_code: 2,
        };
        let t = car_client_link::Telemetry { board: Some(board), vescs: vec![], steering: Some((-12.5, true)), autocenter: None, gps: None, ..Default::default() };
        let fig = vehicle::VehicleFigures { percent: 50.0, charging: Some(true), power_w: 120.0, wh_per_km: Some(90.0), range_km: Some(13.3) };
        let sig = router::RouterSignal { rssi_dbm: Some(-71), info: Some("4G Telia".into()) };
        let s = build_status(&car_client_link::LinkStatus::default(), &t, &[90, 87], Some(fig), Some(sig), 25.0);
        assert!((s.speed_kmh.unwrap() - 3.6).abs() < 1e-4); // backning visas som positiv fart
        assert_eq!(s.steering_percent, Some(-50.0));
        assert_eq!(s.roll_deg, Some(4.0));
        assert!(s.fault_text.as_deref().unwrap().contains("Underspänning"));
        assert_eq!(s.last_error, s.fault_text);
        assert_eq!(s.battery_charging, Some(true));
        assert_eq!(s.rssi_dbm, Some(-71));
        // Vinkelgivaren säger FEL: ingen styrvinkel alls.
        let t = car_client_link::Telemetry { board: Some(board), vescs: vec![], steering: Some((0.0, false)), autocenter: None, gps: None, ..Default::default() };
        let s = build_status(&car_client_link::LinkStatus::default(), &t, &[], None, None, 25.0);
        assert_eq!(s.steering_deg, None);
        assert_eq!(s.steering_percent, None);
        assert_eq!(s.battery_percent, None);
        assert_eq!((s.lat, s.gps_fix), (None, false));
        assert_eq!(s.heading_deg, Some(300.0)); // yaw 210° -> kompass 300°
        // Färsk GPS-position följer med; en gammal gör det inte.
        let pos = vesc_can::GpsPosition { lat: 59.8386, lon: 17.789, quality: 4, sats: 17 };
        let mut t = t;
        t.gps = Some((pos, tokio::time::Instant::now()));
        let s = build_status(&car_client_link::LinkStatus::default(), &t, &[], None, None, 25.0);
        assert_eq!((s.lat, s.lon, s.gps_quality, s.gps_sats, s.gps_fix), (Some(59.8386), Some(17.789), Some(4), Some(17), true));
        t.gps = tokio::time::Instant::now().checked_sub(Duration::from_secs(10)).map(|at| (pos, at));
        assert!(t.gps.is_some());
        let s = build_status(&car_client_link::LinkStatus::default(), &t, &[], None, None, 25.0);
        assert_eq!((s.lat, s.gps_quality, s.gps_fix), (None, None, false));
    }

    #[test]
    fn kanda_vesc_som_inte_svarade_markeras_tysta() {
        let s = merge_scan_with_known(&[36], &[28, 36, 76]);
        let get = |id| s.iter().find(|v| v.can_id == id).map(|v| v.responding);
        assert_eq!(s.len(), 3);
        assert_eq!(get(36), Some(true));
        assert_eq!(get(28), Some(false));
        assert_eq!(get(76), Some(false));
    }

    #[test]
    fn vandning_tar_spaken_rakt_utan_gas() {
        let d = config::DriveConfig::default();
        let sp = pivot_setpoint(&d, 0.7);
        assert_eq!((sp.speed, sp.steering, sp.pivot), (0.0, 0.0, 0.7));
        assert!(!sp.is_zero());
        assert_eq!(pivot_setpoint(&d, 3.0).pivot, 1.0);
        let inv = config::DriveConfig { invert_steering: true, ..config::DriveConfig::default() };
        assert_eq!(pivot_setpoint(&inv, 0.5).pivot, -0.5);
        assert!(pivot_setpoint(&d, 0.0).is_zero());
    }

    #[test]
    fn spakvarden_skalas_och_begransas() {
        let d = config::DriveConfig::default();
        let sp = drive_setpoint(&d, None, 1.0, -0.5);
        assert!((sp.speed - 0.30).abs() < 1e-6);
        assert!((sp.steering + 0.4).abs() < 1e-6);
        // Trasig config kan aldrig ge mer än fullt utslag.
        let wild = config::DriveConfig { speed_max: 7.0, steering_max: 7.0, invert_steering: true, ..d };
        let sp = drive_setpoint(&wild, None, 3.0, 1.0);
        assert_eq!(sp.speed, 1.0);
        assert_eq!(sp.steering, -1.0);
        assert!(drive_setpoint(&d, None, 0.0, 0.0).is_zero());
        // Förarens max gäller bara farten; styrningen går alltid på 0,8.
        let sp = drive_setpoint(&d, Some(0.6), 1.0, 1.0);
        assert!((sp.speed - 0.6).abs() < 1e-6 && (sp.steering - 0.8).abs() < 1e-6);
        let sp = drive_setpoint(&d, Some(0.2), 1.0, 1.0);
        assert!((sp.speed - 0.2).abs() < 1e-6 && (sp.steering - 0.8).abs() < 1e-6);
        let capped = config::DriveConfig { max_cap: 0.5, ..d.clone() };
        assert!((drive_setpoint(&capped, Some(0.9), 1.0, 0.0).speed - 0.5).abs() < 1e-6);
        assert_eq!(drive_setpoint(&d, Some(-3.0), 1.0, 0.0).speed, 0.0);
    }

    #[test]
    fn okand_vesc_som_svarar_tas_med() {
        let s = merge_scan_with_known(&[5], &[28]);
        assert!(s.iter().any(|v| v.can_id == 5 && v.responding));
        assert!(s.iter().any(|v| v.can_id == 28 && !v.responding));
    }
}
