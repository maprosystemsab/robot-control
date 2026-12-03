//! Robotens eget program (robotd) i uppdateringsbeskrivningen: paketnamn, version,
//! plattform och kontrollen av en hämtad programfil.
//!
//! Två paket, ett per sorts robot, så att en robot aldrig får den andra sortens program:
//! - [`PAKET_SENTINANT`] (`sentinant-robotd`): robotd för SentinAnt-robotar. Koden är privat,
//!   så filen ligger bara krypterad på den öppna källan (se `beskrivning::kryptera`).
//! - [`PAKET_LITE`] (`robotd-lite`): robotd för robotar med SentinAnt Lite (öppen kod).
//!
//! Under `filer` står en fil per plattform ([`plattform`]): `linux-aarch64` (Pi 4/5, CM5,
//! MP101) och, om en sådan robot dyker upp, `linux-armv7`.

use std::fmt;
use std::io::Read;
use std::path::Path;

/// Paketet för robotd på SentinAnt-robotar.
pub const PAKET_SENTINANT: &str = "sentinant-robotd";
/// Paketet för robotd på robotar med SentinAnt Lite.
pub const PAKET_LITE: &str = "robotd-lite";

/// Programmets version: `X.Y.Z+bygge`, där bygget är tiden för senaste commit i UTC
/// (ÅÅÅÅMMDDTTMM, se robotd/build.rs). Fälten jämförs i den ordning de står.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub huvud: u32,
    pub under: u32,
    pub rattning: u32,
    pub bygge: u64,
}

impl Version {
    /// Äldre än allt som går att publicera.
    pub const NOLL: Version = Version { huvud: 0, under: 0, rattning: 0, bygge: 0 };

    /// Tolkar `X.Y.Z` eller `X.Y.Z+bygge`. Bara siffror; allt annat är ingen version.
    pub fn tolka(text: &str) -> Option<Version> {
        fn tal<T: std::str::FromStr>(s: &str) -> Option<T> {
            (!s.is_empty() && s.len() <= 18 && s.bytes().all(|c| c.is_ascii_digit())).then(|| s.parse().ok()).flatten()
        }
        let (paket, bygge) = match text.split_once('+') {
            Some((p, b)) => (p, tal::<u64>(b)?),
            None => (text, 0),
        };
        let mut delar = paket.split('.');
        let v = Version { huvud: tal(delar.next()?)?, under: tal(delar.next()?)?, rattning: tal(delar.next()?)?, bygge };
        delar.next().is_none().then_some(v)
    }

    /// Saknar versionen byggnummer? Ett program som byggts på roboten utan git uppger bara
    /// paketets version ("0.1.0"), och det säger ingenting om hur gammalt det är. En sådan
    /// version går inte att lita på: den räknas som äldre än allt i listan.
    pub fn okand(&self) -> bool {
        self.bygge == 0
    }

    /// Det som jämförs med listan: den riktiga versionen, eller [`Version::NOLL`] när
    /// versionen är okänd.
    pub fn att_jamfora(&self) -> Version {
        if self.okand() {
            Version::NOLL
        } else {
            *self
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.huvud, self.under, self.rattning)?;
        if self.bygge != 0 {
            write!(f, "+{}", self.bygge)?;
        }
        Ok(())
    }
}

/// Plattformens namn i beskrivningen för det program som kör. `None` = det finns inga
/// färdiga program för den här sortens dator.
pub fn plattform() -> Option<&'static str> {
    if cfg!(all(target_os = "linux", target_arch = "aarch64")) {
        Some("linux-aarch64")
    } else if cfg!(all(target_os = "linux", target_arch = "arm")) {
        Some("linux-armv7")
    } else if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
        // Ingen robot, men simulatorn och proven på en vanlig dator.
        Some("linux-x86_64")
    } else {
        None
    }
}

/// ELF-huvudets klass (1 = 32 bitar, 2 = 64 bitar) och maskin för en plattform.
fn elf_for(plattform: &str) -> Option<(u8, u16)> {
    match plattform {
        "linux-aarch64" => Some((2, 183)),
        "linux-armv7" => Some((1, 40)),
        "linux-x86_64" => Some((2, 62)),
        _ => None,
    }
}

