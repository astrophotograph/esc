//! A target's altitude through one night, for the planner's chart.

use chrono::{DateTime, Duration, NaiveDateTime, TimeZone, Timelike, Utc};
use chrono_tz::Tz;
use serde::Serialize;

use crate::catalog;

/// Minutes between points. The chart labels every twelfth point, two hours.
pub const STEP_MINUTES: i64 = 10;
/// The Sun this far below the horizon is astronomical darkness.
const ASTRO_DARK_SUN_ALTITUDE: f64 = -18.0;

/// One point of the curve. Times are wall-clock times at the site, written
/// without an offset (`2026-12-19T21:40:00`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CurvePoint {
    pub time_local: String,
    /// `HH:MM`
    pub time_label: String,
    pub altitude_deg: f64,
    pub azimuth_deg: f64,
    pub sun_altitude_deg: f64,
}

/// When the target crosses the horizon and when it stands highest, within
/// the night shown. A target that is up (or down) all night has no rise or
/// set.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VisibilityEvents {
    pub rise_time_local: Option<String>,
    pub set_time_local: Option<String>,
    pub transit_time_local: Option<String>,
    pub max_altitude_deg: Option<f64>,
}

/// The first point of astronomical darkness and the first point after it.
/// Both are times of points on the curve. `None` where it never gets dark
/// (a summer night at high latitude).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TwilightWindow {
    pub astro_dark_start: Option<String>,
    pub astro_dark_end: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VisibilityCurve {
    pub curve: Vec<CurvePoint>,
    pub events: VisibilityEvents,
    pub twilight: TwilightWindow,
}

fn local_iso(t: NaiveDateTime) -> String {
    t.format("%Y-%m-%dT%H:%M:%S").to_string()
}

/// The noon the night containing `now` begins at: today's at the site, or
/// yesterday's while it is still before noon there (at 2 am the night that
/// matters is the one under way).
fn night_start(now: DateTime<Utc>, tz: Tz) -> NaiveDateTime {
    let local = now.with_timezone(&tz).naive_local();
    let noon = local.date().and_hms_opt(12, 0, 0).expect("noon exists");
    if local.hour() < 12 {
        noon - Duration::days(1)
    } else {
        noon
    }
}

/// A wall-clock time at the site as an instant. A time a clock change skips
/// or repeats is read as the earlier instant, or failing that as UTC.
fn instant(local: NaiveDateTime, tz: Tz) -> DateTime<Utc> {
    tz.from_local_datetime(&local)
        .earliest()
        .map(|t| t.with_timezone(&Utc))
        .unwrap_or_else(|| Utc.from_utc_datetime(&local))
}

