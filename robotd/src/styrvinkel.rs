//! Kalibreringen av vinkelgivaren från Robotstyrning (förut bara i RControlStations terminal).
//!
//! Föraren styr hjulen med dosan till rakt fram, fullt höger och fullt vänster och trycker
//! på en knapp i varje läge. robotd skickar då styrkortets terminalkommando (`vinkel_noll`,
//! `vinkel_hoger`, `vinkel_vanster`) genom Car_Client, väntar på kortets svar och läser av
//! givaren (`vinkel`) efteråt. Värdena sparas i styrkortet; robotd sparar ingenting själv.
//!
//! Medan kalibreringen pågår styr spaken styrmotorn direkt (`styrlage duty`, bara i kortets
//! minne), annars når hjulen aldrig ändlägena: med autocentreringen går spaken bara till 93 %
//! av det förra ändläget. `styrlage vinkel` sätter tillbaka autocentreringen när föraren är
//! klar eller avbryter, när sista klienten kopplar ner (car_client_link.rs) och efter
//! [`MAX_TID`]. Samma flöde som i SentinAnt (autorobot, robotd/src/styrvinkel.rs).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use relay_protocol::{StyrvinkelKommando as K, StyrvinkelSvar};
use tokio::sync::{mpsc, oneshot};
use tokio::time::Instant;

use crate::car_client_link::ConfigRequest;
use crate::styrvinkel_text as sv;

/// Längst så här länge pågår kalibreringen (räknat från senaste steget) innan robotd själv
/// sätter tillbaka autocentreringen.
pub const MAX_TID: Duration = Duration::from_secs(15 * 60);

pub const TEXT_INGEN_GIVARE: &str = "Styrkortet har ingen vinkelgivare (svarar inte på `vinkel`).";
pub const TEXT_STA_STILLA: &str = "Roboten ska stå still när vinkelgivaren kalibreras (släpp gasen).";

/// Pågår kalibreringen, och sedan när (senaste steget)? Delas mellan huvudloopen, stegen
/// och länken till Car_Client.
#[derive(Clone, Default, Debug)]
pub struct Lage(Arc<Mutex<Option<Instant>>>);

impl Lage {
    pub fn pagar(&self) -> bool {
        self.0.lock().unwrap().is_some()
    }

    fn satt(&self, v: Option<Instant>) -> Option<Instant> {
        std::mem::replace(&mut *self.0.lock().unwrap(), v)
    }

    /// Avslutar (utan att skicka något). `true` = den pågick.
    pub fn ta_bort(&self) -> bool {
        self.satt(None).is_some()
    }

    /// Sätter kalibreringen som pågående (bara för prov).
    #[cfg(test)]
    pub fn provsatt(&self) {
        self.satt(Some(Instant::now()));
    }

    /// Har kalibreringen pågått för länge?
    pub fn for_lange(&self, nu: Instant) -> bool {
        self.0.lock().unwrap().is_some_and(|t| nu.saturating_duration_since(t) > MAX_TID)
    }

    /// Avslutar av sig själv: autocentreringen tillbaka.
    pub fn avsluta_tyst(&self, config: &mpsc::Sender<ConfigRequest>, varfor: &str) {
        if self.ta_bort() {
            tracing::warn!("Kalibreringen av vinkelgivaren avslutas: {varfor}. Autocentreringen gäller igen.");
            let _ = config.try_send(ConfigRequest::Terminal(sv::STYRLAGE_VINKEL.into()));
        }
    }
}

/// Kräver steget att roboten står still?
pub fn kraver_stilla(k: K) -> bool {
    !matches!(k, K::Las | K::Avsluta)
}

async fn fraga(config: &mpsc::Sender<ConfigRequest>, rad: &str, svar: fn(&str) -> bool) -> Result<Option<String>, String> {
    let (tx, rx) = oneshot::channel();
    config.send(ConfigRequest::TerminalSvar { rad: rad.into(), svar, svara: tx }).await.map_err(|_| "länken till styrkortet har avslutats".to_string())?;
    rx.await.unwrap_or_else(|_| Err("länken till styrkortet avbröt".into()))
}

/// Läser av givaren. `Ok(None)` = kortet har ingen vinkelgivare (eller svarar inte på `vinkel`).
async fn las(config: &mpsc::Sender<ConfigRequest>) -> Result<Option<relay_protocol::StyrvinkelAvlasning>, String> {
    Ok(fraga(config, sv::LAS, sv::ar_avlasningssvar).await?.and_then(|rad| sv::tolka_avlasning(&rad)))
}

pub fn svar(kommando: K, ok: bool, text: impl Into<String>) -> StyrvinkelSvar {
    StyrvinkelSvar { kommando, ok, text: text.into(), avlasning: None, ingen_givare: false }
}

