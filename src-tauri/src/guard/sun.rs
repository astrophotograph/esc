//! The Sun. Pointing a Seestar at it without a solar filter destroys the
//! sensor, so a goto that lands near the Sun is refused unless the caller
//! says a solar filter is fitted (`confirmedSolar: true`).
//!
//! The decision is made from coordinates alone. A target's name is not
//! used: something called "Sun" elsewhere on the sky is fine, and the Sun's
//! position under any other name is not.
//!
//! What this rule does not cover, on purpose: a jog (`telescope_move`) has
//! no target, so jogging by hand toward the Sun is not stopped here. Nor is
//! anything the telescope does by itself that never passes the guard.
//!
//! Accuracy: the Sun's position is good to a few hundredths of a degree
//! and is of date, where a goto's coordinates are J2000. The two frames
//! differ by about a third of a degree in this decade, which is small
//! against [`SUN_EXCLUSION_DEG`].

use chrono::{DateTime, Duration, Utc};
use serde_json::Value;

use super::{Call, GuardCtx, Rule, Verdict};
use crate::catalog::sun_ra_dec;
use crate::core::schedule::target_ra_dec;

/// How near the Sun, in degrees, a target may not be.
pub const SUN_EXCLUSION_DEG: f64 = 10.0;

/// The payload member that, `true`, says a solar filter is fitted.
pub const OVERRIDE_FLAG: &str = "confirmedSolar";

/// How far ahead a plan is checked. A plan's start times are minutes after
/// the telescope's local midnight and can run past the next one, and the
/// guard does not know the telescope's time zone; so every target is held
/// clear of everywhere the Sun will be over the next two days. The Sun
/// moves about a degree a day.
const PLAN_HORIZON_HOURS: i64 = 48;
const PLAN_STEP_HOURS: usize = 6;

/// The angle between two points on the sky, in degrees. RA in hours, Dec
/// in degrees.
pub fn separation_deg(ra1_h: f64, dec1_deg: f64, ra2_h: f64, dec2_deg: f64) -> f64 {
    // Haversine: unlike the cosine rule it keeps its precision for points
    // that are close together, which is where the answer matters
    let (d1, d2) = (dec1_deg.to_radians(), dec2_deg.to_radians());
    let d_ra = ((ra1_h - ra2_h) * 15.0).to_radians();
    let a = ((d1 - d2) / 2.0).sin().powi(2) + d1.cos() * d2.cos() * (d_ra / 2.0).sin().powi(2);
    (2.0 * a.sqrt().clamp(0.0, 1.0).asin()).to_degrees()
}

/// How far a point is from the Sun at `at`, in degrees.
pub fn degrees_from_sun(ra_h: f64, dec_deg: f64, at: DateTime<Utc>) -> f64 {
    let (sun_ra, sun_dec) = sun_ra_dec(at);
    separation_deg(ra_h, dec_deg, sun_ra, sun_dec)
}

/// Refuses a goto, or a plan, that points within [`SUN_EXCLUSION_DEG`] of
/// the Sun.
pub struct SunAvoidance;

impl SunAvoidance {
    fn refuse(&self, message: String) -> Verdict {
        Verdict::Refuse {
            rule: self.name(),
            message,
            override_flag: Some(OVERRIDE_FLAG),
        }
    }
}