/// En programfil ska vara ett körbart ELF-program för robotens plattform. Fångar en fil för
/// fel sorts dator, en felsida från en webbserver och ett skript.
pub fn kontrollera_elf(fil: &Path, plattform: &str) -> Result<(), String> {
    let Some((klass, maskin)) = elf_for(plattform) else { return Err(format!("okänd plattform: {plattform}")) };
    let mut huvud = [0u8; 20];
    let last = std::fs::File::open(fil).and_then(|mut f| f.read_exact(&mut huvud));
    let typ = u16::from_le_bytes([huvud[16], huvud[17]]);
    // Typ 2 = körbar fil, 3 = körbar fil som kan läggas var som helst i minnet (det vanliga).
    if last.is_err() || huvud[..4] != [0x7f, b'E', b'L', b'F'] || huvud[4] != klass || huvud[5] != 1 || !(typ == 2 || typ == 3) || u16::from_le_bytes([huvud[18], huvud[19]]) != maskin {
        return Err(format!("den hämtade filen är inget program för den här robotens dator ({plattform})"));
    }
    Ok(())
}

/// Märket som bara finns i ett provbygge (`crate::PROVMARKE`). Installationsskripten och
/// publiceringsskripten letar efter texten i programfilen, så den får inte stå i ett vanligt
/// program, inte ens i bitar efter varandra (textbitar som ligger intill varandra i
/// programfilen blir tillsammans hela märket: så föll det första försöket i ett
/// release-bygge). Här står den därför förvanskad, och görs läsbar först när programmet kör.
fn provmarke() -> Vec<u8> {
    const DOLT: [u8; 41] = [8, 21, 24, 21, 14, 15, 10, 10, 30, 27, 14, 31, 8, 19, 20, 29, 119, 10, 8, 21, 12, 24, 3, 29, 29, 31, 119, 23, 31, 30, 119, 10, 8, 21, 12, 20, 3, 25, 17, 31, 22];
    // black_box: kompilatorn ska inte räkna ut märket i förväg och lägga det i programfilen.
    let nyckel = std::hint::black_box(0x5au8);
    DOLT.iter().map(|b| b ^ nyckel).collect()
}

/// Är filen ett provbygge (byggt med provnyckeln)? Filen startas inte: märket letas upp i den.
pub fn ar_provbygge(fil: &Path) -> std::io::Result<bool> {
    let marke = provmarke();
    let mut f = std::fs::File::open(fil)?;
    let mut bit = vec![0u8; 256 * 1024];
    // Slutet av förra biten sparas, så att ett märke som delas mellan två bitar hittas.
    let mut svans: Vec<u8> = Vec::new();
    loop {
        let n = f.read(&mut bit)?;
        if n == 0 {
            return Ok(false);
        }
        svans.extend_from_slice(&bit[..n]);
        if svans.windows(marke.len()).any(|w| w == marke.as_slice()) {
            return Ok(true);
        }
        let behall = svans.len().min(marke.len() - 1);
        svans.drain(..svans.len() - behall);
    }
}

#[cfg(test)]
pub(crate) mod prov {
    //! Låtsasfiler för testerna.

    /// Början på en ELF-fil för `plattform`, följd av `resten`.
    pub fn elf(plattform: &str, resten: &[u8]) -> Vec<u8> {
        let (klass, maskin) = super::elf_for(plattform).unwrap();
        let m = maskin.to_le_bytes();
        let mut b = vec![0x7f, b'E', b'L', b'F', klass, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, m[0], m[1]];
        b.extend_from_slice(resten);
        b
    }
}

#[cfg(test)]
mod tester {
    use super::*;

    fn v(s: &str) -> Version {
        Version::tolka(s).unwrap_or_else(|| panic!("{s} borde vara en version"))
    }

