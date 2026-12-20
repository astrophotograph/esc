//! The event bus: one in-process channel for everything that happens.
//!
//! Two kinds of event travel on it. Events a command emits
//! (`command:response`, `guard:refused`, `telescope:connected`, and the rest
//! of [`crate::events::event_names`]), and events a telescope sends on its
//! own, published as [`DEVICE_EVENT`]. The web server's `/events` stream
//! reads the bus; the desktop publishes to it as well as to its window.

use serde::Serialize;
use serde_json::Value;
use tokio::sync::broadcast;

use super::EventSink;

/// How many events the bus holds for a subscriber that has fallen behind.
/// One that falls further behind is told how many it missed.
pub const BUS_CAPACITY: usize = 256;

/// The name under which a telescope's own events are published. The payload
/// is the event as JSON, with the device's name for it in `Event`.
pub const DEVICE_EVENT: &str = "device:event";

/// One event on the bus.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BusEvent {
    pub name: String,
    /// The telescope it concerns, when it concerns one.
    pub telescope_id: Option<String>,
    pub payload: Value,
}

/// A new bus.
pub fn new_bus() -> broadcast::Sender<BusEvent> {
    broadcast::channel(BUS_CAPACITY).0
}

/// The telescope an event's payload names. Events have spelled it three
/// ways over time: `telescope_id`, `telescopeId`, and `id` (the connection
/// events).
pub fn telescope_id_in(payload: &Value) -> Option<String> {
    ["telescope_id", "telescopeId", "id"]
        .iter()
        .find_map(|key| payload.get(key).and_then(Value::as_str))
        .map(str::to_owned)
}

/// Publish to a bus. Nobody listening is not an error.
pub fn publish(bus: &broadcast::Sender<BusEvent>, name: &str, payload: Value) {
    let _ = bus.send(BusEvent {
        name: name.to_string(),
        telescope_id: telescope_id_in(&payload),
        payload,
    });
}

/// Publishes a command's events on the bus.
pub struct BusEvents(pub broadcast::Sender<BusEvent>);

impl EventSink for BusEvents {
    fn emit(&self, name: &str, payload: Value) {
        publish(&self.0, name, payload);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_telescope_is_found_however_the_payload_spells_it() {
        for payload in [
            json!({ "telescope_id": "t1" }),
            json!({ "telescopeId": "t1" }),
            json!({ "id": "t1" }),
        ] {
            assert_eq!(
                telescope_id_in(&payload).as_deref(),
                Some("t1"),
                "{payload}"
            );
        }
        for payload in [json!({}), json!({ "id": 7 }), json!("t1"), Value::Null] {
            assert_eq!(telescope_id_in(&payload), None, "{payload}");
        }
    }

    #[test]
    fn publishing_to_nobody_is_not_an_error() {
        let bus = new_bus();
        BusEvents(bus.clone()).emit("command:response", json!({ "telescope_id": "t1" }));

        let mut listener = bus.subscribe();
        BusEvents(bus).emit("command:response", json!({ "telescope_id": "t1", "n": 2 }));
        let event = listener.try_recv().unwrap();
        assert_eq!(event.name, "command:response");
        assert_eq!(event.telescope_id.as_deref(), Some("t1"));
        assert_eq!(event.payload["n"], 2);
    }
}
