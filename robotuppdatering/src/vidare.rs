//! Roboten skickar vidare uppdateringar till programmet på datorn (Jonte 2026-12-03).
//!
//! Uppdateringsservern nås bara i vår tunnel. En kund som kör sin egen WireGuard når den inte,
//! men når alltid sin robot, och roboten sitter alltid i vår tunnel. robotd svarar därför på
//! `GET /uppdatering/uppdatering.json` och `GET /uppdatering/<fil>` på styrporten och hämtar
//! från servern åt programmet.
//!
//! Roboten litas inte på: programmet kontrollerar signatur, storlek och SHA-256 som vanligt.
//! Roboten är ändå ingen öppen dörr. Den lämnar bara ut filer som den signerade listan nämner,
//! och bara för de paket som robotens programvara hör till ([`tillaten_fil`]): en robot med
//! SentinAnt Lite lämnar aldrig ut SentinAnt.

use std::io::Read;
use std::time::Duration;

use crate::beskrivning::{self, Fel, MANIFESTFIL, STORSTA_BESKRIVNING};

/// Vägen på robotens styrport, med snedstreck sist (källans form i programmet).
pub const VAG: &str = beskrivning::VIDARE_VAG;
/// Huvudet där programmet visar robotens nyckel (robotar som har nycklar kräver den).
pub const HUVUD_NYCKEL: &str = beskrivning::VIDARE_HUVUD_NYCKEL;

/// Storleken på `fil` om roboten får lämna ut den: namnet är ett rent filnamn, listan är
/// signerad med någon av `nycklar`, och filen hör till något av paketen i `komponenter`.
///
/// `<fil>.krypt` är den krypterade kopian av en fil i listan ([`beskrivning::kryptera`]): den
/// lämnas ut på samma villkor och är [`beskrivning::KRYPT_TILLAGG`] byte större.
pub fn tillaten_fil(kuvert: &[u8], nycklar: &[[u8; 32]], komponenter: &[&str], fil: &str) -> Result<u64, Fel> {
    if !beskrivning::giltigt_filnamn(fil) {
        return Err(Fel::Manifest("otillåtet filnamn".into()));
    }
    let (namn, tillagg) = match fil.strip_suffix(beskrivning::KRYPTERAD) {
        Some(namn) => (namn, beskrivning::KRYPT_TILLAGG),
        None => (fil, 0),
    };
    let manifest = beskrivning::oppna_kuvert(kuvert, nycklar)?;
    for komponent in komponenter {
        for f in manifest.paket.get(*komponent).into_iter().flat_map(|p| p.filer.values()) {
            if f.fil == namn {
                return Ok(f.kontrollerad()?.0 + tillagg);
            }
        }
    }
    Err(Fel::Manifest("filen finns inte bland de paket som roboten lämnar ut".into()))
}

fn http() -> ureq::Agent {
    ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(8)).timeout_read(Duration::from_secs(30)).user_agent("robotuppdatering-vidare").build()
}

fn natfel(e: ureq::Error) -> Fel {
    match e {
        ureq::Error::Status(kod, _) => Fel::Nat(format!("HTTP {kod}")),
        e => Fel::Nat(e.to_string()),
    }
}

fn med_snedstreck(kalla: &str) -> String {
    format!("{}/", kalla.trim().trim_end_matches('/'))
}

/// Som [`hamta_kuvert`], från den första av källorna som svarar (vår server, sedan internet).
pub fn hamta_kuvert_fran_nagon(kallor: &[String]) -> Result<Vec<u8>, Fel> {
    beskrivning::fran_nagon(kallor, hamta_kuvert)
}

/// Som [`oppna_fil`], från den första av källorna som svarar.
pub fn oppna_fil_fran_nagon(kallor: &[String], fil: &str) -> Result<Box<dyn Read + Send + Sync + 'static>, Fel> {
    beskrivning::fran_nagon(kallor, |kalla| oppna_fil(kalla, fil))
}

/// Hämtar listan (kuvertet med signaturer) från uppdateringsservern, oöppnad.
pub fn hamta_kuvert(kalla: &str) -> Result<Vec<u8>, Fel> {
    let svar = http().get(&format!("{}{MANIFESTFIL}", med_snedstreck(kalla))).call().map_err(natfel)?;
    let mut b = Vec::new();
    svar.into_reader().take(STORSTA_BESKRIVNING + 1).read_to_end(&mut b).map_err(|e| Fel::Nat(e.to_string()))?;
    if b.len() as u64 > STORSTA_BESKRIVNING {
        return Err(Fel::Kuvert);
    }
    Ok(b)
}

/// Öppnar `fil` på uppdateringsservern för läsning. Anroparen läser högst den storlek som
/// [`tillaten_fil`] gav.
pub fn oppna_fil(kalla: &str, fil: &str) -> Result<Box<dyn Read + Send + Sync + 'static>, Fel> {
    if !beskrivning::giltigt_filnamn(fil) {
        return Err(Fel::Manifest("otillåtet filnamn".into()));
    }
    Ok(http().get(&format!("{}{fil}", med_snedstreck(kalla))).call().map_err(natfel)?.into_reader())
}

