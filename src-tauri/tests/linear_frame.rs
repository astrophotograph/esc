//! `GET /frame/:telescope_id` end to end: a frame pushed on the imaging port
//! of a mock telescope comes back from the web router as a linear payload.

mod common;

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use common::{load_session, ReplayServer};
use eesc_lib::state::{AppState, ConnectionStatus, TelescopeConnection};
use http_body_util::BodyExt;
use scopinator_seestar::{SeestarClient, SeestarConfig};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tower::ServiceExt;

const SESSION: &str = "s30_fw706_small";
const W: u16 = 8;
const H: u16 = 6;

/// A frame as the telescope's imaging port sends it: an 80-byte header, then
/// the pixels. `img_type` 5 is 16-bit RGB, six bytes a pixel.
fn wire_frame(img_type: u8, width: u16, height: u16, payload: &[u8]) -> Vec<u8> {
    let mut header = [0u8; 80];
    header[0..2].copy_from_slice(&0x03C3u16.to_be_bytes());
    header[2..4].copy_from_slice(&2u16.to_be_bytes());
    header[4..6].copy_from_slice(&80u16.to_be_bytes());
    header[6..10].copy_from_slice(&(payload.len() as u32).to_be_bytes());
    header[13] = img_type;
    header[14] = 2; // binary
    header[16..18].copy_from_slice(&width.to_be_bytes());
    header[18..20].copy_from_slice(&height.to_be_bytes());
    let mut frame = header.to_vec();
    frame.extend_from_slice(payload);
    frame
}

/// The same, as the answer to a `get_stacked_img` request: the telescope
/// repeats the request's id, and this client's ids for that request start
/// at 0x80.
fn stacked_wire_frame(width: u16, height: u16, payload: &[u8]) -> Vec<u8> {
    let mut frame = wire_frame(5, width, height, payload);
    frame[15] = 0x80;
    frame
}

/// 16-bit RGB, every sample `level`.
fn rgb16(level: u16) -> Vec<u8> {
    (0..W as usize * H as usize * 3)
        .flat_map(|_| level.to_le_bytes())
        .collect()
}

/// An imaging port that sends whatever arrives on the channel to the client
/// that connected.
async fn imaging_port() -> (std::net::SocketAddr, mpsc::UnboundedSender<Vec<u8>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, mut rx) = mpsc::unbounded_channel::<Vec<u8>>();
    tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        while let Some(bytes) = rx.recv().await {
            if stream.write_all(&bytes).await.is_err() {
                break;
            }
        }
    });
    (addr, tx)
}

