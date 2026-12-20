//! Rules about numbers that are out of range whatever the sky looks like:
//! a goto to coordinates that do not exist, a jog faster or longer than any
//! button asks for.
//!
//! A coordinate is never clamped. A wrong coordinate is a wrong target, and
//! the nearest valid one is not what anyone meant. A jog is clamped: too
//! fast or too long is still a jog in the direction that was asked for.

use serde_json::{json, Value};

use super::{Call, GuardCtx, Rule, Verdict};

/// The longest single jog, in seconds. The jog buttons ask for 5.
pub const MAX_JOG_SECONDS: f64 = 10.0;

/// The fastest jog: full speed.
pub const MAX_JOG_SPEED: f64 = 1.0;

/// A goto must name a place on the sky.
pub struct GotoRange;

/// Why `ra` (hours) is not a right ascension, if it is not.
pub fn ra_problem(ra: f64) -> Option<String> {
    if ra.is_finite() && (0.0..=24.0).contains(&ra) {
        None
    } else {
        Some(format!("right ascension {ra} h is outside 0 to 24 hours"))
    }
}

/// Why `dec` (degrees) is not a declination, if it is not.
pub fn dec_problem(dec: f64) -> Option<String> {
    if dec.is_finite() && (-90.0..=90.0).contains(&dec) {
        None
    } else {
        Some(format!("declination {dec}° is outside -90 to +90 degrees"))
    }
}

impl Rule for GotoRange {
    fn name(&self) -> &'static str {
        "goto_range"
    }

    fn check(&self, call: &Call, _ctx: &GuardCtx) -> Verdict {
        if call.name != "goto_target" {
            return Verdict::Allow;
        }
        // A coordinate that is missing or is not a number is not this
        // rule's business: the command's own parameters refuse it
        let problem = number(call.payload, "ra")
            .and_then(ra_problem)
            .or_else(|| number(call.payload, "dec").and_then(dec_problem));
        match problem {
            Some(message) => Verdict::Refuse {
                rule: self.name(),
                message,
                override_flag: None,
            },
            None => Verdict::Allow,
        }
    }
}

/// A jog is no faster than full speed and no longer than
/// [`MAX_JOG_SECONDS`].
pub struct JogLimits;

/// What to do with one of a jog's numbers.
#[derive(Debug, PartialEq)]
pub enum Limit {
    /// In range.
    Keep,
    /// Too large: use this instead.
    Lower(f64),
    /// Not a quantity at all.
    Refuse(String),
}

/// Hold `value` to `0 ..= max`. `what` and `unit` are for the message.
pub fn limit(value: f64, max: f64, what: &str, unit: &str) -> Limit {
    if !value.is_finite() || value < 0.0 {
        Limit::Refuse(format!(
            "{what} {value}{unit} is not between 0 and {max}{unit}"
        ))
    } else if value > max {
        Limit::Lower(max)
    } else {
        Limit::Keep
    }
}

impl Rule for JogLimits {
    fn name(&self) -> &'static str {
        "jog_limits"
    }

    fn check(&self, call: &Call, _ctx: &GuardCtx) -> Verdict {
        if call.name != "telescope_move" {
            return Verdict::Allow;
        }
        let mut clamped: Option<Value> = None;
        // Each number under every spelling it has. A missing one is left
        // alone: the command's default applies.
        let fields: [(&[&str], f64, &str, &str); 2] = [
            (&["speed"], MAX_JOG_SPEED, "jog speed", ""),
            (
                &["durationSec", "duration_sec"],
                MAX_JOG_SECONDS,
                "jog duration",
                " s",
            ),
        ];
        for (spellings, max, what, unit) in fields {
            for spelling in spellings {
                let Some(value) = number(call.payload, spelling) else {
                    continue;
                };
                match limit(value, max, what, unit) {
                    Limit::Keep => {}
                    Limit::Refuse(message) => {
                        return Verdict::Refuse {
                            rule: self.name(),
                            message,
                            override_flag: None,
                        }
                    }
                    Limit::Lower(to) => {
                        let payload = clamped.get_or_insert_with(|| call.payload.clone());
                        // Every spelling, so the command cannot read the
                        // one that was left as it came
                        for spelling in spellings {
                            payload[*spelling] = json!(to);
                        }
                    }
                }
            }
        }
        match clamped {
            Some(payload) => Verdict::Clamp(payload),
            None => Verdict::Allow,
        }
    }
}

