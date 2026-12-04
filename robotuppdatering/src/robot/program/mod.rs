//! Robotsidan av uppdateringen av robotens eget program (robotd): det robotd gör när
//! föraren trycker "Sök ny version" och "Uppdatera robotens program" (Jonte 2026-12-03:
//! hela roboten ska gå att uppdatera inifrån programmet, utan terminal).
//!
//! Roboten hämtar och kontrollerar allt själv, som för firmwaren: klienten skickar bara
//! "sök" och "uppdatera till version X". Ordningen ([`Programuppdaterare`]):
//!
//! 1. Spärrarna (robotd säger vad som hindrar), och listan hämtas och kontrolleras på nytt.
//! 2. Filen hämtas (källorna i tur och ordning, krypterad kopia om programmet har en nyckel).
//! 3. Storlek och SHA-256 mot listan, ELF för robotens dator, inget provbygge.
//! 4. Provstart: `<ny> --version` ska svara med exakt den utlovade versionen.
//! 5. Den gamla programfilen sparas (`<program>.gammal`, hård länk), tillståndet skrivs och
//!    övervakaren startas ([`overvakare`]).
//! 6. Den nya filen byts in med `rename` (filen som kör skrivs aldrig i), läget blir
//!    "väntar", och robotd avslutar sig så att systemd startar den nya versionen.
//!
//! **Bekräfta eller gå tillbaka.** Den nya versionen läser tillståndet vid start och skriver
//! "klar" först när den varit frisk en stund: huvudloopen går (lägesbilder kommer),
//! styrporten tar emot anslutningar, styrkortet svarar (om det svarade före bytet) och
//! robotd:s egen kontroll går igenom ([`Egenkontroll`]: en riktig anslutning som klient).
//! Återgången beror inte på den nya versionen: övervakaren är en systemd-klocka som kör den
//! GAMLA programfilen med `--aterstall-om-obekraftad` ([`aterstall_om_obekraftad`]). Saknas
//! bekräftelsen när tiden gått ut byter den tillbaka och startar om tjänsten. Det täcker en
//! ny version som kraschar direkt, som hänger utan att krascha, och en omstart av roboten
//! under väntan (klockan är påslagen och börjar om).
//!
//! Kommer övervakaren ändå aldrig (klockan gick inte, eller den sparade programfilen finns inte
//! kvar) står den nya versionen inte kvar och väntar för alltid: en stund efter tidsgränsen
//! går den själv tillbaka, eller säger att det inte går ([`Delat::avgor_sjalv`]).
//!
//! **Vem som avgör.** Bekräftelsen och återgången får aldrig båda vinna. Medan utfallet är
//! öppet finns filen `program-<paket>.vantar` ("biljetten"). Den som vill avgöra byter namn
//! på den (`rename`, som bara en kan lyckas med): till `.bekraftas` eller `.aterstalls`.
//! Namnet står kvar tills arbetet är klart, så ett avbrott mitt i (strömmen) görs färdigt av
//! den som kommer sedan, åt samma håll.
//!
//! **Filer.** Allt ligger i samma mapp som firmwarens (`/var/lib/robotuppdatering`) men med
//! paketets namn i filnamnen, så att firmwarens tillstånd och den andra robotd på en robot
//! med båda lägena inte berörs: `program-<paket>.json` (läget, det som visas för föraren),
//! `program-<paket>.byte.json` (uppgifterna om bytet), biljetten, och `program-hamtat/<paket>/`
//! (filen under en uppdatering). `program.log` är gemensam.
//!
//! **Två versioner, två filer.** Läget skrivs av båda versionerna, var och en i sin form. Det
//! övervakaren behöver för att gå tillbaka står därför INTE där, utan i uppgifterna om bytet
//! ([`Byte`]): de skrivs en gång, av den gamla versionen före bytet, och den nya versionen
//! skriver aldrig om dem. Övervakaren är den gamla programfilen och läser alltså alltid en fil
//! som den själv har skrivit, vilka lägen och fält en senare version än har hittat på.

mod overvakare;

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use super::{felfras, godkanda_nycklar, http, natfel, PAGARFIL, STANDARDMAPP};
use crate::beskrivning::{self, Erbjudande, Fel, Manifest, MANIFESTFIL};
use crate::firmware::Installerat;
use crate::program::Version;
use crate::protokoll::{ProgramLage, ProgramStatus};
use overvakare::{synka_mapp, Overvakare};

const STEG_ANTAL: u8 = 6;
/// Så gammal får robotd:s senaste lägesbild vara när ett beslut tas.
pub const BILD_FARSK: Duration = Duration::from_millis(if cfg!(test) { 1500 } else { 5000 });
/// Så gammal får lägesbilden vara för att huvudloopen ska räknas som igång (bekräftelsen).
const HALSA_FARSK: Duration = Duration::from_millis(if cfg!(test) { 400 } else { 2000 });
/// Så ofta ser uppdateraren efter om den nya versionen är frisk.
const VARV: Duration = Duration::from_millis(if cfg!(test) { 20 } else { 250 });
/// Så länge får den nya versionen på sig att bekräfta innan övervakaren går tillbaka.
pub const TIDSGRANS: Duration = Duration::from_secs(180);
/// Så länge ska den nya versionen ha varit frisk utan avbrott innan den bekräftar.
pub const FRISK_TID: Duration = Duration::from_secs(20);
/// Så länge får hämtningen av programfilen ta, alla källor tillsammans. Filen är några tiotal
/// megabyte; över en dålig mobillänk kan det ta flera minuter, men inte hur länge som helst.
const HAMTNING_LANGST: Duration = Duration::from_secs(if cfg!(test) { 6 } else { 20 * 60 });
/// Så länge efter övervakarens tidsgräns väntar den nya versionen innan den själv avgör
/// utfallet (se [`Delat::avgor_sjalv`]): övervakaren ska alltid hinna först när den fungerar.
const VANTAN_MARGINAL: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 60_000 });
/// Så ofta ses de fasta hindren över (för statusen).
const FORUTSATTNINGAR_GALLER: Duration = Duration::from_secs(3);
/// Så länge gäller ett prov av att det går att skriva bredvid programmet och i
/// tillståndsmappen. Provet skriver en fil, och statusen frågas flera gånger i sekunden hela
/// tiden robotd går: det ska inte nöta på robotens minneskort, och det görs aldrig från
/// huvudloopens tråd (uppdateringens tråd förnyar det). Provet görs alltid om när en
/// uppdatering börjar.
const SKRIVPROV_GALLER: Duration = Duration::from_secs(600);

const TEXT_INGEN_PLATTFORM: &str = "Det finns inga färdiga program för den här robotens dator. Robotens program uppdateras av Mapro.";
const TEXT_INGEN_TJANST: &str = "Robotens program körs inte som en tjänst (systemd), så ingenting skulle starta den nya versionen. Kontakta Mapro.";
const TEXT_ANNAT_PROGRAM_PA_PLATS: &str = "Programfilen på robotens plats är inte programmet som kör (den har bytts utan att robotens program startats om). Starta om robotens program och försök igen.";
const TEXT_KONTROLLERAR: &str = "Den nya versionen har startat. Roboten kontrollerar att den fungerar.";

/// robotd:s egen kontroll av att den nya versionen fungerar, utöver det uppdateraren ser själv
/// (lägesbilderna, styrkortet, att porten tar emot anslutningar). Bara robotd kan sitt eget
/// protokoll: kontrollen ska göra en riktig anslutning till den egna styrporten, som en klient
/// gör, och ge `Err` med orsaken om den inte blir insläppt (en version som lyssnar men nekar
/// alla klienter är inte frisk). Allt annat som gör att versionen inte får bekräftas hör också
/// hit. Anropas från uppdateringens tråd, högst var femte sekund medan den nya versionen
/// väntar på att bekräftas, och får ta några sekunder.
#[derive(Clone)]
pub struct Egenkontroll(Arc<dyn Fn() -> Result<(), String> + Send + Sync>);

impl Egenkontroll {
    pub fn ny(kontroll: impl Fn() -> Result<(), String> + Send + Sync + 'static) -> Egenkontroll {
        Egenkontroll(Arc::new(kontroll))
    }

    /// Gör kontrollen nu.
    pub fn kor(&self) -> Result<(), String> {
        (self.0)()
    }
}

impl std::fmt::Debug for Egenkontroll {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Egenkontroll")
    }
}

/// Robotens inställningar för uppdateringen av det egna programmet.
#[derive(Debug, Clone)]
pub struct Installning {
    /// Mappen på servern (med `uppdatering.json`). Signaturen kontrolleras alltid.
    pub kalla: String,
    /// Där tillståndet ligger (samma mapp som firmwarens).
    pub mapp: PathBuf,
    /// Filsystemets rot ("/"); annat bara i prov.
    pub rot: PathBuf,
    /// Programmets paket i listan (`sentinant-robotd` eller `robotd-lite`).
    pub komponent: String,
    /// Versionen som kör (det `--version` svarar).
    pub version: String,
    /// Robotens plattform i listan. `None` = det finns inga färdiga program för den.
    pub plattform: Option<String>,
    /// Programfilen som ska bytas: den som kör, läst ur `/proc/self/exe` vid start. Den
    /// ligger på olika ställen på olika robotar, så den står aldrig fast i koden.
    pub malfil: Option<PathBuf>,
    /// Filen som visar vilket program som kör just nu (`/proc/self/exe`; annat bara i prov).
    pub korande: PathBuf,
    /// Nyckeln som programfilerna är krypterade med där de ligger öppet. Med en nyckel
    /// hämtas alltid `<fil>.krypt`, från alla källor.
    pub nyckel: Option<[u8; 32]>,
    /// Adressen robotd:s server lyssnar på: den nya versionen ska ta emot anslutningar där
    /// innan den bekräftas. `None` = kontrolleras inte.
    pub styrport: Option<String>,
    /// robotd:s egen kontroll av att programmet fungerar, se [`Egenkontroll`]. `None` = ingen.
    pub egenkontroll: Option<Egenkontroll>,
    /// systemd-enheten som robotd kör som. `None` = läses ur `/proc/self/cgroup`.
    pub enhet: Option<String>,
    /// `systemctl` (annat bara i prov).
    pub systemctl: PathBuf,
    pub tidsgrans: Duration,
    pub frisk_tid: Duration,
}

impl Installning {
    /// Det som gäller på en riktig robot, för paketet `komponent` med versionen `version`.
    pub fn ny(komponent: &str, version: &str) -> Installning {
        Installning {
            kalla: beskrivning::STANDARDKALLA.into(),
            mapp: STANDARDMAPP.into(),
            rot: "/".into(),
            komponent: komponent.into(),
            version: version.into(),
            plattform: crate::program::plattform().map(str::to_string),
            malfil: std::env::current_exe().ok().map(|p| std::fs::canonicalize(&p).unwrap_or(p)),
            korande: "/proc/self/exe".into(),
            nyckel: None,
            styrport: None,
            egenkontroll: None,
            enhet: None,
            systemctl: "systemctl".into(),
            tidsgrans: TIDSGRANS,
            frisk_tid: FRISK_TID,
        }
    }
}

/// Det robotd vet om roboten just nu. Skickas in från huvudloopen varje statusvarv; att den
/// kommer är också tecknet på att huvudloopen går.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Bild {
    /// Det som hindrar en uppdatering just nu, i klartext.
    pub sparrar: Vec<String>,
    /// Styrkortet svarar.
    pub kort_svarar: bool,
    /// Styrkortets firmwareversion ("31.3"), för krav i listan. `None` = okänd.
    pub kortversion: Option<String>,
}

/// Det som står i tillståndsfilen: läget som visas för föraren. Skrivs av båda versionerna
/// (den som kör skriver i sin form); ingenting som återgången behöver får stå här.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct Sparat {
    #[serde(default)]
    lage: ProgramLage,
    #[serde(default)]
    listans_datum: String,
    /// En version som roboten gått tillbaka från.
    #[serde(default)]
    avvisad: Option<String>,
}