#[cfg(test)]
mod tester {
    use super::*;
    use crate::beskrivning::prov;

    const LISTA: &str = r#"{"format":1,"lopnummer":7,"paket":{
        "sentinant":{"version":"0.1.0+1","filer":{"linux-x86_64":{"fil":"sentinant-0.1.0-1-linux-x86_64","storlek":11,"sha256":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}}},
        "sentinant-lite":{"version":"0.1.0+1","filer":{"windows-x86_64":{"fil":"sentinant-lite-0.1.0-1-windows-x86_64.exe","storlek":22,"sha256":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}}},
        "firmware":{"version":"31.3","filer":{"robant":{"fil":"firmware-31.3-robant.elf","storlek":33,"sha256":"9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"}}}}}"#;

    #[test]
    fn roboten_lamnar_bara_ut_sitt_eget_pakets_filer() {
        let (par, publik) = prov::nyckel(3);
        let kuvert = prov::signerat(LISTA, &par);
        // En SentinAnt-robot lämnar ut SentinAnt, en Lite-robot bara Lite.
        assert_eq!(tillaten_fil(&kuvert, &[publik], &["sentinant"], "sentinant-0.1.0-1-linux-x86_64"), Ok(11));
        assert_eq!(tillaten_fil(&kuvert, &[publik], &["sentinant-lite"], "sentinant-lite-0.1.0-1-windows-x86_64.exe"), Ok(22));
        assert!(matches!(tillaten_fil(&kuvert, &[publik], &["sentinant-lite"], "sentinant-0.1.0-1-linux-x86_64"), Err(Fel::Manifest(_))), "Lite-roboten får inte lämna ut SentinAnt");
        assert!(matches!(tillaten_fil(&kuvert, &[publik], &["sentinant"], "firmware-31.3-robant.elf"), Err(Fel::Manifest(_))));
        // Den krypterade kopian lämnas ut på samma villkor, och är 32 byte större.
        assert_eq!(tillaten_fil(&kuvert, &[publik], &["sentinant"], "sentinant-0.1.0-1-linux-x86_64.krypt"), Ok(11 + beskrivning::KRYPT_TILLAGG));
        assert!(matches!(tillaten_fil(&kuvert, &[publik], &["sentinant-lite"], "sentinant-0.1.0-1-linux-x86_64.krypt"), Err(Fel::Manifest(_))));
        assert!(matches!(tillaten_fil(&kuvert, &[publik], &["sentinant"], "sentinant-0.1.0-1-linux-x86_64.krypt.krypt"), Err(Fel::Manifest(_))));
        // Filer som listan inte nämner, och allt som inte är ett rent filnamn.
        for namn in ["annat.bin", "../uppdatering.json", "sentinant/../x", "", ".dold", "http://x/y", "a b"] {
            assert!(matches!(tillaten_fil(&kuvert, &[publik], &["sentinant", "sentinant-lite"], namn), Err(Fel::Manifest(_))), "{namn:?}");
        }
        // En lista som inte är vår (fel nyckel, eller ändrad efter signeringen) lämnar inte ut något.
        assert_eq!(tillaten_fil(&kuvert, &[prov::nyckel(4).1], &["sentinant"], "sentinant-0.1.0-1-linux-x86_64"), Err(Fel::Signatur));
        let andrad = String::from_utf8(kuvert).unwrap().replace("\\\"storlek\\\":11", "\\\"storlek\\\":12").into_bytes();
        assert_eq!(tillaten_fil(&andrad, &[publik], &["sentinant"], "sentinant-0.1.0-1-linux-x86_64"), Err(Fel::Signatur));
    }

    /// En liten webbserver som svarar med samma sak på allt (ett svar per anslutning).
    fn server(svar: Vec<u8>, kod: &'static str) -> String {
        use std::io::Write;
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let adress = l.local_addr().unwrap();
        std::thread::spawn(move || {
            for mut s in l.incoming().flatten() {
                let mut b = [0u8; 2048];
                let _ = s.read(&mut b);
                let _ = s.write_all(format!("HTTP/1.1 {kod}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", svar.len()).as_bytes());
                let _ = s.write_all(&svar);
            }
        });
        format!("http://{adress}/sentinant")
    }

    #[test]
    fn hamtar_listan_och_filen_fran_servern() {
        let kalla = server(b"innehall".to_vec(), "200 OK");
        assert_eq!(hamta_kuvert(&kalla).unwrap(), b"innehall");
        let mut b = Vec::new();
        oppna_fil(&kalla, "sentinant-0.1.0-1-linux-x86_64").unwrap().read_to_end(&mut b).unwrap();
        assert_eq!(b, b"innehall");
        // För stor lista, fel från servern och otillåtet namn.
        assert_eq!(hamta_kuvert(&server(vec![b'x'; STORSTA_BESKRIVNING as usize + 1], "200 OK")), Err(Fel::Kuvert));
        assert_eq!(hamta_kuvert(&server(Vec::new(), "404 Not Found")), Err(Fel::Nat("HTTP 404".into())));
        assert!(matches!(oppna_fil(&kalla, "../hemligt"), Err(Fel::Manifest(_))));
    }
}