/// A top-level member, if it is there and is a number.
fn number(payload: &Value, name: &str) -> Option<f64> {
    payload.get(name).and_then(Value::as_f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(rule: &dyn Rule, name: &str, payload: Value) -> Verdict {
        rule.check(
            &Call {
                name,
                payload: &payload,
            },
            &GuardCtx::now(),
        )
    }

    fn refused(v: &Verdict) -> bool {
        matches!(v, Verdict::Refuse { .. })
    }

    #[test]
    fn right_ascension_is_0_to_24_hours() {
        for (ra, ok) in [
            (-0.001, false),
            (0.0, true),
            (12.0, true),
            (24.0, true),
            (24.001, false),
            (f64::NAN, false),
            (f64::INFINITY, false),
            (f64::NEG_INFINITY, false),
        ] {
            assert_eq!(ra_problem(ra).is_none(), ok, "ra {ra}");
        }
    }

    #[test]
    fn declination_is_minus_90_to_90_degrees() {
        for (dec, ok) in [
            (-90.001, false),
            (-90.0, true),
            (0.0, true),
            (90.0, true),
            (90.001, false),
            (f64::NAN, false),
            (f64::INFINITY, false),
            (f64::NEG_INFINITY, false),
        ] {
            assert_eq!(dec_problem(dec).is_none(), ok, "dec {dec}");
        }
    }

    #[test]
    fn a_goto_outside_the_sky_is_refused_and_never_moved_onto_it() {
        for (ra, dec, ok) in [
            (0.712, 41.27, true),
            (0.0, -90.0, true),
            (24.0, 90.0, true),
            (-0.001, 0.0, false),
            (24.001, 0.0, false),
            (25.0, 0.0, false),
            (1.0, -90.001, false),
            (1.0, 90.001, false),
            (300.0, 300.0, false),
        ] {
            let v = verdict(
                &GotoRange,
                "goto_target",
                json!({ "telescope_id": "t1", "ra": ra, "dec": dec }),
            );
            if ok {
                assert_eq!(v, Verdict::Allow, "ra {ra} dec {dec}");
            } else {
                assert!(refused(&v), "ra {ra} dec {dec}: {v:?}");
            }
        }
        // The message says which number, and what would have been right
        let v = verdict(&GotoRange, "goto_target", json!({ "ra": 25.0, "dec": 0.0 }));
        assert_eq!(
            v,
            Verdict::Refuse {
                rule: "goto_range",
                message: "right ascension 25 h is outside 0 to 24 hours".to_string(),
                override_flag: None,
            }
        );
        let v = verdict(
            &GotoRange,
            "goto_target",
            json!({ "ra": 1.0, "dec": -91.5 }),
        );
        assert_eq!(
            v,
            Verdict::Refuse {
                rule: "goto_range",
                message: "declination -91.5° is outside -90 to +90 degrees".to_string(),
                override_flag: None,
            }
        );
    }

    #[test]
    fn a_goto_with_a_coordinate_missing_is_left_to_the_command() {
        for payload in [
            json!({}),
            json!({ "ra": 1.0 }),
            json!({ "dec": 2.0 }),
            json!({ "ra": "1.0", "dec": null }),
        ] {
            assert_eq!(
                verdict(&GotoRange, "goto_target", payload.clone()),
                Verdict::Allow,
                "{payload}"
            );
        }
        // but the one that is there is still checked
        assert!(refused(&verdict(
            &GotoRange,
            "goto_target",
            json!({ "dec": 200.0 })
        )));
    }

    #[test]
    fn the_rules_look_only_at_their_own_commands() {
        let wild = json!({ "ra": 99.0, "dec": 99.0, "speed": 99.0, "durationSec": 99.0 });
        assert_eq!(
            verdict(&GotoRange, "telescope_move", wild.clone()),
            Verdict::Allow
        );
        assert_eq!(
            verdict(&JogLimits, "goto_target", wild.clone()),
            Verdict::Allow
        );
        assert_eq!(verdict(&JogLimits, "park_telescope", wild), Verdict::Allow);
    }

    #[test]
    fn a_jog_number_is_kept_lowered_or_refused() {
        for (value, max, expected) in [
            (0.0, 1.0, Limit::Keep),
            (0.5, 1.0, Limit::Keep),
            (1.0, 1.0, Limit::Keep),
            (1.01, 1.0, Limit::Lower(1.0)),
            (50.0, 1.0, Limit::Lower(1.0)),
            (10.0, MAX_JOG_SECONDS, Limit::Keep),
            (10.5, MAX_JOG_SECONDS, Limit::Lower(10.0)),
            (3600.0, MAX_JOG_SECONDS, Limit::Lower(10.0)),
        ] {
            assert_eq!(limit(value, max, "x", ""), expected, "{value} of {max}");
        }
        for value in [-0.001, -1.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for max in [MAX_JOG_SPEED, MAX_JOG_SECONDS] {
                assert!(
                    matches!(limit(value, max, "x", ""), Limit::Refuse(_)),
                    "{value} of {max}"
                );
            }
        }
    }

    #[test]
    fn a_jog_in_range_or_with_nothing_given_is_left_alone() {
        for payload in [
            json!({ "direction": "n" }),
            json!({ "direction": "n", "speed": 1.0, "durationSec": 10.0, "duration_sec": 10.0 }),
            json!({ "direction": "n", "speed": 0.0, "duration_sec": 0.0 }),
            json!({ "direction": "n", "speed": null, "durationSec": null }),
        ] {
            assert_eq!(
                verdict(&JogLimits, "telescope_move", payload.clone()),
                Verdict::Allow,
                "{payload}"
            );
        }
    }

    #[test]
    fn a_jog_too_fast_or_too_long_is_clamped_in_every_spelling() {
        // Only the camelCase spelling is over
        assert_eq!(
            verdict(
                &JogLimits,
                "telescope_move",
                json!({ "direction": "n", "speed": 1.01, "durationSec": 10.5 })
            ),
            Verdict::Clamp(json!({
                "direction": "n", "speed": 1.0, "durationSec": 10.0, "duration_sec": 10.0
            }))
        );
        // Only the snake_case one is there
        assert_eq!(
            verdict(
                &JogLimits,
                "telescope_move",
                json!({ "direction": "n", "duration_sec": 3600.0 })
            ),
            Verdict::Clamp(json!({
                "direction": "n", "durationSec": 10.0, "duration_sec": 10.0
            }))
        );
        // The two spellings disagree: neither survives
        assert_eq!(
            verdict(
                &JogLimits,
                "telescope_move",
                json!({ "direction": "n", "durationSec": 2.0, "duration_sec": 600.0 })
            ),
            Verdict::Clamp(json!({
                "direction": "n", "durationSec": 10.0, "duration_sec": 10.0
            }))
        );
        // Speed alone; the duration is not touched
        assert_eq!(
            verdict(
                &JogLimits,
                "telescope_move",
                json!({ "direction": "n", "speed": 50.0, "durationSec": 3.0 })
            ),
            Verdict::Clamp(json!({ "direction": "n", "speed": 1.0, "durationSec": 3.0 }))
        );
    }

    #[test]
    fn a_jog_backwards_in_speed_or_time_is_refused() {
        for payload in [
            json!({ "direction": "n", "speed": -0.5 }),
            json!({ "direction": "n", "durationSec": -1.0 }),
            json!({ "direction": "n", "duration_sec": -1.0 }),
            // refused even though the other number would only be clamped
            json!({ "direction": "n", "speed": 50.0, "durationSec": -1.0 }),
        ] {
            let v = verdict(&JogLimits, "telescope_move", payload.clone());
            assert!(refused(&v), "{payload}: {v:?}");
        }
        assert_eq!(
            verdict(
                &JogLimits,
                "telescope_move",
                json!({ "direction": "n", "speed": -0.5 })
            ),
            Verdict::Refuse {
                rule: "jog_limits",
                message: "jog speed -0.5 is not between 0 and 1".to_string(),
                override_flag: None,
            }
        );
    }
}