impl Rule for SunAvoidance {
    fn name(&self) -> &'static str {
        "sun_avoidance"
    }

    fn check(&self, call: &Call, ctx: &GuardCtx) -> Verdict {
        // Only the boolean. A string "true" is a caller that did not mean it.
        if call.payload.get(OVERRIDE_FLAG) == Some(&Value::Bool(true)) {
            return Verdict::Allow;
        }
        match call.name {
            "goto_target" => {
                // Missing or non-numeric coordinates are the command's to
                // refuse; it sends nothing without both
                let (Some(ra), Some(dec)) =
                    (number(call.payload, "ra"), number(call.payload, "dec"))
                else {
                    return Verdict::Allow;
                };
                let from_sun = degrees_from_sun(ra, dec, ctx.now);
                if from_sun < SUN_EXCLUSION_DEG {
                    self.refuse(format!(
                        "the target is {from_sun:.1}° from the Sun, inside the {SUN_EXCLUSION_DEG}° \
                         exclusion zone; a solar filter must be fitted"
                    ))
                } else {
                    Verdict::Allow
                }
            }
            "schedule_set_view_plan" => {
                let targets = call
                    .payload
                    .get("plan")
                    .and_then(|plan| plan.get("list"))
                    .and_then(Value::as_array);
                for (index, target) in targets.into_iter().flatten().enumerate() {
                    // The command refuses a target without coordinates
                    let Some((ra, dec)) = target_ra_dec(target) else {
                        continue;
                    };
                    let nearest = (0..=PLAN_HORIZON_HOURS)
                        .step_by(PLAN_STEP_HOURS)
                        .map(|hours| degrees_from_sun(ra, dec, ctx.now + Duration::hours(hours)))
                        .fold(f64::INFINITY, f64::min);
                    if nearest < SUN_EXCLUSION_DEG {
                        let name = target
                            .get("target_name")
                            .and_then(Value::as_str)
                            .unwrap_or("unnamed");
                        return self.refuse(format!(
                            "target {} of the plan ({name}) comes within {nearest:.1}° of the Sun \
                             in the next {PLAN_HORIZON_HOURS} hours, inside the \
                             {SUN_EXCLUSION_DEG}° exclusion zone; a solar filter must be fitted",
                            index + 1
                        ));
                    }
                }
                Verdict::Allow
            }
            _ => Verdict::Allow,
        }
    }
}