/// The curve of a target (`ra_deg` and `dec_deg` in degrees) from the noon
/// before the night `now` falls in to the noon after, as seen from
/// `lat`/`lon`, with times in `tz`.
pub fn visibility_curve(
    ra_deg: f64,
    dec_deg: f64,
    lat: f64,
    lon: f64,
    tz: Tz,
    now: DateTime<Utc>,
) -> VisibilityCurve {
    let start = night_start(now, tz);
    let ra_hours = ra_deg / 15.0;

    let mut curve = Vec::new();
    let mut step = 0;
    while step * STEP_MINUTES <= 24 * 60 {
        let local = start + Duration::minutes(step * STEP_MINUTES);
        let at = instant(local, tz);
        let lst = catalog::local_sidereal_time(lon, at);
        let (altitude, azimuth) = catalog::altitude_azimuth(ra_hours, dec_deg, lat, lst);
        let (sun_ra, sun_dec) = catalog::sun_ra_dec(at);
        let (sun_altitude, _) = catalog::altitude_azimuth(sun_ra, sun_dec, lat, lst);
        curve.push(CurvePoint {
            time_local: local_iso(local),
            time_label: local.format("%H:%M").to_string(),
            altitude_deg: altitude,
            azimuth_deg: azimuth,
            sun_altitude_deg: sun_altitude,
        });
        step += 1;
    }

    // Where the altitude crosses the horizon between two points, to the
    // minute, taking it as a straight line between them
    let crossing = |rising: bool| -> Option<String> {
        curve.windows(2).enumerate().find_map(|(i, pair)| {
            let (a, b) = (pair[0].altitude_deg, pair[1].altitude_deg);
            let crosses = if rising {
                a < 0.0 && b >= 0.0
            } else {
                a >= 0.0 && b < 0.0
            };
            if !crosses {
                return None;
            }
            let fraction = a / (a - b);
            let minutes = (i as f64 + fraction) * STEP_MINUTES as f64;
            Some(local_iso(start + Duration::minutes(minutes.round() as i64)))
        })
    };
    let highest = curve
        .iter()
        .max_by(|a, b| a.altitude_deg.total_cmp(&b.altitude_deg));
    let events = VisibilityEvents {
        rise_time_local: crossing(true),
        set_time_local: crossing(false),
        transit_time_local: highest.map(|p| p.time_local.clone()),
        max_altitude_deg: highest.map(|p| p.altitude_deg),
    };

    let dark = |p: &CurvePoint| p.sun_altitude_deg < ASTRO_DARK_SUN_ALTITUDE;
    let dark_start = curve.iter().position(dark);
    let dark_end = dark_start.and_then(|from| {
        curve[from..]
            .iter()
            .position(|p| !dark(p))
            .map(|after| from + after)
    });
    let twilight = TwilightWindow {
        astro_dark_start: dark_start.map(|i| curve[i].time_local.clone()),
        astro_dark_end: dark_end.map(|i| curve[i].time_local.clone()),
    };

    VisibilityCurve {
        curve,
        events,
        twilight,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHICAGO: Tz = chrono_tz::America::Chicago;
    // Western Oklahoma
    const LAT: f64 = 35.4;
    const LON: f64 = -99.35;

    fn at(y: i32, m: u32, d: u32, h: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(y, m, d, h, 0, 0).unwrap()
    }

    /// M 42, in degrees.
    const M42: (f64, f64) = (83.82, -5.39);

    #[test]
    fn the_curve_runs_from_noon_to_noon_at_the_site_every_ten_minutes() {
        // 03:00 UTC on the 20th is 21:00 on the 19th in Chicago
        let c = visibility_curve(M42.0, M42.1, LAT, LON, CHICAGO, at(2026, 12, 20, 3));
        assert_eq!(c.curve.len(), 145);
        assert_eq!(c.curve[0].time_local, "2026-12-19T12:00:00");
        assert_eq!(c.curve[0].time_label, "12:00");
        assert_eq!(c.curve[1].time_label, "12:10");
        assert_eq!(c.curve[144].time_local, "2026-12-20T12:00:00");
        // every twelfth point is on an even hour, which is what the chart labels
        for p in c.curve.iter().step_by(12) {
            assert!(p.time_label.ends_with(":00"), "{}", p.time_label);
        }
    }

    #[test]
    fn before_noon_the_night_under_way_is_the_one_shown() {
        // 08:00 UTC on the 20th is 02:00 on the 20th in Chicago
        let c = visibility_curve(M42.0, M42.1, LAT, LON, CHICAGO, at(2026, 12, 20, 8));
        assert_eq!(c.curve[0].time_local, "2026-12-19T12:00:00");
        // and after noon, the night to come
        let c = visibility_curve(M42.0, M42.1, LAT, LON, CHICAGO, at(2026, 12, 20, 19));
        assert_eq!(c.curve[0].time_local, "2026-12-20T12:00:00");
    }

    #[test]
    fn orion_in_december_rises_in_the_evening_and_transits_near_midnight() {
        let c = visibility_curve(M42.0, M42.1, LAT, LON, CHICAGO, at(2026, 12, 20, 3));
        // M 42 transits at altitude 90 - 35.4 - 5.39 = 49.2 degrees
        let max = c.events.max_altitude_deg.unwrap();
        assert!((max - 49.2).abs() < 0.3, "{max}");
        // around local midnight in late December, and the site is west of
        // its zone's meridian, so a little after
        let transit = c.events.transit_time_local.unwrap();
        assert!(
            ("2026-12-19T23:30:00".."2026-12-20T01:30:00").contains(&transit.as_str()),
            "{transit}"
        );
        let rise = c.events.rise_time_local.unwrap();
        let set = c.events.set_time_local.unwrap();
        assert!(
            ("2026-12-19T17:30:00".."2026-12-19T19:30:00").contains(&rise.as_str()),
            "{rise}"
        );
        assert!(
            ("2026-12-20T05:30:00".."2026-12-20T07:30:00").contains(&set.as_str()),
            "{set}"
        );
        // up for about twelve hours, being near the celestial equator
        assert!(rise < transit && transit < set);
    }

    #[test]
    fn the_sun_is_up_at_noon_and_down_at_midnight_and_the_dark_lies_between() {
        let c = visibility_curve(M42.0, M42.1, LAT, LON, CHICAGO, at(2026, 12, 20, 3));
        assert!(
            c.curve[0].sun_altitude_deg > 25.0,
            "{}",
            c.curve[0].sun_altitude_deg
        );
        assert!(
            c.curve[72].sun_altitude_deg < -60.0,
            "{}",
            c.curve[72].sun_altitude_deg
        );

        // Sunset there is about 17:25 and astronomical dusk about 18:55
        let start = c.twilight.astro_dark_start.unwrap();
        let end = c.twilight.astro_dark_end.unwrap();
        assert!(
            ("2026-12-19T18:30:00".."2026-12-19T19:20:00").contains(&start.as_str()),
            "{start}"
        );
        assert!(
            ("2026-12-20T05:50:00".."2026-12-20T06:40:00").contains(&end.as_str()),
            "{end}"
        );
        // both are times of points on the curve, which is how the chart finds them
        for t in [&start, &end] {
            assert!(c.curve.iter().any(|p| &p.time_local == t), "{t}");
        }
    }

    #[test]
    fn a_circumpolar_target_neither_rises_nor_sets() {
        // Polaris
        let c = visibility_curve(37.95, 89.26, LAT, LON, CHICAGO, at(2026, 12, 20, 3));
        assert_eq!(c.events.rise_time_local, None);
        assert_eq!(c.events.set_time_local, None);
        assert!(c.curve.iter().all(|p| (p.altitude_deg - LAT).abs() < 1.0));
        // and one that never clears the horizon from here
        let c = visibility_curve(0.0, -80.0, LAT, LON, CHICAGO, at(2026, 12, 20, 3));
        assert_eq!(c.events.rise_time_local, None);
        assert!(c.events.max_altitude_deg.unwrap() < 0.0);
    }

    #[test]
    fn where_it_never_gets_dark_there_is_no_dark_window() {
        // Tromso at midsummer
        let oslo = chrono_tz::Europe::Oslo;
        let c = visibility_curve(M42.0, M42.1, 69.65, 18.96, oslo, at(2026, 6, 21, 20));
        assert_eq!(c.twilight.astro_dark_start, None);
        assert_eq!(c.twilight.astro_dark_end, None);
    }

    #[test]
    fn times_are_the_site_s_and_not_the_server_s() {
        // The same instant and sky, labelled for two zones: an hour apart
        let now = at(2026, 12, 20, 3);
        let chicago = visibility_curve(M42.0, M42.1, LAT, LON, CHICAGO, now);
        let denver = visibility_curve(M42.0, M42.1, LAT, LON, chrono_tz::America::Denver, now);
        let transit = |c: &VisibilityCurve| {
            NaiveDateTime::parse_from_str(
                c.events.transit_time_local.as_ref().unwrap(),
                "%Y-%m-%dT%H:%M:%S",
            )
            .unwrap()
        };
        assert_eq!(transit(&chicago) - transit(&denver), Duration::hours(1));
    }
}
