//! Övervakaren: det som går tillbaka till robotens förra program när det nya inte bekräftat
//! att det fungerar. Den får inte bero på det nya programmet, så den består av två
//! systemd-enheter som skrivs FÖRE bytet:
//!
//! - `robotprogram-aterstall-<paket>.timer`: löser ut en gång, tidsgränsen efter att den
//!   startats. Den är påslagen (`enable`), så efter en omstart av hela roboten startar
//!   systemd den igen och tiden räknas om från början. Den dras alltid upp med `restart`,
//!   och bytet görs bara om systemd sedan säger att den går (se [`Overvakare::rusta`]).
//! - `robotprogram-aterstall-<paket>.service`: kör den GAMLA programfilen (den som sparats
//!   bredvid programmet) med `--aterstall-om-obekraftad <tillståndsfil>`.
//!
//! Enheterna ligger i `/etc/systemd/system` (inte i `/run`), annars försvinner de om
//! strömmen bryts under väntan. Bekräftelsen och återgången tar bort dem.
//!
//! `systemctl` och filsystemets rot går att byta ut, så att proven kan köra hela varvet i en
//! tillfällig mapp utan att röra datorns riktiga systemd.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::robot::flash::kor;

pub(super) struct Overvakare {
    pub systemctl: PathBuf,
    /// Filsystemets rot ("/"; annat bara i prov).
    pub rot: PathBuf,
    /// Paketets namn: två robotd på samma robot (båda lägena) får var sin övervakare.
    pub komponent: String,
    /// Där systemctl:s utskrifter hamnar.
    pub logg: PathBuf,
}

const LANGST: Duration = Duration::from_secs(60);

/// Ett argument i `ExecStart=`: inom citattecken, med systemd:s egna tecken skyddade.
fn citera(text: &str) -> String {
    let mut ut = String::from("\"");
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                ut.push('\\');
                ut.push(c);
            }
            '%' => ut.push_str("%%"),
            '$' => ut.push_str("$$"),
            c => ut.push(c),
        }
    }
    ut.push('"');
    ut
}

/// Skriver filen och ser till att den ligger på disken.
fn skriv(fil: &Path, text: &str) -> Result<(), String> {
    std::fs::File::create(fil).and_then(|mut f| f.write_all(text.as_bytes()).and_then(|()| f.sync_all())).map_err(|e| format!("{} går inte att skriva: {e}", fil.display()))
}

/// Ser till att mappens innehåll (nya namn, borttagna namn) ligger på disken.
pub(super) fn synka_mapp(mapp: &Path) {
    if let Ok(f) = std::fs::File::open(mapp) {
        let _ = f.sync_all();
    }
}

impl Overvakare {
    /// Övervakaren för tillståndsfilen `fil` (`…/program-<paket>.json`) som den ser ut på en
    /// riktig robot. Används bara när uppgifterna om bytet inte går att läsa: då är filens
    /// namn det enda som säger vilken klocka som ska städas bort.
    pub fn for_tillstandsfil(fil: &Path) -> Overvakare {
        let namn = fil.file_stem().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
        Overvakare {
            systemctl: "systemctl".into(),
            rot: "/".into(),
            komponent: namn.strip_prefix("program-").unwrap_or(&namn).to_string(),
            logg: fil.with_file_name("program.log"),
        }
    }

    fn namn(&self) -> String {
        format!("robotprogram-aterstall-{}", self.komponent)
    }

    fn timer(&self) -> String {
        format!("{}.timer", self.namn())
    }

    fn enhetsmapp(&self) -> PathBuf {
        self.rot.join("etc/systemd/system")
    }

    fn filer(&self) -> [PathBuf; 2] {
        [self.enhetsmapp().join(format!("{}.service", self.namn())), self.enhetsmapp().join(self.timer())]
    }

    fn systemctl(&self, arg: &[&str]) -> Result<(), String> {
        if let Some(mapp) = self.logg.parent() {
            let _ = std::fs::create_dir_all(mapp);
        }
        kor(Command::new(&self.systemctl).args(arg), &self.logg, LANGST)
    }

