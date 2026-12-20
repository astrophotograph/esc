//! The guard: what every telescope command passes before it runs.
//!
//! A slew cannot be undone, so the limits on one are not left to each
//! caller. [`crate::core::dispatch`] asks [`check`] about every command,
//! after its payload is normalized and before its handler sees it. A rule
//! can let the command through, change its payload to something safe
//! ([`Verdict::Clamp`]), or refuse it.
//!
//! The commands in [`NEVER_REFUSED`] are not shown to any rule. Stopping is
//! always allowed, whatever a rule thinks of the state of the world.
//!
//! The rules are in the submodules; [`rules`] lists them in order.

pub mod ranges;
pub mod sun;

use chrono::{DateTime, Utc};
use serde_json::Value;

/// A command as the guard sees it.
pub struct Call<'a> {
    pub name: &'a str,
    /// The normalized payload (`core::normalize_payload`).
    pub payload: &'a Value,
}

/// What a rule may know besides the call. Rules take the time from here and
/// never from the clock, so a test can fix it.
pub struct GuardCtx {
    pub now: DateTime<Utc>,
}

impl GuardCtx {
    /// The context of a command arriving now.
    pub fn now() -> Self {
        Self { now: Utc::now() }
    }
}

/// What a rule says about a call.
#[derive(Debug, Clone, PartialEq)]
pub enum Verdict {
    /// Run it as it is.
    Allow,
    /// Run it with this payload instead.
    Clamp(Value),
    /// Do not run it.
    Refuse {
        /// The name of the rule that refused.
        rule: &'static str,
        /// For a person: what was refused and why.
        message: String,
        /// The payload member that, set to `true`, lets the command past
        /// this rule; `None` when nothing does.
        override_flag: Option<&'static str>,
    },
}

/// One limit on what may be sent to a telescope.
pub trait Rule: Send + Sync {
    fn name(&self) -> &'static str;
    fn check(&self, call: &Call, ctx: &GuardCtx) -> Verdict;
}

/// The rules every command is checked against, in order.
pub fn rules() -> &'static [&'static dyn Rule] {
    // The range rules first: the Sun rule may then take a coordinate to
    // be a coordinate
    static RULES: [&dyn Rule; 3] = [&ranges::GotoRange, &ranges::JogLimits, &sun::SunAvoidance];
    &RULES
}

/// Commands no rule can refuse or change: the ones that stop something.
///
/// Park is not here. It moves the mount, and is guarded like any command.
pub const NEVER_REFUSED: &[&str] = &[
    "telescope_stop_move",
    "telescope_stop_goto",
    "imaging_stop",
    "telescope_stop_stack",
    "telescope_stop_recording",
    "disconnect_telescope",
];

/// Check a call against [`rules`].
pub fn check(call: &Call, ctx: &GuardCtx) -> Verdict {
    check_with(rules(), call, ctx)
}

