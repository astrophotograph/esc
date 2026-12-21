//! Commands that open and close the link to a telescope.

use std::sync::Arc;

use scopinator_seestar::SeestarClient;
use serde::Deserialize;
use serde_json::{json, Value};

use super::motion::TelescopeOnly;
use super::{CommandError, Ctx};
use crate::events::event_names;
use crate::state::{AppState, ConnectionStatus, TelescopeConnection};

/// `connect_telescope`: open the link to a telescope.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connect {
    pub telescope_id: String,
    /// Where it is. With a host and a port the telescope need not be known
    /// yet (one added by hand lives only in the frontend); without them it
    /// must be, and its stored address is used.
    pub host: Option<String>,
    pub port: Option<u16>,
    /// "seestar" when not given.
    pub protocol: Option<String>,
    /// Mark the telescope remote (`true`) or not (`false`) from now on; not
    /// given, the mark it has is kept. See `core::remote`.
    pub remote: Option<bool>,
}

pub async fn connect_telescope(ctx: &Ctx<'_>, args: Connect) -> Result<Value, CommandError> {
    let state = ctx.state;
    let telescope_id = args.telescope_id;

    let (host, port, protocol) = {
        let mut telescopes = state.telescopes.write();
        if let (Some(host), Some(port)) = (args.host, args.port) {
            let protocol = args.protocol.unwrap_or_else(|| "seestar".to_string());
            // Make sure the telescope is in the map and mark it connecting.
            // Without the entry the connection would succeed and the client
            // be dropped, and every later command fail with "not found".
            telescopes
                .entry(telescope_id.clone())
                .and_modify(|t| {
                    t.status = ConnectionStatus::Connecting;
                    t.host = host.clone();
                    t.port = port;
                    t.protocol = protocol.clone();
                })
                .or_insert_with(|| TelescopeConnection {
                    id: telescope_id.clone(),
                    host: host.clone(),
                    port,
                    protocol: protocol.clone(),
                    name: format!("{} @ {}:{}", protocol, host, port),
                    status: ConnectionStatus::Connecting,
                    client: None,
                });
            (host, port, protocol)
        } else {
            // A telescope already known: discovered, or connected before
            let telescope = telescopes.get_mut(&telescope_id).ok_or_else(|| {
                CommandError::not_connected(format!("Telescope {telescope_id} not found"))
            })?;
            telescope.status = ConnectionStatus::Connecting;
            (
                telescope.host.clone(),
                telescope.port,
                telescope.protocol.clone(),
            )
        }
    };

    if let Some(remote) = args.remote {
        state.remote.set(&telescope_id, &host, port, remote);
    }
    let remote = state.remote.is_remote(&telescope_id, &host, port);

    tracing::info!(
        "connect_telescope: connecting to {}:{} (protocol: {}{})",
        host,
        port,
        protocol,
        if remote { ", remote" } else { "" }
    );
    if protocol != "seestar" {
        return Err(CommandError::invalid_params(format!(
            "Unsupported protocol: {protocol}"
        )));
    }
    let client = match open_seestar(state, &telescope_id, &host, port, remote).await {
        Ok(client) => client,
        Err(reason) => {
            let reason = for_a_person(&reason);
            // Not "connecting" for ever: the streams would answer "still
            // connecting" to every request.
            if let Some(t) = state.telescopes.write().get_mut(&telescope_id) {
                t.status = ConnectionStatus::Error(reason.clone());
            }
            return Err(CommandError::device(reason));
        }
    };

    {
        let mut telescopes = state.telescopes.write();
        if let Some(t) = telescopes.get_mut(&telescope_id) {
            t.status = ConnectionStatus::Connected;
            t.client = Some(client);
        }
    }

    ctx.events.emit(
        event_names::TELESCOPE_CONNECTED,
        json!({ "id": telescope_id }),
    );

    Ok(json!({ "success": true, "remote": remote }))
}

/// Why a connection failed, said in terms of this app where the library's
/// words are about the library.
fn for_a_person(reason: &str) -> String {
    if reason.contains("requires client verification") {
        "This telescope's firmware needs an interop key and none is configured. \
         Set the Seestar Interop PEM path in Settings (or SEESTAR_INTEROP_PEM) \
         and connect again."
            .to_string()
    } else {
        reason.to_string()
    }
}