    #[test]
    fn versioner_jamfors_och_en_version_utan_bygge_ar_okand() {
        assert_eq!(v("0.1.0+202612031200").to_string(), "0.1.0+202612031200");
        assert!(v("0.1.0+202612031201") > v("0.1.0+202612031200"));
        assert!(v("0.2.0+202601010000") > v("0.1.0+202612312359"));
        assert!(!v("0.1.0+202612031200").okand());
        // Byggt på roboten utan git: bara "0.1.0". Den räknas som äldre än allt i listan,
        // också äldre än en lista med samma paketversion och lägre huvudversion.
        assert!(v("0.1.0").okand() && v("7.3.1").okand());
        assert_eq!(v("7.3.1").att_jamfora(), Version::NOLL);
        assert!(v("0.0.1+1") > v("7.3.1").att_jamfora());
        assert_eq!(v("0.1.0+202612031200").att_jamfora(), v("0.1.0+202612031200"));
        for skrap in ["", "0.1", "0.1.0.0", "0.1.0+", "0.1.0+x", "v0.1.0", "0.1.0 PROVBYGGE", "0.1.0-rc1", " 0.1.0", "0.1.0+1+2"] {
            assert_eq!(Version::tolka(skrap), None, "{skrap:?}");
        }
    }

    #[test]
    fn plattformen_finns_for_datorn_som_kor_testerna() {
        let p = plattform().expect("proven körs på Linux");
        assert!(elf_for(p).is_some(), "{p}");
    }

    #[test]
    fn bara_ett_program_for_ratt_dator_godkanns() {
        let d = std::env::temp_dir().join(format!("robotuppdatering-program-elf-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("fil");
        std::fs::write(&f, prov::elf("linux-aarch64", b"resten")).unwrap();
        assert_eq!(kontrollera_elf(&f, "linux-aarch64"), Ok(()));
        // Samma fil är fel för en 32-bitars robot och för en vanlig dator.
        assert!(kontrollera_elf(&f, "linux-armv7").is_err());
        assert!(kontrollera_elf(&f, "linux-x86_64").is_err());
        assert!(kontrollera_elf(&f, "windows-x86_64").unwrap_err().contains("okänd plattform"));
        std::fs::write(&f, prov::elf("linux-armv7", b"")).unwrap();
        assert_eq!(kontrollera_elf(&f, "linux-armv7"), Ok(()));
        assert!(kontrollera_elf(&f, "linux-aarch64").is_err());
        // En objektfil (typ 1), en firmwarefil (ARM, typ 2 men 32 bitar), ett skript, en felsida, en stump.
        let mut objekt = prov::elf("linux-aarch64", b"");
        objekt[16] = 1;
        let firmware = vec![0x7f, b'E', b'L', b'F', 1, 1, 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2, 0, 40, 0];
        for (namn, innehall) in [("objektfil", objekt), ("firmware", firmware), ("skript", b"#!/bin/sh\necho 0.1.0+202612031200\n".to_vec()), ("felsida", b"<html>404 Not Found</html>".to_vec()), ("stump", vec![0x7f, b'E', b'L', b'F'])] {
            std::fs::write(&f, innehall).unwrap();
            assert!(kontrollera_elf(&f, "linux-aarch64").is_err(), "{namn}");
        }
        assert!(kontrollera_elf(&d.join("finns-inte"), "linux-aarch64").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn ett_provbygge_kanns_igen_pa_market_i_filen() {
        let d = std::env::temp_dir().join(format!("robotuppdatering-program-prov-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("fil");
        let marke = provmarke();
        assert_eq!(marke, b"ROBOTUPPDATERING-PROVBYGGE-MED-PROVNYCKEL");
        std::fs::write(&f, prov::elf("linux-aarch64", &vec![7u8; 600_000])).unwrap();
        assert!(!ar_provbygge(&f).unwrap());
        // Märket var som helst i filen, också precis över gränsen mellan två lästa bitar.
        for plats in [20usize, 256 * 1024 - 10, 256 * 1024, 512 * 1024 - 1, 600_000 - marke.len()] {
            let mut b = prov::elf("linux-aarch64", &vec![7u8; 600_000]);
            b[plats..plats + marke.len()].copy_from_slice(&marke);
            std::fs::write(&f, b).unwrap();
            assert!(ar_provbygge(&f).unwrap(), "märket på plats {plats}");
        }
        // Ett halvt märke räknas inte.
        let mut b = prov::elf("linux-aarch64", &vec![7u8; 1000]);
        b[100..100 + marke.len() - 1].copy_from_slice(&marke[..marke.len() - 1]);
        std::fs::write(&f, b).unwrap();
        assert!(!ar_provbygge(&f).unwrap());
        assert!(ar_provbygge(&d.join("finns-inte")).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