/// Check a call against a given list of rules.
///
/// A name in [`NEVER_REFUSED`] is allowed at once, and no rule runs.
/// Otherwise the rules run in order. The first refusal is the answer. A
/// clamp replaces the payload, and the rules after it see the clamped one;
/// the answer is then `Clamp` with the payload the last clamp left.
pub fn check_with(rules: &[&dyn Rule], call: &Call, ctx: &GuardCtx) -> Verdict {
    if NEVER_REFUSED.contains(&call.name) {
        return Verdict::Allow;
    }
    let mut clamped: Option<Value> = None;
    for rule in rules {
        let seen = Call {
            name: call.name,
            payload: clamped.as_ref().unwrap_or(call.payload),
        };
        match rule.check(&seen, ctx) {
            Verdict::Allow => {}
            Verdict::Clamp(payload) => clamped = Some(payload),
            refusal @ Verdict::Refuse { .. } => return refusal,
        }
    }
    match clamped {
        Some(payload) => Verdict::Clamp(payload),
        None => Verdict::Allow,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    struct RefuseAll;
    impl Rule for RefuseAll {
        fn name(&self) -> &'static str {
            "refuse_all"
        }
        fn check(&self, _call: &Call, _ctx: &GuardCtx) -> Verdict {
            Verdict::Refuse {
                rule: "refuse_all",
                message: "no".to_string(),
                override_flag: None,
            }
        }
    }

    /// Adds one to `n`, so the order and chaining of clamps can be seen.
    struct AddOne;
    impl Rule for AddOne {
        fn name(&self) -> &'static str {
            "add_one"
        }
        fn check(&self, call: &Call, _ctx: &GuardCtx) -> Verdict {
            let mut payload = call.payload.clone();
            payload["n"] = json!(payload["n"].as_i64().unwrap_or(0) + 1);
            Verdict::Clamp(payload)
        }
    }

    /// Refuses once `n` has reached 2.
    struct RefuseAtTwo;
    impl Rule for RefuseAtTwo {
        fn name(&self) -> &'static str {
            "refuse_at_two"
        }
        fn check(&self, call: &Call, _ctx: &GuardCtx) -> Verdict {
            if call.payload["n"] == 2 {
                Verdict::Refuse {
                    rule: "refuse_at_two",
                    message: "two".to_string(),
                    override_flag: Some("confirmed"),
                }
            } else {
                Verdict::Allow
            }
        }
    }

    fn verdict(rules: &[&dyn Rule], name: &str, payload: Value) -> Verdict {
        check_with(
            rules,
            &Call {
                name,
                payload: &payload,
            },
            &GuardCtx::now(),
        )
    }

    #[test]
    fn a_stop_is_allowed_whatever_the_rules_say() {
        for name in NEVER_REFUSED {
            assert_eq!(
                verdict(&[&RefuseAll, &AddOne], name, json!({})),
                Verdict::Allow,
                "{name}"
            );
        }
        // and the same rule does refuse anything else, park included
        for name in ["goto_target", "park_telescope", "telescope_move"] {
            assert!(
                matches!(
                    verdict(&[&RefuseAll], name, json!({})),
                    Verdict::Refuse { .. }
                ),
                "{name}"
            );
        }
    }

    #[test]
    fn with_no_rules_everything_is_allowed() {
        assert_eq!(
            verdict(&[], "goto_target", json!({ "ra": 99.0, "dec": 99.0 })),
            Verdict::Allow
        );
    }

    #[test]
    fn the_real_rules_are_the_ones_listed() {
        let names: Vec<&str> = rules().iter().map(|r| r.name()).collect();
        assert_eq!(names, ["goto_range", "jog_limits", "sun_avoidance"]);
        // and `check` is the one that uses them
        let payload = json!({ "ra": 99.0, "dec": 0.0 });
        let call = Call {
            name: "goto_target",
            payload: &payload,
        };
        assert!(matches!(
            check(&call, &GuardCtx::now()),
            Verdict::Refuse {
                rule: "goto_range",
                ..
            }
        ));
    }

    #[test]
    fn clamps_chain_and_the_last_payload_is_the_answer() {
        assert_eq!(
            verdict(&[&AddOne, &AddOne, &AddOne], "x", json!({ "n": 0 })),
            Verdict::Clamp(json!({ "n": 3 }))
        );
    }

    #[test]
    fn a_rule_sees_what_the_rules_before_it_clamped() {
        // n reaches 2 only through the two clamps before the refusing rule
        let refused = verdict(&[&AddOne, &AddOne, &RefuseAtTwo], "x", json!({ "n": 0 }));
        assert_eq!(
            refused,
            Verdict::Refuse {
                rule: "refuse_at_two",
                message: "two".to_string(),
                override_flag: Some("confirmed"),
            }
        );
        // one clamp is not enough, and the clamp stands
        assert_eq!(
            verdict(&[&AddOne, &RefuseAtTwo], "x", json!({ "n": 0 })),
            Verdict::Clamp(json!({ "n": 1 }))
        );
    }

    #[test]
    fn the_first_refusal_wins_and_later_rules_do_not_run() {
        struct Panics;
        impl Rule for Panics {
            fn name(&self) -> &'static str {
                "panics"
            }
            fn check(&self, _call: &Call, _ctx: &GuardCtx) -> Verdict {
                panic!("a rule ran after a refusal")
            }
        }
        assert!(matches!(
            verdict(&[&RefuseAll, &Panics], "x", json!({})),
            Verdict::Refuse {
                rule: "refuse_all",
                ..
            }
        ));
    }
}
