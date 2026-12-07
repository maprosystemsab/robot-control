//! Återanslutning när styrlänken till roboten bryts (Jonte 2026-12-07).
//!
//! Bara när en anslutning har varit uppe och sedan tappats (nätet, robotd som startas om av
//! vakthunden, websocket-fel). Aldrig när programmet startar, aldrig efter att roboten nekat
//! (någon annan kör, fel läge) och aldrig när föraren själv avbryter. Efter återanslutningen
//! är AKTIVERA av: roboten kör inte förrän föraren aktiverar igen (robotd kräver det också).

use std::time::{Duration, Instant};

/// Tid mellan försöken.
pub const VANTA: Duration = Duration::from_secs(2);
/// Så länge försöker programmet innan det ger upp och visar anslutningsskärmen.
pub const MAX_TID: Duration = Duration::from_secs(120);

/// Det programmet ska göra just nu.
#[derive(Debug, PartialEq, Eq)]
pub enum Atgard {
    /// Inget: vänta.
    Vanta,
    /// Försök ansluta till den här adressen igen.
    Forsok(String),
    /// Ge upp: tillbaka till anslutningsskärmen med den här texten.
    GeUpp(String),
}

/// Länkens läge sett från återanslutningen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lage {
    Ansluten,
    Ansluter,
    /// Bruten (fel, nätet borta, roboten stängde).
    Bruten,
    /// Roboten sa nej: återanslut inte.
    Nekad,
}

#[derive(Debug, Default)]
pub struct Ateranslutning {
    /// Adressen till roboten som senast var ansluten (sätts först när länken varit uppe).
    ansluten_mot: Option<String>,
    pagar: Option<Pagar>,
}

#[derive(Debug)]
struct Pagar {
    mal: String,
    borjade: Instant,
    nasta: Instant,
    forsok: u32,
}

impl Ateranslutning {
    /// Kallas varje bildruta med länkens läge och adressen anslutningen gäller.
    pub fn steg(&mut self, lage: Lage, adress: Option<&str>, nu: Instant) -> Atgard {
        match lage {
            Lage::Ansluten => {
                self.ansluten_mot = adress.map(str::to_string).or_else(|| self.pagar.as_ref().map(|p| p.mal.clone()));
                self.pagar = None;
                Atgard::Vanta
            }
            Lage::Ansluter => Atgard::Vanta,
            Lage::Nekad => {
                let var_igang = self.pagar.take().is_some();
                self.ansluten_mot = None;
                if var_igang { Atgard::GeUpp(String::new()) } else { Atgard::Vanta }
            }
            Lage::Bruten => {
                if self.pagar.is_none() {
                    // Bara en länk som varit uppe återansluts.
                    let Some(mal) = self.ansluten_mot.take() else { return Atgard::Vanta };
                    self.pagar = Some(Pagar { mal, borjade: nu, nasta: nu + Duration::from_millis(500), forsok: 0 });
                }
                let p = self.pagar.as_mut().expect("satt ovan");
                if nu.duration_since(p.borjade) > MAX_TID {
                    self.pagar = None;
                    return Atgard::GeUpp(format!(
                        "Anslutningen bröts och kom inte tillbaka på {} s.",
                        MAX_TID.as_secs()
                    ));
                }
                if nu < p.nasta {
                    return Atgard::Vanta;
                }
                p.forsok += 1;
                p.nasta = nu + VANTA;
                Atgard::Forsok(p.mal.clone())
            }
        }
    }

    /// Föraren avbröt, eller programmet lämnar körskärmen: ingen mer återanslutning.
    pub fn avbryt(&mut self) {
        self.pagar = None;
        self.ansluten_mot = None;
    }