    /// Det `systemctl is-active` svarar ("active", "inactive", "failed", "activating" …).
    fn lage(&self, enhet: &str) -> String {
        Command::new(&self.systemctl).args(["is-active", enhet]).stdin(Stdio::null()).stderr(Stdio::null()).output().map(|u| String::from_utf8_lossy(&u.stdout).trim().to_string()).unwrap_or_default()
    }

    /// Det `systemctl show -p … ENHET` svarar, som par av namn och värde. En egenskap som
    /// systemd inte känner till saknas i svaret. Väntar högst tio sekunder på systemctl.
    pub(super) fn visa(&self, enhet: &str, egenskaper: &[&str]) -> Vec<(String, String)> {
        let mut kommando = Command::new(&self.systemctl);
        kommando.arg("show");
        for e in egenskaper {
            kommando.args(["-p", e]);
        }
        let Ok(mut barn) = kommando.arg(enhet).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn() else { return Vec::new() };
        let start = std::time::Instant::now();
        loop {
            match barn.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if start.elapsed() < Duration::from_secs(10) => std::thread::sleep(Duration::from_millis(20)),
                _ => {
                    let _ = barn.kill();
                    let _ = barn.wait();
                    return Vec::new();
                }
            }
        }
        let mut svar = String::new();
        if let Some(mut ut) = barn.stdout.take() {
            let _ = std::io::Read::read_to_string(&mut ut, &mut svar);
        }
        svar.lines().filter_map(|rad| rad.split_once('=')).map(|(namn, varde)| (namn.trim().to_string(), varde.trim().to_string())).collect()
    }

    /// Tjänstens huvudprocess (`MainPID`) och när systemd startar om den (`Restart`), i samma
    /// fråga. Huvudprocessen är `None` när systemd inte svarar, eller tjänsten inte har någon
    /// (0: den kör inte, eller finns inte); `Restart` är `None` när systemd inte svarar.
    pub fn huvudprocess_och_omstart(&self, enhet: &str) -> (Option<u32>, Option<String>) {
        let svar = self.visa(enhet, &["MainPID", "Restart"]);
        let varde = |namn: &str| svar.iter().find(|(n, _)| n == namn).map(|(_, v)| v.clone());
        (varde("MainPID").and_then(|pid| pid.parse().ok()).filter(|pid| *pid != 0), varde("Restart"))
    }

    /// Går klockan verkligen, med en utlösning framför sig? systemd säger det med läget
    /// `waiting` och en tid för nästa utlösning. En klocka som löst ut (`elapsed`, nästa
    /// utlösning 0) eller inte är laddad (`dead`, `infinity`) vaktar ingenting. Säger systemd
    /// ingenting alls om egenskaperna godtas klockan: då har `restart` och `is-active` redan
    /// svarat rätt, och en äldre systemd ska inte hindra uppdateringen.
    fn klockan_gar(&self) -> Result<(), String> {
        let svar = self.visa(&self.timer(), &["SubState", "NextElapseUSecMonotonic"]);
        let varde = |namn: &str| svar.iter().find(|(n, _)| n == namn).map(|(_, v)| v.as_str());
        if let Some(lage) = varde("SubState").filter(|l| *l != "waiting") {
            return Err(format!("klockan {} går inte (systemd säger \"{lage}\")", self.timer()));
        }
        if let Some(nasta) = varde("NextElapseUSecMonotonic").filter(|n| matches!(*n, "" | "0" | "infinity")) {
            return Err(format!("klockan {} har ingen nästa utlösning (systemd säger \"{nasta}\")", self.timer()));
        }
        Ok(())
    }

    /// Startar klockan: om `tidsgrans` kör systemd `gammal --aterstall-om-obekraftad
    /// tillstandsfil`. `Err` = övervakaren är inte igång, och då får ingenting bytas.
    pub fn rusta(&self, gammal: &Path, tillstandsfil: &Path, tidsgrans: Duration) -> Result<(), String> {
        let mapp = self.enhetsmapp();
        std::fs::create_dir_all(&mapp).map_err(|e| format!("{} går inte att skapa: {e}", mapp.display()))?;
        let [tjanst, timer] = self.filer();
        skriv(
            &tjanst,
            &format!(
                "# Skriven av robotens program inför en uppdatering av det. Tas bort när den nya\n# versionen bekräftat att den fungerar, eller när roboten gått tillbaka till den förra.\n\
                 [Unit]\nDescription=Går tillbaka till robotens förra program om det nya inte bekräftats ({})\n\n\
                 [Service]\nType=oneshot\nUser=root\nExecStart={} --aterstall-om-obekraftad {}\n",
                self.komponent,
                citera(&gammal.to_string_lossy()),
                citera(&tillstandsfil.to_string_lossy())
            ),
        )?;
        skriv(
            &timer,
            &format!(
                "# Se {}.service. Påslagen (enable), så att klockan startar igen om roboten startas om.\n\
                 [Unit]\nDescription=Tidsgränsen för robotens nya program ({})\n\n\
                 [Timer]\nOnActiveSec={}\nAccuracySec=1\n\n\
                 [Install]\nWantedBy=timers.target\n",
                self.namn(),
                self.komponent,
                tidsgrans.as_secs().max(1)
            ),
        )?;
        synka_mapp(&mapp);
        self.systemctl(&["daemon-reload"])?;
        // Påslagen, så att den startar igen efter en omstart av roboten. Och `restart`, inte
        // `start` (eller `enable --now`): en klocka som redan är igång i systemd, också en som
        // löst ut (kvar sedan en tidigare uppdatering, om den inte gick att stänga av då),
        // rörs inte av `start` (RemainAfterElapse), och `is-active` svarar ändå "active".
        // `restart` drar alltid upp den på nytt, med tiden räknad från nu.
        self.systemctl(&["enable", &self.timer()])?;
        self.systemctl(&["restart", &self.timer()])?;
        let lage = self.lage(&self.timer());
        if lage != "active" {
            return Err(format!("klockan {} startade inte (systemd säger \"{lage}\")", self.timer()));
        }
        self.klockan_gar()?;
        // Länken som `enable` lade i timers.target.wants ska också överleva ett strömavbrott.
        synka_mapp(&mapp.join("timers.target.wants"));
        synka_mapp(&mapp);
        Ok(())
    }

    /// Stoppar klockan och tar bort enheterna. Gör ingenting om de inte finns. Ger `true` när
    /// övervakaren bevisligen är borta: klockan stoppad (eller fanns aldrig) och enheterna
    /// borttagna, så att ingenting längre kan köra den sparade programfilen.
    pub fn avrusta(&self) -> bool {
        let filer = self.filer();
        if !filer.iter().any(|f| f.exists()) {
            return true;
        }
        // Bara klockan stoppas: tjänsten kan vara den som kör just nu (återgången).
        let stoppad = self.systemctl(&["disable", "--now", &self.timer()]).is_ok();
        for f in &filer {
            let _ = std::fs::remove_file(f);
        }
        synka_mapp(&self.enhetsmapp());
        let _ = self.systemctl(&["daemon-reload"]);
        stoppad && !filer.iter().any(|f| f.exists())
    }

    /// Startar om robotens tjänst efter en återgång. Ett program som hänger lyder inte en
    /// vanlig begäran om att sluta (systemd väntar då i 90 s), så det dödas först. En tjänst
    /// som är stoppad med flit (lägesbytet på en robot med båda lägena) startas inte.
    pub fn starta_om(&self, enhet: &str) -> Result<(), String> {
        if self.lage(enhet) == "inactive" {
            return Ok(());
        }
        // Efter en rad krascher kan systemd ha gett upp ("failed"): nollställ räknaren.
        let _ = self.systemctl(&["reset-failed", enhet]);
        let _ = self.systemctl(&["kill", "-s", "SIGKILL", enhet]);
        self.systemctl(&["restart", "--no-block", enhet])
    }
}

#[cfg(test)]
mod tester {
    use super::*;

    #[test]
    fn argumenten_i_enheten_skyddas() {
        assert_eq!(citera("/usr/local/bin/robotd.gammal"), "\"/usr/local/bin/robotd.gammal\"");
        assert_eq!(citera("/mapp med blank/100%/a\"b\\c$d"), "\"/mapp med blank/100%%/a\\\"b\\\\c$$d\"");
    }
}