/// Uppgifterna om det senaste bytet: allt som behövs för att bekräfta eller gå tillbaka,
/// också för den gamla programfilen som övervakaren kör utan några inställningar. Egen fil
/// ([`bytesfil`]), skriven EN gång av versionen som gör bytet, före bytet. Den nya versionen
/// läser den men skriver aldrig om den. Den står kvar efteråt (städningen läser den).
///
/// **Formen får bara växa.** En senare version ska kunna läsa filen som den här skrev: nya
/// fält ska ha `#[serde(default)]`, och inget fält får tas bort eller byta betydelse.
/// (Provet `uppgifterna_om_bytet_skrivs_en_gang_och_tal_nya_falt` har den första formen.)
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Byte {
    version: String,
    fran: String,
    mal: PathBuf,
    gammal: PathBuf,
    ny_sha256: String,
    gammal_sha256: String,
    /// Styrkortet svarade före bytet (då ska det svara efteråt också).
    kort_svarade: bool,
    tidsgrans_s: u64,
    komponent: String,
    enhet: String,
    systemctl: PathBuf,
    rot: PathBuf,
    mapp: PathBuf,
}

impl Byte {
    fn overvakare(&self) -> Overvakare {
        Overvakare { systemctl: self.systemctl.clone(), rot: self.rot.clone(), komponent: self.komponent.clone(), logg: self.mapp.join("program.log") }
    }
}

/// Filerna som säger vem som avgör utfallet (se modulens beskrivning).
struct Biljett {
    vantar: PathBuf,
    bekraftas: PathBuf,
    aterstalls: PathBuf,
}

impl Biljett {
    fn vid(fil: &Path) -> Biljett {
        Biljett { vantar: fil.with_extension("vantar"), bekraftas: fil.with_extension("bekraftas"), aterstalls: fil.with_extension("aterstalls") }
    }
}

/// Tillståndsfilen för paketet `komponent`.
pub fn tillstandsfil(mapp: &Path, komponent: &str) -> PathBuf {
    mapp.join(format!("program-{komponent}.json"))
}

/// Filen med uppgifterna om bytet ([`Byte`]), bredvid tillståndsfilen `fil`.
fn bytesfil(fil: &Path) -> PathBuf {
    fil.with_extension("byte.json")
}

/// Markeringen att en ny version blev kvar utan att ha bekräftats (den förra gick inte att lägga
/// tillbaka), bredvid tillståndsfilen `fil`: `program-<paket>.obekraftad`, med den versionens
/// SHA-256. Den hänger inte på läget, som skrivs om (en sökning, ett nytt försök): körspärren
/// för en version som robotd:s egen kontroll underkänner ska gälla tills den versionen är
/// bekräftad eller ersatt (säkerhetsgranskningen 2026-12-04). Se [`Delat::avgor_sjalv`].
fn obekraftad_fil(fil: &Path) -> PathBuf {
    fil.with_extension("obekraftad")
}

/// Läser läget. En fil som inte går att tolka (skriven av en annan version, eller skadad) ger
/// ett tomt läge, och det sägs i loggen: den som kör skriver sedan läget i sin egen form.
fn ladda(fil: &Path) -> Sparat {
    let Ok(b) = std::fs::read(fil) else { return Sparat::default() };
    serde_json::from_slice(&b).unwrap_or_else(|e| {
        if let Some(mapp) = fil.parent() {
            logga(mapp, &format!("LÄGET I {} GÅR INTE ATT LÄSA ({e}): skrivet av en annan version, eller skadat. Det räknas som tomt.", fil.display()));
        }
        Sparat::default()
    })
}

/// Det som står i filen med uppgifterna om bytet.
enum Bytepost {
    /// Filen finns inte: inget byte har förberetts.
    Saknas,
    /// Filen finns men går inte att läsa eller tolka, med orsaken.
    Otolkbar(String),
    Finns(Byte),
}

fn ladda_byte(fil: &Path) -> Bytepost {
    match std::fs::read(bytesfil(fil)) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Bytepost::Saknas,
        Err(e) => Bytepost::Otolkbar(e.to_string()),
        Ok(b) => serde_json::from_slice(&b).map_or_else(|e| Bytepost::Otolkbar(e.to_string()), Bytepost::Finns),
    }
}

/// Skriver uppgifterna om bytet (se [`skriv_sakert`]). `Err` = de står inte på disken, och då
/// får ingenting bytas.
fn spara_byte(fil: &Path, byte: &Byte) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(byte).map_err(|e| format!("uppgifterna om bytet går inte att skriva som text: {e}"))?;
    skriv_sakert(&bytesfil(fil), &data)
}

/// Skriver `data` till `fil` i ett steg (ny fil bredvid, sedan `rename`), ser till att det
/// ligger på disken och läser tillbaka filen: `Ok` betyder att just det här innehållet står där.
fn skriv_sakert(fil: &Path, data: &[u8]) -> Result<(), String> {
    let mapp = fil.parent().ok_or_else(|| format!("{} har ingen mapp", fil.display()))?;
    std::fs::create_dir_all(mapp).map_err(|e| format!("{} går inte att skapa: {e}", mapp.display()))?;
    let tmp = bredvid(fil, "ny");
    let skrivet = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(data).and_then(|()| f.sync_all())).and_then(|()| std::fs::rename(&tmp, fil));
    if let Err(e) = skrivet {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("{} går inte att skriva: {e}", fil.display()));
    }
    synka_mapp(mapp);
    match std::fs::read(fil) {
        Ok(last) if last == data => Ok(()),
        Ok(_) => Err(format!("{} har inte det innehåll som skrevs", fil.display())),
        Err(e) => Err(format!("{} går inte att läsa tillbaka: {e}", fil.display())),
    }
}

/// Skriver tillståndet (se [`skriv_sakert`]). `Err` = det står inte på disken.
fn spara(fil: &Path, s: &Sparat) -> Result<(), String> {
    let data = serde_json::to_vec_pretty(s).map_err(|e| format!("tillståndet går inte att skriva som text: {e}"))?;
    skriv_sakert(fil, &data)
}

/// Skriver tillståndet där det inte är avgörande att det lyckas (läget som visas för föraren):
/// ett fel sägs i loggen, och den som läser filen sedan klarar att den är äldre.
fn spara_om_det_gar(fil: &Path, s: &Sparat) {
    if let Err(t) = spara(fil, s) {
        eprintln!("robotprogram: TILLSTÅNDET GICK INTE ATT SPARA: {t}");
    }
}

/// En rad i `program.log` (och på stderr, som hamnar i journalen).
fn logga(mapp: &Path, text: &str) {
    eprintln!("robotprogram: {text}");
    let _ = std::fs::create_dir_all(mapp);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(mapp.join("program.log")) {
        let _ = writeln!(f, "{} {text}", chrono::Utc::now().format("%Y-%m-%d %H:%M:%S"));
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// Filens SHA-256 som hex, `None` om den inte går att läsa.
fn sha256_hex(fil: &Path) -> Option<String> {
    let mut f = std::fs::File::open(fil).ok()?;
    let mut summa = ring::digest::Context::new(&ring::digest::SHA256);
    let mut bit = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut bit).ok()?;
        if n == 0 {
            break;
        }
        summa.update(&bit[..n]);
    }
    Some(hex(summa.finish().as_ref()))
}

fn bredvid(fil: &Path, andelse: &str) -> PathBuf {
    PathBuf::from(format!("{}.{andelse}", fil.display()))
}

/// Där den förra sparade programfilen (`<program>.gammal` från uppdateringen före) ligger
/// medan en ny uppdatering förbereds: `<program>.gammal.forra`. Blir uppdateringen inte av
/// läggs den tillbaka som `.gammal`; bekräftas den nya versionen tas den bort.
fn aldre_kopia(gammal: &Path) -> PathBuf {
    bredvid(gammal, "forra")
}

