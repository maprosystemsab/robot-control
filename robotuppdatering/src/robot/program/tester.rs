//! Hela varvet för robotens eget program mot en låtsasrobot: en liten webbserver i stället
//! för vår server, ett skript i stället för systemctl, riktiga små program (byggda med cc)
//! som "robotd", och testet självt i rollen som systemd: det "startar om" programmet genom
//! att skapa en ny [`Programuppdaterare`] med det som då ligger på programmets plats, och
//! låter "tiden gå ut" genom att anropa [`aterstall_om_obekraftad`] som övervakaren gör.

use super::*;
use crate::beskrivning::prov;
use crate::robot::tester::FRO;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

const GAMMAL: &str = "0.1.0+202612010000";
const NY: &str = "0.1.0+202612030000";
const PAKET: &str = "robotd-prov";
const ENHET: &str = "robotd-prov.service";
const TIMER: &str = "robotprogram-aterstall-robotd-prov.timer";

type Filer = Arc<Mutex<HashMap<String, Vec<u8>>>>;

/// Hur provens webbserver beter sig med programfilerna (listan lämnas alltid direkt).
#[derive(Default)]
struct Trogt {
    /// Svaret dröjer en halv sekund.
    langsam: AtomicBool,
    /// Filen droppar fram, en byte i taget: den blir aldrig klar inom rimlig tid.
    droppar: AtomicBool,
    /// Den som hämtade en droppande fil kopplade från innan den var klar.
    slapptes: AtomicBool,
}

/// Uppdateringsmappen på en webbserver, se [`Trogt`].
fn server(filer: Filer, trogt: Arc<Trogt>) -> String {
    let lyssnare = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let adress = format!("http://{}/p/", lyssnare.local_addr().unwrap());
    std::thread::spawn(move || {
        for strom in lyssnare.incoming() {
            let Ok(mut strom) = strom else { continue };
            let mut buf = [0u8; 2048];
            let n = strom.read(&mut buf).unwrap_or(0);
            let fraga = String::from_utf8_lossy(&buf[..n]).to_string();
            let namn = fraga.split_whitespace().nth(1).unwrap_or("").trim_start_matches("/p/").to_string();
            if namn != MANIFESTFIL && trogt.langsam.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(500));
            }
            let svar = filer.lock().unwrap().get(&namn).cloned();
            if let (Some(b), true) = (&svar, namn != MANIFESTFIL && trogt.droppar.load(Ordering::SeqCst)) {
                // En egen tråd, så att servern kan svara andra under tiden.
                let (b, trogt) = (b.clone(), trogt.clone());
                std::thread::spawn(move || {
                    let _ = strom.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).as_bytes());
                    for byte in b {
                        if strom.write_all(&[byte]).and_then(|()| strom.flush()).is_err() {
                            trogt.slapptes.store(true, Ordering::SeqCst);
                            return;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                });
                continue;
            }
            let _ = match svar {
                Some(b) => strom.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", b.len()).as_bytes()).and_then(|_| strom.write_all(&b)),
                None => strom.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"),
            };
        }
    });
    adress
}

/// Ett riktigt litet program för den här datorn som svarar `text` på `--version`. Byggs med
/// cc (som Rust ändå behöver för att länka) och sparas, så att varje version byggs en gång.
fn program(text: &str) -> Vec<u8> {
    static BYGGDA: Mutex<Option<HashMap<String, Vec<u8>>>> = Mutex::new(None);
    let mut byggda = BYGGDA.lock().unwrap();
    let byggda = byggda.get_or_insert_with(HashMap::new);
    if let Some(b) = byggda.get(text) {
        return b.clone();
    }
    let d = std::env::temp_dir().join(format!("robotuppdatering-program-cc-{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let (c, ut) = (d.join("p.c"), d.join("p"));
    std::fs::write(&c, format!("#include <stdio.h>\nint main(void) {{ puts(\"{text}\"); return 0; }}\n")).unwrap();
    let kod = std::process::Command::new("cc").arg("-o").arg(&ut).arg(&c).status().expect("proven behöver cc för att bygga ett låtsasprogram");
    assert!(kod.success(), "cc kunde inte bygga låtsasprogrammet");
    let b = std::fs::read(&ut).unwrap();
    byggda.insert(text.to_string(), b.clone());
    b
}

fn lista_med(lopnummer: u64, paket: &str, version: &str, plattform: &str, fil: &[u8], kraver: &str) -> Vec<u8> {
    let namn = filnamn(version, plattform);
    let text = format!(
        r#"{{"format":1,"lopnummer":{lopnummer},"skapad":"2026-12-03T10:00:00Z","paket":{{"firmware":{{"version":"31.3","filer":{{}}}},"{paket}":{{"version":"{version}","nyheter":"Snabbare start","kraver":{{{kraver}}},"filer":{{"{plattform}":{{"fil":"{namn}","storlek":{},"sha256":"{}"}}}}}}}}}}"#,
        fil.len(),
        prov::hex(&prov::sha256(fil))
    );
    prov::signerat(&text, &prov::nyckel(FRO).0)
}

fn filnamn(version: &str, plattform: &str) -> String {
    format!("{PAKET}-{}-{plattform}", version.replace('+', "-"))
}

fn har_plattform() -> &'static str {
    crate::program::plattform().unwrap()
}

/// Det som spelar robotd:s huvudloop för en startad uppdaterare.
struct Process {
    u: Arc<Programuppdaterare>,
    lever: Arc<AtomicBool>,
}

impl Drop for Process {
    fn drop(&mut self) {
        self.lever.store(false, Ordering::SeqCst);
    }
}

struct Rigg {
    d: PathBuf,
    filer: Filer,
    trogt: Arc<Trogt>,
    inst: Installning,
    /// Huvudloopen går (lägesbilder skickas).
    frisk: Arc<AtomicBool>,
    kort_svarar: Arc<AtomicBool>,
    sparrar: Arc<Mutex<Vec<String>>>,
    kortversion: Arc<Mutex<Option<String>>>,
    /// Styrporten: finns lyssnaren går det att ansluta.
    lyssnare: Mutex<Option<std::net::TcpListener>>,
    p: Option<Process>,
}

impl Rigg {
    /// En robot som kör [`GAMMAL`], och en server med [`NY`] för den här datorns plattform.
    fn ny(namn: &str) -> Rigg {
        Rigg::med(namn, |_| {})
    }

    fn med(namn: &str, andra: impl FnOnce(&mut Installning)) -> Rigg {
        let d = std::env::temp_dir().join(format!("robotuppdatering-programprov-{}-{namn}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(d.join("bin")).unwrap();
        let mal = d.join("bin/robotd");
        skriv_program(&mal, &program(GAMMAL));
        // Låtsas-systemctl: skriver upp anropen och håller reda på klockan som systemd gör.
        // Filen "klocka" finns medan klockan är igång: "waiting" = den går, "elapsed" = den har
        // löst ut men är fortfarande igång. Som i systemd gör `start` och `enable --now`
        // ingenting med en klocka som redan är igång (inte heller en utlöpt); bara `restart`
        // drar upp den på nytt. `is-active` för tjänsten svarar med innehållet i filen "aktiv"
        // (annars "active"). `enable` misslyckas om filen "fel_enable" finns, och med
        // "fel_klocka" börjar klockan aldrig gå. Tjänstens huvudprocess (`show -p MainPID`)
        // är den som anropar (provet självt), eller innehållet i filen "huvudpid", och dess
        // `Restart=` är "always", eller innehållet i filen "restart".
        let systemctl = d.join("systemctl");
        std::fs::write(
            &systemctl,
            r#"#!/bin/sh
D='MAPPEN'
echo "$*" >> "$D/systemctl.log"
case "$1" in
 is-active)
  case "$2" in
   *.timer) if [ -e "$D/klocka" ]; then echo active; else echo inactive; fi ;;
   *) if [ -e "$D/aktiv" ]; then cat "$D/aktiv"; else echo active; fi ;;
  esac ;;
 enable)
  [ -e "$D/fel_enable" ] && { echo 'Failed to enable unit' >&2; exit 1; }
  if [ "$2" = "--now" ] && [ ! -e "$D/klocka" ]; then echo waiting > "$D/klocka"; fi ;;
 start) [ -e "$D/klocka" ] || echo waiting > "$D/klocka" ;;
 restart)
  case "$*" in *.timer) if [ -e "$D/fel_klocka" ]; then echo elapsed > "$D/klocka"; else echo waiting > "$D/klocka"; fi ;; esac ;;
 stop) case "$*" in *.timer) rm -f "$D/klocka" ;; esac ;;
 disable) rm -f "$D/klocka" ;;
 show)
  case "$*" in *MainPID*) if [ -e "$D/huvudpid" ]; then echo "MainPID=$(cat "$D/huvudpid")"; else echo "MainPID=$PPID"; fi ;; esac
  case "$*" in *Restart*) if [ -e "$D/restart" ]; then echo "Restart=$(cat "$D/restart")"; else echo "Restart=always"; fi ;; esac
  case "$*" in *.timer)
   if [ -e "$D/klocka" ]; then s=$(cat "$D/klocka"); else s=dead; fi
   echo "SubState=$s"
   case "$s" in
    waiting) echo 'NextElapseUSecMonotonic=5min 3.2s' ;;
    elapsed) echo 'NextElapseUSecMonotonic=0' ;;
    *) echo 'NextElapseUSecMonotonic=infinity' ;;
   esac ;;
  esac ;;
