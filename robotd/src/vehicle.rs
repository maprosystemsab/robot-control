//! Fordonsdata som räknas fram i robotd (2026-10-05): batteriprocent, om batteriet
//! laddas, effekt, förbrukning (Wh/km) och räckvidd.
//!
//! - **Procent:** ur vilospänningen (LiFePO4-kurva eller linjärt, `VehicleConfig`).
//!   Spänningen sjunker under last, så procenten bestäms när roboten står still och
//!   räknas sedan ner med förbrukad energi under körningen (kräver kapaciteten).
//! - **Fulladdat:** har laddaren hållit toppspänningen (`FULL_CELL_V` per cell) i
//!   `FULL_HOLD` medan roboten står still visas 100 %, som sedan räknas ner med
//!   förbrukad energi. Annars hoppade procenten ner till vilospänningens (FMV 1:
//!   99 % med laddaren i, 88 % direkt när den drogs ur, 2026-12-18).
//! - **Laddning:** roboten har stått still i minst `REST_BEFORE` och spänningen har
//!   stigit mer än `CHARGE_SLOPE_V_PER_MIN` under den senaste minuten. Direkt efter
//!   körning stiger spänningen lite av sig själv (batteriet "hämtar sig"), därför
//!   väntar vi först. Medan roboten kör går det inte att avgöra (`None`).
//! - **Effekt:** |VESC:ernas motorström × duty| × batterispänning ≈ effekten ur batteriet.
//! - **Elverket igång** (`update_med_elverk`): procenten tas direkt ur spänningskurvan och
//!   ingen energi räknas (Maxim+ syns annars som förbrukning). Når laddningen toppen blir
//!   det 100 %; när Hondan stängs av tar vilan/nedräkningen över igen (Jonte 2026-12-18).
//! - **Förbrukning och räckvidd:** energi och sträcka summeras under körningen;
//!   räckvidd = kvarvarande energi / förbrukning. Kräver batteriets kapacitet.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use crate::config::VehicleConfig;
use crate::vesc_can::VescStatusEntry;

/// Hur länge roboten ska ha stått still innan laddning bedöms.
const REST_BEFORE: Duration = Duration::from_secs(90);
/// Mätfönster för laddning.
const CHARGE_WINDOW: Duration = Duration::from_secs(60);
/// Stigning som räknas som laddning (V per minut).
const CHARGE_SLOPE_V_PER_MIN: f32 = 0.05;
/// Under så här låg fart och effekt räknas roboten som stillastående.
const STILL_SPEED_MS: f32 = 0.1;
const STILL_POWER_W: f32 = 30.0;
/// Förbrukning visas först efter så här lång sträcka (mindre ger orimliga värden).
const MIN_DISTANCE_FOR_RATE_M: f64 = 200.0;
/// Längre glapp mellan mätningar än så räknas inte in (länken var nere).
const MAX_DT: Duration = Duration::from_secs(5);
/// Så länge ska roboten stå still innan vilospänningen ger ny procent.
const REST_FOR_PERCENT: Duration = Duration::from_secs(60);

/// Fulladdat: minst så här hög cellspänning. Laddarens underhållsladdning är 13,6 V per
/// 12 V-batteri = 3,40 V. Elverket trappar ned de sista 0,6 V före `full` 54,2 V och
/// stannar där: 54,1 V (3,38 V) nås först när strömmen fallit till ca 6 A. Elverkets 30 A
/// gav bara 53,6-53,7 V (3,35 V) vid 20-30 % ...
const FULL_CELL_V: f32 = 3.38;
/// ... eller minst så här många procent ur spänningen för ett linjärt batteri ...
const FULL_PERCENT_LINEAR: f32 = 99.0;
/// ... i så här lång tid medan roboten står still.
const FULL_HOLD: Duration = Duration::from_secs(60);
/// Fulladdningen släpps när den nedräknade procenten kommit hit (därunder gäller
/// vilospänningen igen), eller när vilospänningen säger så här mycket mindre.
const FULL_RELEASE_PERCENT: f32 = 90.0;
const FULL_DISAGREE_PERCENT: f32 = 30.0;