async fn get(state: &Arc<AppState>, etag: Option<&str>) -> (StatusCode, Option<String>, Vec<u8>) {
    let mut request = Request::get("/frame/t1");
    if let Some(etag) = etag {
        request = request.header("if-none-match", etag);
    }
    let response = eesc_lib::web::create_router(state.clone(), None)
        .oneshot(request.body(Body::empty()).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let etag = response
        .headers()
        .get("etag")
        .map(|v| v.to_str().unwrap().to_string());
    let body = response.into_body().collect().await.unwrap().to_bytes();
    (status, etag, body.to_vec())
}

/// Ask until the answer is not `unwanted`, for up to five seconds.
async fn get_until_not(
    state: &Arc<AppState>,
    etag: Option<&str>,
    unwanted: StatusCode,
) -> (StatusCode, Option<String>, Vec<u8>) {
    for _ in 0..100 {
        let answer = get(state, etag).await;
        if answer.0 != unwanted {
            return answer;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("still {unwanted} after five seconds");
}

/// The red sample of the first pixel of a payload.
fn first_red(payload: &[u8]) -> (serde_json::Value, f32) {
    let header_len = u32::from_le_bytes(payload[..4].try_into().unwrap()) as usize;
    let header: serde_json::Value = serde_json::from_slice(&payload[4..4 + header_len]).unwrap();
    let hist = header["histBins"].as_u64().unwrap() as usize * 4 * 3;
    let at = 4 + header_len + hist;
    let red = half::f16::from_le_bytes([payload[at], payload[at + 1]]).to_f32();
    (header, red)
}

#[tokio::test]
async fn a_frame_from_the_telescope_is_served_linear_and_only_once_per_frame() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let (imaging_addr, frames) = imaging_port().await;
    let client = SeestarClient::connect_with_ports_and_config(
        Ipv4Addr::LOCALHOST,
        server.control_addr,
        imaging_addr,
        SeestarConfig {
            interop_key: None,
            response_timeout: Some(Duration::from_secs(2)),
            ..Default::default()
        },
    )
    .await
    .expect("client should connect");
    client
        .wait_for_connection(Duration::from_secs(2))
        .await
        .expect("control link should come up");

    let state = Arc::new(AppState::default());
    state.telescopes.write().insert(
        "t1".to_string(),
        TelescopeConnection {
            id: "t1".to_string(),
            host: "127.0.0.1".to_string(),
            port: server.control_addr.port(),
            protocol: "seestar".to_string(),
            name: "mock".to_string(),
            status: ConnectionStatus::Connected,
            client: Some(Arc::new(client)),
        },
    );

    // Nothing has arrived: 204. This request is also what starts the watcher.
    let (status, etag, body) = get(&state, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    assert!(etag.is_none() && body.is_empty());

    // A text reply on the imaging port is not a frame
    frames
        .send(wire_frame(0, 0, 0, b"server connected!"))
        .unwrap();
    frames.send(wire_frame(5, W, H, &rgb16(6000))).unwrap();
    let (status, etag, body) = get_until_not(&state, None, StatusCode::NO_CONTENT).await;
    assert_eq!(status, StatusCode::OK);
    let first_etag = etag.expect("a frame has an ETag");
    let (header, red) = first_red(&body);
    assert_eq!(header["width"], W);
    assert_eq!(header["height"], H);
    assert_eq!(header["channels"], 3);
    assert!((red - 6000.0 / 65535.0).abs() < 1e-4, "{red}");

    // No new frame: the poll costs nothing
    let (status, etag, body) = get(&state, Some(&first_etag)).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);
    assert_eq!(etag.as_deref(), Some(first_etag.as_str()));
    assert!(body.is_empty());

    // The next frame replaces it
    frames.send(wire_frame(5, W, H, &rgb16(12000))).unwrap();
    let (status, etag, body) =
        get_until_not(&state, Some(&first_etag), StatusCode::NOT_MODIFIED).await;
    assert_eq!(status, StatusCode::OK);
    assert_ne!(etag.as_deref(), Some(first_etag.as_str()));
    let (_, red) = first_red(&body);
    assert!((red - 12000.0 / 65535.0).abs() < 1e-4, "{red}");
}

/// While the telescope stacks, the stacked image is what is shown: the
/// single exposures of the stream do not replace it.
#[tokio::test]
async fn a_stacked_image_is_not_replaced_by_the_single_exposures() {
    let server = ReplayServer::start(&load_session(SESSION)).await;
    let (imaging_addr, frames) = imaging_port().await;
    let client = SeestarClient::connect_with_ports_and_config(
        Ipv4Addr::LOCALHOST,
        server.control_addr,
        imaging_addr,
        SeestarConfig {
            interop_key: None,
            response_timeout: Some(Duration::from_secs(2)),
            ..Default::default()
        },
    )
    .await
    .expect("client should connect");
    client
        .wait_for_connection(Duration::from_secs(2))
        .await
        .expect("control link should come up");
    let state = Arc::new(AppState::default());
    state.telescopes.write().insert(
        "t1".to_string(),
        TelescopeConnection {
            id: "t1".to_string(),
            host: "127.0.0.1".to_string(),
            port: server.control_addr.port(),
            protocol: "seestar".to_string(),
            name: "mock".to_string(),
            status: ConnectionStatus::Connected,
            client: Some(Arc::new(client)),
        },
    );
    let (status, _, _) = get(&state, None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);

    // A single exposure, before anything is stacked: shown
    frames.send(wire_frame(5, W, H, &rgb16(1000))).unwrap();
    let (_, etag, body) = get_until_not(&state, None, StatusCode::NO_CONTENT).await;
    let sub_etag = etag.unwrap();
    assert!((first_red(&body).1 - 1000.0 / 65535.0).abs() < 1e-4);

    // The stacked image: shown
    frames.send(stacked_wire_frame(W, H, &rgb16(20000))).unwrap();
    let (_, etag, body) = get_until_not(&state, Some(&sub_etag), StatusCode::NOT_MODIFIED).await;
    let stack_etag = etag.unwrap();
    assert!((first_red(&body).1 - 20000.0 / 65535.0).abs() < 1e-4);

    // The next single exposures: not shown
    frames.send(wire_frame(5, W, H, &rgb16(1500))).unwrap();
    frames.send(wire_frame(5, W, H, &rgb16(1600))).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    let (status, _, _) = get(&state, Some(&stack_etag)).await;
    assert_eq!(status, StatusCode::NOT_MODIFIED);

    // The next stacked image: shown
    frames.send(stacked_wire_frame(W, H, &rgb16(30000))).unwrap();
    let (_, _, body) = get_until_not(&state, Some(&stack_etag), StatusCode::NOT_MODIFIED).await;
    assert!((first_red(&body).1 - 30000.0 / 65535.0).abs() < 1e-4);
}
