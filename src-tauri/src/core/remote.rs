//! Telescopes marked remote: ones at another site, reached through a proxy
//! or a tunnel, where a changed setting can need a person on the spot to
//! put right.
//!
//! For such a telescope this app operates it (points, focuses, takes
//! pictures) and changes nothing about how it is set up: not its clock or
//! time zone, not its location, not its settings or mount mode, and it does
//! not reboot it. The mark is kept here, by telescope id and by address, so
//! that it holds for every client of this server, and in the database once
//! [`RemoteList::persist_to`] has been called.

use std::collections::BTreeSet;
use std::sync::OnceLock;

use parking_lot::RwLock;

use super::CommandError;
use crate::database::Database;
use crate::state::AppState;

/// Commands refused for a remote telescope: each changes how the telescope
/// is set up, and stays changed after this app has gone.
pub const REFUSED: &[&str] = &[
    "telescope_startup",
    "set_scope_location",
    "set_scope_settings",
    "telescope_set_mount_mode",
    "telescope_reboot",
];

/// The `code` of the error a refused command gets.
pub const CODE: &str = "remote_telescope";

/// The database setting the marks are kept under.
const SETTING: &str = "remote_telescopes";

/// Which telescopes are marked remote.
#[derive(Default)]
pub struct RemoteList {
    db: OnceLock<Database>,
    /// Telescope ids and `host:port` addresses.
    marks: RwLock<BTreeSet<String>>,
}

fn address(host: &str, port: u16) -> String {
    format!("{host}:{port}")
}

impl RemoteList {
    /// Keep the marks in this database from now on, and take up the ones
    /// already there. The first call decides; later ones are ignored.
    pub fn persist_to(&self, db: Database) {
        match db.get_setting(SETTING) {
            Ok(Some(stored)) => match serde_json::from_str::<BTreeSet<String>>(&stored) {
                Ok(stored) => self.marks.write().extend(stored),
                Err(e) => tracing::warn!("stored remote telescopes ignored: {e}"),
            },
            Ok(None) => {}
            Err(e) => tracing::warn!("could not read the remote telescopes: {e}"),
        }
        let _ = self.db.set(db);
    }

    /// Mark or unmark a telescope, under its id and its address.
    pub fn set(&self, telescope_id: &str, host: &str, port: u16, remote: bool) {
        let stored = {
            let mut marks = self.marks.write();
            for key in [telescope_id.to_string(), address(host, port)] {
                if remote {
                    marks.insert(key);
                } else {
                    marks.remove(&key);
                }
            }
            serde_json::to_string(&*marks).unwrap_or_else(|_| "[]".to_string())
        };
        if let Some(db) = self.db.get() {
            if let Err(e) = db.set_setting(SETTING, Some(&stored)) {
                tracing::warn!("could not store the remote telescopes: {e}");
            }
        }
    }

    /// Whether this id or this address is marked.
    pub fn is_remote(&self, telescope_id: &str, host: &str, port: u16) -> bool {
        let marks = self.marks.read();
        marks.contains(telescope_id) || marks.contains(&address(host, port))
    }
}

/// Whether the telescope known to `state` under this id is marked remote.
pub fn is_remote(state: &AppState, telescope_id: &str) -> bool {
    let telescopes = state.telescopes.read();
    match telescopes.get(telescope_id) {
        Some(t) => state.remote.is_remote(telescope_id, &t.host, t.port),
        None => state.remote.marks.read().contains(telescope_id),
    }
}

/// The refusal of `command` for this telescope, if it is one a remote
/// telescope is not sent.
pub fn refusal(state: &AppState, command: &str, telescope_id: &str) -> Option<CommandError> {
    if !REFUSED.contains(&command) || !is_remote(state, telescope_id) {
        return None;
    }
    tracing::warn!("{command} not sent to {telescope_id}: the telescope is marked remote");
    Some(CommandError::new(
        CODE,
        format!(
            "Telescope {telescope_id} is marked remote, so its clock, location, settings and \
             mount mode are left alone and it is not rebooted ({command} was not sent). \
             Untick Remote for this telescope to allow it."
        ),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_mark_covers_the_id_and_the_address() {
        let list = RemoteList::default();
        assert!(!list.is_remote("t1", "10.0.0.5", 4700));

        list.set("t1", "10.0.0.5", 4700, true);
        assert!(list.is_remote("t1", "10.0.0.5", 4700));
        // the same telescope under another id, and the same id elsewhere
        assert!(list.is_remote("other", "10.0.0.5", 4700));
        assert!(list.is_remote("t1", "10.0.0.9", 4700));
        assert!(!list.is_remote("other", "10.0.0.5", 4701));

        list.set("t1", "10.0.0.5", 4700, false);
        assert!(!list.is_remote("t1", "10.0.0.5", 4700));
        assert!(!list.is_remote("other", "10.0.0.5", 4700));
    }

    #[test]
    fn marks_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("esc-remote-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("remote.db");

        {
            let list = RemoteList::default();
            list.persist_to(Database::new(path.clone()).unwrap());
            list.set("t1", "10.0.0.5", 4700, true);
            list.set("t2", "10.0.0.6", 4700, true);
            list.set("t2", "10.0.0.6", 4700, false);
        }

        let list = RemoteList::default();
        list.persist_to(Database::new(path).unwrap());
        assert!(list.is_remote("t1", "10.0.0.5", 4700));
        assert!(!list.is_remote("t2", "10.0.0.6", 4700));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