/// LiFePO4-cellens vilospänning (V) mot laddning (%). Kurvan är mycket flat mellan
/// 20 och 90 %, så procenten där är ungefärlig. Toppen rättad 2026-12-18 efter den
/// vanliga vilotabellen: ett fulladdat batteri som vilat ligger på ca 3,33-3,35 V
/// (förut 3,35 V = 90 %).
const LIFEPO4_CELL: [(f32, f32); 12] = [
    (2.50, 0.0),
    (3.00, 10.0),
    (3.20, 20.0),
    (3.22, 30.0),
    (3.25, 40.0),
    (3.26, 50.0),
    (3.27, 60.0),
    (3.285, 70.0),
    (3.30, 80.0),
    (3.325, 90.0),
    (3.35, 99.0),
    (3.40, 100.0),
];

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BatteryModel {
    LiFePO4 { cells: u32 },
    Linear { empty_v: f32, full_v: f32 },
}

impl BatteryModel {
    pub fn from_config(c: &VehicleConfig) -> Self {
        if c.battery_type.eq_ignore_ascii_case("lifepo4") && c.battery_series_cells > 0 {
            BatteryModel::LiFePO4 { cells: c.battery_series_cells }
        } else {
            BatteryModel::Linear { empty_v: c.battery_empty_v, full_v: c.battery_full_v }
        }
    }

    pub fn percent(&self, v_in: f32) -> f32 {
        match *self {
            BatteryModel::Linear { empty_v, full_v } => battery_percent(v_in, empty_v, full_v),
            BatteryModel::LiFePO4 { cells } => {
                let v = v_in / cells as f32;
                let t = &LIFEPO4_CELL;
                if v <= t[0].0 {
                    return 0.0;
                }
                for w in t.windows(2) {
                    let ((v0, p0), (v1, p1)) = (w[0], w[1]);
                    if v <= v1 {
                        return p0 + (p1 - p0) * (v - v0) / (v1 - v0);
                    }
                }
                100.0
            }
        }
    }

    /// Laddarens toppspänning (se `FULL_CELL_V`).
    fn at_top(&self, v_in: f32) -> bool {
        match *self {
            BatteryModel::Linear { .. } => self.percent(v_in) >= FULL_PERCENT_LINEAR,
            BatteryModel::LiFePO4 { cells } => v_in / cells as f32 >= FULL_CELL_V,
        }
    }
}

pub fn battery_percent(v_in: f32, empty_v: f32, full_v: f32) -> f32 {
    if full_v <= empty_v {
        return 0.0;
    }
    ((v_in - empty_v) / (full_v - empty_v) * 100.0).clamp(0.0, 100.0)
}

