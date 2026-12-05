//! Nödstoppet: läget som Car_Client skriver till `/tmp/nodstopp_status`.
//!
//! Själva knappen (NC-brytare mellan GPIO27 och GND) läses av Car_Client, eftersom
//! alla körkommandon — från både robotd och RControlStation — går den vägen och
//! spärras där. robotd läser bara läget för att visa det i Robotstyrning och för att
//! kräva ny AKTIVERA efter ett nödstopp.
//!
//! Filen innehåller en rad: `<läge> <unix-tid>`, där läget är `ok`, `intryckt`,
//! `sparrad` (knappen utdragen, väntar på ÅTERSTÄLL) eller `fel`.
//! Saknas filen är nödstoppet inte installerat på roboten (`None`).
//!
//! Sedan 2026-12-05 (A1) läses också paket 143 från länken: Car_Client skickar samma läge
//! där, och en firmware med nödstopp på DI1 (MP101) skickar sitt eget (A3). Det värsta läget
//! gäller. Spärrarna i Car_Client och firmwaren släpps bara av ÅTERSTÄLL (76), som robotd
//! skickar när knappen är ute och föraren har slagit av AKTIVERA ([`kvittens`]).

use std::time::{SystemTime, UNIX_EPOCH};

pub const STATUS_FILE: &str = "/tmp/nodstopp_status";

/// Car_Client skriver filen varje sekund. Äldre än så här = Car_Client hänger/är död.
const MAX_AGE_S: u64 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Estop {
    Ok,
    Pressed,
    Latched,
    Fault,
}

impl Estop {
    /// Texten som skickas till klienten i `StatusUpdate::estop`.
    pub fn as_str(self) -> &'static str {
        match self {
            Estop::Ok => "ok",
            Estop::Pressed => "intryckt",
            Estop::Latched => "sparrad",
            Estop::Fault => "fel",
        }
    }
}

/// Läser läget. `None` = inget nödstopp installerat (filen saknas).
pub fn read() -> Option<Estop> {
    let text = std::fs::read_to_string(STATUS_FILE).ok()?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    Some(parse(&text, now))
}

/// Läget i paket 143 (`[id][143][läge]`), som både Car_Client (GPIO27) och en firmware byggd
/// med nödstopp på DI1 (MP101) skickar varje sekund: 0 ok, 1 intryckt, 2 spärrad, annat fel.
pub fn fran_143(lage: u8) -> Estop {
    match lage {
        0 => Estop::Ok,
        1 => Estop::Pressed,
        2 => Estop::Latched,
        _ => Estop::Fault,
    }
}

/// Hur allvarligt ett läge är, för att väga ihop två källor.
fn allvar(e: Estop) -> u8 {
    match e {
        Estop::Ok => 0,
        Estop::Latched => 1,
        Estop::Pressed => 2,
        Estop::Fault => 3,
    }
}

/// Det värsta av två lägen (Car_Clients fil och styrkortets paket). `None` = ingen källa.
pub fn varst(a: Option<Estop>, b: Option<Estop>) -> Option<Estop> {
    match (a, b) {
        (Some(x), Some(y)) => Some(if allvar(y) > allvar(x) { y } else { x }),
        (x, None) => x,
        (None, y) => y,
    }
}

/// Vad ett kommando från föraren betyder för spärren efter ett nödstopp (A1, 2026-12-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kvittens {
    /// Inget händer än.
    Vanta,
    /// Knappen är ute och föraren har slagit av AKTIVERA: skicka ÅTERSTÄLL (76) till
    /// Car_Client och styrkortet, vars spärrar bara släpps av det.
    Skicka76,
    /// Allt är OK och AKTIVERA av: robotd:s egen spärr släpps.
    Slapp,
}

pub fn kvittens(aktiverad: bool, lage: Option<Estop>) -> Kvittens {
    match (aktiverad, lage) {
        (true, _) => Kvittens::Vanta,
        (false, None | Some(Estop::Ok)) => Kvittens::Slapp,
        (false, Some(Estop::Latched)) => Kvittens::Skicka76,
        (false, Some(Estop::Pressed | Estop::Fault)) => Kvittens::Vanta,
    }
}

fn parse(text: &str, now: u64) -> Estop {
    let mut parts = text.split_whitespace();
    let state = parts.next().unwrap_or("");
    let written: Option<u64> = parts.next().and_then(|t| t.parse().ok());
    if written.is_none_or(|w| now.saturating_sub(w) > MAX_AGE_S) {
        return Estop::Fault;
    }
    match state {
        "ok" => Estop::Ok,
        "intryckt" => Estop::Pressed,
        "sparrad" => Estop::Latched,
        _ => Estop::Fault,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lagen() {
        assert_eq!(parse("ok 1000\n", 1001), Estop::Ok);
        assert_eq!(parse("intryckt 1000\n", 1000), Estop::Pressed);
        assert_eq!(parse("sparrad 1000", 1002), Estop::Latched);
        assert_eq!(parse("fel 1000", 1000), Estop::Fault);
    }

    #[test]
    fn paket_143_tolkas() {
        assert_eq!(fran_143(0), Estop::Ok);
        assert_eq!(fran_143(1), Estop::Pressed);
        assert_eq!(fran_143(2), Estop::Latched);
        assert_eq!(fran_143(3), Estop::Fault);
        assert_eq!(fran_143(9), Estop::Fault);
    }

    /// Car_Clients knapp (filen) och styrkortets (paket 143) vägs ihop: det värsta gäller.
    #[test]
    fn varsta_laget_galler() {
        use Estop::*;
        assert_eq!(varst(None, None), None);
        assert_eq!(varst(Some(Ok), None), Some(Ok));
        assert_eq!(varst(None, Some(Latched)), Some(Latched));
        assert_eq!(varst(Some(Ok), Some(Pressed)), Some(Pressed));
        assert_eq!(varst(Some(Latched), Some(Pressed)), Some(Pressed));
        assert_eq!(varst(Some(Fault), Some(Pressed)), Some(Fault));
        assert_eq!(varst(Some(Latched), Some(Ok)), Some(Latched));
    }

    /// A1 (2026-12-05): spärren i Car_Client och styrkortet släpps bara av 76 (ÅTERSTÄLL). Lite
    /// skickar 76 när knappen är ute och föraren har slagit av AKTIVERA, och släpper sin egen
    /// spärr när läget sedan är OK.
    #[test]
    fn kvittensen() {
        use Estop::*;
        assert_eq!(kvittens(true, Some(Latched)), Kvittens::Vanta, "AKTIVERA på: ingen kvittens");
        assert_eq!(kvittens(true, Some(Ok)), Kvittens::Vanta);
        assert_eq!(kvittens(false, Some(Pressed)), Kvittens::Vanta, "knappen intryckt");
        assert_eq!(kvittens(false, Some(Fault)), Kvittens::Vanta);
        assert_eq!(kvittens(false, Some(Latched)), Kvittens::Skicka76);
        assert_eq!(kvittens(false, Some(Ok)), Kvittens::Slapp);
        assert_eq!(kvittens(false, None), Kvittens::Slapp, "inget nödstopp installerat");
    }

    #[test]
    fn gammal_eller_trasig_fil_ar_fel() {
        assert_eq!(parse("ok 1000", 1010), Estop::Fault);
        assert_eq!(parse("ok", 1000), Estop::Fault);
        assert_eq!(parse("", 1000), Estop::Fault);
        assert_eq!(parse("konstigt 1000", 1000), Estop::Fault);
    }
}
