//! Gemensam kod för uppdateringarna i SentinAnt och Robotstyrning.
//!
//! - [`protokoll`]: det klienten och robotd säger till varandra om styrkortets firmware och
//!   om robotens eget program (alltid med, bara serde).
//! - [`beskrivning`] (`kontroll`): den signerade uppdateringsbeskrivningen, samma som
//!   programuppdateringen använder (signatur, löpnummer, storlek och SHA-256).
//! - [`firmware`] (`kontroll`): firmwarens version, kortvariant och krav.
//! - [`program`] (`kontroll`): robotens eget program (robotd): paket, version, plattform.
//! - [`robot`] (`robot`): det robotd gör: söker, hämtar, kontrollerar, säkerhetskopierar,
//!   flashar med openocd och återställer om det går fel. [`robot::program`] byter robotens
//!   eget program och går tillbaka till det förra om det nya inte fungerar.
//!
//! ORIGINALET ligger i autorobot (SentinAnt), `robotuppdatering/`. robot-control har en
//! ordagrann kopia. Se Cargo.toml.

pub mod protokoll;

#[cfg(feature = "kontroll")]
pub mod beskrivning;
#[cfg(feature = "kontroll")]
pub mod firmware;
#[cfg(feature = "kontroll")]
pub mod program;

#[cfg(feature = "robot")]
pub mod robot;
#[cfg(feature = "robot")]
pub mod vidare;

/// Sant i ett bygge som godkänner provnyckeln. Ett sådant får aldrig installeras.
pub const PROVBYGGE: bool = cfg!(feature = "provnyckel");

/// Märket som bara finns i programfilen på ett provbygge. Installationsskripten letar efter
/// texten i filen (utan att starta den) och vägrar installera ett program som har den.
#[cfg(feature = "provnyckel")]
#[used]
pub static PROVMARKE: &str = "ROBOTUPPDATERING-PROVBYGGE-MED-PROVNYCKEL";