esac
exit 0
"#
            .replace("MAPPEN", &d.display().to_string()),
        )
        .unwrap();
        std::fs::set_permissions(&systemctl, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let filer: Filer = Default::default();
        let trogt = Arc::new(Trogt::default());
        let kalla = server(filer.clone(), trogt.clone());
        let lyssnare = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut inst = Installning {
            kalla,
            mapp: d.join("tillstand"),
            rot: d.join("rot"),
            komponent: PAKET.into(),
            version: GAMMAL.into(),
            plattform: Some(har_plattform().into()),
            malfil: Some(mal),
            korande: d.join("korande"),
            nyckel: None,
            styrport: Some(lyssnare.local_addr().unwrap().to_string()),
            egenkontroll: None,
            enhet: Some(ENHET.into()),
            systemctl,
            tidsgrans: Duration::from_secs(60),
            frisk_tid: Duration::from_millis(300),
        };
        andra(&mut inst);
        let mut r = Rigg {
            d,
            filer,
            trogt,
            inst,
            frisk: Arc::new(AtomicBool::new(true)),
            kort_svarar: Arc::new(AtomicBool::new(true)),
            sparrar: Default::default(),
            kortversion: Arc::new(Mutex::new(Some("31.3".into()))),
            lyssnare: Mutex::new(Some(lyssnare)),
            p: None,
        };
        r.publicera(10, NY, &program(NY));
        assert!(r.starta(), "programmet på plats ska gå att starta");
        r
    }

    fn mal(&self) -> PathBuf {
        self.inst.malfil.clone().unwrap()
    }

    fn gammal(&self) -> PathBuf {
        PathBuf::from(format!("{}.gammal", self.mal().display()))
    }

    fn tillstandsfil(&self) -> PathBuf {
        tillstandsfil(&self.inst.mapp, PAKET)
    }

    /// Filen med uppgifterna om bytet (skrivs av den gamla versionen, före bytet).
    fn bytesfil(&self) -> PathBuf {
        self.inst.mapp.join(format!("program-{PAKET}.byte.json"))
    }

    fn publicera(&self, lopnummer: u64, version: &str, fil: &[u8]) {
        self.publicera_med(lopnummer, version, har_plattform(), fil, "");
    }

    fn publicera_med(&self, lopnummer: u64, version: &str, plattform: &str, fil: &[u8], kraver: &str) {
        let mut f = self.filer.lock().unwrap();
        f.insert(filnamn(version, plattform), fil.to_vec());
        f.insert(MANIFESTFIL.into(), lista_med(lopnummer, PAKET, version, plattform, fil, kraver));
    }

    /// "systemd startar programmet": det som ligger på programmets plats blir det som kör,
    /// och uppger sin egen version. Ger `false` om programmet inte går att starta.
    fn starta(&mut self) -> bool {
        self.p = None;
        std::fs::copy(self.mal(), &self.inst.korande).unwrap();
        let Ok(version) = fraga_version(&self.inst.korande, Duration::from_secs(5)) else { return false };
        let mut inst = self.inst.clone();
        inst.version = version;
        let u = Arc::new(Programuppdaterare::starta(inst));
        let lever = Arc::new(AtomicBool::new(true));
        let (u2, lever2, frisk, kort, sparrar, kortversion) = (u.clone(), lever.clone(), self.frisk.clone(), self.kort_svarar.clone(), self.sparrar.clone(), self.kortversion.clone());
        std::thread::spawn(move || {
            while lever2.load(Ordering::SeqCst) {
                if frisk.load(Ordering::SeqCst) {
                    u2.lagesbild(Bild { sparrar: sparrar.lock().unwrap().clone(), kort_svarar: kort.load(Ordering::SeqCst), kortversion: kortversion.lock().unwrap().clone() });
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        });
        self.p = Some(Process { u, lever });
        // Huvudloopen hinner skicka sina första lägesbilder.
        std::thread::sleep(Duration::from_millis(60));
        true
    }

    /// "Programmet dör": ingen uppdaterare finns längre.
    fn dod(&mut self) {
        self.p = None;
    }

    fn u(&self) -> &Programuppdaterare {
        &self.p.as_ref().expect("programmet kör inte").u
    }

    fn status(&self) -> ProgramStatus {
        self.u().status()
    }

    /// Väntar tills `villkor` gäller (länge nog också för en hårt belastad dator).
    fn tills(&self, villkor: impl Fn(&ProgramStatus) -> bool) {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(15) {
            if villkor(&self.status()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("blev aldrig så: {:?}", self.status());
    }

    /// Begär uppdateringen till [`NY`] (efter en sökning), och kräver att den börjar. En färsk
    /// lägesbild väntas in först: på en hårt belastad dator kan "huvudloopen" ha stått still.
    fn begar(&self) {
        let start = Instant::now();
        loop {
            self.tills(|_| self.u().delat.bild().is_some());
            match self.u().uppdatera(NY) {
                Ok(()) => return,
                Err(t) if t.contains("färskt besked") && start.elapsed() < Duration::from_secs(10) => continue,
                Err(t) => panic!("uppdateringen började inte: {t}"),
            }
        }
    }

    fn vanta(&self, fore: u64) -> ProgramLage {
        for _ in 0..1200 {
            if self.u().klara_order() > fore {
                return self.status().lage;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        panic!("blev aldrig klar: {:?}", self.status());
    }

    fn sok(&self) -> ProgramLage {
        let fore = self.u().klara_order();
        self.u().sok();
        self.vanta(fore)
    }

    /// Söker och uppdaterar till [`NY`]. Ger läget när uppdateraren är klar med sin del
    /// (`Vantar` när den nya versionen ligger på plats).
    fn uppdatera(&self) -> ProgramLage {
        assert_eq!(self.sok(), ProgramLage::NyFinns { version: NY.into(), nyheter: "Snabbare start".into() });
        let fore = self.u().klara_order();
        self.begar();
        self.vanta(fore)
    }

    /// Söker och uppdaterar till [`NY`], och kräver att den nya versionen kom på plats.
    fn byt_in(&self) {
        let lage = self.uppdatera();
        assert!(lage.vantar(), "den nya versionen skulle ligga på plats: {lage:?}");
    }

    fn systemctl(&self) -> Vec<String> {
        std::fs::read_to_string(self.d.join("systemctl.log")).unwrap_or_default().lines().map(str::to_string).collect()
    }

    /// Klockans läge i låtsas-systemd: `None` = inte igång, annars "waiting" eller "elapsed".
    fn klocka(&self) -> Option<String> {
        std::fs::read_to_string(self.d.join("klocka")).ok().map(|t| t.trim().to_string())
    }

    fn enhetsfil(&self, namn: &str) -> PathBuf {
        self.inst.rot.join("etc/systemd/system").join(namn)
    }

    fn biljetter(&self) -> Vec<String> {
        let mut b: Vec<String> = std::fs::read_dir(&self.inst.mapp)
            .map(|l| l.flatten().map(|e| e.file_name().to_string_lossy().to_string()).filter(|n| n.ends_with(".vantar") || n.ends_with(".bekraftas") || n.ends_with(".aterstalls")).collect())
            .unwrap_or_default();
        b.sort();
        b
    }

    fn pa_plats(&self) -> String {
        fraga_version(&self.mal(), Duration::from_secs(5)).unwrap_or_else(|e| format!("startar inte: {e}"))
    }

    /// Övervakarens tid går ut (det systemd gör när timern löser ut).
    fn tiden_gar_ut(&self) {
        aterstall_om_obekraftad(&self.tillstandsfil());
    }
}

/// Provets mapp tas bort när provet gått igenom (den ligger kvar efter ett prov som fallit,
/// för felsökningen). Varje rigg är en halv megabyte, och proven körs ofta: utan städningen
/// fylldes /tmp med flera gigabyte (sett 2026-12-04, disken var nästan full).
impl Drop for Rigg {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        // "Programmet" stoppas först, och dess tråd hinner göra klart sitt varv.
        self.p = None;
        std::thread::sleep(VARV * 3);
        let _ = std::fs::remove_dir_all(&self.d);
    }
}

fn skriv_program(fil: &Path, innehall: &[u8]) {
    std::fs::write(fil, innehall).unwrap();
    std::fs::set_permissions(fil, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

fn misslyckad(l: &ProgramLage) -> String {
    match l {
        ProgramLage::Misslyckad { text, .. } => text.clone(),
        annat => panic!("väntade en misslyckad uppdatering: {annat:?}"),
    }
}

fn hinder(l: &ProgramLage) -> String {
    match l {
        ProgramLage::Hinder { text } => text.clone(),
        annat => panic!("väntade ett hinder: {annat:?}"),
    }
}

/// Ingenting är ändrat på roboten: programmet är det gamla, ingen övervakare, ingen biljett.
fn orort(r: &Rigg) {
    assert_eq!(r.pa_plats(), GAMMAL, "programmet på plats ska vara det gamla");
    assert!(r.biljetter().is_empty(), "{:?}", r.biljetter());
    assert!(!r.enhetsfil(TIMER).exists(), "övervakaren ska inte finnas kvar");
    assert_eq!(r.klocka(), None, "klockan ska inte gå");
    assert!(!r.inst.rot.join(crate::robot::PAGARFIL).exists());
    assert!(!r.u().dags_att_avsluta());
}

#[test]
fn hela_varvet_ny_version_bekraftas() {
    let mut r = Rigg::ny("varv");
    let s = r.status();
    assert_eq!((s.version.as_str(), s.version_okand, s.plattform.as_deref(), &s.lage, s.sparrar.is_empty()), (GAMMAL, false, Some(har_plattform()), &ProgramLage::Vilar, true));
    let lage = r.uppdatera();
    // Den nya ligger på plats, den gamla är sparad, övervakaren är igång och läget står på disken.
    assert!(matches!(&lage, ProgramLage::Vantar { version, fran, .. } if version == NY && fran == GAMMAL), "{lage:?}");
    assert_eq!(r.pa_plats(), NY);
    assert_eq!(std::fs::read(r.gammal()).unwrap(), program(GAMMAL));
    assert_eq!(r.biljetter(), vec![format!("program-{PAKET}.vantar")]);
    assert!(r.u().dags_att_avsluta() && r.u().sparrar_korning());
    assert!(r.inst.rot.join(crate::robot::PAGARFIL).exists(), "lägesbytet ska vara spärrat under tiden");
    // Övervakaren: enheterna ligger där systemd läser dem (också efter en omstart av roboten),
    // och kör den GAMLA programfilen, inte den nya.
    let tjanst = std::fs::read_to_string(r.enhetsfil(&TIMER.replace(".timer", ".service"))).unwrap();
    assert!(tjanst.contains(&format!("ExecStart=\"{}\" --aterstall-om-obekraftad \"{}\"", r.gammal().display(), r.tillstandsfil().display())), "{tjanst}");
    let timer = std::fs::read_to_string(r.enhetsfil(TIMER)).unwrap();
    assert!(timer.contains("OnActiveSec=60") && timer.contains("WantedBy=timers.target"), "{timer}");
    // Först frågas systemd om tjänsten är robotens egen (när programmet startat, vid sökningen
    // och igen när uppdateringen börjar), sedan startas klockan.
    let anrop = r.systemctl();
    let huvud = format!("show -p MainPID -p Restart {ENHET}");
    assert_eq!(anrop[..3], [huvud.clone(), huvud.clone(), huvud]);
    assert_eq!(anrop[3..], vec!["daemon-reload".to_string(), format!("enable {TIMER}"), format!("restart {TIMER}"), format!("is-active {TIMER}"), format!("show -p SubState -p NextElapseUSecMonotonic {TIMER}")]);
    assert_eq!(r.klocka().as_deref(), Some("waiting"));
    assert!(matches!(ladda(&r.tillstandsfil()).lage, ProgramLage::Vantar { .. }));

    // Programmet avslutas och systemd startar det nya. Det bekräftar när det varit friskt en stund.
    assert!(r.starta());
    assert_eq!(r.status().version, NY);
    assert!(r.status().lage.vantar() && r.u().sparrar_korning() && r.u().vantar_pa_bekraftelse());
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
    assert_eq!(r.status().lage, ProgramLage::Klar { version: NY.into(), fran: GAMMAL.into() });
    assert!(!r.u().sparrar_korning() && !r.u().dags_att_avsluta());
    assert!(r.biljetter().is_empty(), "{:?}", r.biljetter());
    assert!(!r.enhetsfil(TIMER).exists() && !r.inst.rot.join(crate::robot::PAGARFIL).exists());
    assert!(r.systemctl().contains(&format!("disable --now {TIMER}")));
    assert!(matches!(ladda(&r.tillstandsfil()).lage, ProgramLage::Klar { .. }));
    assert_eq!(r.pa_plats(), NY);
    // Den hämtade filen är städad.
    assert_eq!(std::fs::read_dir(r.inst.mapp.join("program-hamtat").join(PAKET)).map(|l| l.count()).unwrap_or(0), 0);
    // Övervakaren som löser ut i efterhand (eller en gång till) rör ingenting.
    let fore = r.systemctl().len();
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), NY);
    assert!(matches!(ladda(&r.tillstandsfil()).lage, ProgramLage::Klar { .. }));
    assert!(!r.systemctl()[fore..].iter().any(|a| a.starts_with("restart") || a.starts_with("kill")), "{:?}", r.systemctl());
    // Resultatet står kvar efter ännu en omstart.
    assert!(r.starta());
    assert_eq!(r.status().lage, ProgramLage::Klar { version: NY.into(), fran: GAMMAL.into() });
    // Samma version igen är ingen uppdatering.
    assert_eq!(r.sok(), ProgramLage::Aktuell);
    assert!(r.u().uppdatera(NY).is_err());
    // Byts programmet sedan för hand (installerat över SSH) gäller det gamla "klar" inte längre.
    let klar = ProgramLage::Klar { version: NY.into(), fran: GAMMAL.into() };
    spara(&r.tillstandsfil(), &Sparat { lage: klar, ..ladda(&r.tillstandsfil()) }).unwrap();
    skriv_program(&r.mal(), &program("0.1.0+202612050000"));
    assert!(r.starta());
    assert_eq!((r.status().version.as_str(), r.status().lage), ("0.1.0+202612050000", ProgramLage::Vilar));
}

#[test]
fn skrivprovet_nots_inte_pa_minneskortet() {
    // Statusen frågas flera gånger i sekunden så länge robotd går. Provet av att det går att
    // skriva bredvid programmet lämnar inga filer efter sig och görs inte om varje gång.
    let r = Rigg::ny("skrivprov");
    let bin = r.mal().parent().unwrap().to_path_buf();
    let andrad = || std::fs::metadata(&bin).unwrap().modified().unwrap();
    assert!(r.status().sparrar.is_empty());
    let fore = andrad();
    std::thread::sleep(Duration::from_millis(30));
    for _ in 0..50 {
        assert!(r.status().sparrar.is_empty());
    }
    *r.u().delat.forutsattningar.lock().unwrap() = None;
    assert!(r.status().sparrar.is_empty());
    assert_eq!(andrad(), fore, "mappen med programmet ska inte ha skrivits i");
    assert_eq!(std::fs::read_dir(&bin).unwrap().count(), 1, "bara programmet ligger där");
    // Går det inte att skriva där syns det, senast när en uppdatering börjar.
    let las = |mapp: &Path, bara_lasa: bool| std::fs::set_permissions(mapp, std::os::unix::fs::PermissionsExt::from_mode(if bara_lasa { 0o555 } else { 0o755 })).unwrap();
    las(&bin, true);
    // (Den som kör proven som root får skriva ändå: då finns inget att se.)
    if std::fs::write(bin.join("prov"), b"").is_err() {
        assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
        let fore = r.u().klara_order();
        r.begar();
        let text = misslyckad(&r.vanta(fore));
        assert!(text.contains("får inte skriva") && text.contains("Ingenting har ändrats"), "{text}");
    }
    las(&bin, false);
    let _ = std::fs::remove_file(bin.join("prov"));
}

#[test]
fn ny_version_som_hanger_gar_tillbaka() {
    // Den nya versionen startar men blir aldrig frisk (huvudloopen går inte): den skriver
    // aldrig någon bekräftelse. Övervakaren, som inte är beroende av den, byter tillbaka.
    let mut r = Rigg::ny("hanger");
    r.byt_in();
    r.frisk.store(false, Ordering::SeqCst);
    assert!(r.starta());
    std::thread::sleep(Duration::from_millis(700));
    assert!(r.status().lage.vantar(), "utan frisk huvudloop bekräftas ingenting: {:?}", r.status().lage);
    let fore = r.systemctl().len();
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), GAMMAL);
    // Tjänsten startas om med våld (ett program som hänger lyder inte en vanlig begäran).
    let anrop = r.systemctl()[fore..].to_vec();
    let plats = |del: &str| anrop.iter().position(|a| a == del).unwrap_or_else(|| panic!("{del} saknas: {anrop:?}"));
    assert!(plats(&format!("kill -s SIGKILL {ENHET}")) < plats(&format!("restart --no-block {ENHET}")), "{anrop:?}");
    assert!(anrop.contains(&format!("reset-failed {ENHET}")) && anrop.contains(&format!("disable --now {TIMER}")), "{anrop:?}");
    assert!(r.biljetter().is_empty() && !r.enhetsfil(TIMER).exists() && !r.inst.rot.join(crate::robot::PAGARFIL).exists());
    // Det gamla programmet startar och säger rakt ut vad som hände.
    r.frisk.store(true, Ordering::SeqCst);
    assert!(r.starta());
    let s = r.status();
    assert_eq!(s.version, GAMMAL);
    assert!(matches!(&s.lage, ProgramLage::GickTillbaka { version, fran, text } if version == NY && fran == GAMMAL && text.contains("bekräftade inte")), "{:?}", s.lage);
    assert_eq!(s.avvisad.as_deref(), Some(NY));
    assert!(!r.u().sparrar_korning() && !r.u().dags_att_avsluta());
    // Versionen erbjuds igen (felet kan ha varit tillfälligt), men det syns att den har provats.
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    assert_eq!(r.status().avvisad.as_deref(), Some(NY));
}

#[test]
fn ny_version_som_kraschar_direkt_gar_tillbaka() {
    // Den nya versionen svarar på --version men går inte som robotd: den dör varje gång
    // systemd startar den, och hinner aldrig läsa något tillstånd. Ingen kod ur den nya
    // versionen behövs för att komma tillbaka.
    let mut r = Rigg::ny("kraschar");
    r.byt_in();
    r.dod();
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), GAMMAL);
    assert!(r.systemctl().contains(&format!("restart --no-block {ENHET}")));
    assert!(r.starta());
    assert!(matches!(r.status().lage, ProgramLage::GickTillbaka { .. }), "{:?}", r.status().lage);
}