/// Effekten ur batteriet (W) från VESC:ernas status: |motorström × duty| × spänning.
/// (Med tecken prövades 2026-12-18, men Maxim+ gav plus när den laddade.)
pub fn power_from_vescs(vescs: &[VescStatusEntry], v_in: f32) -> f32 {
    vescs
        .iter()
        .filter(|e| e.is_fresh())
        .map(|e| (e.current_a * e.duty).abs() * v_in)
        .sum()
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VehicleFigures {
    pub percent: f32,
    pub charging: Option<bool>,
    pub power_w: f32,
    pub wh_per_km: Option<f32>,
    pub range_km: Option<f32>,
}

#[derive(Debug)]
pub struct VehicleTracker {
    model: BatteryModel,
    capacity_wh: Option<f32>,
    /// Procent vid senaste vila och energin (Wh) som var förbrukad då.
    rest_percent: Option<(f32, f64)>,
    /// (tid, spänning) för laddningsbedömningen.
    volts: VecDeque<(Instant, f32)>,
    still_since: Option<Instant>,
    /// Stilla med laddarens toppspänning sedan.
    top_since: Option<Instant>,
    /// Laddat fullt: 100 % räknas ner, vilospänningen väntar.
    full_charged: bool,
    /// Elverket var igång vid förra mätningen.
    elverk_forut: bool,
    last: Option<Instant>,
    energy_wh: f64,
    distance_m: f64,
}

impl VehicleTracker {
    pub fn new(model: BatteryModel, capacity_wh: Option<f32>) -> Self {
        Self {
            model,
            capacity_wh,
            rest_percent: None,
            volts: VecDeque::new(),
            still_since: None,
            top_since: None,
            full_charged: false,
            elverk_forut: false,
            last: None,
            energy_wh: 0.0,
            distance_m: 0.0,
        }
    }

    /// Ny mätning. `speed_ms` är farten (tecken spelar ingen roll), `power_w` effekten.
    pub fn update(&mut self, now: Instant, v_in: f32, speed_ms: f32, power_w: f32) -> VehicleFigures {
        self.update_med_elverk(now, v_in, speed_ms, power_w, false)
    }

    /// Som `update`, och `elverk_igang` = elverket går eller startar.
    pub fn update_med_elverk(&mut self, now: Instant, v_in: f32, speed_ms: f32, power_w: f32, elverk_igang: bool) -> VehicleFigures {
        if let Some(prev) = self.last {
            let dt = now.saturating_duration_since(prev);
            if dt <= MAX_DT {
                let s = dt.as_secs_f64();
                if !elverk_igang {
                    self.energy_wh += power_w.max(0.0) as f64 * s / 3600.0;
                }
                self.distance_m += speed_ms.abs() as f64 * s;
            }
        }
        self.last = Some(now);

        let still = speed_ms.abs() < STILL_SPEED_MS && power_w < STILL_POWER_W;
        let idle = still && !elverk_igang;
        if still {
            self.still_since.get_or_insert(now);
        } else {
            self.still_since = None;
            self.volts.clear();
        }
        self.volts.push_back((now, v_in));
        while self.volts.front().is_some_and(|(t, _)| now.saturating_duration_since(*t) > CHARGE_WINDOW) {
            self.volts.pop_front();
        }

        let volt_percent = self.model.percent(v_in);
        let cap = self.capacity_wh.filter(|c| *c > 0.0);
        // Med elverket igång syns Maxim+ som effekt: stilla = bara farten.
        let stilla_for_topp = if elverk_igang { speed_ms.abs() < STILL_SPEED_MS } else { still };
        if cap.is_some() && stilla_for_topp && self.model.at_top(v_in) {
            let since = *self.top_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= FULL_HOLD {
                self.full_charged = true;
                self.rest_percent = Some((100.0, self.energy_wh));
            }
        } else {
            self.top_since = None;
        }
        if self.elverk_forut && !elverk_igang && !self.full_charged {
            // Hondan stängdes av utan att nå toppen: vilan bestämmer procenten igen.
            self.rest_percent = None;
        }
        self.elverk_forut = elverk_igang;
        if elverk_igang {
            let percent = if self.full_charged { 100.0 } else { volt_percent };
            return VehicleFigures { percent, charging: Some(true), power_w, wh_per_km: None, range_km: None };
        }
        if let (true, Some((p, e0)), Some(cap)) = (self.full_charged, self.rest_percent, cap) {
            let counted = p - ((self.energy_wh - e0) / cap as f64 * 100.0) as f32;
            let rested = idle && self.still_since.is_some_and(|s| now.saturating_duration_since(s) >= REST_FOR_PERCENT);
            if counted <= FULL_RELEASE_PERCENT || (rested && volt_percent < counted - FULL_DISAGREE_PERCENT) {
                self.full_charged = false;
            }
        }
        if idle && !self.full_charged {
            let rested = self.still_since.is_some_and(|s| now.saturating_duration_since(s) >= REST_FOR_PERCENT);
            if rested || self.rest_percent.is_none() {
                self.rest_percent = Some((volt_percent, self.energy_wh));
            }
        }
        let percent = match (self.rest_percent, self.capacity_wh) {
            (Some((p, e0)), Some(cap)) if cap > 0.0 => {
                (p - ((self.energy_wh - e0) / cap as f64 * 100.0) as f32).clamp(0.0, 100.0)
            }
            _ => volt_percent,
        };
        let charging = self.charging(now);
        let wh_per_km = (self.distance_m >= MIN_DISTANCE_FOR_RATE_M)
            .then(|| (self.energy_wh / (self.distance_m / 1000.0)) as f32)
            .filter(|w| *w > 0.0);
        let range_km = match (self.capacity_wh, wh_per_km) {
            (Some(cap), Some(rate)) => Some(percent / 100.0 * cap / rate),
            _ => None,
        };
        VehicleFigures { percent, charging, power_w, wh_per_km, range_km }
    }

    fn charging(&self, now: Instant) -> Option<bool> {
        let since = self.still_since?;
        if now.saturating_duration_since(since) < REST_BEFORE {
            return None;
        }
        // Bara mätningar efter vilan, och ett fönster på minst halva tiden.
        let pts: Vec<(f32, f32)> = self
            .volts
            .iter()
            .filter(|(t, _)| *t >= since + REST_BEFORE - CHARGE_WINDOW)
            .map(|(t, v)| (now.saturating_duration_since(*t).as_secs_f32(), *v))
            .collect();
        if pts.len() < 5 {
            return None;
        }
        let span = pts.iter().map(|p| p.0).fold(0.0, f32::max);
        if span < CHARGE_WINDOW.as_secs_f32() / 2.0 {
            return None;
        }
        // Minsta kvadrat: lutning i V per sekund (x = sekunder SEDAN, därför minus).
        let n = pts.len() as f32;
        let mx = pts.iter().map(|p| p.0).sum::<f32>() / n;
        let my = pts.iter().map(|p| p.1).sum::<f32>() / n;
        let sxy: f32 = pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum();
        let sxx: f32 = pts.iter().map(|p| (p.0 - mx).powi(2)).sum();
        if sxx <= 0.0 {
            return None;
        }
        let v_per_min = -(sxy / sxx) * 60.0;
        Some(v_per_min > CHARGE_SLOPE_V_PER_MIN)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIN: BatteryModel = BatteryModel::Linear { empty_v: 42.0, full_v: 54.4 };

    #[test]
    fn lifepo4_kurva() {
        let m = BatteryModel::LiFePO4 { cells: 16 };
        assert_eq!(m.percent(38.0), 0.0);
        assert_eq!(m.percent(56.0), 100.0);
        assert!((m.percent(16.0 * 3.26) - 50.0).abs() < 0.1);
        assert!((m.percent(16.0 * 3.21) - 25.0).abs() < 0.1);
        let c = VehicleConfig::default();
        assert_eq!(BatteryModel::from_config(&c), m);
    }

    #[test]
    fn procent_raknas_ner_med_energi_under_korning() {
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(BatteryModel::LiFePO4 { cells: 16 }, Some(4096.0));
        // Står still på 52,16 V (50 %), kör sedan 1 h med 409,6 W => 10 % av 4096 Wh.
        let f = tr.update(t0, 16.0 * 3.26, 0.0, 0.0);
        assert!((f.percent - 50.0).abs() < 0.1);
        let mut f = f;
        for s in 1..=3600 {
            // Spänningen sjunker under last, men det ska inte synas i procenten.
            f = tr.update(t0 + Duration::from_secs(s), 16.0 * 3.15, 1.0, 409.6);
        }
        assert!((f.percent - 40.0).abs() < 0.2, "{}", f.percent);
    }

    #[test]
    fn hundra_procent_efter_fulladdning() {
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(BatteryModel::LiFePO4 { cells: 16 }, Some(4096.0));
        let mut s = 0u64;
        let mut steg = |tr: &mut VehicleTracker, v: f32, sek: u64, fart: f32, w: f32| {
            let mut f = None;
            for _ in 0..sek {
                s += 1;
                f = Some(tr.update(t0 + Duration::from_secs(s), v, fart, w));
            }
            f.unwrap()
        };
        // Laddaren i: 54,4 V (3,40 V/cell) i 3 min.
        let f = steg(&mut tr, 54.4, 180, 0.0, 0.0);
        assert_eq!(f.percent, 100.0);
        // Laddaren ur: vilospänning 53,3 V (ca 92 % i tabellen) i 10 min. Ska stå 100 %.
        let f = steg(&mut tr, 53.3, 600, 0.0, 0.0);
        assert_eq!(f.percent, 100.0, "hoppade ner efter urdragningen");
        // Kör 409,6 W i 30 min = 5 % av 4096 Wh, och stå still igen: 95 %.
        steg(&mut tr, 52.0, 1800, 1.0, 409.6);
        let f = steg(&mut tr, 53.2, 120, 0.0, 0.0);
        assert!((f.percent - 95.0).abs() < 0.2, "{}", f.percent);
        // Kör ytterligare 6 % (under 90): vilospänningen tar över igen.
        steg(&mut tr, 52.0, 2160, 1.0, 409.6);
        let f = steg(&mut tr, 16.0 * 3.26, 120, 0.0, 0.0);
        assert!((f.percent - 50.0).abs() < 0.2, "{}", f.percent);
    }

    #[test]
    fn elverkets_spanning_ar_inte_fulladdat() {
        // Elverket med 30 A gav 53,6-53,7 V vid 20-30 %: får inte räknas som fulladdat.
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(BatteryModel::LiFePO4 { cells: 16 }, Some(4096.0));
        for s in 0..600 {
            tr.update(t0 + Duration::from_secs(s), 53.7, 0.0, 0.0);
        }
        // Sedan vila på 52,0 V (40 %): vilospänningen ska gälla, inte 100 %.
        let f = (0..100).map(|i| tr.update(t0 + Duration::from_secs(600 + i), 16.0 * 3.25, 0.0, 0.0)).last().unwrap();
        assert!((f.percent - 40.0).abs() < 0.2, "{}", f.percent);
    }

    #[test]
    fn elverket_ger_kurvan_sedan_vila_eller_hundra() {
        // Maxim+ syns som 1 600 W (belopp) medan elverket laddar: inte förbrukning.
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(BatteryModel::LiFePO4 { cells: 16 }, Some(4096.0));
        let f = tr.update(t0, 51.2, 0.0, 0.0);
        assert!((f.percent - 20.0).abs() < 0.1);
        // Elverket laddar på 53,7 V i 30 min: procenten ur kurvan (99 %), "laddar".
        let mut f = f;
        for s in 1..=1800 {
            f = tr.update_med_elverk(t0 + Duration::from_secs(s), 53.7, 0.0, 1600.0, true);
        }
        assert!((f.percent - 99.1).abs() < 0.3, "{}", f.percent);
        assert_eq!(f.charging, Some(true));
        // Hondan stängs av utan att nå toppen: vilan tar över, efter en minut 53,2 V = 90 %.
        for s in 1801..=1900 {
            f = tr.update_med_elverk(t0 + Duration::from_secs(s), 52.0 + 1.2, 0.0, 0.0, false);
        }
        assert!((f.percent - 90.0).abs() < 0.3, "{}", f.percent);
        // Ny laddning som når toppen 54,15 V i en minut: 100 %, kvar efter avstängningen.
        for s in 1901..=2000 {
            f = tr.update_med_elverk(t0 + Duration::from_secs(s), 54.15, 0.0, 300.0, true);
        }
        assert_eq!(f.percent, 100.0);
        for s in 2001..=2700 {
            f = tr.update_med_elverk(t0 + Duration::from_secs(s), 53.4, 0.0, 0.0, false);
        }
        assert_eq!(f.percent, 100.0);
        // Energin under laddningen räknades inte som förbrukning.
        assert!(f.wh_per_km.is_none());
    }

    #[test]
    fn vilande_fullt_batteri_ar_nara_hundra() {
        let m = BatteryModel::LiFePO4 { cells: 16 };
        assert!((m.percent(53.5) - 96.7).abs() < 0.2, "{}", m.percent(53.5));
        assert!((m.percent(53.3) - 92.2).abs() < 0.2, "{}", m.percent(53.3));
    }

    #[test]
    fn procent_linjart_och_klampat() {
        assert_eq!(battery_percent(42.0, 42.0, 54.4), 0.0);
        assert!((battery_percent(48.2, 42.0, 54.4) - 50.0).abs() < 0.1);
        assert_eq!(battery_percent(60.0, 42.0, 54.4), 100.0);
        assert_eq!(battery_percent(50.0, 50.0, 50.0), 0.0);
    }

    #[test]
    fn effekt_fran_vesc() {
        let e = |cur, duty, age| VescStatusEntry { can_id: 1, age_ms: age, rpm: 0, current_a: cur, duty };
        let p = power_from_vescs(&[e(10.0, 0.5, 100), e(-4.0, 0.25, 100), e(99.0, 1.0, 9_000)], 48.0);
        assert!((p - (5.0 + 1.0) * 48.0).abs() < 0.01); // gammal VESC räknas inte
    }

    #[test]
    fn laddning_kannas_igen_efter_vila() {
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(LIN, None);
        let mut last = None;
        // 3 minuter stilla, spänningen stiger 0,2 V/min (generatorn laddar).
        for s in 0..=180 {
            let v = 48.0 + 0.2 * s as f32 / 60.0;
            last = Some(tr.update(t0 + Duration::from_secs(s), v, 0.0, 5.0));
            if s < 90 {
                assert_eq!(last.unwrap().charging, None, "för tidigt vid {s} s");
            }
        }
        assert_eq!(last.unwrap().charging, Some(true));
    }

    #[test]
    fn ingen_laddning_nar_spanningen_ar_still() {
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(LIN, None);
        let mut f = None;
        for s in 0..=200 {
            f = Some(tr.update(t0 + Duration::from_secs(s), 48.0 - 0.01 * s as f32 / 60.0, 0.0, 5.0));
        }
        assert_eq!(f.unwrap().charging, Some(false));
    }

    #[test]
    fn under_korning_gar_laddning_inte_att_avgora() {
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(LIN, None);
        let mut f = None;
        for s in 0..=200 {
            f = Some(tr.update(t0 + Duration::from_secs(s), 48.0, 1.0, 300.0));
        }
        assert_eq!(f.unwrap().charging, None);
    }

    #[test]
    fn forbrukning_och_rackvidd() {
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(LIN, Some(2400.0));
        let mut f = None;
        // 1 m/s och 360 W i 400 s: 400 m och 40 Wh => 100 Wh/km.
        for s in 0..=400 {
            f = Some(tr.update(t0 + Duration::from_secs(s), 48.2, 1.0, 360.0));
        }
        let f = f.unwrap();
        assert!((f.wh_per_km.unwrap() - 100.0).abs() < 1.0, "{:?}", f.wh_per_km);
        // 50 % av 2400 Wh = 1200 Wh / 100 Wh/km = 12 km
        assert!((f.range_km.unwrap() - 12.0).abs() < 0.3, "{:?}", f.range_km);
    }

    #[test]
    fn ingen_rackvidd_utan_kapacitet_eller_for_kort_stracka() {
        let t0 = Instant::now();
        let mut tr = VehicleTracker::new(LIN, None);
        let mut f = None;
        for s in 0..=400 {
            f = Some(tr.update(t0 + Duration::from_secs(s), 48.2, 1.0, 360.0));
        }
        assert_eq!(f.unwrap().range_km, None);
        let mut tr = VehicleTracker::new(LIN, Some(2400.0));
        let f = tr.update(t0, 48.2, 1.0, 360.0);
        assert_eq!(f.wh_per_km, None);
    }
}