    /// Pågår en återanslutning? Ger (antal försök, sekunder sedan länken bröts).
    pub fn pagar(&self, nu: Instant) -> Option<(u32, u64)> {
        self.pagar.as_ref().map(|p| (p.forsok, nu.duration_since(p.borjade).as_secs()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R: &str = "192.168.200.13";

    #[test]
    fn ateransluter_inte_utan_tidigare_anslutning() {
        // Nytt fönster: första försöket misslyckas, ingen automatisk återanslutning.
        let mut a = Ateranslutning::default();
        let t = Instant::now();
        assert_eq!(a.steg(Lage::Bruten, Some(R), t), Atgard::Vanta);
        assert_eq!(a.steg(Lage::Bruten, Some(R), t + Duration::from_secs(10)), Atgard::Vanta);
        assert!(a.pagar(t).is_none());
    }

    #[test]
    fn ateransluter_efter_tappad_lank_tills_den_ar_uppe() {
        let mut a = Ateranslutning::default();
        let t = Instant::now();
        a.steg(Lage::Ansluten, Some(R), t);
        assert_eq!(a.steg(Lage::Bruten, None, t), Atgard::Vanta);
        assert_eq!(a.steg(Lage::Bruten, None, t + Duration::from_millis(600)), Atgard::Forsok(R.into()));
        assert_eq!(a.steg(Lage::Ansluter, None, t + Duration::from_millis(700)), Atgard::Vanta);
        // Försöket misslyckas: nästa först efter VANTA.
        assert_eq!(a.steg(Lage::Bruten, None, t + Duration::from_secs(1)), Atgard::Vanta);
        assert_eq!(a.steg(Lage::Bruten, None, t + Duration::from_millis(2700)), Atgard::Forsok(R.into()));
        assert_eq!(a.pagar(t + Duration::from_secs(3)), Some((2, 3)));
        a.steg(Lage::Ansluten, None, t + Duration::from_secs(4));
        assert!(a.pagar(t).is_none());
        // Och tappas den igen återansluter den igen.
        a.steg(Lage::Bruten, None, t + Duration::from_secs(10));
        assert_eq!(a.steg(Lage::Bruten, None, t + Duration::from_secs(11)), Atgard::Forsok(R.into()));
    }

    #[test]
    fn nekad_avbryter() {
        let mut a = Ateranslutning::default();
        let t = Instant::now();
        a.steg(Lage::Ansluten, Some(R), t);
        a.steg(Lage::Bruten, None, t);
        assert_eq!(a.steg(Lage::Bruten, None, t + Duration::from_secs(1)), Atgard::Forsok(R.into()));
        assert_eq!(a.steg(Lage::Nekad, None, t + Duration::from_secs(2)), Atgard::GeUpp(String::new()));
        assert_eq!(a.steg(Lage::Bruten, None, t + Duration::from_secs(5)), Atgard::Vanta);
    }

    #[test]
    fn nekad_direkt_ateransluter_inte() {
        let mut a = Ateranslutning::default();
        let t = Instant::now();
        assert_eq!(a.steg(Lage::Nekad, Some(R), t), Atgard::Vanta);
        assert_eq!(a.steg(Lage::Bruten, Some(R), t), Atgard::Vanta);
    }

    #[test]
    fn ger_upp_efter_max_tid() {
        let mut a = Ateranslutning::default();
        let t = Instant::now();
        a.steg(Lage::Ansluten, Some(R), t);
        a.steg(Lage::Bruten, None, t);
        assert!(matches!(a.steg(Lage::Bruten, None, t + MAX_TID + Duration::from_secs(1)), Atgard::GeUpp(s) if !s.is_empty()));
        assert_eq!(a.steg(Lage::Bruten, None, t + MAX_TID + Duration::from_secs(5)), Atgard::Vanta);
    }

    #[test]
    fn avbryt_stoppar() {
        let mut a = Ateranslutning::default();
        let t = Instant::now();
        a.steg(Lage::Ansluten, Some(R), t);
        a.steg(Lage::Bruten, None, t);
        a.avbryt();
        assert_eq!(a.steg(Lage::Bruten, None, t + Duration::from_secs(3)), Atgard::Vanta);
    }
}