#[test]
fn styrporten_och_styrkortet_ska_svara_innan_den_nya_bekraftas() {
    let mut r = Rigg::ny("frisk");
    r.byt_in();
    // Servern lyssnar inte: ingen bekräftelse, hur länge huvudloopen än går.
    let lyssnare = r.lyssnare.lock().unwrap().take().unwrap();
    let adress = lyssnare.local_addr().unwrap();
    drop(lyssnare);
    assert!(r.starta());
    std::thread::sleep(Duration::from_millis(700));
    assert!(r.status().lage.vantar(), "{:?}", r.status().lage);
    *r.lyssnare.lock().unwrap() = Some(std::net::TcpListener::bind(adress).unwrap());
    // Styrkortet svarade före bytet, så det ska svara efteråt också.
    r.kort_svarar.store(false, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(700));
    assert!(r.status().lage.vantar(), "{:?}", r.status().lage);
    r.kort_svarar.store(true, Ordering::SeqCst);
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
}

#[test]
fn robotd_egen_kontroll_ska_ga_igenom_innan_den_nya_bekraftas() {
    // Porten tar emot anslutningar, huvudloopen går och styrkortet svarar, men robotd:s egen
    // kontroll (en riktig anslutning som klient) går inte igenom: en version som lyssnar men
    // nekar alla klienter får inte bekräftas, för då nås roboten inte från appen.
    let godkand = Arc::new(AtomicBool::new(false));
    let (g, antal) = (godkand.clone(), Arc::new(std::sync::atomic::AtomicUsize::new(0)));
    let a = antal.clone();
    let mut r = Rigg::med("egenkontroll", move |i| {
        i.egenkontroll = Some(Egenkontroll::ny(move || {
            a.fetch_add(1, Ordering::SeqCst);
            if g.load(Ordering::SeqCst) {
                Ok(())
            } else {
                Err("styrporten nekade anslutningen: fel nyckel".into())
            }
        }))
    });
    assert_eq!(antal.load(Ordering::SeqCst), 0, "kontrollen görs bara medan en ny version väntar");
    r.byt_in();
    assert!(r.starta());
    std::thread::sleep(Duration::from_millis(800));
    assert!(r.status().lage.vantar(), "utan godkänd egen kontroll bekräftas ingenting: {:?}", r.status().lage);
    let logg = std::fs::read_to_string(r.inst.mapp.join("program.log")).unwrap();
    assert_eq!(logg.matches("styrporten nekade anslutningen: fel nyckel").count(), 1, "orsaken ska stå i loggen, en gång: {logg}");
    // Övervakaren går tillbaka som för vilken ofrisk version som helst ...
    let gjorda = antal.load(Ordering::SeqCst);
    assert!((2..=20).contains(&gjorda), "kontrollen görs om, men inte i varje varv: {gjorda}");
    // ... och blir kontrollen godkänd i tid bekräftas versionen.
    godkand.store(true, Ordering::SeqCst);
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
}

#[test]
fn ett_tyst_styrkort_fore_bytet_kravs_inte_efterat() {
    // Svarade kortet inte före uppdateringen (det kan vara just det den nya versionen
    // rättar) krävs det inte heller för bekräftelsen.
    let mut r = Rigg::ny("tyst-kort");
    r.kort_svarar.store(false, Ordering::SeqCst);
    r.byt_in();
    assert!(r.starta());
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
}

#[test]
fn overvakaren_och_bekraftelsen_kan_inte_bada_vinna() {
    // Övervakaren hinner först: den nya versionen, som fortfarande kör och nu blir frisk,
    // får inte skriva "klar" över återgången.
    let mut r = Rigg::ny("kapplopning");
    r.byt_in();
    r.frisk.store(false, Ordering::SeqCst);
    assert!(r.starta());
    r.tiden_gar_ut();
    r.frisk.store(true, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(800));
    assert!(matches!(ladda(&r.tillstandsfil()).lage, ProgramLage::GickTillbaka { .. }));
    assert_eq!(r.pa_plats(), GAMMAL);
    assert!(!matches!(r.status().lage, ProgramLage::Klar { .. }), "{:?}", r.status().lage);
}

#[test]
fn omstart_av_roboten_under_vantan() {
    // Roboten startas om (strömmen bryts) innan den nya versionen hunnit bekräfta. Enheterna
    // ligger kvar på disken (systemd startar klockan igen vid uppstart), och den nya
    // versionen börjar om sin kontroll.
    let mut r = Rigg::ny("omstart");
    r.byt_in();
    r.frisk.store(false, Ordering::SeqCst);
    assert!(r.starta());
    assert!(r.status().lage.vantar());
    // /run töms vid omstart.
    let _ = std::fs::remove_file(r.inst.rot.join(crate::robot::PAGARFIL));
    assert!(r.starta());
    assert!(r.status().lage.vantar() && r.enhetsfil(TIMER).exists());
    r.tills(|_| r.inst.rot.join(crate::robot::PAGARFIL).exists());
    r.frisk.store(true, Ordering::SeqCst);
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
    assert!(!r.enhetsfil(TIMER).exists());
}

#[test]
fn stromavbrott_precis_fore_bytet() {
    // Allt är förberett (den gamla sparad, övervakaren igång) men strömmen bryts innan den
    // nya filen lagts på plats. Det gamla programmet startar och reder upp det.
    let mut r = Rigg::ny("fore-bytet");
    std::fs::create_dir_all(&r.inst.mapp).unwrap();
    std::fs::write(r.inst.mapp.join("prov-do-fore-bytet"), b"").unwrap();
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    r.begar();
    r.tills(|_| r.inst.mapp.join("prov-dog").exists());
    assert!(r.enhetsfil(TIMER).exists() && r.biljetter().len() == 1);
    assert_eq!(r.pa_plats(), GAMMAL);
    std::fs::remove_file(r.inst.mapp.join("prov-do-fore-bytet")).unwrap();
    assert!(r.starta());
    let text = misslyckad(&r.status().lage);
    assert!(text.contains("Ingenting har ändrats"), "{text}");
    orort(&r);
    // Övervakaren som löser ut senare hittar ingenting att göra.
    let fore = r.systemctl().len();
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), GAMMAL);
    assert!(!r.systemctl()[fore..].iter().any(|a| a.starts_with("restart")));
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
}