fn number(payload: &Value, name: &str) -> Option<f64> {
    payload.get(name).and_then(Value::as_f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde_json::json;

    /// Noon UTC at the June solstice of 2026: the Sun is near RA 6 h,
    /// Dec +23.4°.
    fn solstice() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 6, 21, 12, 0, 0).unwrap()
    }

    fn verdict(name: &str, payload: Value) -> Verdict {
        SunAvoidance.check(
            &Call {
                name,
                payload: &payload,
            },
            &GuardCtx { now: solstice() },
        )
    }

    fn refused(v: &Verdict) -> bool {
        matches!(
            v,
            Verdict::Refuse {
                rule: "sun_avoidance",
                override_flag: Some("confirmedSolar"),
                ..
            }
        )
    }

    fn close(a: f64, b: f64, within: f64) -> bool {
        (a - b).abs() <= within
    }

    #[test]
    fn separation_on_known_pairs() {
        // the same point
        assert_eq!(separation_deg(5.0, 20.0, 5.0, 20.0), 0.0);
        // the poles
        assert!(close(separation_deg(0.0, 90.0, 13.0, -90.0), 180.0, 1e-9));
        // opposite points on the equator
        assert!(close(separation_deg(0.0, 0.0, 12.0, 0.0), 180.0, 1e-9));
        // a quarter turn in RA on the equator
        assert!(close(separation_deg(3.0, 0.0, 9.0, 0.0), 90.0, 1e-9));
        // ten degrees in Dec
        assert!(close(separation_deg(7.0, 15.0, 7.0, 25.0), 10.0, 1e-9));
        // across 0 h: 23.9 h and 0.1 h are 0.2 h = 3° apart on the equator
        assert!(close(separation_deg(23.9, 0.0, 0.1, 0.0), 3.0, 1e-9));
        assert!(close(separation_deg(0.1, 0.0, 23.9, 0.0), 3.0, 1e-9));
        // an hour of RA is 15° on the equator and less away from it
        assert!(close(separation_deg(1.0, 0.0, 2.0, 0.0), 15.0, 1e-9));
        assert!(close(separation_deg(1.0, 60.0, 2.0, 60.0), 7.4839, 1e-3));
        // at a pole, RA does not matter
        assert!(close(separation_deg(1.0, 90.0, 15.0, 90.0), 0.0, 1e-6));
        // very close together, where the cosine rule would lose it
        assert!(close(separation_deg(5.0, 20.0, 5.0, 20.0001), 0.0001, 1e-9));
    }

    #[test]
    fn the_sun_is_where_the_almanac_says() {
        // March equinox 2026 (20 March, 14:46 UTC): RA 0 h, Dec 0°
        let (ra, dec) = sun_ra_dec(Utc.with_ymd_and_hms(2026, 3, 20, 14, 46, 0).unwrap());
        assert!(separation_deg(ra, dec, 0.0, 0.0) < 0.1, "ra {ra} dec {dec}");
        // June solstice 2026 (21 June, 08:24 UTC): RA 6 h, Dec +23.44°
        let (ra, dec) = sun_ra_dec(Utc.with_ymd_and_hms(2026, 6, 21, 8, 24, 0).unwrap());
        assert!(
            separation_deg(ra, dec, 6.0, 23.44) < 0.1,
            "ra {ra} dec {dec}"
        );
        // December solstice 2026 (21 December, 20:50 UTC): RA 18 h, Dec -23.44°
        let (ra, dec) = sun_ra_dec(Utc.with_ymd_and_hms(2026, 12, 21, 20, 50, 0).unwrap());
        assert!(
            separation_deg(ra, dec, 18.0, -23.44) < 0.1,
            "ra {ra} dec {dec}"
        );
        // RA is in hours, always in 0..24
        for month in 1..=12 {
            let (ra, dec) = sun_ra_dec(Utc.with_ymd_and_hms(2026, month, 1, 0, 0, 0).unwrap());
            assert!((0.0..24.0).contains(&ra), "month {month}: ra {ra}");
            assert!((-23.5..=23.5).contains(&dec), "month {month}: dec {dec}");
        }
    }

    #[test]
    fn a_goto_at_the_sun_is_refused() {
        let (ra, dec) = sun_ra_dec(solstice());
        let v = verdict("goto_target", json!({ "ra": ra, "dec": dec }));
        assert!(refused(&v), "{v:?}");
        let Verdict::Refuse { message, .. } = v else {
            unreachable!()
        };
        assert_eq!(
            message,
            "the target is 0.0° from the Sun, inside the 10° exclusion zone; \
             a solar filter must be fitted"
        );
    }

    #[test]
    fn the_edge_of_the_zone_is_ten_degrees() {
        let (ra, dec) = sun_ra_dec(solstice());
        // Along Dec the offset is the separation exactly
        for (offset, ok) in [
            (0.0, false),
            (5.0, false),
            (9.9, false),
            (-9.9, false),
            (10.1, true),
            (-10.1, true),
            (40.0, true),
        ] {
            let v = verdict("goto_target", json!({ "ra": ra, "dec": dec + offset }));
            assert_eq!(v == Verdict::Allow, ok, "{offset}°: {v:?}");
            assert_eq!(refused(&v), !ok, "{offset}°: {v:?}");
        }
        // and along RA, where an hour is less than 15° this far north
        let v = verdict("goto_target", json!({ "ra": ra + 0.7, "dec": dec }));
        assert!(refused(&v), "0.7 h east is 9.6°: {v:?}");
        let v = verdict("goto_target", json!({ "ra": ra + 0.75, "dec": dec }));
        assert_eq!(v, Verdict::Allow, "0.75 h east is 10.3°");
        // the far side of the sky
        let v = verdict("goto_target", json!({ "ra": ra + 12.0, "dec": -dec }));
        assert_eq!(v, Verdict::Allow);
    }

    #[test]
    fn only_a_boolean_true_confirms_a_solar_filter() {
        let (ra, dec) = sun_ra_dec(solstice());
        assert_eq!(
            verdict(
                "goto_target",
                json!({ "ra": ra, "dec": dec, "confirmedSolar": true })
            ),
            Verdict::Allow
        );
        for not_a_confirmation in [
            json!("true"),
            json!(1),
            json!(false),
            json!(null),
            json!("yes"),
            json!([true]),
        ] {
            let v = verdict(
                "goto_target",
                json!({ "ra": ra, "dec": dec, "confirmedSolar": not_a_confirmation }),
            );
            assert!(refused(&v), "{not_a_confirmation}: {v:?}");
        }
    }

    #[test]
    fn the_name_of_the_target_decides_nothing() {
        let (ra, dec) = sun_ra_dec(solstice());
        // called the Sun, on the other side of the sky
        assert_eq!(
            verdict(
                "goto_target",
                json!({ "target_name": "Sun", "ra": ra + 12.0, "dec": -dec })
            ),
            Verdict::Allow
        );
        // called something harmless, at the Sun
        assert!(refused(&verdict(
            "goto_target",
            json!({ "target_name": "M 42", "ra": ra, "dec": dec })
        )));
    }

    #[test]
    fn the_sun_moves_and_the_rule_follows_the_time_it_is_given() {
        let (ra, dec) = sun_ra_dec(solstice());
        let payload = json!({ "ra": ra, "dec": dec });
        let at = |now| {
            SunAvoidance.check(
                &Call {
                    name: "goto_target",
                    payload: &payload,
                },
                &GuardCtx { now },
            )
        };
        assert!(refused(&at(solstice())));
        // three months on, the Sun is 90° from where it was
        assert_eq!(at(solstice() + Duration::days(92)), Verdict::Allow);
    }

    #[test]
    fn other_commands_and_incomplete_gotos_are_not_this_rules_business() {
        let (ra, dec) = sun_ra_dec(solstice());
        for name in ["telescope_move", "park_telescope", "telescope_stop_goto"] {
            assert_eq!(
                verdict(name, json!({ "ra": ra, "dec": dec })),
                Verdict::Allow
            );
        }
        for payload in [
            json!({}),
            json!({ "ra": ra }),
            json!({ "dec": dec }),
            json!({ "ra": ra.to_string(), "dec": dec }),
        ] {
            assert_eq!(
                verdict("goto_target", payload.clone()),
                Verdict::Allow,
                "{payload}"
            );
        }
    }

    fn plan(targets: Value) -> Value {
        json!({ "telescope_id": "t1", "plan": { "plan_name": "night", "list": targets } })
    }

    #[test]
    fn a_plan_with_a_target_at_the_sun_is_refused_and_says_which() {
        let (ra, dec) = sun_ra_dec(solstice());
        let v = verdict(
            "schedule_set_view_plan",
            plan(json!([
                { "target_id": 1, "target_name": "M 13", "target_ra_dec": [16.69, 36.46], "start_min": 1300, "duration_min": 60 },
                { "target_id": 2, "target_name": "Daytime", "target_ra_dec": [ra, dec], "start_min": 1500, "duration_min": 60 },
            ])),
        );
        assert!(refused(&v), "{v:?}");
        let Verdict::Refuse { message, .. } = v else {
            unreachable!()
        };
        assert!(
            message.starts_with("target 2 of the plan (Daytime) comes within 0.0° of the Sun"),
            "{message}"
        );
    }

    #[test]
    fn a_plan_clear_of_the_sun_is_allowed_and_a_confirmed_one_too() {
        let (ra, dec) = sun_ra_dec(solstice());
        let night = json!([
            { "target_id": 1, "target_name": "M 13", "target_ra_dec": [16.69, 36.46], "start_min": 1300, "duration_min": 60 },
            { "target_id": 2, "target_name": "M 57", "target_ra_dec": [18.89, 33.03], "start_min": 1400, "duration_min": 60 },
        ]);
        assert_eq!(
            verdict("schedule_set_view_plan", plan(night)),
            Verdict::Allow
        );

        let mut solar = plan(json!([
            { "target_id": 1, "target_name": "Sun", "target_ra_dec": [ra, dec], "start_min": 700, "duration_min": 30 },
        ]));
        assert!(refused(&verdict("schedule_set_view_plan", solar.clone())));
        // inside the plan is not the place for the flag
        solar["plan"]["confirmedSolar"] = json!(true);
        assert!(refused(&verdict("schedule_set_view_plan", solar.clone())));
        solar["confirmedSolar"] = json!(true);
        assert_eq!(verdict("schedule_set_view_plan", solar), Verdict::Allow);
    }

    #[test]
    fn a_plan_is_held_clear_of_where_the_sun_will_be() {
        // Two days on the Sun has moved about two degrees east. A target
        // 11° east of today's Sun is outside the zone now, and inside it
        // by the time a plan running past midnight could reach it.
        let (ra, dec) = sun_ra_dec(solstice());
        let east = ra + 11.0 / 15.0 / dec.to_radians().cos();
        assert!(degrees_from_sun(east, dec, solstice()) > SUN_EXCLUSION_DEG);
        assert_eq!(
            verdict("goto_target", json!({ "ra": east, "dec": dec })),
            Verdict::Allow
        );
        let v = verdict(
            "schedule_set_view_plan",
            plan(json!([
                { "target_id": 1, "target_name": "Close", "target_ra_dec": [east, dec], "start_min": 1500, "duration_min": 60 },
            ])),
        );
        assert!(refused(&v), "{v:?}");
    }

    #[test]
    fn an_empty_or_shapeless_plan_is_left_to_the_command() {
        for payload in [
            json!({}),
            json!({ "plan": {} }),
            json!({ "plan": { "list": [] } }),
            json!({ "plan": { "list": [{ "target_name": "no coordinates" }] } }),
            json!({ "plan": "not a plan" }),
        ] {
            assert_eq!(
                verdict("schedule_set_view_plan", payload.clone()),
                Verdict::Allow,
                "{payload}"
            );
        }
    }
}