/// Gör ett steg. Huvudloopen har redan kontrollerat föraren och att roboten står still.
pub async fn utfor(kommando: K, config: mpsc::Sender<ConfigRequest>, lage: Lage) -> StyrvinkelSvar {
    tracing::info!("Föraren: kalibrering av vinkelgivaren, {kommando:?}.");
    match kommando {
        K::Las | K::Borja => match las(&config).await {
            Err(e) => svar(kommando, false, format!("Vinkelgivaren: {e}")),
            Ok(None) => StyrvinkelSvar { ingen_givare: true, ..svar(kommando, false, TEXT_INGEN_GIVARE) },
            Ok(Some(a)) => {
                let text = if kommando == K::Borja {
                    let _ = config.send(ConfigRequest::Terminal(sv::STYRLAGE_DUTY.into())).await;
                    lage.satt(Some(Instant::now()));
                    "Kalibreringen har börjat: spaken styr nu styrmotorn direkt (autocentreringen är av tills du är klar).".to_string()
                } else {
                    format!("Avläst: {} mV, {}.", a.mv, a.vinkel_text())
                };
                StyrvinkelSvar { avlasning: Some(a), ..svar(kommando, true, text) }
            }
        },
        K::RaktFram | K::FulltHoger | K::FulltVanster => {
            if !lage.pagar() {
                return svar(kommando, false, "Börja kalibreringen först.");
            }
            lage.satt(Some(Instant::now()));
            let rad = kommando.terminalrad().unwrap_or_default();
            let (ok, text, ingen_givare) = match fraga(&config, rad, sv::ar_kalibreringssvar).await {
                Err(e) => (false, format!("Vinkelgivaren: {e}"), false),
                Ok(None) => (false, format!("Inget svar från styrkortet på `{rad}`. Inget sparat?"), false),
                Ok(Some(t)) if sv::okant_kommando(&t) => (false, TEXT_INGEN_GIVARE.to_string(), true),
                Ok(Some(t)) => (sv::kalibrering_sparad(&t) == Some(true), t, false),
            };
            let avlasning = las(&config).await.ok().flatten();
            StyrvinkelSvar { kommando, ok, text, avlasning, ingen_givare }
        }
        K::Avsluta => {
            if lage.ta_bort() {
                let _ = config.send(ConfigRequest::Terminal(sv::STYRLAGE_VINKEL.into())).await;
            }
            match las(&config).await {
                Ok(Some(a)) => StyrvinkelSvar { avlasning: Some(a), ..svar(kommando, true, "Klart: autocentreringen gäller igen.") },
                Ok(None) => StyrvinkelSvar { ingen_givare: true, ..svar(kommando, true, "Klart.") },
                Err(e) => svar(kommando, true, format!("Klart (avläsningen gick inte: {e}).")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ett låtsaskort på kanalens andra sida: svarar som firmwaren (eller som ett kort utan givare).
    fn kort(givare: bool) -> (mpsc::Sender<ConfigRequest>, Arc<Mutex<Vec<String>>>) {
        let (tx, mut rx) = mpsc::channel::<ConfigRequest>(8);
        let rader = Arc::new(Mutex::new(Vec::new()));
        let r2 = rader.clone();
        tokio::spawn(async move {
            while let Some(req) = rx.recv().await {
                match req {
                    ConfigRequest::Terminal(rad) => r2.lock().unwrap().push(rad),
                    ConfigRequest::TerminalSvar { rad, svar, svara } => {
                        r2.lock().unwrap().push(rad.clone());
                        let t = match (givare, rad.as_str()) {
                            (false, _) => sv::okant_rad(&rad),
                            (true, "vinkel") => sv::avlasningsrad(3472.0, 0.2, true, 3472.0, Some((3924.0, 3046.0)), 1),
                            (true, "vinkel_noll") => sv::kalibreringsrad(sv::Kalibreringssvar::RaktFram(3472.0)),
                            (true, "vinkel_hoger") => sv::kalibreringsrad(sv::Kalibreringssvar::Andlage(true, 3924.0, 30.0)),
                            _ => sv::kalibreringsrad(sv::Kalibreringssvar::GivarenSvararInte),
                        };
                        let _ = svara.send(Ok(svar(&t).then_some(t)));
                    }
                    _ => {}
                }
            }
        });
        (tx, rader)
    }

    #[tokio::test]
    async fn hela_flodet_med_givare() {
        let (config, rader) = kort(true);
        let lage = Lage::default();
        assert!(!utfor(K::RaktFram, config.clone(), lage.clone()).await.ok, "inget utan Börja");
        let s = utfor(K::Borja, config.clone(), lage.clone()).await;
        assert!(s.ok && lage.pagar(), "{s:?}");
        assert!(utfor(K::RaktFram, config.clone(), lage.clone()).await.ok);
        assert!(utfor(K::FulltHoger, config.clone(), lage.clone()).await.ok);
        let s = utfor(K::FulltVanster, config.clone(), lage.clone()).await;
        assert!(!s.ok && s.text.contains("svarar inte"), "{s:?}");
        let s = utfor(K::Avsluta, config.clone(), lage.clone()).await;
        assert!(s.ok && !lage.pagar() && s.avlasning.is_some(), "{s:?}");
        assert_eq!(
            *rader.lock().unwrap(),
            ["vinkel", "styrlage duty", "vinkel_noll", "vinkel", "vinkel_hoger", "vinkel", "vinkel_vanster", "vinkel", "styrlage vinkel", "vinkel"]
        );
    }

    #[tokio::test]
    async fn kort_utan_givare() {
        let (config, rader) = kort(false);
        let lage = Lage::default();
        let s = utfor(K::Borja, config.clone(), lage.clone()).await;
        assert!(!s.ok && s.ingen_givare && !lage.pagar(), "{s:?}");
        utfor(K::Avsluta, config.clone(), lage.clone()).await;
        assert!(!rader.lock().unwrap().iter().any(|r| r.starts_with("styrlage")));
    }

    #[tokio::test]
    async fn avslutas_efter_max_tid() {
        let (config, rader) = kort(true);
        let lage = Lage::default();
        utfor(K::Borja, config.clone(), lage.clone()).await;
        assert!(!lage.for_lange(Instant::now()));
        assert!(lage.for_lange(Instant::now() + MAX_TID + Duration::from_secs(1)));
        lage.avsluta_tyst(&config, "prov");
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!lage.pagar());
        assert_eq!(rader.lock().unwrap().last().map(String::as_str), Some("styrlage vinkel"));
    }
}