#[test]
fn stromavbrott_precis_fore_bytet_och_overvakaren_hinner_forst() {
    let mut r = Rigg::ny("fore-bytet-2");
    std::fs::create_dir_all(&r.inst.mapp).unwrap();
    std::fs::write(r.inst.mapp.join("prov-do-fore-bytet"), b"").unwrap();
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    r.begar();
    r.tills(|_| r.inst.mapp.join("prov-dog").exists());
    assert!(r.enhetsfil(TIMER).exists() && r.biljetter().len() == 1);
    r.dod();
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), GAMMAL);
    assert!(misslyckad(&ladda(&r.tillstandsfil()).lage).contains("Ingenting har ändrats"));
    assert!(r.starta());
    assert!(misslyckad(&r.status().lage).contains("Ingenting har ändrats"));
    orort(&r);
}

#[test]
fn stromavbrott_precis_efter_bytet() {
    // Den nya filen ligger på plats men läget "väntar" hann inte sparas. Den nya versionen
    // ser själv att det är den som kör, och övervakaren ser det på filen.
    for (namn, ny_startar) in [("efter-bytet-ny", true), ("efter-bytet-overvakare", false)] {
        let mut r = Rigg::ny(namn);
        std::fs::create_dir_all(&r.inst.mapp).unwrap();
        std::fs::write(r.inst.mapp.join("prov-do-efter-bytet"), b"").unwrap();
        assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
        r.begar();
        r.tills(|_| r.inst.mapp.join("prov-dog").exists());
        assert_eq!(r.pa_plats(), NY);
        assert!(ladda(&r.tillstandsfil()).lage.pagar(), "läget hann inte bli \"väntar\"");
        if ny_startar {
            assert!(r.starta());
            assert!(r.status().lage.vantar(), "{:?}", r.status().lage);
            r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
            assert_eq!(r.status().lage, ProgramLage::Klar { version: NY.into(), fran: GAMMAL.into() });
        } else {
            r.dod();
            r.tiden_gar_ut();
            assert_eq!(r.pa_plats(), GAMMAL);
            assert!(r.starta());
            assert!(matches!(r.status().lage, ProgramLage::GickTillbaka { .. }), "{:?}", r.status().lage);
        }
    }
}

#[test]
fn avbruten_atergang_gors_klar() {
    // Övervakaren hann bestämma sig för att gå tillbaka men dog innan den var klar.
    for (namn, av_overvakaren) in [("avbruten-overvakare", true), ("avbruten-robotd", false)] {
        let mut r = Rigg::ny(namn);
        r.byt_in();
        r.dod();
        let b = Biljett::vid(&r.tillstandsfil());
        std::fs::rename(&b.vantar, &b.aterstalls).unwrap();
        assert_eq!(r.pa_plats(), NY);
        if av_overvakaren {
            // Klockan löser ut igen (efter en omstart av roboten).
            r.tiden_gar_ut();
        } else {
            // Den nya versionen startar, ser att återgången är bestämd, gör klart den och avslutar sig.
            assert!(r.starta());
            assert!(r.u().dags_att_avsluta());
        }
        assert_eq!(r.pa_plats(), GAMMAL);
        assert!(r.biljetter().is_empty() && !r.enhetsfil(TIMER).exists());
        assert!(r.starta());
        assert!(matches!(r.status().lage, ProgramLage::GickTillbaka { .. }), "{:?}", r.status().lage);
        assert!(!r.u().dags_att_avsluta());
    }
}

#[test]
fn avbruten_bekraftelse_gors_klar() {
    // Den nya versionen hann bestämma att den är frisk men dog innan "klar" var sparat.
    let mut r = Rigg::ny("avbruten-bekraftelse");
    r.byt_in();
    r.dod();
    let b = Biljett::vid(&r.tillstandsfil());
    std::fs::rename(&b.vantar, &b.bekraftas).unwrap();
    // Övervakaren backar inte en bekräftad version.
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), NY);
    assert!(matches!(ladda(&r.tillstandsfil()).lage, ProgramLage::Klar { .. }));
    assert!(r.biljetter().is_empty() && !r.enhetsfil(TIMER).exists());
    assert!(r.starta());
    assert_eq!(r.status().lage, ProgramLage::Klar { version: NY.into(), fran: GAMMAL.into() });
}

#[test]
fn utan_den_sparade_gamla_versionen_sags_det_rakt_ut() {
    let mut r = Rigg::ny("gammal-borta");
    r.byt_in();
    r.dod();
    std::fs::remove_file(r.gammal()).unwrap();
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), NY, "det finns ingenting att gå tillbaka till");
    let text = misslyckad(&ladda(&r.tillstandsfil()).lage);
    assert!(text.contains("gick inte att lägga tillbaka") && text.contains("Mapro"), "{text}");
    assert!(r.biljetter().is_empty());
}

#[test]
fn utan_fungerande_overvakare_vantar_den_nya_versionen_inte_for_alltid() {
    // Klockan löser aldrig ut (eller så finns programfilen den ska köra inte kvar: då gör
    // systemd ingenting alls). En ny version som inte blir frisk ska inte stå kvar i "väntar"
    // med körningen spärrad för alltid: när övervakaren borde ha avgjort det avgör den själv,
    // åt samma håll.
    let mut r = Rigg::med("vantar-inte-for-alltid", |i| i.tidsgrans = Duration::from_secs(1));
    r.byt_in();
    r.frisk.store(false, Ordering::SeqCst);
    assert!(r.starta());
    assert!(r.status().lage.vantar() && r.u().sparrar_korning());
    // (Provet låter aldrig övervakarens tid gå ut.)
    r.tills(|_| r.u().dags_att_avsluta());
    assert_eq!(r.pa_plats(), GAMMAL, "den förra versionen ska ligga på plats igen");
    assert!(r.biljetter().is_empty() && !r.enhetsfil(TIMER).exists() && r.klocka().is_none() && !r.inst.rot.join(crate::robot::PAGARFIL).exists());
    r.frisk.store(true, Ordering::SeqCst);
    assert!(r.starta());
    let s = r.status();
    assert!(matches!(&s.lage, ProgramLage::GickTillbaka { version, fran, .. } if version == NY && fran == GAMMAL), "{:?}", s.lage);
    assert!(!r.u().sparrar_korning() && !r.u().dags_att_avsluta());

    // Den sparade förra versionen finns inte kvar: det finns ingenting att gå tillbaka till.
    // Det sägs rakt ut, och roboten står inte kvar spärrad.
    let mut r = Rigg::med("vantar-inte-utan-gammal", |i| i.tidsgrans = Duration::from_secs(1));
    r.byt_in();
    std::fs::remove_file(r.gammal()).unwrap();
    r.frisk.store(false, Ordering::SeqCst);
    assert!(r.starta());
    assert!(r.status().lage.vantar() && r.u().sparrar_korning());
    r.tills(|s| !s.lage.vantar());
    let text = misslyckad(&r.status().lage);
    assert!(text.contains("gick inte att lägga tillbaka") && text.contains("Mapro"), "{text}");
    assert!(!r.u().sparrar_korning() && !r.u().vantar_pa_bekraftelse() && !r.u().dags_att_avsluta());
    assert_eq!(r.pa_plats(), NY);
    assert!(r.biljetter().is_empty() && !r.enhetsfil(TIMER).exists());
    let logg = std::fs::read_to_string(r.inst.mapp.join("program.log")).unwrap();
    assert!(logg.contains("FINNS INTE KVAR"), "att övervakaren inte kan gå tillbaka ska stå i loggen från början: {logg}");
}

#[test]
fn en_uppdatering_som_inte_blir_av_forstor_inte_den_sparade_forra_versionen() {
    // Efter en bekräftad uppdatering ligger den förra versionen kvar som <program>.gammal, för
    // den som måste gå tillbaka för hand. Ett senare försök som ångras före bytet ska inte ta
    // bort den.
    const NASTA: &str = "0.1.0+202612050000";
    let mut r = Rigg::ny("gammal-kvar");
    let forra = PathBuf::from(format!("{}.forra", r.gammal().display()));
    r.byt_in();
    assert!(r.starta());
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
    assert_eq!(std::fs::read(r.gammal()).unwrap(), program(GAMMAL));
    assert!(!forra.exists());
    // Nästa version, men övervakaren går inte att starta: allt ångras.
    r.publicera(11, NASTA, &program(NASTA));
    std::fs::write(r.d.join("fel_enable"), b"").unwrap();
    let forsok = |r: &Rigg| {
        assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
        let fore = r.u().klara_order();
        r.tills(|_| r.u().delat.bild().is_some());
        r.u().uppdatera(NASTA).unwrap();
        r.vanta(fore)
    };
    assert!(misslyckad(&forsok(&r)).contains("övervakningen"));
    assert_eq!(r.pa_plats(), NY);
    assert!(std::fs::read(r.gammal()).ok() == Some(program(GAMMAL)), "den sparade förra versionen ska ligga kvar efter ett försök som inte blev av");
    assert!(!forra.exists());
    // Ett byte som blir av: den sparade är då versionen som byttes ut, och ingenting annat ligger kvar.
    std::fs::remove_file(r.d.join("fel_enable")).unwrap();
    assert!(forsok(&r).vantar());
    assert_eq!(std::fs::read(r.gammal()).unwrap(), program(NY));
    assert!(r.starta());
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
    assert_eq!(std::fs::read(r.gammal()).unwrap(), program(NY));
    assert!(!forra.exists(), "den äldre kopian städas när den nya versionen är bekräftad");
    assert_eq!(std::fs::read_dir(r.mal().parent().unwrap()).unwrap().count(), 2, "bara programmet och den sparade förra versionen");
}

#[test]
fn en_stoppad_tjanst_startas_inte_av_overvakaren() {
    // På en robot med båda lägena kan tjänsten vara stoppad med flit (lägesbytet efter en
    // omstart av roboten). Programmet byts tillbaka, men tjänsten startas inte.
    let mut r = Rigg::ny("stoppad");
    r.byt_in();
    r.dod();
    std::fs::write(r.d.join("aktiv"), "inactive\n").unwrap();
    let fore = r.systemctl().len();
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), GAMMAL);
    assert!(!r.systemctl()[fore..].iter().any(|a| a.starts_with("restart") || a.starts_with("kill")), "{:?}", r.systemctl());
}

#[test]
fn utan_overvakare_byts_ingenting() {
    let r = Rigg::ny("ingen-overvakare");
    std::fs::write(r.d.join("fel_enable"), b"").unwrap();
    let text = misslyckad(&r.uppdatera());
    assert!(text.contains("övervakningen") && text.contains("Ingenting har ändrats"), "{text}");
    orort(&r);
    assert!(!r.gammal().exists() && !PathBuf::from(format!("{}.ny", r.mal().display())).exists());
    assert!(misslyckad(&ladda(&r.tillstandsfil()).lage).contains("Ingenting har ändrats"));
}