/// Bara i proven: tråden stannar här så länge filen `prov-parkera-<plats>` finns i
/// tillståndsmappen (högst tio sekunder), och säger att den står här med filen
/// `prov-parkerad-<plats>`. Så går det att pröva vad som händer när en annan tråd kommer
/// medan den här står på ett bestämt ställe (låsordningen), utan att hoppas på tur.
#[cfg(test)]
fn prov_parkera(mapp: &Path, plats: &str) {
    let parkera = mapp.join(format!("prov-parkera-{plats}"));
    if !parkera.exists() {
        return;
    }
    let _ = std::fs::write(mapp.join(format!("prov-parkerad-{plats}")), b"");
    let start = Instant::now();
    while parkera.exists() && start.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn pagarfil(rot: &Path, pa: bool) {
    let fil = rot.join(PAGARFIL);
    if pa {
        if let Some(mapp) = fil.parent() {
            let _ = std::fs::create_dir_all(mapp);
        }
        let _ = std::fs::write(&fil, b"");
    } else {
        let _ = std::fs::remove_file(&fil);
    }
}

// `is_multiple_of` finns inte i de äldre Rust-versionerna på robotarna.
#[allow(unknown_lints, clippy::manual_is_multiple_of)]
fn tidstext(s: u64) -> String {
    if s >= 120 && s % 60 == 0 {
        format!("{} minuter", s / 60)
    } else {
        format!("{s} sekunder")
    }
}

/// systemd-enheten som det här programmet kör som, läst ur `/proc/self/cgroup` under `rot`
/// (t.ex. `0::/system.slice/robotd.service`). `None` = startat för hand. Namnet är bara ett
/// förslag: programmet kan ha startats inifrån en annan tjänst. Uppdateraren frågar därför
/// systemd om tjänstens huvudprocess är det här programmet innan tjänsten får röras.
pub fn systemd_enhet(rot: &Path) -> Option<String> {
    let text = std::fs::read_to_string(rot.join("proc/self/cgroup")).ok()?;
    text.lines().filter_map(|rad| rad.rsplit('/').next()).map(str::trim).find(|namn| namn.ends_with(".service") && namn.len() > ".service".len()).map(str::to_string)
}

/// Startar `fil --version` och ger det den skriver (högst `langst`).
fn fraga_version(fil: &Path, langst: Duration) -> Result<String, String> {
    // "Text file busy" (26): filen är nyss skriven, och en annan tråd som just startar ett annat
    // program kan under ett ögonblick ha ärvt den öppna filen. Det går över av sig självt.
    let mut forsok = 0;
    let mut barn = loop {
        match Command::new(fil).arg("--version").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            Ok(barn) => break barn,
            Err(e) if e.raw_os_error() == Some(26) && forsok < 20 => {
                forsok += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(e.to_string()),
        }
    };
    let start = Instant::now();
    loop {
        match barn.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if start.elapsed() > langst => {
                let _ = barn.kill();
                let _ = barn.wait();
                return Err("den svarade inte".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(30)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let mut ut = String::new();
    if let Some(mut o) = barn.stdout.take() {
        let _ = o.read_to_string(&mut ut);
    }
    let ut = ut.trim().to_string();
    if ut.is_empty() {
        return Err("den uppgav ingen version".into());
    }
    Ok(ut)
}

/// Lägger tillbaka den gamla programfilen på programmets plats. `Ok(false)` = den låg redan där.
fn ga_tillbaka(b: &Byte) -> Result<bool, String> {
    if sha256_hex(&b.mal).as_deref() == Some(b.gammal_sha256.as_str()) {
        return Ok(false);
    }
    if sha256_hex(&b.gammal).as_deref() != Some(b.gammal_sha256.as_str()) {
        return Err(format!("den sparade förra versionen {} finns inte kvar eller är skadad", b.gammal.display()));
    }
    // Aldrig skriva i filen på plats: en ny länk till den gamla filen, och sedan `rename`,
    // som byter i ett enda steg. Den gamla ligger kvar som .gammal.
    let tmp = bredvid(&b.mal, &format!("tillbaka-{}", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    if std::fs::hard_link(&b.gammal, &tmp).is_err() {
        std::fs::copy(&b.gammal, &tmp).map_err(|e| format!("{} går inte att kopiera: {e}", b.gammal.display()))?;
        if let Ok(f) = std::fs::File::open(&tmp) {
            let _ = f.sync_all();
        }
    }
    std::fs::rename(&tmp, &b.mal).map_err(|e| {
        let _ = std::fs::remove_file(&tmp);
        format!("{} går inte att byta: {e}", b.mal.display())
    })?;
    if let Some(mapp) = b.mal.parent() {
        synka_mapp(mapp);
    }
    Ok(true)
}

/// Gör klart en återgång som är bestämd (biljetten heter `.aterstalls`): lägger tillbaka
/// den gamla programfilen och skriver utfallet. Går att göra om hur många gånger som helst.
fn slutfor_atergang(fil: &Path, byte: &Byte) {
    let b = Biljett::vid(fil);
    // Läget kan vara skrivet av den nya versionen i en form som den här inte kan läsa: då är
    // det tomt, och utfallet skrivs i den här versionens form.
    let mut s = ladda(fil);
    // Hann den nya filen någonsin läggas på plats? Läget blir "väntar" först efter bytet, och
    // om strömmen bröts just där ligger den nya filen ändå på plats. Det antecknas i biljetten
    // innan något läggs tillbaka, så att en avbruten återgång som görs klar senare vet det
    // utan att behöva kunna läsa läget.
    const BYTT: &[u8] = b"bytt";
    let ny_pa_plats = sha256_hex(&byte.mal).as_deref() == Some(byte.ny_sha256.as_str());
    if ny_pa_plats && std::fs::write(&b.aterstalls, BYTT).is_ok() {
        if let Ok(f) = std::fs::File::open(&b.aterstalls) {
            let _ = f.sync_all();
        }
    }
    let antecknat = std::fs::read(&b.aterstalls).is_ok_and(|t| t.starts_with(BYTT));
    let bytt = ny_pa_plats || antecknat || s.lage.vantar() || matches!(s.lage, ProgramLage::GickTillbaka { .. });
    s.lage = match ga_tillbaka(byte) {
        Ok(_) if bytt => {
            s.avvisad = Some(byte.version.clone());
            ProgramLage::GickTillbaka {
                version: byte.version.clone(),
                fran: byte.fran.clone(),
                text: format!("Den nya versionen ({}) bekräftade inte inom {} att den fungerar. Roboten kör den förra versionen ({}) igen.", byte.version, tidstext(byte.tidsgrans_s), byte.fran),
            }
        }
        Ok(_) => ProgramLage::Misslyckad { version: byte.version.clone(), text: "Roboten startade om innan den nya versionen hann läggas på plats. Ingenting har ändrats på roboten.".into() },
        Err(t) => {
            // Den nya versionen blir kvar obekräftad: det ska gå att se också efter en omstart,
            // oavsett vad läget sedan skrivs om till.
            if let Err(fel) = skriv_sakert(&obekraftad_fil(fil), byte.ny_sha256.as_bytes()) {
                logga(&byte.mapp, &format!("{}: MARKERINGEN ATT VERSION {} INTE ÄR BEKRÄFTAD GICK INTE ATT SPARA: {fel}", byte.komponent, byte.version));
            }
            ProgramLage::Misslyckad {
                version: byte.version.clone(),
                text: format!("Den nya versionen ({}) bekräftade inte att den fungerar, och den förra gick inte att lägga tillbaka ({t}). Roboten har kvar den nya versionen. Kontakta Mapro.", byte.version),
            }
        }
    };
    logga(&byte.mapp, &format!("{}: återgången avgjord: {:?}", byte.komponent, s.lage));
    spara_om_det_gar(fil, &s);
    let _ = std::fs::remove_file(bredvid(&byte.mal, "ny"));
    let _ = std::fs::remove_file(&b.aterstalls);
    synka_mapp(&byte.mapp);
    pagarfil(&byte.rot, false);
}

/// Gör klart en bekräftelse som är bestämd (biljetten heter `.bekraftas`).
fn slutfor_bekraftelse(fil: &Path, byte: &Byte) {
    let b = Biljett::vid(fil);
    let mut s = ladda(fil);
    s.lage = ProgramLage::Klar { version: byte.version.clone(), fran: byte.fran.clone() };
    s.avvisad = None;
    logga(&byte.mapp, &format!("{}: version {} är bekräftad (förut {}).", byte.komponent, byte.version, byte.fran));
    spara_om_det_gar(fil, &s);
    pagarfil(&byte.rot, false);
    // Den sparade förra versionen är nu den som byttes ut; kopian från uppdateringen före behövs inte mer.
    let _ = std::fs::remove_file(aldre_kopia(&byte.gammal));
    let _ = std::fs::remove_file(obekraftad_fil(fil));
    let _ = std::fs::remove_file(&b.bekraftas);
    synka_mapp(&byte.mapp);
}

/// Utfallet är öppet (biljetten finns) men uppgifterna om bytet saknas eller går inte att läsa:
/// då går det varken att se vilken version som är den nya eller att lägga tillbaka den förra.
/// Det sägs högt i loggen och som läge, och biljetten tas bort, så att ingenting står kvar i
/// "väntar" med körningen spärrad. Programmet på plats rörs inte.
fn avgor_utan_uppgifter(fil: &Path, orsak: &str) {
    let b = Biljett::vid(fil);
    let Some(mapp) = fil.parent() else { return };
    logga(
        mapp,
        &format!(
            "UPPGIFTERNA OM BYTET AV ROBOTENS PROGRAM GÅR INTE ATT LÄSA ({}: {orsak}). Det går varken att bekräfta den nya versionen eller att gå tillbaka till den förra. Programmet på plats rörs inte.",
            bytesfil(fil).display()
        ),
    );
    let mut s = ladda(fil);
    let version = match &s.lage {
        ProgramLage::Pagar { version, .. } | ProgramLage::Vantar { version, .. } => version.clone(),
        _ => String::new(),
    };
    s.lage = ProgramLage::Misslyckad {
        version,
        text: "Uppgifterna om bytet av robotens program gick inte att läsa på roboten, så den nya versionen kan inte bekräftas och den förra kan inte läggas tillbaka av sig själv. Kontrollera vilken version roboten kör. Kontakta Mapro.".into(),
    };
    spara_om_det_gar(fil, &s);
    for f in [&b.vantar, &b.aterstalls] {
        let _ = std::fs::remove_file(f);
    }
    synka_mapp(mapp);
}

/// Texten för uppgifter om bytet som inte finns eller inte går att tolka.
fn orsak(post: &Bytepost) -> &str {
    match post {
        Bytepost::Otolkbar(t) => t,
        _ => "filen finns inte",
    }
}

/// Det övervakaren kör när tiden gått ut (`robotd --aterstall-om-obekraftad TILLSTÅNDSFIL`,
/// ur den GAMLA programfilen): har den nya versionen inte bekräftat läggs den gamla tillbaka
/// och tjänsten startas om. Är utfallet redan avgjort städas bara klockan bort. Ger `true`
/// om roboten gick tillbaka.
///
/// Allt den behöver står i uppgifterna om bytet, som samma programfil skrev före bytet. Läget
/// (som den nya versionen kan ha skrivit om i en annan form) behövs inte för att gå tillbaka.
pub fn aterstall_om_obekraftad(fil: &Path) -> bool {
    let b = Biljett::vid(fil);
    let byte = match ladda_byte(fil) {
        Bytepost::Finns(byte) => byte,
        post => {
            // Utan uppgifterna vet övervakaren inte ens vilket program den vaktar. En bestämd
            // bekräftelse (`.bekraftas`) lämnas åt den nya versionen, som gör klart den själv.
            let reserv = Overvakare::for_tillstandsfil(fil);
            if b.vantar.exists() || b.aterstalls.exists() {
                avgor_utan_uppgifter(fil, orsak(&post));
                pagarfil(&reserv.rot, false);
            }
            if !b.bekraftas.exists() {
                reserv.avrusta();
            }
            return false;
        }
    };
    let overvakare = byte.overvakare();
    if b.bekraftas.exists() {
        // Den nya versionen hann bestämma att den är frisk: gör klart det åt den.
        slutfor_bekraftelse(fil, &byte);
    } else {
        if b.vantar.exists() {
            // Bara en kan lyckas: den nya versionens bekräftelse byter namn på samma fil.
            let _ = std::fs::rename(&b.vantar, &b.aterstalls);
        }
        if b.aterstalls.exists() {
            slutfor_atergang(fil, &byte);
            if let Err(t) = overvakare.starta_om(&byte.enhet) {
                logga(&byte.mapp, &format!("{}: tjänsten {} gick inte att starta om: {t}", byte.komponent, byte.enhet));
            }
            overvakare.avrusta();
            return true;
        }
    }
    // Redan avgjort (bekräftat, eller återställt av någon annan): klockan behövs inte längre.
    overvakare.avrusta();
    false
}

/// En pågående hämtning av programfilen: när den senast ska vara klar, och varför den avbröts.
struct Hamtning {
    senast: Instant,
    /// Senaste gången spärrarna sågs över.
    sparrar_sedda: std::cell::Cell<Instant>,
    /// Orsaken, när hämtningen avbrutits härifrån (inte av ett nätfel).
    avbruten: std::cell::RefCell<Option<String>>,
}

impl Hamtning {
    fn ny() -> Hamtning {
        Hamtning { senast: Instant::now() + HAMTNING_LANGST, sparrar_sedda: std::cell::Cell::new(Instant::now()), avbruten: Default::default() }
    }

    /// Tiden som är kvar. `None` = tiden är ute.
    fn kvar(&self) -> Option<Duration> {
        self.senast.checked_duration_since(Instant::now()).filter(|k| !k.is_zero())
    }

    /// Avbryter hämtningen med `orsak`. Felet som ges tillbaka går inte vidare till nästa källa.
    fn avbryt(&self, orsak: String) -> Fel {
        self.avbruten.borrow_mut().get_or_insert(orsak);
        Fel::Fil("hämtningen avbröts".into())
    }

    fn for_lang_tid(&self) -> Fel {
        self.avbryt(format!("Hämtningen av den nya versionen tog för lång tid (mer än {}) och avbröts.", tidstext(HAMTNING_LANGST.as_secs())))
    }
}

struct Inre {
    sparat: Sparat,
    /// Uppgifterna om bytet som väntar på att avgöras (den nya versionens kontroll läser dem).
    byte: Option<Byte>,
    bild: Bild,
    bild_nar: Option<Instant>,
    /// Det senaste erbjudandet (efter en sökning).
    erbjudande: Option<Erbjudande<Version>>,
    /// Antal order (sök, uppdatera) som trådens arbete är klart med.
    klara: u64,
    /// Sedan när den nya versionen varit frisk utan avbrott.
    frisk_sedan: Option<Instant>,
    /// Senaste provet av styrporten.
    port: Option<(Instant, bool)>,
    /// robotd:s senaste egna kontroll (när, och orsaken om den inte gick igenom).
    egen: Option<(Instant, Option<String>)>,
}

enum Order {
    Sok,
    Uppdatera(String),
}

struct Delat {
    inre: Mutex<Inre>,
    inst: Installning,
    fil: PathBuf,
    /// Det här är den nya versionen, och den har inte bekräftat än.
    vantar_som_ny: AtomicBool,
    /// robotd ska avsluta sig (den nya versionen ligger på plats, eller så har roboten gått tillbaka).
    avsluta: AtomicBool,
    /// Uppdateraren finns inte längre (robotd håller på att avslutas): en uppdatering som
    /// pågår i tråden går inte vidare till nästa steg och skriver ingenting mer.
    slut: AtomicBool,
    forutsattningar: Mutex<Option<(Instant, Vec<String>)>>,
    skrivprov: Mutex<Option<(Instant, Vec<String>)>>,
    /// En sökning ligger redan i kö: fler läggs inte till.
    sok_vantar: AtomicBool,
    /// När programmet startade (den nya versionen väntar sedan dess på att bekräftas).
    startad: Instant,
    /// Är tjänsten (`inst.enhet`) verkligen robotens egen? `None` = inte kontrollerat än,
    /// `Some(Err)` = nej, med orsaken. Se [`Delat::kontrollera_tjansten`].
    tjanst: Mutex<Option<Result<(), String>>>,
    /// Det här är en ny version som aldrig bekräftades, och den förra gick inte att lägga
    /// tillbaka. robotd:s egen kontroll görs då om hela tiden (se [`Delat::bevaka`]).
    obekraftad: AtomicBool,
    /// robotd:s egen kontroll underkänner den obekräftade versionen: körningen är spärrad.
    underkand: AtomicBool,
    /// Körningen är spärrad oavsett den egna kontrollen: markeringen för en obekräftad version
    /// gick inte att skriva eller läsa, eller programmet som kör gick inte att läsa. Det går då
    /// inte att veta att spärren får släppas (den ska aldrig gå öppen på ett fel).
    sparr_fast: AtomicBool,
}

/// Uppdateringen av robotens eget program. Skapas en gång av robotd.
pub struct Programuppdaterare {
    delat: Arc<Delat>,
    tx: mpsc::Sender<Order>,
}

/// Hur trådens del av en uppdatering slutade.
enum Slut {
    /// Den nya filen ligger på plats och robotd ska avsluta sig.
    Bytt,
    /// Bara i prov: "strömmen bröts" på ett bestämt ställe.
    #[cfg_attr(not(test), allow(dead_code))]
    Dog,
}

fn orort(text: String) -> String {
    if text.contains("Ingenting har ändrats") {
        text
    } else {
        format!("{text} Ingenting har ändrats på roboten.")
    }
}

impl Delat {
    /// Ändrar det som står i minnet och ger en kopia av läget att spara. Sparningen görs sedan
    /// UTANFÖR låset: skrivningen väntar på minneskortet (fsync), och huvudloopen tar samma lås
    /// vid varje styrkommando (`sparrar_korning`). Bara uppdateringens tråd sparar, så
    /// ordningen mellan sparningarna är ändå given.
    fn andra(&self, andra: impl FnOnce(&mut Inre)) -> Sparat {
        let mut i = self.inre.lock().unwrap();
        andra(&mut i);
        i.sparat.clone()
    }

    fn steg(&self, version: Version, steg: u8, text: &str, procent: Option<u8>, pa_disk: bool) {
        let s = self.andra(|i| i.sparat.lage = ProgramLage::Pagar { version: version.to_string(), steg, steg_antal: STEG_ANTAL, text: text.to_string(), procent });
        if pa_disk && !self.slut.load(Ordering::SeqCst) {
            spara_om_det_gar(&self.fil, &s);
        }
    }

    /// Den senaste lägesbilden om den är färsk.
    fn bild(&self) -> Option<Bild> {
        let i = self.inre.lock().unwrap();
        i.bild_nar.filter(|n| n.elapsed() <= BILD_FARSK).map(|_| i.bild.clone())
    }

    fn har(&self) -> Version {
        Version::tolka(&self.inst.version).unwrap_or(Version::NOLL)
    }

    fn systemctl_finns(&self) -> bool {
        let p = &self.inst.systemctl;
        if p.components().count() > 1 {
            p.is_file()
        } else {
            super::flash::finns_i_path(&p.to_string_lossy())
        }
    }

    /// Kontrollerar att tjänsten som programmet säger sig köra i (`inst.enhet`, läst ur
    /// `/proc/self/cgroup`) verkligen är robotens egen: systemd ska säga att tjänstens
    /// huvudprocess är just det här programmet, och att den startar om programmet varje gång det
    /// slutar (`Restart=always`). Återgången dödar och startar om tjänsten, och
    /// i cgroup står också en tjänst som programmet bara har startats inifrån (för hand över
    /// SSH utan egen session står där `ssh.service`). Anropas från uppdateringens tråd (den
    /// frågar systemctl): när robotd startat, vid varje sökning och alltid när en uppdatering
    /// börjar. Ett nej är alltså inte för evigt (systemd kan ha svarat fel just då).
    fn kontrollera_tjansten(&self) {
        let Some(enhet) = self.inst.enhet.as_deref() else { return };
        let o = Overvakare { systemctl: self.inst.systemctl.clone(), rot: self.inst.rot.clone(), komponent: self.inst.komponent.clone(), logg: self.inst.mapp.join("program.log") };
        let jag = std::process::id();
        let (huvud, omstart) = o.huvudprocess_och_omstart(enhet);
        let svar = match huvud {
            Some(pid) if pid == jag => Ok(()),
            Some(pid) => Err(format!("Robotens program är inte huvudprocessen i tjänsten {enhet} (systemd säger process {pid}, programmet är process {jag}), så tjänsten får inte startas om härifrån. Kontakta Mapro.")),
            None => Err(format!("systemd säger inte vilken huvudprocess tjänsten {enhet} har, så det går inte att se att den är robotens egen. Kontakta Mapro.")),
        }
        // Bytet bygger på att systemd startar programmet igen när det avslutar sig (granskningen
        // 2026-12-04b, fynd 2). Med t.ex. Restart=on-failure blir tjänsten stoppad efter det
        // vanliga avslutet: den nya versionen startar aldrig, och övervakaren startar inte en
        // stoppad tjänst (lägesbytet), så roboten blir utan program.
        .and_then(|()| match omstart.as_deref() {
            Some("always") => Ok(()),
            Some(annat) => Err(format!("Tjänsten {enhet} startar inte om robotens program varje gång det slutar (systemd säger Restart={annat}, det ska vara Restart=always), så den nya versionen skulle inte starta. Kontakta Mapro.")),
            None => Err(format!("systemd säger inte om tjänsten {enhet} startar om robotens program när det slutar (det ska vara Restart=always). Kontakta Mapro.")),
        });
        // Aldrig två lås samtidigt: statusen (huvudloopen) tar låset om de fasta hindren och
        // läser sedan svaret här (granskningen 2026-12-04b, fynd 1: med låsen i olika ordning
        // låste trådarna varandra för alltid). Svaret skrivs, låset släpps, och först sedan
        // glöms de sparade hindren.
        let andrat = {
            let mut t = self.tjanst.lock().unwrap();
            let andrat = *t != Some(svar.clone());
            if andrat {
                if let Err(text) = &svar {
                    logga(&self.inst.mapp, &format!("{}: {text}", self.inst.komponent));
                }
                *t = Some(svar);
            }
            andrat
        };
        if andrat {
            #[cfg(test)]
            prov_parkera(&self.inst.mapp, "tjanstkontrollen");
            *self.forutsattningar.lock().unwrap() = None;
        }
    }

    /// Det som hindrar en uppdatering oavsett hur roboten står: fel sorts dator, ingen tjänst
    /// som startar om programmet, eller att det inte går att skriva där det behövs.
    fn fasta_hinder(&self) -> Vec<String> {
        self.fasta_hinder_med(false)
    }

    /// Som [`Self::fasta_hinder`]; med `prova_nu` görs skrivprovet om oavsett hur färskt det är.
    ///
    /// Inget lås hålls medan hindren tas fram, och aldrig två lås samtidigt (granskningen
    /// 2026-12-04b, fynd 1 och 5): statusen från huvudloopen ska varken kunna låsa sig mot
    /// kontrollen av tjänsten eller vänta på minneskortet medan skrivprovet görs.
    fn fasta_hinder_med(&self, prova_nu: bool) -> Vec<String> {
        if !prova_nu {
            if let Some((nar, h)) = &*self.forutsattningar.lock().unwrap() {
                if nar.elapsed() < FORUTSATTNINGAR_GALLER {
                    return h.clone();
                }
            }
        }
        let tjanst = self.tjanst.lock().unwrap().clone();
        let mut h = Vec::new();
        if self.inst.plattform.is_none() {
            h.push(TEXT_INGEN_PLATTFORM.to_string());
        }
        if self.inst.enhet.is_none() {
            h.push(TEXT_INGEN_TJANST.to_string());
        } else if !self.systemctl_finns() {
            h.push("systemctl finns inte på roboten, så den nya versionen går inte att övervaka. Kontakta Mapro.".into());
        } else if let Some(Err(text)) = &tjanst {
            h.push(text.clone());
        }
        let malmapp = match self.inst.malfil.as_deref().and_then(|m| m.parent().map(|p| (m, p))) {
            None => {
                h.push("Roboten kan inte avgöra var dess eget program ligger. Kontakta Mapro.".into());
                None
            }
            Some((mal, _)) if !mal.is_file() => {
                h.push(format!("Robotens program {} finns inte där det startades. Kontakta Mapro.", mal.display()));
                None
            }
            Some((_, mapp)) => Some(mapp),
        };
        // Går det att skriva där det behövs? Provet skriver en fil, så det görs sällan, och bara
        // när det begärs (`prova_nu`, från uppdateringens tråd, som också förnyar det när det
        // blivit gammalt). Den som bara frågar efter statusen får det senaste svaret.
        let skriv = if prova_nu {
            // Provet skriver en fil (och väntar på minneskortet): aldrig från huvudloopens
            // tråd, som frågar efter statusen, och utan att något lås hålls under tiden.
            #[cfg(test)]
            assert_eq!(std::thread::current().name(), Some("programuppdatering"), "skrivprovet ska bara göras i uppdateringens tråd");
            #[cfg(test)]
            prov_parkera(&self.inst.mapp, "skrivprovet");
            let skrivbar = |mapp: &Path| {
                let prov = mapp.join(format!(".robotprogram-skrivprov-{}", std::process::id()));
                let gick = std::fs::create_dir_all(mapp).and_then(|()| std::fs::write(&prov, b"")).is_ok();
                let _ = std::fs::remove_file(&prov);
                gick
            };
            let mut hinder = Vec::new();
            if malmapp.is_some_and(|m| !skrivbar(m)) {
                hinder.push(format!("Robotens program får inte skriva i {} (det ska köra som root). Kontakta Mapro.", malmapp.unwrap_or(Path::new("")).display()));
            }
            if !skrivbar(&self.inst.mapp) {
                hinder.push(format!("Robotens program får inte skriva i {}. Kontakta Mapro.", self.inst.mapp.display()));
            }
            *self.skrivprov.lock().unwrap() = Some((Instant::now(), hinder.clone()));
            hinder
        } else {
            self.skrivprov.lock().unwrap().as_ref().map(|(_, hinder)| hinder.clone()).unwrap_or_default()
        };
        h.extend(skriv);
        *self.forutsattningar.lock().unwrap() = Some((Instant::now(), h.clone()));
        h
    }

    /// Får uppdateringen fortsätta? `Err` med orsaken om programmet håller på att avslutas,
    /// något hindrar (föraren har slagit på AKTIVERA …) eller lägesbilden inte är färsk.
    fn redo(&self) -> Result<Bild, String> {
        if self.slut.load(Ordering::SeqCst) {
            return Err(orort("Robotens program avslutades under uppdateringen.".into()));
        }
        let hinder = self.alla_hinder();
        if !hinder.is_empty() {
            return Err(orort(format!("Roboten är inte redo: {}", hinder.join(" "))));
        }
        self.bild().ok_or_else(|| orort("Roboten har inget färskt besked om sitt läge.".into()))
    }

    /// Får hämtningen fortsätta? Ses över mellan varje bit av filen: tiden, att programmet inte
    /// håller på att avslutas, och (två gånger i sekunden) spärrarna.
    fn hamtningen_far_fortsatta(&self, h: &Hamtning) -> Result<(), Fel> {
        if h.avbruten.borrow().is_some() {
            return Err(Fel::Fil("hämtningen avbröts".into()));
        }
        if self.slut.load(Ordering::SeqCst) {
            return Err(h.avbryt(orort("Robotens program avslutades under uppdateringen.".into())));
        }
        if h.kvar().is_none() {
            return Err(h.for_lang_tid());
        }
        if h.sparrar_sedda.get().elapsed() >= Duration::from_millis(500) {
            h.sparrar_sedda.set(Instant::now());
            self.redo().map_err(|t| h.avbryt(t))?;
        }
        Ok(())
    }

    /// Förnyar provet av att det går att skriva, när det saknas eller har blivit gammalt.
    /// Anropas från uppdateringens tråd.
    fn fornya_skrivprovet(&self) {
        let gammalt = self.skrivprov.lock().unwrap().as_ref().is_none_or(|(nar, _)| nar.elapsed() >= SKRIVPROV_GALLER);
        if gammalt && !self.vantar_som_ny.load(Ordering::SeqCst) {
            self.fasta_hinder_med(true);
        }
    }

    /// Allt som hindrar just nu.
    fn alla_hinder(&self) -> Vec<String> {
        let Some(bild) = self.bild() else { return vec!["Roboten har inget färskt besked om sitt läge. Försök igen om en stund.".into()] };
        let mut hinder = bild.sparrar;
        hinder.extend(self.fasta_hinder());
        hinder
    }

    /// Hämtar listan, kontrollerar signatur och färskhet (samma minne som firmwarens).
    fn hamta_lista(&self) -> Result<(Manifest, String), Fel> {
        let b = beskrivning::fran_nagon(&beskrivning::kallor(&self.inst.kalla), |kalla| {
            let svar = http().get(&format!("{kalla}{MANIFESTFIL}")).call().map_err(natfel)?;
            let mut b = Vec::new();
            svar.into_reader().take(beskrivning::STORSTA_BESKRIVNING + 1).read_to_end(&mut b).map_err(|e| Fel::Nat(e.to_string()))?;
            if b.len() as u64 > beskrivning::STORSTA_BESKRIVNING {
                return Err(Fel::Kuvert);
            }
            Ok(b)
        })?;
        let manifest = beskrivning::oppna_kuvert(&b, &godkanda_nycklar())?;
        let farskhet = beskrivning::granska_farskhet(&manifest, Some(&self.inst.mapp.join("sett.json")), chrono::Utc::now())?;
        Ok((manifest, farskhet.skapad))
    }

    /// Kraven i listan mot det som finns på roboten. Utöver komponenterna i robotens register
    /// kan ett krav gälla `firmware` (styrkortets version).
    fn ouppfyllda_krav(&self, kraver: &BTreeMap<String, String>) -> Vec<String> {
        let mut finns = super::installerat(&super::Installning { mapp: self.inst.mapp.clone(), rot: self.inst.rot.clone(), ..Default::default() });
        let kort = self.bild().and_then(|b| b.kortversion);
        finns.insert(crate::firmware::KOMPONENT.into(), kort.map_or(Installerat::Okand, Installerat::Version));
        let mut ut = Vec::new();
        for (komponent, lagst) in kraver {
            let text = match finns.get(komponent) {
                Some(Installerat::Saknas) => continue,
                Some(Installerat::Version(v)) => match beskrivning::jamfor_versioner(v, lagst) {
                    Some(std::cmp::Ordering::Less) => format!("{komponent} på roboten är version {v}, det nya programmet kräver minst {lagst}"),
                    Some(_) => continue,
                    None => format!("{komponent} har en version som inte går att jämföra ({v} mot {lagst})"),
                },
                Some(Installerat::Okand) => format!("det nya programmet kräver {komponent} minst {lagst}, och robotens version är inte känd"),
                None => format!("det nya programmet kräver {komponent} minst {lagst}, som den här roboten inte känner till"),
            };
            ut.push(text);
        }
        ut
    }

    fn sok(&self) {
        {
            let mut i = self.inre.lock().unwrap();
            if i.sparat.lage.pagar() || i.sparat.lage.vantar() {
                return;
            }
            i.sparat.lage = ProgramLage::Soker;
            i.erbjudande = None;
        }
        let (lage, erbjudande, datum) = self.sok_inre();
        let s = self.andra(|i| {
            i.erbjudande = erbjudande;
            if let Some(d) = datum {
                i.sparat.listans_datum = d;
            }
            i.sparat.lage = lage;
        });
        spara_om_det_gar(&self.fil, &s);
    }

    fn sok_inre(&self) -> (ProgramLage, Option<Erbjudande<Version>>, Option<String>) {
        let hinder = |text: String, datum| (ProgramLage::Hinder { text }, None, datum);
        let Some(plattform) = self.inst.plattform.as_deref() else { return hinder(TEXT_INGEN_PLATTFORM.into(), None) };
        let (manifest, datum) = match self.hamta_lista() {
            Ok(m) => m,
            Err(e) => return hinder(felfras(&e), None),
        };
        let datum = Some(datum);
        let Some(paket) = manifest.paket.get(&self.inst.komponent) else { return (ProgramLage::Aktuell, None, datum) };
        let Some(version) = Version::tolka(&paket.version) else { return hinder(felfras(&Fel::Manifest(format!("obegriplig version: {}", paket.version))), datum) };
        // Aldrig bakåt. En version utan byggnummer räknas som äldre än allt i listan.
        let har = self.har().att_jamfora();
        if version <= har {
            return (ProgramLage::Aktuell, None, datum);
        }
        if !paket.filer.contains_key(plattform) {
            return hinder(format!("Version {version} av robotens program finns på servern, men den finns inte för den här robotens dator ({plattform}). Kontakta Mapro."), datum);
        }
        match manifest.nyare(&self.inst.komponent, plattform, har, Version::tolka) {
            Err(e) => hinder(felfras(&e), datum),
            Ok(None) => (ProgramLage::Aktuell, None, datum),
            Ok(Some(e)) => {
                let krav = self.ouppfyllda_krav(&e.kraver);
                if krav.is_empty() {
                    (ProgramLage::NyFinns { version: e.version.to_string(), nyheter: e.nyheter.clone() }, Some(e), datum)
                } else {
                    hinder(format!("Version {} av robotens program finns, men roboten måste först uppdateras av Mapro: {}.", e.version, krav.join("; ")), datum)
                }
            }
        }
    }

    /// Hämtar `adress` till `mal`, högst `storlek` byte. Hela hämtningen har en tidsgräns
    /// (`h`), och mellan varje bit ses det över att den får fortsätta: en källa som lämnar
    /// filen hur sakta som helst ska inte hålla uppdateringen igång.
    fn hamta_fil(&self, adress: &str, mal: &Path, storlek: u64, version: Version, h: &Hamtning) -> Result<(), Fel> {
        self.hamtningen_far_fortsatta(h)?;
        // (En läsning som står helt still bryts som förut efter 30 s av `http()`, och räknas
        // som ett nätfel: då provas nästa källa, om tiden och spärrarna medger det.)
        let svar = http().get(adress).call().map_err(natfel)?;
        let mut las = svar.into_reader();
        let mut fil = std::fs::File::create(mal).map_err(|e| Fel::Fil(e.to_string()))?;
        // Små bitar, så att spärrarna ses över ofta också över en långsam länk.
        let mut bit = vec![0u8; 16 * 1024];
        let (mut summa, mut visat) = (0u64, 101u8);
        loop {
            self.hamtningen_far_fortsatta(h)?;
            let n = match las.read(&mut bit) {
                Ok(n) => n,
                Err(_) if h.kvar().is_none() => return Err(h.for_lang_tid()),
                Err(e) => return Err(Fel::Nat(e.to_string())),
            };
            if n == 0 {
                break;
            }
            summa += n as u64;
            if summa > storlek {
                return Err(Fel::Storlek);
            }
            fil.write_all(&bit[..n]).map_err(|e| Fel::Fil(e.to_string()))?;
            let procent = (summa * 100 / storlek.max(1)) as u8;
            if procent != visat {
                visat = procent;
                self.steg(version, 2, "Hämtar den nya versionen från servern", Some(procent), false);
            }
        }
        fil.sync_all().map_err(|e| Fel::Fil(e.to_string()))
    }

    /// Hämtar programfilen i erbjudandet från `kalla` till `mal`. Har programmet en nyckel
    /// hämtas den krypterade kopian (`<fil>.krypt`) och öppnas; filen kontrolleras sedan mot
    /// listan som vanligt.
    fn hamta_program(&self, kalla: &str, e: &Erbjudande<Version>, mal: &Path, h: &Hamtning) -> Result<(), Fel> {
        let Some(nyckel) = self.inst.nyckel else {
            return self.hamta_fil(&format!("{kalla}{}", e.fil), mal, e.storlek, e.version, h);
        };
        let krypterad = bredvid(mal, beskrivning::KRYPTERAD.trim_start_matches('.'));
        let resultat = self.hamta_fil(&format!("{kalla}{}{}", e.fil, beskrivning::KRYPTERAD), &krypterad, e.storlek + beskrivning::KRYPT_TILLAGG, e.version, h).and_then(|()| {
            let data = std::fs::read(&krypterad).map_err(|e| Fel::Fil(e.to_string()))?;
            let klar = beskrivning::dekryptera(&nyckel, &data)?;
            let mut fil = std::fs::File::create(mal).map_err(|e| Fel::Fil(e.to_string()))?;
            fil.write_all(&klar).and_then(|()| fil.sync_all()).map_err(|e| Fel::Fil(e.to_string()))
        });
        let _ = std::fs::remove_file(&krypterad);
        resultat
    }

    /// Steg 2–4: hämtar filen och kontrollerar den, utan att röra något på roboten.
    fn hamta_och_kontrollera(&self, e: &Erbjudande<Version>, plattform: &str, fil: &Path) -> Result<(), String> {
        let version = e.version;
        self.steg(version, 2, "Hämtar den nya versionen från servern", Some(0), true);
        let h = Hamtning::ny();
        let hamtat = beskrivning::fran_nagon(&beskrivning::kallor(&self.inst.kalla), |kalla| self.hamta_program(kalla, e, fil, &h));
        // Avbruten härifrån (tiden, en spärr, programmet avslutas): det är orsaken, inte nätet.
        if let Some(orsak) = h.avbruten.take() {
            return Err(orsak);
        }
        hamtat.map_err(|f| felfras(&f))?;
        self.steg(version, 3, "Kontrollerar filen", None, true);
        beskrivning::kontrollera_fil(fil, e.storlek, &e.sha256).map_err(|f| felfras(&f))?;
        crate::program::kontrollera_elf(fil, plattform).map_err(|t| format!("Filen från servern går inte att använda: {t}."))?;
        const PROVBYGGE: &str = "Filen från servern är ett provbygge (byggt med provnyckeln) och installeras inte.";
        if !crate::PROVBYGGE && crate::program::ar_provbygge(fil).map_err(|e| format!("Den hämtade filen går inte att läsa: {e}."))? {
            return Err(PROVBYGGE.into());
        }
        self.steg(version, 4, "Provstartar den nya versionen", None, true);
        std::fs::set_permissions(fil, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|e| format!("Den hämtade filen går inte att göra körbar: {e}."))?;
        let svar = fraga_version(fil, Duration::from_secs(15)).map_err(|t| format!("Den nya versionen gick inte att starta på roboten ({t})."))?;
        let mut ord = svar.split_whitespace();
        let uppger = ord.next().unwrap_or_default();
        if uppger != version.to_string() {
            return Err(format!("Den nya versionen uppger version {uppger}, inte {version}."));
        }
        if !crate::PROVBYGGE && ord.any(|o| o == "PROVBYGGE") {
            return Err(PROVBYGGE.into());
        }
        Ok(())
    }

    fn uppdatera(&self, onskad: &str) {
        let Some(version) = Version::tolka(onskad) else { return };
        let s = {
            let mut i = self.inre.lock().unwrap();
            if i.sparat.lage.pagar() || i.sparat.lage.vantar() {
                return;
            }
            i.sparat.lage = ProgramLage::Pagar { version: version.to_string(), steg: 1, steg_antal: STEG_ANTAL, text: "Kontrollerar att roboten står still och är redo".into(), procent: None };
            i.sparat.clone()
        };
        spara_om_det_gar(&self.fil, &s);
        pagarfil(&self.inst.rot, true);
        logga(&self.inst.mapp, &format!("{}: uppdateringen till {version} börjar (nu {}).", self.inst.komponent, self.inst.version));
        match self.uppdatera_inre(version) {
            Ok(Slut::Bytt) => logga(&self.inst.mapp, &format!("{}: version {version} ligger på plats. Programmet avslutas så att den startar.", self.inst.komponent)),
            Ok(Slut::Dog) => {}
            // Uppdateraren är borta: ingenting har bytts, och tillståndet tillhör den som startar härnäst.
            Err(_) if self.slut.load(Ordering::SeqCst) => {}
            Err(text) => {
                logga(&self.inst.mapp, &format!("{}: uppdateringen till {version} blev inte av: {text}", self.inst.komponent));
                let s = self.andra(|i| {
                    i.erbjudande = None;
                    i.sparat.lage = ProgramLage::Misslyckad { version: version.to_string(), text };
                });
                spara_om_det_gar(&self.fil, &s);
                pagarfil(&self.inst.rot, false);
            }
        }
    }

    fn uppdatera_inre(&self, version: Version) -> Result<Slut, String> {
        let inst = &self.inst;

        // 1. Spärrarna (med ett färskt prov av att tjänsten är robotens egen och att det går
        //    att skriva där det behövs), och listan en gång till (den kan ha bytts sedan sökningen).
        self.kontrollera_tjansten();
        self.fasta_hinder_med(true);
        self.redo()?;
        let plattform = inst.plattform.clone().ok_or_else(|| orort(TEXT_INGEN_PLATTFORM.into()))?;
        let mal = inst.malfil.clone().ok_or_else(|| orort("Roboten kan inte avgöra var dess eget program ligger.".into()))?;
        let enhet = inst.enhet.clone().ok_or_else(|| orort(TEXT_INGEN_TJANST.into()))?;
        let (manifest, datum) = self.hamta_lista().map_err(|e| orort(felfras(&e)))?;
        self.inre.lock().unwrap().sparat.listans_datum = datum;
        let e = match manifest.nyare(&inst.komponent, &plattform, self.har().att_jamfora(), Version::tolka) {
            Ok(Some(e)) if e.version == version => e,
            Ok(Some(e)) => return Err(orort(format!("Servern erbjuder nu version {}, inte {version}. Sök igen.", e.version))),
            Ok(None) => return Err(orort(format!("Servern erbjuder inte längre version {version} för den här roboten. Sök igen."))),
            Err(f) => return Err(orort(felfras(&f))),
        };
        let krav = self.ouppfyllda_krav(&e.kraver);
        if !krav.is_empty() {
            return Err(orort(format!("Roboten måste först uppdateras av Mapro: {}.", krav.join("; "))));
        }

        // 2–4. Filen: hämtas, kontrolleras och provstartas i tillståndsmappen.
        let hamtat = inst.mapp.join("program-hamtat").join(&inst.komponent);
        let _ = std::fs::remove_dir_all(&hamtat);
        std::fs::create_dir_all(&hamtat).map_err(|e| orort(format!("Mappen {} går inte att skapa: {e}.", hamtat.display())))?;
        let fil = hamtat.join(&e.fil);
        let stada = || {
            let _ = std::fs::remove_dir_all(&hamtat);
        };
        if let Err(text) = self.hamta_och_kontrollera(&e, &plattform, &fil) {
            stada();
            return Err(orort(text));
        }

        // 5. Roboten ska fortfarande stå still. Sedan förbereds bytet så att det går att
        //    ångra: den nya filen bredvid programmet, den gamla sparad, tillståndet på disken
        //    och övervakaren igång. Först därefter rörs programmet.
        let bild = self.redo().inspect_err(|_| stada())?;
        // Läget ska gå att skriva: efter bytet ska utfallet kunna sägas där.
        let s = self.andra(|i| i.sparat.lage = ProgramLage::Pagar { version: version.to_string(), steg: 5, steg_antal: STEG_ANTAL, text: "Sparar den förra versionen och startar övervakningen".into(), procent: None });
        if let Err(t) = spara(&self.fil, &s) {
            stada();
            return Err(orort(format!("Tillståndet gick inte att spara ({t}).")));
        }
        let (ny, gammal) = (bredvid(&mal, "ny"), bredvid(&mal, "gammal"));
        let b = Biljett::vid(&self.fil);
        let overvakare = Overvakare { systemctl: inst.systemctl.clone(), rot: inst.rot.clone(), komponent: inst.komponent.clone(), logg: inst.mapp.join("program.log") };
        let forra = aldre_kopia(&gammal);
        let angra = |d: &Delat, text: String| -> String {
            let borta = overvakare.avrusta();
            // Inga uppgifter om ett byte som inte blev av.
            for f in [&b.vantar, &ny, &bytesfil(&d.fil)] {
                let _ = std::fs::remove_file(f);
            }
            // Den sparade förra versionen ska vara den som låg där före försöket (för den som
            // måste gå tillbaka för hand), inte en kopia av programmet som kör. Bara när
            // övervakaren bevisligen är borta: den kör filen med det namnet.
            if borta {
                let _ = std::fs::remove_file(&gammal);
                if forra.exists() {
                    let _ = std::fs::rename(&forra, &gammal);
                }
            }
            if let Some(mapp) = gammal.parent() {
                synka_mapp(mapp);
            }
            let _ = std::fs::remove_dir_all(&hamtat);
            synka_mapp(&d.inst.mapp);
            orort(text)
        };
        let forbered = || -> Result<Byte, String> {
            let _ = std::fs::remove_file(&ny);
            std::fs::copy(&fil, &ny).map_err(|e| format!("Den nya versionen gick inte att lägga bredvid programmet ({e})."))?;
            std::fs::set_permissions(&ny, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|e| format!("Den nya versionen gick inte att göra körbar ({e})."))?;
            std::fs::File::open(&ny).and_then(|f| f.sync_all()).map_err(|e| format!("Den nya versionen gick inte att spara ({e})."))?;
            beskrivning::kontrollera_fil(&ny, e.storlek, &e.sha256).map_err(|f| felfras(&f))?;
            // Den gamla: en hård länk, så att samma fil finns kvar under ett annat namn när
            // den nya byts in. (På ett filsystem utan länkar: en kopia.) En sparad version från
            // uppdateringen före ställs undan, och läggs tillbaka om det här försöket ångras.
            if gammal.exists() {
                let bara_en_kopia = forra.exists() && sha256_hex(&gammal).is_some_and(|g| sha256_hex(&mal).as_deref() == Some(g.as_str()));
                if bara_en_kopia {
                    // Ett avbrutet försök (där övervakaren inte gick att ta bort) lämnade den
                    // verkliga förra versionen undanställd som `.forra`, och `.gammal` är bara en
                    // kopia av programmet som kör: `.forra` behålls (granskningen 2026-12-04b, fynd 8).
                    std::fs::remove_file(&gammal).map_err(|e| format!("Den äldre sparade versionen gick inte att ställa undan ({e})."))?;
                } else {
                    std::fs::rename(&gammal, &forra).map_err(|e| format!("Den äldre sparade versionen gick inte att ställa undan ({e})."))?;
                }
            }
            if std::fs::hard_link(&mal, &gammal).is_err() {
                std::fs::copy(&mal, &gammal).map_err(|e| format!("Den förra versionen gick inte att spara ({e})."))?;
                std::fs::File::open(&gammal).and_then(|f| f.sync_all()).map_err(|e| format!("Den förra versionen gick inte att spara ({e})."))?;
            }
            let gammal_sha256 = sha256_hex(&gammal).ok_or("Den sparade förra versionen går inte att läsa.")?;
            if sha256_hex(&mal).as_deref() != Some(gammal_sha256.as_str()) {
                return Err("Den sparade förra versionen är inte lik programmet på plats.".into());
            }
            // (Programfilen kan ha bytts sedan provet ovan.)
            if sha256_hex(&inst.korande).as_deref() != Some(gammal_sha256.as_str()) {
                return Err(TEXT_ANNAT_PROGRAM_PA_PLATS.into());
            }
            Ok(Byte {
                version: version.to_string(),
                fran: inst.version.clone(),
                mal: mal.clone(),
                gammal: gammal.clone(),
                ny_sha256: hex(&e.sha256),
                gammal_sha256,
                kort_svarade: bild.kort_svarar,
                tidsgrans_s: inst.tidsgrans.as_secs().max(1),
                komponent: inst.komponent.clone(),
                enhet: enhet.clone(),
                systemctl: inst.systemctl.clone(),
                rot: inst.rot.clone(),
                mapp: inst.mapp.clone(),
            })
        };
        // Den sparade förra versionen ska vara programmet som KÖR (granskningen 2026-12-04b,
        // fynd 3): övervakaren kör den filen med `--aterstall-om-obekraftad` och lägger
        // tillbaka den. Har en annan fil installerats för hand utan omstart är filen på plats
        // något annat, kanske en version som inte kan återgången (då skulle klockan starta en
        // andra robotd som root). Då blir uppdateringen inte av, och ingenting rörs.
        let korande_sha256 = sha256_hex(&inst.korande);
        if korande_sha256.is_none() || korande_sha256 != sha256_hex(&mal) {
            stada();
            return Err(orort(TEXT_ANNAT_PROGRAM_PA_PLATS.into()));
        }
        let byte = forbered().map_err(|t| angra(self, t))?;
        // Uppgifterna om bytet ska bevisligen stå på disken innan något byts: utan dem kan
        // den nya versionen inte se att den är ny, och övervakaren har ingenting att lägga
        // tillbaka. Går de inte att skriva (och läsa tillbaka) byts ingenting. De skrivs här
        // och bara här: den nya versionen skriver aldrig om dem.
        if let Err(t) = spara_byte(&self.fil, &byte) {
            return Err(angra(self, format!("Uppgifterna om bytet gick inte att spara ({t}).")));
        }
        if let Err(e) = std::fs::File::create(&b.vantar).and_then(|f| f.sync_all()) {
            return Err(angra(self, format!("Tillståndet gick inte att spara ({e}).")));
        }
        synka_mapp(&inst.mapp);
        if let Some(mapp) = mal.parent() {
            synka_mapp(mapp);
        }
        if let Err(t) = overvakare.rusta(&gammal, &self.fil, inst.tidsgrans) {
            return Err(angra(self, format!("Det gick inte att starta övervakningen som ska gå tillbaka till den förra versionen om den nya inte fungerar ({t}).")));
        }

        // 6. Sista kontrollen, och bytet. Härifrån avgör bekräftelsen eller övervakaren.
        self.redo().map_err(|t| angra(self, t))?;
        #[cfg(test)]
        if inst.mapp.join("prov-do-fore-bytet").exists() {
            // Bara i proven: "strömmen bröts" just här. Ingenting städas och ingenting sparas mer.
            let _ = std::fs::write(inst.mapp.join("prov-dog"), b"");
            return Ok(Slut::Dog);
        }
        self.steg(version, 6, "Byter program och startar om roboten", None, true);
        if let Err(e) = std::fs::rename(&ny, &mal) {
            return Err(angra(self, format!("Programmet gick inte att byta ({e}).")));
        }
        if let Some(mapp) = mal.parent() {
            synka_mapp(mapp);
        }
        #[cfg(test)]
        if inst.mapp.join("prov-do-efter-bytet").exists() {
            // Bara i proven: "strömmen bröts" just här. Ingenting städas och ingenting sparas mer.
            let _ = std::fs::write(inst.mapp.join("prov-dog"), b"");
            return Ok(Slut::Dog);
        }
        let s = self.andra(|i| {
            i.erbjudande = None;
            i.sparat.lage = ProgramLage::Vantar { version: version.to_string(), fran: inst.version.clone(), text: "Den nya versionen ligger på plats. Roboten startar om sitt program.".into() };
        });
        spara_om_det_gar(&self.fil, &s);
        stada();
        self.avsluta.store(true, Ordering::SeqCst);
        Ok(Slut::Bytt)
    }

    /// Tar styrporten emot anslutningar? Provas högst en gång i sekunden.
    fn porten_svarar(&self) -> bool {
        let Some(adress) = self.inst.styrport.as_deref() else { return true };
        if let Some((nar, svar)) = self.inre.lock().unwrap().port {
            if nar.elapsed() < Duration::from_secs(1).min(self.inst.frisk_tid / 3) {
                return svar;
            }
        }
        use std::net::ToSocketAddrs;
        let svar = adress.to_socket_addrs().ok().and_then(|mut a| a.next()).is_some_and(|mut a| {
            // Lyssnar servern på alla adresser nås den på den egna datorn.
            if a.ip().is_unspecified() {
                a.set_ip(std::net::Ipv4Addr::LOCALHOST.into());
            }
            std::net::TcpStream::connect_timeout(&a, Duration::from_millis(500)).is_ok()
        });
        self.inre.lock().unwrap().port = Some((Instant::now(), svar));
        svar
    }

    /// Går robotd:s egen kontroll ([`Egenkontroll`]) igenom? Görs högst var femte sekund (den
    /// ansluter till styrporten som en klient), och orsaken skrivs i loggen när den ändras.
    fn egenkontrollen_godkand(&self) -> bool {
        let Some(kontroll) = &self.inst.egenkontroll else { return true };
        let forra = self.inre.lock().unwrap().egen.clone();
        if let Some((nar, fel)) = &forra {
            if nar.elapsed() < Duration::from_secs(5).min(self.inst.frisk_tid / 3) {
                return fel.is_none();
            }
        }
        let fel = kontroll.kor().err();
        if fel != forra.and_then(|(_, f)| f) {
            match &fel {
                Some(t) => logga(&self.inst.mapp, &format!("{}: den nya versionen bekräftas inte: {t}", self.inst.komponent)),
                None => logga(&self.inst.mapp, &format!("{}: robotens egen kontroll av den nya versionen går nu igenom.", self.inst.komponent)),
            }
        }
        let godkand = fel.is_none();
        self.inre.lock().unwrap().egen = Some((Instant::now(), fel));
        godkand
    }

    /// Den nya versionen har väntat längre än övervakarens tidsgräns utan att bli frisk, och
    /// övervakaren har ändå inte avgjort något: klockan gick inte, eller så finns programfilen
    /// den ska köra inte kvar (då gör systemd ingenting alls). I stället för att stå kvar i
    /// "väntar" med körningen spärrad för alltid avgör den nya versionen själv, åt samma håll
    /// som övervakaren hade gjort: den förra versionen läggs tillbaka och programmet avslutas.
    /// Går den inte att lägga tillbaka sägs det i läget, och den nya versionen blir kvar.
    fn avgor_sjalv(&self) {
        let b = Biljett::vid(&self.fil);
        let Some(byte) = self.inre.lock().unwrap().byte.clone() else { return };
        // Bara en kan lyckas: en övervakare som ändå kommer byter namn på samma fil.
        if std::fs::rename(&b.vantar, &b.aterstalls).is_err() {
            return;
        }
        synka_mapp(&self.inst.mapp);
        logga(
            &self.inst.mapp,
            &format!(
                "{}: ÖVERVAKAREN HAR INTE AVGJORT NÅGOT fast tidsgränsen ({}) har gått och version {} inte är bekräftad. Den nya versionen går själv tillbaka till den förra.",
                self.inst.komponent,
                tidstext(byte.tidsgrans_s),
                byte.version
            ),
        );
        slutfor_atergang(&self.fil, &byte);
        byte.overvakare().avrusta();
        // Ligger den förra versionen på plats ska det här programmet inte köra vidare.
        let tillbaka = sha256_hex(&byte.mal).as_deref() == Some(byte.gammal_sha256.as_str());
        if !tillbaka && std::fs::read(obekraftad_fil(&self.fil)).ok().as_deref() != Some(byte.ny_sha256.as_bytes()) {
            // Markeringen gick inte att spara: efter en omstart vore spärren då bara beroende av
            // läget. Körningen spärras tills vidare, oavsett den egna kontrollen.
            self.sparr_fast.store(true, Ordering::SeqCst);
            logga(&self.inst.mapp, &format!("{}: version {} är inte bekräftad och markeringen om det gick inte att spara: körningen är spärrad.", self.inst.komponent, byte.version));
        }
        if !tillbaka {
            // Den nya versionen blir kvar utan att ha bekräftats (granskningen 2026-12-04b,
            // fynd 7). Underkänner robotd:s egen kontroll den (på Lite t.ex. en config.json som
            // inte gick att läsa, så att den kör på standardvärden) förblir körningen spärrad
            // tills kontrollen går igenom; annars blir den körbar som förut.
            self.obekraftad.store(true, Ordering::SeqCst);
            let fel = self.inre.lock().unwrap().egen.clone().and_then(|(_, fel)| fel);
            if let Some(fel) = fel {
                self.underkand.store(true, Ordering::SeqCst);
                let mut s = ladda(&self.fil);
                if let ProgramLage::Misslyckad { text, .. } = &mut s.lage {
                    text.push_str(&format!(" Robotens egen kontroll underkänner den ({fel}), så körningen är spärrad tills kontrollen går igenom."));
                }
                spara_om_det_gar(&self.fil, &s);
                logga(&self.inst.mapp, &format!("{}: version {} är inte bekräftad och robotens egen kontroll underkänner den ({fel}): körningen är spärrad.", self.inst.komponent, byte.version));
            }
        }
        self.inre.lock().unwrap().sparat = ladda(&self.fil);
        self.vantar_som_ny.store(false, Ordering::SeqCst);
        if tillbaka {
            self.avsluta.store(true, Ordering::SeqCst);
        }
    }

    /// Körs ofta medan den nya versionen väntar på att bekräftas: har den varit frisk länge
    /// nog skriver den "klar". Har övervakaren redan tagit över gör den ingenting mer.
    fn bevaka(&self) {
        if !self.vantar_som_ny.load(Ordering::SeqCst) {
            // En obekräftad version som blev kvar: körningen är spärrad så länge robotd:s egen
            // kontroll underkänner den (se [`Self::avgor_sjalv`]).
            if self.obekraftad.load(Ordering::SeqCst) {
                let godkand = self.egenkontrollen_godkand();
                self.underkand.store(!godkand, Ordering::SeqCst);
            }
            return;
        }
        let b = Biljett::vid(&self.fil);
        if !b.vantar.exists() {
            // Övervakaren har bestämt att gå tillbaka. Det här programmet ska inte köra vidare.
            self.vantar_som_ny.store(false, Ordering::SeqCst);
            self.inre.lock().unwrap().sparat = ladda(&self.fil);
            self.avsluta.store(true, Ordering::SeqCst);
            return;
        }
        // Lägesbytet (robotar med båda lägena) ska vara spärrat under väntan; /run töms vid omstart.
        if !self.inst.rot.join(PAGARFIL).exists() {
            pagarfil(&self.inst.rot, true);
        }
        // Övervakaren skulle ha avgjort det här vid det laget (klockan räknas om från början
        // när roboten startas om, och det gör den här tiden också).
        let tidsgrans = self.inre.lock().unwrap().byte.as_ref().map(|b| Duration::from_secs(b.tidsgrans_s));
        if tidsgrans.is_some_and(|t| self.startad.elapsed() > t + VANTAN_MARGINAL) {
            self.avgor_sjalv();
            return;
        }
        let (huvudloopen, kortet) = {
            let i = self.inre.lock().unwrap();
            let kravs = i.byte.as_ref().is_some_and(|b| b.kort_svarade);
            (i.bild_nar.is_some_and(|n| n.elapsed() <= HALSA_FARSK), !kravs || i.bild.kort_svarar)
        };
        let frisk = huvudloopen && kortet && self.porten_svarar() && self.egenkontrollen_godkand();
        {
            let mut i = self.inre.lock().unwrap();
            if !frisk {
                i.frisk_sedan = None;
                return;
            }
            if i.frisk_sedan.get_or_insert_with(Instant::now).elapsed() < self.inst.frisk_tid {
                return;
            }
        }
        let Some(byte) = self.inre.lock().unwrap().byte.clone() else { return };
        // Bara en kan lyckas: övervakaren byter namn på samma fil när den går tillbaka.
        if std::fs::rename(&b.vantar, &b.bekraftas).is_err() {
            return;
        }
        synka_mapp(&self.inst.mapp);
        slutfor_bekraftelse(&self.fil, &byte);
        byte.overvakare().avrusta();
        let _ = std::fs::remove_dir_all(self.inst.mapp.join("program-hamtat").join(&self.inst.komponent));
        // Sist det som syns utåt: när statusen säger "klar" är allt städat.
        self.inre.lock().unwrap().sparat = ladda(&self.fil);
        self.vantar_som_ny.store(false, Ordering::SeqCst);
    }
}

impl Programuppdaterare {
    /// Läser det sparade läget, reder upp det som en omstart lämnat halvfärdigt, och startar
    /// uppdateringens tråd.
    pub fn starta(mut inst: Installning) -> Programuppdaterare {
        if inst.enhet.is_none() {
            inst.enhet = systemd_enhet(&inst.rot);
        }
        let fil = tillstandsfil(&inst.mapp, &inst.komponent);
        let b = Biljett::vid(&fil);
        let post = ladda_byte(&fil);
        let mut s = ladda(&fil);
        // Är det här den nya versionen? Det avgörs på programfilen som kör, inte på
        // versionsnumret (som inte går att lita på för ett program byggt på roboten).
        let jag_ar_ny = matches!(&post, Bytepost::Finns(x) if sha256_hex(&inst.korande).as_deref() == Some(x.ny_sha256.as_str()));
        let byte = match post {
            Bytepost::Finns(byte) => Some(byte),
            post => {
                if b.vantar.exists() || b.aterstalls.exists() || b.bekraftas.exists() {
                    // Utfallet är öppet men uppgifterna om bytet går inte att läsa: det går inte
                    // att se om det här är den nya versionen, och ingenting går att lägga tillbaka.
                    avgor_utan_uppgifter(&fil, orsak(&post));
                    let _ = std::fs::remove_file(&b.bekraftas);
                    Overvakare { systemctl: inst.systemctl.clone(), rot: inst.rot.clone(), komponent: inst.komponent.clone(), logg: inst.mapp.join("program.log") }.avrusta();
                    pagarfil(&inst.rot, false);
                    s = ladda(&fil);
                } else if let Bytepost::Otolkbar(t) = &post {
                    logga(&inst.mapp, &format!("{}: uppgifterna om det förra bytet ({}) går inte att läsa ({t}). Ingenting väntar på att avgöras.", inst.komponent, bytesfil(&fil).display()));
                }
                None
            }
        };
        // Är det här en ny version som blev kvar obekräftad när den förra inte gick att lägga
        // tillbaka? Då är körningen spärrad tills robotd:s egen kontroll gått igenom (se
        // [`Delat::avgor_sjalv`]). Det står i markeringen, som inte skrivs om som läget gör; och
        // som reserv i läget (Misslyckad för just den här versionen, ingenting väntar), och då
        // skrivs markeringen. Ett fel tolkas aldrig som fritt (säkerhetsgranskningen 2026-12-04):
        // en markering som inte går att läsa, eller ett program som kör och inte går att läsa,
        // ger spärr oavsett den egna kontrollen, och markeringen tas bort bara när programmet som
        // kör bevisligen är ett annat (versionen är ersatt).
        let mut sparr_fast = false;
        let markering = obekraftad_fil(&fil);
        let jag = sha256_hex(&inst.korande);
        let markerad = match std::fs::read(&markering) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => {
                logga(&inst.mapp, &format!("{}: MARKERINGEN {} GÅR INTE ATT LÄSA ({e}). Körningen är spärrad.", inst.komponent, markering.display()));
                sparr_fast = true;
                true
            }
            Ok(innehall) => {
                let sha = std::str::from_utf8(&innehall).ok().map(str::trim).filter(|t| t.len() == 64 && t.bytes().all(|c| c.is_ascii_hexdigit()));
                match (sha, jag.as_deref()) {
                    (Some(sha), Some(jag)) if sha == jag => true,
                    (Some(_), Some(_)) => {
                        let _ = std::fs::remove_file(&markering);
                        false
                    }
                    (Some(_), None) => {
                        logga(&inst.mapp, &format!("{}: programmet som kör ({}) går inte att läsa, så det går inte att se om markeringen {} gäller det. Körningen är spärrad.", inst.komponent, inst.korande.display(), markering.display()));
                        sparr_fast = true;
                        true
                    }
                    (None, _) => {
                        logga(&inst.mapp, &format!("{}: MARKERINGEN {} ÄR SKADAD. Körningen är spärrad; ta bort filen för hand när versionen är kontrollerad.", inst.komponent, markering.display()));
                        sparr_fast = true;
                        true
                    }
                }
            }
        };
        let enligt_laget = jag_ar_ny
            && !(b.vantar.exists() || b.aterstalls.exists() || b.bekraftas.exists())
            && matches!((&byte, &s.lage), (Some(x), ProgramLage::Misslyckad { version, .. }) if *version == x.version);
        if enligt_laget && !markerad {
            if let Err(fel) = skriv_sakert(&markering, jag.as_deref().unwrap_or_default().as_bytes()) {
                logga(&inst.mapp, &format!("{}: MARKERINGEN ATT DEN HÄR VERSIONEN INTE ÄR BEKRÄFTAD GICK INTE ATT SPARA: {fel}. Körningen är spärrad.", inst.komponent));
                sparr_fast = true;
            }
        }
        let obekraftad = markerad || enligt_laget;
        // Uppgifterna om bytet, om det här är den nya versionen som väntar på att bekräftas.
        let mut vantande = None;
        let mut avsluta = false;
        match byte {
            Some(byte) if b.bekraftas.exists() => {
                // Bekräftelsen var bestämd men inte färdigskriven när programmet slutade.
                slutfor_bekraftelse(&fil, &byte);
                byte.overvakare().avrusta();
                s = ladda(&fil);
            }
            Some(byte) if b.aterstalls.exists() || (b.vantar.exists() && !jag_ar_ny && std::fs::rename(&b.vantar, &b.aterstalls).is_ok()) => {
                // Återgången var bestämd men inte färdig, eller så kör det gamla programmet fast
                // utfallet är öppet: då blev bytet aldrig av (strömmen bröts strax före).
                slutfor_atergang(&fil, &byte);
                byte.overvakare().avrusta();
                s = ladda(&fil);
                // Är det här den nya versionen ska den inte köra vidare: den gamla ligger på plats.
                avsluta = jag_ar_ny;
            }
            Some(byte) if b.vantar.exists() && jag_ar_ny => {
                if sha256_hex(&byte.gammal).as_deref() != Some(byte.gammal_sha256.as_str()) {
                    logga(
                        &inst.mapp,
                        &format!(
                            "{}: DEN SPARADE FÖRRA VERSIONEN ({}) FINNS INTE KVAR eller är skadad. Övervakaren kan inte gå tillbaka: bekräftas inte den nya versionen ({}) blir den kvar, och det sägs i läget.",
                            inst.komponent,
                            byte.gammal.display(),
                            byte.version
                        ),
                    );
                }
                s.lage = ProgramLage::Vantar { version: byte.version.clone(), fran: byte.fran.clone(), text: TEXT_KONTROLLERAR.into() };
                spara_om_det_gar(&fil, &s);
                pagarfil(&inst.rot, true);
                vantande = Some(byte);
            }
            _ => {
                // Ingenting väntar på att avgöras.
                let fore = s.lage.clone();
                s.lage = match s.lage {
                    ProgramLage::Pagar { version, .. } => {
                        // Programmet slutade under hämtningen eller kontrollen, före bytet.
                        if let Some(mal) = &inst.malfil {
                            let _ = std::fs::remove_file(bredvid(mal, "ny"));
                            // Avbrott mitt i förberedelsen: den sparade förra versionen var
                            // undanställd. Lägg tillbaka den (övervakaren var inte startad än).
                            let gammal = bredvid(mal, "gammal");
                            let o = Overvakare { systemctl: inst.systemctl.clone(), rot: inst.rot.clone(), komponent: inst.komponent.clone(), logg: inst.mapp.join("program.log") };
                            if aldre_kopia(&gammal).exists() && o.avrusta() {
                                let _ = std::fs::rename(aldre_kopia(&gammal), &gammal);
                            }
                        }
                        let _ = std::fs::remove_dir_all(inst.mapp.join("program-hamtat").join(&inst.komponent));
                        pagarfil(&inst.rot, false);
                        ProgramLage::Misslyckad { version, text: "Robotens program startade om under uppdateringen, innan något hade bytts. Ingenting har ändrats på roboten.".into() }
                    }
                    ProgramLage::Vantar { version, fran, .. } if jag_ar_ny => ProgramLage::Klar { version, fran },
                    ProgramLage::Vantar { version, fran, .. } => {
                        ProgramLage::GickTillbaka { text: format!("Den nya versionen ({version}) kör inte. Roboten kör den förra versionen ({fran})."), version, fran }
                    }
                    // Ett gammalt "klar" gäller inte längre om programmet sedan har bytts på annat
                    // sätt (installerat för hand): då är det en annan version som kör.
                    ProgramLage::Klar { version, .. } if version != inst.version => ProgramLage::Vilar,
                    l @ (ProgramLage::Klar { .. } | ProgramLage::Misslyckad { .. } | ProgramLage::GickTillbaka { .. }) => l,
                    _ => ProgramLage::Vilar,
                };
                if s.lage != fore {
                    spara_om_det_gar(&fil, &s);
                }
            }
        }
        let vantar_som_ny = vantande.is_some();
        let delat = Arc::new(Delat {
            inre: Mutex::new(Inre { sparat: s, byte: vantande, bild: Bild::default(), bild_nar: None, erbjudande: None, klara: 0, frisk_sedan: None, port: None, egen: None }),
            inst,
            fil,
            vantar_som_ny: AtomicBool::new(vantar_som_ny),
            avsluta: AtomicBool::new(avsluta),
            slut: AtomicBool::new(false),
            forutsattningar: Mutex::new(None),
            skrivprov: Mutex::new(None),
            sok_vantar: AtomicBool::new(false),
            startad: Instant::now(),
            tjanst: Mutex::new(None),
            obekraftad: AtomicBool::new(obekraftad),
            underkand: AtomicBool::new(obekraftad),
            sparr_fast: AtomicBool::new(sparr_fast),
        });
        let (tx, rx) = mpsc::channel();
        let d = delat.clone();
        std::thread::Builder::new()
            .name("programuppdatering".into())
            .spawn(move || {
                // Inte medan en ny version väntar på att bekräftas: då uppdateras ingenting.
                if !d.vantar_som_ny.load(Ordering::SeqCst) {
                    d.kontrollera_tjansten();
                }
                loop {
                    d.fornya_skrivprovet();
                    match rx.recv_timeout(VARV) {
                        Ok(order) => {
                            match order {
                                Order::Sok => {
                                    // Härifrån får nästa sökning läggas i kö (den ser en nyare lista).
                                    d.sok_vantar.store(false, Ordering::SeqCst);
                                    d.kontrollera_tjansten();
                                    d.sok()
                                }
                                Order::Uppdatera(version) => d.uppdatera(&version),
                            }
                            d.inre.lock().unwrap().klara += 1;
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {}
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                    d.bevaka();
                }
            })
            .expect("tråden för programuppdateringen gick inte att starta");
        Programuppdaterare { delat, tx }
    }

    /// robotd:s senaste besked om roboten. Anropas från huvudloopen varje statusvarv.
    pub fn lagesbild(&self, bild: Bild) {
        let mut i = self.delat.inre.lock().unwrap();
        i.bild = bild;
        i.bild_nar = Some(Instant::now());
    }

    /// Antal order (sök, uppdatera) som är färdigbehandlade sedan start.
    pub fn klara_order(&self) -> u64 {
        self.delat.inre.lock().unwrap().klara
    }

    /// En uppdatering av programmet är på gång (hämtning, byte eller väntan på bekräftelse).
    /// Då ska styrkortets firmware inte uppdateras.
    pub fn pagar(&self) -> bool {
        let i = self.delat.inre.lock().unwrap();
        i.sparat.lage.pagar() || i.sparat.lage.vantar()
    }

    /// Ska robotd vägra aktivering och uppdrag? Från att bytet förbereds tills den nya
    /// versionen är bekräftad: programmet ska strax avslutas, eller är inte kontrollerat än.
    /// Också en ny version som blev kvar utan att ha bekräftats, så länge robotd:s egen kontroll
    /// underkänner den.
    pub fn sparrar_korning(&self) -> bool {
        if self.delat.avsluta.load(Ordering::SeqCst) || self.delat.underkand.load(Ordering::SeqCst) || self.delat.sparr_fast.load(Ordering::SeqCst) {
            return true;
        }
        let i = self.delat.inre.lock().unwrap();
        i.sparat.lage.vantar() || matches!(i.sparat.lage, ProgramLage::Pagar { steg, .. } if steg >= 5)
    }

    /// Det här är den nya versionen, och den har inte bekräftat än. (Robotstyrnings robotd
    /// håller länken till Car_Client under tiden, så att styrkortets svar syns.)
    pub fn vantar_pa_bekraftelse(&self) -> bool {
        self.delat.vantar_som_ny.load(Ordering::SeqCst)
    }

    /// robotd ska avsluta sig nu (ordnat, med noll till styrkortet), så att systemd startar
    /// programmet som ligger på plats.
    pub fn dags_att_avsluta(&self) -> bool {
        self.delat.avsluta.load(Ordering::SeqCst)
    }

    /// Läget, för robotd:s status till klienterna.
    pub fn status(&self) -> ProgramStatus {
        let (lage, bild, datum, avvisad) = {
            let i = self.delat.inre.lock().unwrap();
            (i.sparat.lage.clone(), i.bild_nar.filter(|n| n.elapsed() <= BILD_FARSK).map(|_| i.bild.clone()), i.sparat.listans_datum.clone(), i.sparat.avvisad.clone())
        };
        let mut sparrar = bild.map(|b| b.sparrar).unwrap_or_default();
        if !(lage.pagar() || lage.vantar()) {
            sparrar.extend(self.delat.fasta_hinder());
        }
        ProgramStatus {
            version: self.delat.inst.version.clone(),
            version_okand: Version::tolka(&self.delat.inst.version).is_none_or(|v| v.okand()),
            plattform: self.delat.inst.plattform.clone(),
            lage,
            sparrar,
            listans_datum: datum,
            provbygge: crate::PROVBYGGE,
            avvisad,
        }
    }

    /// Söker efter en ny version (i uppdateringens tråd). Ligger en sökning redan i kö läggs
    /// ingen till: den som frågar många gånger i rad får ett svar, inte en lång rad frågor
    /// till servern.
    pub fn sok(&self) {
        if !self.delat.sok_vantar.swap(true, Ordering::SeqCst) && self.tx.send(Order::Sok).is_err() {
            self.delat.sok_vantar.store(false, Ordering::SeqCst);
        }
    }

    /// Börjar uppdateringen till `version`. `Err` = den började inte, med orsaken.
    pub fn uppdatera(&self, version: &str) -> Result<(), String> {
        {
            let i = self.delat.inre.lock().unwrap();
            if i.sparat.lage.pagar() || i.sparat.lage.vantar() {
                return Err("En uppdatering av robotens program pågår redan.".into());
            }
            match &i.erbjudande {
                Some(e) if e.version.to_string() == version => {}
                _ => return Err("Den versionen är inte den roboten erbjöd. Sök ny version igen.".into()),
            }
        }
        let hinder = self.delat.alla_hinder();
        if !hinder.is_empty() {
            return Err(format!("Roboten är inte redo: {}", hinder.join(" ")));
        }
        self.tx.send(Order::Uppdatera(version.to_string())).map_err(|_| "uppdateringens tråd har slutat".to_string())
    }
}

impl Drop for Programuppdaterare {
    fn drop(&mut self) {
        self.delat.slut.store(true, Ordering::SeqCst);
    }
}

#[cfg(test)]
mod tester;