/// Connect a Seestar client and start what runs for as long as it is
/// connected: the clock check, the goto watcher, the frame stream.
async fn open_seestar(
    state: &AppState,
    telescope_id: &str,
    host: &str,
    port: u16,
    remote: bool,
) -> Result<Arc<SeestarClient>, String> {
    use scopinator_seestar::{InteropKey, SeestarConfig};
    use std::net::{SocketAddr, SocketAddrV4};
    use std::time::Duration;

    // Accept hostnames as well as IPv4 literals (e.g. point a direct
    // connection at a remote seestar-proxy by name). IPv4 only.
    let ip = crate::telescope::resolve_ipv4(host).await?;

    // Seestar / seestar-proxy port layout, relative to the control port:
    //   control = port, imaging = port + 100, discovery (UDP) = port + 20.
    // For the default control port 4700 this yields 4700 / 4800 / 4720.
    let control_port = port;
    let imaging_port = port.saturating_add(100);
    let discovery_port = port.saturating_add(20);

    // Send UDP scan_iscope to port 4720 before TCP connect.
    // seestar_alp does this "to satisfy seestar's guest mode to gain
    // control properly" — without it the telescope may accept the TCP
    // connection but silently ignore all control commands.
    {
        use tokio::net::UdpSocket;
        match UdpSocket::bind("0.0.0.0:0").await {
            Ok(sock) => {
                let udp_addr = format!("{}:{}", ip, discovery_port);
                // The scope reads this socket line by line: without the terminator the
                // probe stays in its buffer and corrupts the next discovery request
                // (it answers that one with 101 "Second root").
                let msg = b"{\"id\":1,\"method\":\"scan_iscope\",\"params\":\"\"}\r\n";
                match sock.send_to(msg, &udp_addr).await {
                    Ok(_) => {
                        tracing::info!("connect_telescope: sent UDP scan_iscope to {}", udp_addr)
                    }
                    Err(e) => {
                        tracing::warn!("connect_telescope: UDP scan_iscope send failed: {}", e)
                    }
                }
                // Brief wait for the telescope to process the intro
                tokio::time::sleep(tokio::time::Duration::from_millis(200)).await;
            }
            Err(e) => tracing::warn!("connect_telescope: UDP socket bind failed: {}", e),
        }
    }

    // Load authentication key from env var or DB-backed setting.
    // Clone the path out in its own statement so the parking_lot read guard is
    // released before the `.await` below (a guard held across await is `!Send`).
    let pem_path = state.interop_pem.read().clone();
    let interop_key = if let Some(pem_path) = pem_path {
        match tokio::fs::read_to_string(&pem_path).await {
            Ok(pem_content) => match InteropKey::from_pem(&pem_content) {
                Ok(key) => {
                    tracing::info!("connect_telescope: loaded interop PEM from {}", pem_path);
                    Some(key)
                }
                Err(e) => {
                    tracing::warn!(
                        "connect_telescope: failed to parse PEM at {}: {}",
                        pem_path,
                        e
                    );
                    None
                }
            },
            Err(e) => {
                tracing::warn!(
                    "connect_telescope: failed to read PEM at {}: {}",
                    pem_path,
                    e
                );
                None
            }
        }
    } else {
        tracing::warn!(
            "connect_telescope: no interop PEM configured — commands will fail on firmware 7.18+"
        );
        None
    };

    let config = SeestarConfig {
        interop_key,
        // Use the library default response timeout (scopinator 0.2.0+).
        response_timeout: None,
        // The clock is checked after connecting and set only if it is wrong
        // (`ensure_clock`).
        clock_sync: scopinator_seestar::ClockSync::Off,
    };

    let control_addr = SocketAddr::V4(SocketAddrV4::new(ip, control_port));
    let imaging_addr = SocketAddr::V4(SocketAddrV4::new(ip, imaging_port));
    let client =
        SeestarClient::connect_with_ports_and_config(ip, control_addr, imaging_addr, config)
            .await
            .map_err(|e| format!("Connection failed: {}", e))?;

    // From the first moment, so that what the telescope says while the link
    // comes up is not missed. If the link fails the client is dropped and
    // this ends with it.
    crate::telescope::spawn_event_forwarder(state.bus.clone(), telescope_id.to_string(), &client);

    client
        .wait_for_connection(Duration::from_secs(10))
        .await
        .map_err(|e| format!("Connection timeout: {}", e))?;

    tracing::info!("connect_telescope: native Rust client connected");
    let client = Arc::new(client);
    // A remote telescope's clock is read and never set
    crate::telescope::ensure_clock(&client, telescope_id, !remote).await;
    crate::telescope::spawn_goto_watcher(
        state.goto_errors.clone(),
        telescope_id.to_string(),
        &client,
    );

    // Live view = `iscope_start_view` (control, 4700) THEN `begin_streaming`
    // (imaging, 4800); the fresh-start case is handled by `imaging_start`.
    // Re-arm streaming on connect so that if the scope is already in a star
    // view (reconnect, or a view started elsewhere) preview frames resume
    // without re-clicking Start. No-op when no view is active.
    {
        let preview_client = client.clone();
        tokio::spawn(async move {
            if let Err(e) = preview_client.begin_streaming().await {
                tracing::warn!("connect_telescope: begin_streaming failed: {}", e);
            }
        });
    }

    Ok(client)
}

/// `disconnect_telescope`: close the link. Never refused by the guard, and
/// not an error for a telescope that is not connected or not known.
pub async fn disconnect_telescope(
    ctx: &Ctx<'_>,
    args: TelescopeOnly,
) -> Result<Value, CommandError> {
    let telescope_id = args.telescope_id;
    let client = {
        let telescopes = ctx.state.telescopes.read();
        telescopes.get(&telescope_id).and_then(|t| t.client.clone())
    };
    if let Some(client) = client {
        tracing::info!("disconnect_telescope: shutting down the client");
        client.shutdown().await;
    }

    {
        let mut telescopes = ctx.state.telescopes.write();
        if let Some(t) = telescopes.get_mut(&telescope_id) {
            t.status = ConnectionStatus::Disconnected;
            t.client = None;
        }
    }

    ctx.events.emit(
        event_names::TELESCOPE_DISCONNECTED,
        json!({ "id": telescope_id }),
    );

    Ok(json!({ "success": true }))
}