#[test]
fn tillstandet_som_inte_gar_att_spara_stoppar_bytet() {
    // Går läget eller uppgifterna om bytet inte att skriva strax före bytet får ingenting bytas:
    // utan dem vet varken den nya versionen eller övervakaren vad som ska bekräftas eller läggas tillbaka.
    for (namn, uppgifterna) in [("osparat-lage", false), ("osparat-byte", true)] {
        let r = Rigg::ny(namn);
        assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
        r.trogt.langsam.store(true, Ordering::SeqCst);
        let fore = r.u().klara_order();
        r.begar();
        r.tills(|s| matches!(s.lage, ProgramLage::Pagar { steg: 2, .. }));
        // Härifrån går filen inte att skriva: där den nya filen skulle läggas ligger en mapp.
        let fil = if uppgifterna { r.bytesfil() } else { r.tillstandsfil() };
        // (Läget för steg 2 kan just skrivas: dess `.ny` är då en fil en kort stund.)
        let hinder = PathBuf::from(format!("{}.ny", fil.display())).join("hinder");
        let start = Instant::now();
        while let Err(e) = std::fs::create_dir_all(&hinder) {
            assert!(start.elapsed() < Duration::from_secs(5), "{}: {e}", hinder.display());
            std::thread::sleep(Duration::from_millis(5));
        }
        let text = misslyckad(&r.vanta(fore));
        assert!(text.contains("gick inte att spara") && text.contains("Ingenting har ändrats"), "{text}");
        orort(&r);
        assert!(!PathBuf::from(format!("{}.ny", r.mal().display())).exists());
        assert!(!r.systemctl().iter().any(|a| a.starts_with("enable")), "övervakaren ska inte ha startats: {:?}", r.systemctl());
        assert!(!r.bytesfil().exists(), "inga uppgifter om ett byte som inte blev av");
    }
}

