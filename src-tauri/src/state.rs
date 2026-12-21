use parking_lot::RwLock;
use scopinator_seestar::SeestarClient;
use std::collections::HashMap;
use std::sync::Arc;

/// Application state shared across the Tauri app
pub struct AppState {
    /// Connected telescopes indexed by their ID
    pub telescopes: Arc<RwLock<HashMap<String, TelescopeConnection>>>,
    /// Active imaging sessions
    pub imaging_sessions: Arc<RwLock<HashMap<String, ImagingSession>>>,
    /// Resolved interop PEM path (env var takes precedence over DB setting)
    pub interop_pem: Arc<RwLock<Option<String>>>,
    /// Why the last goto failed, per telescope ID. Filled from the scope's
    /// `AutoGoto` events (see `telescope::spawn_goto_watcher`) and cleared when
    /// the next goto starts. The view state alone never reports a failure.
    pub goto_errors: GotoErrors,
    /// The event bus: what commands emit and what telescopes send on their
    /// own (see `core::events`). The web server's `/events` reads it.
    pub bus: tokio::sync::broadcast::Sender<crate::core::events::BusEvent>,
    /// The newest linear frame of each telescope, for `GET /frame/:id`
    /// (see `streaming::frame`).
    pub frames: Arc<crate::streaming::frame::FrameCache>,
    /// How each telescope's picture is shown (see `view`).
    pub views: Arc<crate::view::ViewStore>,
    /// One per telescope, held while a focus step reads the position and
    /// writes the new one, so that two steps cannot both start from the
    /// same position.
    pub focus_steps: FocusSteps,
    /// Which telescopes are marked remote: operated, and never set up
    /// (see `core::remote`).
    pub remote: Arc<crate::core::remote::RemoteList>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            telescopes: Default::default(),
            imaging_sessions: Default::default(),
            interop_pem: Default::default(),
            goto_errors: Default::default(),
            bus: crate::core::events::new_bus(),
            frames: Default::default(),
            views: Default::default(),
            focus_steps: Default::default(),
            remote: Default::default(),
        }
    }
}

/// A lock per telescope ID for focus steps.
pub type FocusSteps = Arc<parking_lot::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>;

/// Last goto failure per telescope ID.
pub type GotoErrors = Arc<RwLock<HashMap<String, String>>>;

/// Represents a connection to a telescope
pub struct TelescopeConnection {
    pub id: String,
    pub host: String,
    pub port: u16,
    pub protocol: String, // "seestar" or "alpaca"
    pub name: String,
    pub status: ConnectionStatus,
    /// Native Rust client for Seestar protocol
    pub client: Option<Arc<SeestarClient>>,
}

impl std::fmt::Debug for TelescopeConnection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelescopeConnection")
            .field("id", &self.id)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("protocol", &self.protocol)
            .field("name", &self.name)
            .field("status", &self.status)
            .field("client", &self.client.as_ref().map(|_| "<SeestarClient>"))
            .finish()
    }
}

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionStatus {
    Disconnected,
    Connecting,
    Connected,
    Error(String),
}

/// Represents an active imaging session
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ImagingSession {
    pub telescope_id: String,
    pub started_at: chrono::DateTime<chrono::Utc>,
    pub frame_count: u32,
}

impl AppState {
    pub fn new() -> Self {
        Self::default()
    }
}

impl Clone for AppState {
    fn clone(&self) -> Self {
        Self {
            telescopes: Arc::clone(&self.telescopes),
            imaging_sessions: Arc::clone(&self.imaging_sessions),
            interop_pem: Arc::clone(&self.interop_pem),
            goto_errors: Arc::clone(&self.goto_errors),
            bus: self.bus.clone(),
            frames: Arc::clone(&self.frames),
            views: Arc::clone(&self.views),
            focus_steps: Arc::clone(&self.focus_steps),
            remote: Arc::clone(&self.remote),
        }
    }
}