#[test]
fn sparningen_sager_till_nar_den_inte_gar() {
    let d = std::env::temp_dir().join(format!("robotuppdatering-spara-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let fil = d.join("program-x.json");
    let s = Sparat { lage: ProgramLage::Aktuell, listans_datum: "2026-12-04".into(), ..Default::default() };
    spara(&fil, &s).unwrap();
    assert_eq!(ladda(&fil).lage, ProgramLage::Aktuell);
    assert!(!fil.with_extension("json.ny").exists(), "den tillfälliga filen ska inte ligga kvar");
    // Mappen går inte att skapa (en fil ligger i vägen), och filen går inte att byta in (en mapp ligger där).
    std::fs::write(d.join("fil"), b"").unwrap();
    assert!(spara(&d.join("fil/program-x.json"), &s).is_err());
    std::fs::create_dir_all(d.join("program-y.json/hinder")).unwrap();
    assert!(spara(&d.join("program-y.json"), &s).is_err());
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn den_gamla_versionen_gar_tillbaka_fast_den_nya_skrivit_om_tillstandet() {
    // En framtida version kan ha lägen och fält som den gamla inte känner till, och den skriver
    // läget när den startar. Övervakaren kör den GAMLA programfilen: det den behöver för att gå
    // tillbaka får inte stå i en fil som den nya versionen skriver om.
    let mut r = Rigg::ny("nytt-format");
    r.byt_in();
    r.dod();
    let uppgifter = std::fs::read(r.bytesfil()).expect("uppgifterna om bytet ska ligga i en egen fil");
    std::fs::write(r.tillstandsfil(), br#"{"format":2,"lage":{"KontrollerasIFleraSteg":{"version":"0.1.0+202612030000","steg":[1,2]}},"nytt_falt":true}"#).unwrap();
    let fore = r.systemctl().len();
    r.tiden_gar_ut();
    assert_eq!(r.pa_plats(), GAMMAL, "den gamla versionen ska ligga på plats igen");
    let anrop = r.systemctl()[fore..].to_vec();
    assert!(anrop.contains(&format!("restart --no-block {ENHET}")) && anrop.contains(&format!("disable --now {TIMER}")), "{anrop:?}");
    assert!(r.biljetter().is_empty() && !r.enhetsfil(TIMER).exists());
    assert_eq!(std::fs::read(r.bytesfil()).unwrap(), uppgifter, "uppgifterna om bytet skrivs inte om");
    // Den gamla versionen startar och säger vad som hände, i sitt eget format.
    assert!(r.starta());
    let s = r.status();
    assert!(matches!(&s.lage, ProgramLage::GickTillbaka { version, fran, .. } if version == NY && fran == GAMMAL), "{:?}", s.lage);
    assert_eq!(s.avvisad.as_deref(), Some(NY));
}

#[test]
fn uppgifterna_om_bytet_skrivs_en_gang_och_tal_nya_falt() {
    let mut r = Rigg::ny("bytesfil");
    r.byt_in();
    // Läget och uppgifterna om bytet är två filer: läget skrivs av båda versionerna, uppgifterna bara före bytet.
    let uppgifter = std::fs::read(r.bytesfil()).unwrap();
    assert!(!String::from_utf8_lossy(&std::fs::read(r.tillstandsfil()).unwrap()).contains("gammal_sha256"), "uppgifterna om bytet ska inte stå i lägesfilen");
    // En äldre version har skrivit filen med ett fält som den här inte känner till: det läses ändå.
    let mut med_nytt: serde_json::Value = serde_json::from_slice(&uppgifter).unwrap();
    med_nytt["falt_fran_en_annan_version"] = serde_json::json!({"a": 1});
    let med_nytt = serde_json::to_vec(&med_nytt).unwrap();
    std::fs::write(r.bytesfil(), &med_nytt).unwrap();
    assert!(r.starta());
    assert!(r.status().lage.vantar() && r.u().vantar_pa_bekraftelse(), "{:?}", r.status().lage);
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
    assert_eq!(std::fs::read(r.bytesfil()).unwrap(), med_nytt, "den nya versionen skriver aldrig om uppgifterna om bytet");
    // Formen på filen får bara växa (nya fält med standardvärde): så här ser den ut i den första
    // versionen som lagts ut, och så ska varje senare version kunna läsa den.
    let forsta = br#"{"version":"0.1.0+202612030000","fran":"0.1.0+202612010000","mal":"/usr/local/bin/robotd","gammal":"/usr/local/bin/robotd.gammal",
        "ny_sha256":"aa","gammal_sha256":"bb","kort_svarade":true,"tidsgrans_s":180,"komponent":"robotd-lite","enhet":"robotd.service",
        "systemctl":"systemctl","rot":"/","mapp":"/var/lib/robotuppdatering"}"#;
    let byte: Byte = serde_json::from_slice(forsta).unwrap();
    assert_eq!((byte.version.as_str(), byte.enhet.as_str(), byte.tidsgrans_s, byte.kort_svarade), (NY, "robotd.service", 180, true));
}

#[test]
fn olasliga_uppgifter_om_bytet_sags_hogt_och_ingenting_vantar_for_alltid() {
    // Uppgifterna om bytet är förstörda (disken): då går det varken att bekräfta eller gå tillbaka.
    // Det ska stå i klartext, och ingenting ska stå kvar i "väntar" med körningen spärrad.
    for (namn, overvakaren_forst) in [("olaslig-overvakare", true), ("olaslig-start", false)] {
        let mut r = Rigg::ny(namn);
        r.byt_in();
        r.dod();
        std::fs::write(r.bytesfil(), b"{ inte json").unwrap();
        if overvakaren_forst {
            r.tiden_gar_ut();
            assert!(r.biljetter().is_empty(), "{:?}", r.biljetter());
        }
        assert!(r.starta());
        let text = misslyckad(&r.status().lage);
        assert!(text.contains("gick inte att läsa") && text.contains("Mapro"), "{text}");
        assert!(r.biljetter().is_empty(), "{:?}", r.biljetter());
        assert!(!r.u().sparrar_korning() && !r.u().vantar_pa_bekraftelse() && !r.u().dags_att_avsluta());
        assert_eq!(r.pa_plats(), NY, "utan uppgifterna rörs inte programmet");
        assert!(std::fs::read_to_string(r.inst.mapp.join("program.log")).unwrap().contains("GÅR INTE ATT LÄSA"), "det ska stå i loggen");
        // (Övervakaren vet utan uppgifterna inte var provets rot ligger: på en robot är den "/".)
        assert!(overvakaren_forst || !r.inst.rot.join(crate::robot::PAGARFIL).exists());
    }
}

#[test]
fn klockan_dras_upp_pa_nytt_om_den_redan_ar_igang() {
    // Klockan från en tidigare uppdatering är fortfarande igång i systemd fast den löst ut (den
    // gick inte att stänga av då). Att bara starta den igen gör ingenting, och systemd svarar
    // ändå "active": bytet får inte göras med en klocka som aldrig löser ut.
    let r = Rigg::ny("klocka-igang");
    std::fs::write(r.d.join("klocka"), "elapsed\n").unwrap();
    r.byt_in();
    assert_eq!(r.klocka().as_deref(), Some("waiting"), "klockan ska gå när bytet görs: {:?}", r.systemctl());
}

#[test]
fn utan_klocka_som_gar_byts_ingenting() {
    // systemd tar emot klockan och säger att den är igång, men den går inte (ingen nästa
    // utlösning): då finns ingen som går tillbaka, och ingenting får bytas.
    let r = Rigg::ny("klocka-gar-inte");
    std::fs::write(r.d.join("fel_klocka"), b"").unwrap();
    let text = misslyckad(&r.uppdatera());
    assert!(text.contains("övervakningen") && text.contains("Ingenting har ändrats"), "{text}");
    orort(&r);
    assert!(!r.gammal().exists() && !r.bytesfil().exists());
}

#[test]
fn andrad_fil_fel_dator_och_provbygge_byts_aldrig_in() {
    let r = Rigg::ny("fil");
    // Listan lovar en fil; servern lämnar en annan med samma längd.
    let mut annan = program(NY);
    let n = annan.len();
    annan[n - 1] ^= 1;
    r.filer.lock().unwrap().insert(filnamn(NY, har_plattform()), annan);
    let text = misslyckad(&r.uppdatera());
    assert!(text.contains("stämmer inte med beskrivningen") && text.contains("Ingenting har ändrats"), "{text}");
    orort(&r);
    // För lång fil.
    r.filer.lock().unwrap().insert(filnamn(NY, har_plattform()), [program(NY), b"mer".to_vec()].concat());
    assert!(misslyckad(&r.uppdatera()).contains("stämmer inte med beskrivningen"));
    // Rätt signerad, men inget program: ett skript som annars hade svarat rätt på --version.
    r.publicera(11, NY, format!("#!/bin/sh\necho {NY}\n").as_bytes());
    assert!(misslyckad(&r.uppdatera()).contains("inget program för den här robotens dator"));
    // Ett program för en annan sorts dator, utlagt under den här plattformens namn.
    let annan_dator = if har_plattform() == "linux-aarch64" { "linux-x86_64" } else { "linux-aarch64" };
    r.publicera(12, NY, &crate::program::prov::elf(annan_dator, b"resten av programmet"));
    assert!(misslyckad(&r.uppdatera()).contains("inget program för den här robotens dator"));
    // Ett provbygge (märket i filen) installeras aldrig av ett vanligt program. (Körs proven
    // själva med provnyckeln påslagen gäller det inte: ett provbygge godtar provbyggen.)
    if !crate::PROVBYGGE {
        r.publicera(13, NY, &[program(NY), b"ROBOTUPPDATERING-PROVBYGGE-MED-PROVNYCKEL".to_vec()].concat());
        let text = misslyckad(&r.uppdatera());
        assert!(text.contains("provbygge"), "{text}");
        r.publicera(14, NY, &program(&format!("{NY} PROVBYGGE")));
        assert!(misslyckad(&r.uppdatera()).contains("provbygge"));
    }
    // Ett program som uppger en annan version än listan lovar, och ett som inte går att starta.
    r.publicera(15, NY, &program("0.1.0+202612029999"));
    let text = misslyckad(&r.uppdatera());
    assert!(text.contains("uppger version 0.1.0+202612029999") && text.contains("Ingenting har ändrats"), "{text}");
    r.publicera(16, NY, &crate::program::prov::elf(har_plattform(), b"inget riktigt program"));
    let text = misslyckad(&r.uppdatera());
    assert!(text.contains("gick inte att starta"), "{text}");
    orort(&r);
    assert_eq!(std::fs::read_dir(r.inst.mapp.join("program-hamtat").join(PAKET)).map(|l| l.count()).unwrap_or(0), 0, "hämtade filer städas");
    // Och till sist en riktig, så att riggen bevisligen kan lyckas.
    r.publicera(17, NY, &program(NY));
    r.byt_in();
}

#[test]
fn fel_signatur_aterspelad_lista_och_aldre_version() {
    let r = Rigg::ny("lista");
    let text = r#"{"format":1,"lopnummer":99,"paket":{}}"#;
    r.filer.lock().unwrap().insert(MANIFESTFIL.into(), prov::signerat(text, &prov::nyckel(FRO + 1).0));
    assert!(hinder(&r.sok()).contains("signaturen stämmer inte"));
    r.filer.lock().unwrap().remove(MANIFESTFIL);
    assert!(hinder(&r.sok()).contains("når inte uppdateringsservern"));
    r.publicera(20, NY, &program(NY));
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    r.publicera(19, NY, &program(NY));
    assert!(hinder(&r.sok()).contains("äldre uppdateringslista"));
    assert!(r.u().uppdatera(NY).is_err(), "erbjudandet gäller inte längre");
    // Aldrig bakåt: en äldre version och samma version är ingen uppdatering.
    r.publicera(21, "0.1.0+202611300000", &program("0.1.0+202611300000"));
    assert_eq!(r.sok(), ProgramLage::Aktuell);
    r.publicera(22, GAMMAL, &program(GAMMAL));
    assert_eq!(r.sok(), ProgramLage::Aktuell);
    // Bara den erbjudna versionen går att begära, och listan läses om när uppdateringen börjar.
    r.publicera(23, NY, &program(NY));
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    assert!(r.u().uppdatera("0.1.0+202612040000").is_err());
    r.publicera(24, "0.1.0+202612040000", &program("0.1.0+202612040000"));
    let fore = r.u().klara_order();
    r.begar();
    assert!(misslyckad(&r.vanta(fore)).contains("Sök igen"));
    orort(&r);
    // Listan har inget paket för den här sortens robot: ingenting att göra.
    let utan = r#"{"format":1,"lopnummer":30,"skapad":"2026-12-03T10:00:00Z","paket":{"sentinant":{"version":"0.1.0+1","filer":{}}}}"#;
    r.filer.lock().unwrap().insert(MANIFESTFIL.into(), prov::signerat(utan, &prov::nyckel(FRO).0));
    assert_eq!(r.sok(), ProgramLage::Aktuell);
}

#[test]
fn manga_sokningar_i_rad_laggs_inte_pa_ko() {
    // Den som trycker "Sök ny version" många gånger (eller en klient som frågar om och om igen)
    // ska inte få roboten att fråga servern lika många gånger i rad.
    let r = Rigg::ny("sok-ko");
    let fore = r.u().klara_order();
    for _ in 0..50 {
        r.u().sok();
    }
    r.tills(|_| r.u().klara_order() > fore);
    std::thread::sleep(Duration::from_millis(600));
    let gjorda = r.u().klara_order() - fore;
    assert!((1..=2).contains(&gjorda), "{gjorda} sökningar gjordes");
    assert!(matches!(r.status().lage, ProgramLage::NyFinns { .. }));
    // Och det går att söka igen efteråt.
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
}

#[test]
fn saknad_plattform_sags_tydligt() {
    // Listan har en nyare version, men ingen fil för den här robotens dator.
    let r = Rigg::ny("plattform");
    r.publicera_med(11, NY, "linux-ovanlig", &program(NY), "");
    let text = hinder(&r.sok());
    assert!(text.contains("finns inte för den här robotens dator") && text.contains(har_plattform()), "{text}");
    assert!(r.u().uppdatera(NY).is_err());
    // En robot vars dator det inte finns några färdiga program för alls.
    let r = Rigg::med("plattform-ingen", |i| i.plattform = None);
    assert!(r.status().sparrar.iter().any(|s| s.contains("finns inga färdiga program")), "{:?}", r.status().sparrar);
    assert!(hinder(&r.sok()).contains("finns inga färdiga program"));
}

#[test]
fn okand_version_raknas_som_aldre_an_allt_i_listan() {
    // Programmet är byggt på roboten utan git och uppger bara "0.1.0": det säger ingenting.
    let mut r = Rigg::ny("okand-version");
    skriv_program(&r.mal(), &program("7.1.0"));
    assert!(r.starta());
    let s = r.status();
    assert_eq!((s.version.as_str(), s.version_okand), ("7.1.0", true));
    // Listans version har lägre nummer men ett byggnummer: den erbjuds.
    r.publicera(11, "0.0.9+202601010000", &program("0.0.9+202601010000"));
    assert_eq!(r.sok(), ProgramLage::NyFinns { version: "0.0.9+202601010000".into(), nyheter: "Snabbare start".into() });
    let fore = r.u().klara_order();
    r.u().uppdatera("0.0.9+202601010000").unwrap();
    assert!(matches!(r.vanta(fore), ProgramLage::Vantar { fran, .. } if fran == "7.1.0"));
    assert!(r.starta());
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
    assert!(!r.status().version_okand);
}

#[test]
fn sparrarna_stoppar_fore_och_under_hamtningen() {
    let r = Rigg::ny("sparrar");
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    *r.sparrar.lock().unwrap() = vec!["AKTIVERA är på. Stäng av den.".into()];
    r.tills(|s| !s.sparrar.is_empty());
    let nej = r.u().uppdatera(NY).unwrap_err();
    assert!(nej.contains("AKTIVERA"), "{nej}");
    orort(&r);
    // Föraren slår på AKTIVERA medan filen hämtas: uppdateringen avbryts, ingenting byts.
    r.sparrar.lock().unwrap().clear();
    r.tills(|s| s.sparrar.is_empty());
    r.trogt.langsam.store(true, Ordering::SeqCst);
    let fore = r.u().klara_order();
    r.begar();
    r.tills(|s| matches!(s.lage, ProgramLage::Pagar { steg: 2, .. }));
    assert!(r.u().pagar() && !r.u().sparrar_korning(), "under hämtningen går roboten att köra");
    *r.sparrar.lock().unwrap() = vec!["AKTIVERA är på. Stäng av den.".into()];
    let text = misslyckad(&r.vanta(fore));
    assert!(text.contains("AKTIVERA") && text.contains("Ingenting har ändrats"), "{text}");
    orort(&r);
    // Utan färskt besked från huvudloopen börjar ingenting.
    r.sparrar.lock().unwrap().clear();
    r.trogt.langsam.store(false, Ordering::SeqCst);
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    r.frisk.store(false, Ordering::SeqCst);
    std::thread::sleep(Duration::from_millis(BILD_FARSK.as_millis() as u64 + 100));
    assert!(r.u().uppdatera(NY).unwrap_err().contains("färskt besked"));
}

#[test]
fn en_trog_kalla_haller_inte_uppdateringen_igang() {
    // Källan svarar och lämnar filen, men så sakta att den aldrig blir klar. Varje läsning får
    // sin byte i tid, så ingen enskild väntan löser ut: hela hämtningen har en egen tidsgräns.
    let r = Rigg::ny("trog-kalla");
    r.trogt.droppar.store(true, Ordering::SeqCst);
    let start = Instant::now();
    let text = misslyckad(&r.uppdatera());
    assert!(text.contains("tog för lång tid") && text.contains("Ingenting har ändrats"), "{text}");
    // (Gott om tid för en belastad dator; utan tidsgränsen hade filen tagit en kvart.)
    assert!(start.elapsed() < HAMTNING_LANGST * 3, "{:?}", start.elapsed());
    orort(&r);
    r.tills(|_| r.trogt.slapptes.load(Ordering::SeqCst));
    assert_eq!(std::fs::read_dir(r.inst.mapp.join("program-hamtat").join(PAKET)).map(|l| l.count()).unwrap_or(0), 0, "den halva filen städas");
    // En vanlig källa går bra direkt efteråt.
    r.trogt.droppar.store(false, Ordering::SeqCst);
    r.byt_in();
}

#[test]
fn aktivera_under_en_trog_hamtning_avbryter_genast() {
    // Föraren slår på AKTIVERA medan filen hämtas: uppdateringen avbryts då, inte först när
    // hämtningen är klar (som kan dröja länge över en dålig länk).
    let r = Rigg::ny("trog-aktivera");
    r.trogt.droppar.store(true, Ordering::SeqCst);
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    let fore = r.u().klara_order();
    r.begar();
    r.tills(|s| matches!(s.lage, ProgramLage::Pagar { steg: 2, .. }));
    std::thread::sleep(Duration::from_millis(200));
    *r.sparrar.lock().unwrap() = vec!["AKTIVERA är på. Stäng av den.".into()];
    // Orsaken är spärren, inte att tiden gick ut: hämtningen avbröts alltså medan den pågick.
    // (Filen blir aldrig klar, så utan avbrottet hade det slutat med "tog för lång tid".)
    let text = misslyckad(&r.vanta(fore));
    assert!(text.contains("AKTIVERA") && !text.contains("för lång tid") && text.contains("Ingenting har ändrats"), "{text}");
    orort(&r);
    r.tills(|_| r.trogt.slapptes.load(Ordering::SeqCst));
}

#[test]
fn hamtningen_slutar_nar_programmet_avslutas() {
    // robotd avslutas (eller uppdateraren släpps) mitt i en hämtning: tråden ska inte sitta
    // kvar och hämta.
    let mut r = Rigg::ny("trog-slut");
    r.trogt.droppar.store(true, Ordering::SeqCst);
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    r.begar();
    r.tills(|s| matches!(s.lage, ProgramLage::Pagar { steg: 2, .. }));
    std::thread::sleep(Duration::from_millis(200));
    r.dod();
    // Långt innan hämtningens egen tidsgräns hade avbrutit den.
    let start = Instant::now();
    while !r.trogt.slapptes.load(Ordering::SeqCst) {
        assert!(start.elapsed() < HAMTNING_LANGST / 2, "hämtningen fortsatte fast programmet avslutats");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn krypterad_fil_oppnas_bara_med_ratt_nyckel() {
    // SentinAnt-robotens program ligger bara krypterat på servern (<fil>.krypt).
    let nyckel = [5u8; 32];
    let mut r = Rigg::med("krypterad", |i| i.nyckel = Some(nyckel));
    let namn = filnamn(NY, har_plattform());
    let klar = r.filer.lock().unwrap().remove(&namn).unwrap();
    r.filer.lock().unwrap().insert(format!("{namn}.krypt"), crate::beskrivning::kryptera(&[6u8; 32], &klar).unwrap());
    let text = misslyckad(&r.uppdatera());
    assert!(text.contains("stämmer inte med beskrivningen"), "{text}");
    orort(&r);
    r.filer.lock().unwrap().insert(format!("{namn}.krypt"), crate::beskrivning::kryptera(&nyckel, &klar).unwrap());
    r.byt_in();
    assert_eq!(std::fs::read(r.mal()).unwrap(), klar);
    assert!(r.starta());
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
}

#[test]
fn krav_pa_firmware_och_andra_komponenter() {
    let r = Rigg::ny("krav");
    r.publicera_med(11, NY, har_plattform(), &program(NY), r#""firmware":"31.4""#);
    let text = hinder(&r.sok());
    assert!(text.contains("firmware") && text.contains("31.4") && text.contains("31.3"), "{text}");
    *r.kortversion.lock().unwrap() = Some("31.4".into());
    std::thread::sleep(Duration::from_millis(100));
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    // Styrkortet tyst: versionen är okänd, och okänt räknas aldrig som uppfyllt.
    *r.kortversion.lock().unwrap() = None;
    std::thread::sleep(Duration::from_millis(100));
    assert!(hinder(&r.sok()).contains("inte känd"));
    // En komponent som inte finns på roboten gäller kravet inte; en okänd komponent stoppar.
    r.publicera_med(12, NY, har_plattform(), &program(NY), r#""car_client":"99.0""#);
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    r.publicera_med(13, NY, har_plattform(), &program(NY), r#""nagot_okant":"1.0""#);
    assert!(hinder(&r.sok()).contains("nagot_okant"));
}

#[test]
fn tillstandet_krockar_inte_med_firmwarens_eller_en_annan_robotd() {
    // På en robot med båda lägena delar två robotd (och firmwareuppdateringen) samma mapp.
    let mut r = Rigg::ny("delad-mapp");
    std::fs::create_dir_all(&r.inst.mapp).unwrap();
    let firmware = r.inst.mapp.join("tillstand.json");
    std::fs::write(&firmware, br#"{"lage":{"Klar":{"version":"31.3","fran":"31.2","anmarkningar":[]}}}"#).unwrap();
    let fore = std::fs::read(&firmware).unwrap();
    r.byt_in();
    // Den andra robotd (annat paket) ser ingenting av det, och rör det inte.
    let mut annan = r.inst.clone();
    annan.komponent = "robotd-annan".into();
    annan.korande = r.mal();
    let u = Programuppdaterare::starta(annan);
    assert_eq!(u.status().lage, ProgramLage::Vilar);
    assert!(!u.sparrar_korning() && !u.dags_att_avsluta());
    drop(u);
    assert_eq!(r.biljetter(), vec![format!("program-{PAKET}.vantar")]);
    assert!(r.enhetsfil(TIMER).exists());
    assert!(r.starta());
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
    assert_eq!(std::fs::read(&firmware).unwrap(), fore, "firmwarens tillstånd är orört");
    assert_eq!(tillstandsfil(&r.inst.mapp, PAKET).file_name().unwrap().to_str().unwrap(), format!("program-{PAKET}.json"));
}

#[test]
fn utan_tjanst_som_startar_om_programmet_gar_det_inte() {
    // Startat för hand (ingen systemd-enhet): ingenting skulle starta det nya programmet.
    let r = Rigg::med("ingen-tjanst", |i| i.enhet = None);
    assert!(r.status().sparrar.iter().any(|s| s.contains("inte som en tjänst")), "{:?}", r.status().sparrar);
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    assert!(r.u().uppdatera(NY).unwrap_err().contains("inte som en tjänst"));
    orort(&r);
    // Enheten läses ur /proc/self/cgroup när den inte är angiven.
    let rot = r.d.join("rot2");
    std::fs::create_dir_all(rot.join("proc/self")).unwrap();
    std::fs::write(rot.join("proc/self/cgroup"), "0::/system.slice/sentinant-robotd.service\n").unwrap();
    assert_eq!(systemd_enhet(&rot).as_deref(), Some("sentinant-robotd.service"));
    std::fs::write(rot.join("proc/self/cgroup"), "12:pids:/system.slice/robotd.service\n1:name=systemd:/system.slice/robotd.service\n").unwrap();
    assert_eq!(systemd_enhet(&rot).as_deref(), Some("robotd.service"));
    std::fs::write(rot.join("proc/self/cgroup"), "0::/user.slice/user-1000.slice/session-3.scope\n").unwrap();
    assert_eq!(systemd_enhet(&rot), None);
    assert_eq!(systemd_enhet(&r.d.join("finns-inte")), None);
}

#[test]
fn tjansten_ska_ha_robotens_program_som_huvudprocess() {
    // Återgången dödar och startar om tjänsten som programmet säger sig köra i. Namnet läses ur
    // /proc/self/cgroup, och där står också en tjänst som programmet bara råkar ha startats
    // inifrån (för hand över SSH utan egen session, eller av ett skript i en annan tjänst).
    // Bara en tjänst vars huvudprocess är just det här programmet får röras.
    let r = Rigg::ny("huvudprocess");
    assert!(r.status().sparrar.is_empty(), "{:?}", r.status().sparrar);
    assert!(r.systemctl().contains(&format!("show -p MainPID -p Restart {ENHET}")), "{:?}", r.systemctl());
    for annan in ["1", "0", ""] {
        let mut r = Rigg::ny(&format!("huvudprocess-{}", if annan.is_empty() { "tom" } else { annan }));
        std::fs::write(r.d.join("huvudpid"), annan).unwrap();
        assert!(r.starta());
        r.tills(|s| s.sparrar.iter().any(|t| t.contains("huvudprocess") && t.contains(ENHET)));
        assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
        let nej = r.u().uppdatera(NY).unwrap_err();
        assert!(nej.contains("huvudprocess"), "{nej}");
        orort(&r);
        assert!(!r.gammal().exists() && !r.systemctl().iter().any(|a| a.starts_with("enable") || a.starts_with("restart") || a.starts_with("kill")), "{:?}", r.systemctl());
        // Svarade systemd bara fel just då (eller inte alls) är hindret inte för evigt: det
        // prövas om vid nästa sökning, och sedan går uppdateringen.
        std::fs::remove_file(r.d.join("huvudpid")).unwrap();
        assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
        r.tills(|s| s.sparrar.is_empty());
        r.byt_in();
    }
}

#[test]
fn programmet_som_startar_om_mitt_i_hamtningen_har_inte_andrat_nagot() {
    let mut r = Rigg::ny("omstart-mitt-i");
    r.trogt.langsam.store(true, Ordering::SeqCst);
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    r.begar();
    r.tills(|s| matches!(s.lage, ProgramLage::Pagar { steg: 2, .. }));
    assert!(r.starta());
    let text = misslyckad(&r.status().lage);
    assert!(text.contains("startade om") && text.contains("Ingenting har ändrats"), "{text}");
    orort(&r);
}

/// Väntar tills tråden står på stället `plats` (se `prov_parkera`).
fn vanta_parkerad(r: &Rigg, plats: &str) {
    let parkerad = r.inst.mapp.join(format!("prov-parkerad-{plats}"));
    let start = Instant::now();
    while !parkerad.exists() {
        assert!(start.elapsed() < Duration::from_secs(10), "tråden kom aldrig fram till {plats}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Frågar efter statusen i en egen tråd, som huvudloopen gör. Svaret kommer på kanalen.
fn status_i_annan_trad(r: &Rigg) -> mpsc::Receiver<ProgramStatus> {
    let (tx, rx) = mpsc::channel();
    let u = r.p.as_ref().expect("programmet kör inte").u.clone();
    std::thread::spawn(move || {
        let _ = tx.send(u.status());
    });
    rx
}

#[test]
fn tjanstkontrollen_och_statusen_laser_inte_varandra() {
    // Granskningen 2026-12-04b (fynd 1): uppdateringens tråd tog låset om tjänsten och sedan
    // det om de fasta hindren, och statusen (huvudloopen) tog dem i omvänd ordning. Kom de
    // samtidigt låste de varandra för alltid: SentinAnts vakthund startade om robotd, och Lite
    // hängde tills någon startade om den. Här stannar uppdateringens tråd mitt i kontrollen av
    // tjänsten (när robotd startar), och statusen frågas under tiden.
    let mut r = Rigg::ny("lasordning");
    let parkera = r.inst.mapp.join("prov-parkera-tjanstkontrollen");
    std::fs::write(&parkera, b"").unwrap();
    assert!(r.starta());
    vanta_parkerad(&r, "tjanstkontrollen");
    let status = status_i_annan_trad(&r);
    // Statusen hinner fram till låsen.
    std::thread::sleep(Duration::from_millis(150));
    std::fs::remove_file(&parkera).unwrap();
    let s = status.recv_timeout(Duration::from_secs(5)).expect("statusen kom aldrig: kontrollen av tjänsten och statusen låste varandra");
    assert!(s.sparrar.is_empty(), "{:?}", s.sparrar);
    // Uppdateringens tråd kom också vidare: en sökning blir klar.
    let (tx, rx) = mpsc::channel();
    let u = r.p.as_ref().unwrap().u.clone();
    std::thread::spawn(move || {
        let fore = u.klara_order();
        u.sok();
        while u.klara_order() == fore {
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("uppdateringens tråd kom aldrig vidare");
}

#[test]
fn tjansten_ska_startas_om_varje_gang_programmet_slutar() {
    // Granskningen 2026-12-04b (fynd 2): bytet bygger på att systemd startar programmet igen när
    // det avslutar sig (Restart=always). Med Restart=on-failure blir tjänsten stoppad efter
    // robotd:s vanliga avslut: den nya versionen startar aldrig, och övervakaren hoppar över en
    // stoppad tjänst, så roboten blir utan robotd. Det ska vara ett fast hinder.
    for (namn, restart) in [("on-failure", "on-failure"), ("no", "no"), ("tom", "")] {
        let mut r = Rigg::ny(&format!("restart-{namn}"));
        std::fs::write(r.d.join("restart"), restart).unwrap();
        assert!(r.starta());
        r.tills(|s| s.sparrar.iter().any(|t| t.contains("Restart=always") && t.contains(ENHET)));
        assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
        let nej = r.u().uppdatera(NY).unwrap_err();
        assert!(nej.contains("Restart=always"), "{nej}");
        orort(&r);
        assert!(!r.gammal().exists() && !r.systemctl().iter().any(|a| a.starts_with("enable")), "{:?}", r.systemctl());
        // Rättas tjänsten syns det vid nästa sökning, och då går uppdateringen.
        std::fs::remove_file(r.d.join("restart")).unwrap();
        assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
        r.tills(|s| s.sparrar.is_empty());
        r.byt_in();
    }
}

#[test]
fn den_sparade_forra_versionen_ar_programmet_som_kor() {
    // Granskningen 2026-12-04b (fynd 3): den sparade förra versionen (`.gammal`, det övervakaren
    // kör och lägger tillbaka) jämfördes med programfilen på disken, inte med programmet som
    // kör. Är en annan fil installerad för hand utan omstart blir `.gammal` den filen, som kanske
    // inte ens kan `--aterstall-om-obekraftad`: då startar klockan en andra robotd som root.
    // Uppdateringen ska inte bli av, och ingenting ska ändras.
    const HAND: &str = "0.1.0+202612020000";
    let r = Rigg::ny("hand-utan-omstart");
    skriv_program(&r.mal(), &program(HAND));
    let text = misslyckad(&r.uppdatera());
    assert!(text.contains("inte programmet som kör") && text.contains("Ingenting har ändrats"), "{text}");
    assert_eq!(r.pa_plats(), HAND, "filen som installerades för hand ska ligga kvar");
    assert!(!r.gammal().exists(), "ingen sparad förra version av fel program");
    assert!(r.biljetter().is_empty() && !r.enhetsfil(TIMER).exists() && r.klocka().is_none(), "{:?}", r.biljetter());
    assert!(!r.u().dags_att_avsluta() && !r.u().sparrar_korning());
}

#[test]
fn statusen_vantar_inte_pa_skrivprovet() {
    // Granskningen 2026-12-04b (fynd 5): skrivprovet (en fil skrivs, och det väntar på
    // minneskortet) gjordes medan låset om de fasta hindren hölls, och statusen från
    // huvudloopen väntade då på minneskortet. Här står uppdateringens tråd stilla mitt i
    // skrivprovet (när robotd startar), och statusen ska ändå komma direkt.
    let mut r = Rigg::ny("skrivprov-las");
    let parkera = r.inst.mapp.join("prov-parkera-skrivprovet");
    std::fs::write(&parkera, b"").unwrap();
    assert!(r.starta());
    vanta_parkerad(&r, "skrivprovet");
    let status = status_i_annan_trad(&r);
    let svar = status.recv_timeout(Duration::from_secs(2));
    std::fs::remove_file(&parkera).unwrap();
    let s = svar.expect("statusen väntade på skrivprovet");
    assert!(s.sparrar.is_empty(), "{:?}", s.sparrar);
    // Skrivprovet blir klart och syns sedan i statusen som vanligt.
    r.tills(|_| r.u().delat.skrivprov.lock().unwrap().is_some());
    assert!(r.status().sparrar.is_empty());
}

#[test]
fn en_ny_version_som_robotd_underkanner_blir_inte_korbar_utan_den_forra() {
    // Granskningen 2026-12-04b (fynd 7): finns den sparade förra versionen inte kvar avgör den
    // nya versionen själv, och då släpptes körspärren fast versionen aldrig blivit godkänd. På
    // Lite underkänns en version som inte kunde läsa config.json: den kör på standardvärden och
    // blev körbar så. Säger robotd:s egen kontroll nej ska körningen förbli spärrad, också
    // efter en omstart, tills kontrollen går igenom.
    let godkand = Arc::new(AtomicBool::new(false));
    let g = godkand.clone();
    let mut r = Rigg::med("underkand-utan-gammal", move |i| {
        i.tidsgrans = Duration::from_secs(1);
        i.egenkontroll = Some(Egenkontroll::ny(move || if g.load(Ordering::SeqCst) { Ok(()) } else { Err("config.json gick inte att tolka".into()) }));
    });
    r.byt_in();
    std::fs::remove_file(r.gammal()).unwrap();
    assert!(r.starta());
    r.tills(|s| !s.lage.vantar());
    let text = misslyckad(&r.status().lage);
    assert!(text.contains("gick inte att lägga tillbaka") && text.contains("spärrad") && text.contains("config.json"), "{text}");
    assert_eq!(r.pa_plats(), NY);
    assert!(r.u().sparrar_korning(), "en version som robotd själv underkänner ska inte bli körbar");
    // Efter en omstart av programmet (eller roboten) gäller det fortfarande.
    assert!(r.starta());
    std::thread::sleep(Duration::from_millis(400));
    assert!(r.u().sparrar_korning(), "spärren ska gälla också efter en omstart");
    // Också när läget har skrivits om (en sökning skriver "aktuell"): spärren får inte hänga på
    // det som visas för föraren (säkerhetsgranskningen 2026-12-04).
    assert_eq!(r.sok(), ProgramLage::Aktuell);
    assert!(!matches!(ladda(&r.tillstandsfil()).lage, ProgramLage::Misslyckad { .. }));
    assert!(r.u().sparrar_korning());
    assert!(r.starta());
    std::thread::sleep(Duration::from_millis(400));
    assert!(r.u().sparrar_korning(), "spärren ska gälla efter en omstart också när läget skrivits om");
    // Går kontrollen igenom (config.json rättad) släpps spärren.
    godkand.store(true, Ordering::SeqCst);
    let start = Instant::now();
    while r.u().sparrar_korning() {
        assert!(start.elapsed() < Duration::from_secs(10), "spärren släpptes aldrig");
        std::thread::sleep(Duration::from_millis(20));
    }
    // En version som bara inte blev frisk (huvudloopen gick inte), men som robotd inte
    // underkänner, blir körbar som förut när det inte går att gå tillbaka.
    let mut r = Rigg::med("ofrisk-utan-gammal", |i| i.tidsgrans = Duration::from_secs(1));
    r.byt_in();
    std::fs::remove_file(r.gammal()).unwrap();
    r.frisk.store(false, Ordering::SeqCst);
    assert!(r.starta());
    r.tills(|s| !s.lage.vantar());
    assert!(!r.u().sparrar_korning());
}

#[test]
fn en_kvarlamnad_aldre_kopia_skrivs_inte_over() {
    // Granskningen 2026-12-04b (fynd 8): ett avbrutet försök där övervakaren inte gick att ta
    // bort lämnar `.gammal.forra` (den verkliga förra versionen) kvar, och `.gammal` är då bara
    // en länk till programmet som kör. Nästa försök ställde undan `.gammal` som `.forra` och
    // skrev över den verkliga förra versionen.
    const NASTA: &str = "0.1.0+202612050000";
    let mut r = Rigg::ny("forra-kvar");
    let forra = PathBuf::from(format!("{}.forra", r.gammal().display()));
    r.byt_in();
    assert!(r.starta());
    r.tills(|s| matches!(s.lage, ProgramLage::Klar { .. }));
    assert_eq!(std::fs::read(r.gammal()).unwrap(), program(GAMMAL));
    // Som efter ett avbrutet försök: den förra versionen undanställd, `.gammal` = programmet som kör.
    std::fs::rename(r.gammal(), &forra).unwrap();
    std::fs::hard_link(r.mal(), r.gammal()).unwrap();
    // Nästa försök blir inte av (övervakaren startar inte): den förra versionen ska vara kvar som `.gammal`.
    r.publicera(11, NASTA, &program(NASTA));
    std::fs::write(r.d.join("fel_enable"), b"").unwrap();
    assert!(matches!(r.sok(), ProgramLage::NyFinns { .. }));
    let fore = r.u().klara_order();
    r.tills(|_| r.u().delat.bild().is_some());
    r.u().uppdatera(NASTA).unwrap();
    assert!(misslyckad(&r.vanta(fore)).contains("övervakningen"));
    assert_eq!(std::fs::read(r.gammal()).unwrap(), program(GAMMAL), "den verkliga förra versionen ska inte ha skrivits över");
    assert!(!forra.exists());
    assert_eq!(r.pa_plats(), NY);
}

// Säkerhetsgranskningen 2026-12-04 (följdfynd): spärren för en obekräftad version som blev kvar
// ska aldrig gå öppen för att markeringen (`program-<paket>.obekraftad`) saknas, inte går att
// läsa eller inte gick att skriva, eller för att programmet som kör inte gick att läsa.

fn markering(r: &Rigg) -> PathBuf {
    r.inst.mapp.join(format!("program-{PAKET}.obekraftad"))
}

/// En ny version som blev kvar obekräftad (den förra finns inte kvar). robotd:s egen kontroll
/// går igenom när `godkand` är sann; `frisk` = huvudloopen går. `fore` körs strax före bytet.
fn kvar_obekraftad(namn: &str, godkand: Arc<AtomicBool>, frisk: bool, fore: impl Fn(&Rigg)) -> Rigg {
    let mut r = Rigg::med(namn, move |i| {
        i.tidsgrans = Duration::from_secs(1);
        i.egenkontroll = Some(Egenkontroll::ny(move || if godkand.load(Ordering::SeqCst) { Ok(()) } else { Err("config.json gick inte att tolka".into()) }));
    });
    r.byt_in();
    std::fs::remove_file(r.gammal()).unwrap();
    fore(&r);
    r.frisk.store(frisk, Ordering::SeqCst);
    assert!(r.starta());
    r.tills(|s| !s.lage.vantar());
    r
}

#[test]
fn obekraftad_utan_markering_men_med_laget_ar_sparrad() {
    // Markeringen saknas (skrevs aldrig, eller togs bort), men läget säger fortfarande att
    // uppdateringen till just den här versionen misslyckades: spärrad, och markeringen skrivs.
    let mut r = kvar_obekraftad("markering-saknas", Arc::new(AtomicBool::new(false)), true, |_| {});
    std::fs::remove_file(markering(&r)).unwrap();
    assert!(r.starta());
    std::thread::sleep(Duration::from_millis(400));
    assert!(r.u().sparrar_korning(), "utan markering men med läget Misslyckad ska körningen vara spärrad");
    assert_eq!(std::fs::read_to_string(markering(&r)).ok(), sha256_hex(&r.inst.korande), "markeringen ska skrivas igen");
}

#[test]
fn obekraftad_med_olaslig_markering_ar_sparrad() {
    // Markeringen går inte att läsa (här: en mapp), och läget säger ingenting längre: spärrad,
    // också om robotd:s egen kontroll går igenom.
    let godkand = Arc::new(AtomicBool::new(false));
    let mut r = kvar_obekraftad("markering-olaslig", godkand.clone(), true, |_| {});
    std::fs::remove_file(markering(&r)).unwrap();
    std::fs::create_dir_all(markering(&r).join("olaslig")).unwrap();
    assert_eq!(r.sok(), ProgramLage::Aktuell);
    godkand.store(true, Ordering::SeqCst);
    assert!(r.starta());
    std::thread::sleep(Duration::from_millis(400));
    assert!(r.u().sparrar_korning(), "en markering som inte går att läsa ska räknas som spärrad");
    std::fs::remove_dir_all(markering(&r)).unwrap();
}

#[test]
fn obekraftad_som_inte_gar_att_markera_ar_sparrad() {
    // Markeringen går inte att skriva när versionen blir kvar: spärrad, fast versionen bara inte
    // blev frisk och robotd:s egen kontroll inte underkänner den.
    let r = kvar_obekraftad("markering-oskrivbar", Arc::new(AtomicBool::new(true)), false, |r| {
        std::fs::create_dir_all(PathBuf::from(format!("{}.ny", markering(r).display())).join("hinder")).unwrap();
    });
    assert!(!markering(&r).is_file());
    assert!(r.u().sparrar_korning(), "går markeringen inte att skriva ska körningen vara spärrad");
}

#[test]
fn markeringen_tas_inte_bort_nar_programmet_som_kor_inte_gar_att_lasa() {
    // Programmet som kör går inte att läsa (kontrollsumman kan inte räknas fram): markeringen
    // ska vara kvar, och körningen spärrad. Den tas bara bort när summan räknats fram och skiljer.
    let mut r = kvar_obekraftad("korande-olasligt", Arc::new(AtomicBool::new(true)), false, |_| {});
    assert!(markering(&r).is_file());
    r.frisk.store(true, Ordering::SeqCst);
    assert_eq!(r.sok(), ProgramLage::Aktuell);
    r.dod();
    let mut inst = r.inst.clone();
    inst.version = NY.into();
    inst.korande = r.d.join("finns-inte");
    let u = Programuppdaterare::starta(inst);
    std::thread::sleep(Duration::from_millis(400));
    assert!(markering(&r).is_file(), "markeringen ska inte tas bort på ett läsfel");
    assert!(u.sparrar_korning(), "går programmet som kör inte att läsa ska körningen vara spärrad");
    drop(u);
    // Ett annat program (versionen är ersatt): då tas markeringen bort.
    skriv_program(&r.mal(), &program("0.1.0+202612050000"));
    assert!(r.starta());
    assert!(!markering(&r).exists() && !r.u().sparrar_korning());
}
