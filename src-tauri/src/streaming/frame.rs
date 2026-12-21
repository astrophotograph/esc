//! `GET /frame/:telescope_id`: the newest frame from a telescope, linear.
//!
//! `/snapshot` and `/stream` serve a JPEG that was stretched here with fixed
//! parameters. To stretch in the browser the samples have to arrive as the
//! telescope sent them, so this serves a processinator display payload:
//! `[u32 header length][JSON header][per-channel histograms][planar f16
//! pixels]`, each sample 0 to 1 by the bit depth and nothing else.
//!
//! A payload is built once for each frame that arrives, by one watcher task
//! per telescope, and kept in [`FrameCache`]; requests only read the cache.
//! The watcher starts with the first request and stops when nobody has asked
//! for a while.

use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use axum::{
    body::Body,
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use bytes::Bytes;
use parking_lot::{Mutex, RwLock};
use processinator::{build_display_payload, DisplayPayloadOptions, Image, PixelFormat};
use scopinator_seestar::SeestarClient;
use tokio::sync::broadcast::error::RecvError;
use tracing::{debug, info, warn};

use crate::state::AppState;
use crate::stretch::decode_raw_frame;

/// Longer edge of the pixel block; larger frames are block-averaged.
const MAX_DIM: usize = 2048;
/// Histogram bins per channel. A live frame does not need the 65536 a FITS
/// viewer uses, and the body stays small.
const HIST_BINS: usize = 4096;
/// A watcher stops when no request has come for this long.
const IDLE_AFTER: Duration = Duration::from_secs(60);

/// Where the samples of a frame came from. Sent as `X-Frame-Source`, because
/// only the first two are linear data that was colour-balanced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameSource {
    /// Pixel data the telescope balanced: a stack, or 8-bit RGB or mono.
    Raw,
    /// A Bayer mosaic straight off the sensor, one pixel per 2×2 cell. Not
    /// colour-balanced: green is well above red and blue.
    RawSensor,
    /// A JPEG preview, decoded. Already stretched by the telescope, so these
    /// samples are not linear.
    Jpeg,
}

impl FrameSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Raw => "raw",
            Self::RawSensor => "raw-sensor",
            Self::Jpeg => "jpeg",
        }
    }
}

/// A stack is taken to be over when no stacked image has come for this long
/// and nothing said it ended.
const STACK_STALE_AFTER: Duration = Duration::from_secs(300);

/// What to show while the telescope stacks.
///
/// The stream the telescope pushes is its single exposures. The stack, the
/// picture that gets better with every exposure, has to be asked for
/// (`get_stacked_img`), and the telescope says when there is a new one with
/// a `Stack` event that carries the count of frames stacked. So: ask when
/// that count goes up, and once a stack is on screen leave the single
/// exposures out until the stack ends.
#[derive(Debug, Default)]
pub struct StackFollower {
    /// The count of stacked frames last asked for.
    asked_for: i32,
    /// When the last stacked image arrived, while one is being shown.
    showing_since: Option<Instant>,
}

impl StackFollower {
    /// The telescope sent a `Stack` event. `true`: ask for the stacked image.
    pub fn on_stack_event(&mut self, state: Option<&str>, stacked_frame: i32) -> bool {
        if matches!(state, Some("cancel" | "complete" | "fail")) {
            // Over: single exposures are shown again, and the next stack
            // starts counting from nothing.
            *self = Self::default();
            return false;
        }
        if stacked_frame < self.asked_for {
            // A new stack began without the end of the last one being seen
            *self = Self::default();
        }
        if stacked_frame > self.asked_for {
            self.asked_for = stacked_frame;
            return true;
        }
        false
    }

    /// The view's stage was read at `at`: stacking or not. A reading taken
    /// after the last stacked image that says "not stacking" ends the stack.
    pub fn on_stage(&mut self, stacking: bool, at: Instant) {
        if !stacking && self.showing_since.is_some_and(|since| at > since) {
            *self = Self::default();
        }
    }

    /// An image arrived. `true`: show it.
    pub fn on_image(&mut self, is_stack: bool, now: Instant) -> bool {
        if is_stack {
            self.showing_since = Some(now);
            return true;
        }
        match self.showing_since {
            Some(since) if now.duration_since(since) < STACK_STALE_AFTER => false,
            Some(_) => {
                self.showing_since = None;
                true
            }
            None => true,
        }
    }
}

/// One frame, ready to send.
pub struct LinearFrame {
    /// Changes with every frame; quoted, as it goes in the `ETag` header.
    pub etag: String,
    pub source: FrameSource,
    pub payload: Bytes,
    /// The payload gzipped, made the first time a client asks for it.
    gzipped: OnceLock<Bytes>,
}

impl LinearFrame {
    fn gzipped(&self) -> Bytes {
        self.gzipped
            .get_or_init(|| {
                let mut encoder =
                    flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
                encoder
                    .write_all(&self.payload)
                    .and_then(|_| encoder.finish())
                    .map(Bytes::from)
                    .expect("writing to a Vec does not fail")
            })
            .clone()
    }
}

/// The newest linear frame of each telescope, and who is feeding it.
pub struct FrameCache {
    frames: RwLock<HashMap<String, Arc<LinearFrame>>>,
    /// Telescope id → the client its watcher reads, by address, to tell a
    /// reconnect (a new client) from a watcher that is already running.
    watchers: Mutex<HashMap<String, usize>>,
    last_request: Mutex<HashMap<String, Instant>>,
    /// Whether each telescope's view was at the Stack stage when its status
    /// was last read, and when that was (`note_stage`).
    stages: Mutex<HashMap<String, (bool, Instant)>>,
    counter: AtomicU64,
    /// Different on every start, so an ETag from before a restart never
    /// matches a frame from after it.
    epoch: u64,
}

impl Default for FrameCache {
    fn default() -> Self {
        let epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        Self {
            frames: Default::default(),
            watchers: Default::default(),
            last_request: Default::default(),
            stages: Default::default(),
            counter: AtomicU64::new(0),
            epoch,
        }
    }
}

impl FrameCache {
    /// The newest frame of a telescope, if one has arrived.
    pub fn get(&self, telescope_id: &str) -> Option<Arc<LinearFrame>> {
        self.frames.read().get(telescope_id).cloned()
    }

    /// Build the payload for a frame as it came from the telescope and make
    /// it the newest for `telescope_id`.
    pub fn publish(
        &self,
        telescope_id: &str,
        data: &[u8],
        width: u32,
        height: u32,
    ) -> Result<Arc<LinearFrame>, String> {
        let (source, payload) = build_linear_payload(data, width, height)?;
        let n = self.counter.fetch_add(1, Ordering::Relaxed) + 1;
        let frame = Arc::new(LinearFrame {
            etag: format!("\"{:x}-{n}\"", self.epoch),
            source,
            payload: Bytes::from(payload),
            gzipped: OnceLock::new(),
        });
        self.frames
            .write()
            .insert(telescope_id.to_string(), frame.clone());
        Ok(frame)
    }

    fn touch(&self, telescope_id: &str) {
        self.last_request
            .lock()
            .insert(telescope_id.to_string(), Instant::now());
    }

    /// The stage of a telescope's view, as its status was just read. This
    /// is how the watcher learns a stack is over when the telescope sends
    /// no event it recognises as the end (stopping a stack from the
    /// telescope's own app left the stack on screen).
    pub fn note_stage(&self, telescope_id: &str, stage: Option<&str>) {
        self.stages
            .lock()
            .insert(telescope_id.to_string(), (stage == Some("Stack"), Instant::now()));
    }

    fn noted_stage(&self, telescope_id: &str) -> Option<(bool, Instant)> {
        self.stages.lock().get(telescope_id).copied()
    }

    fn idle(&self, telescope_id: &str) -> bool {
        self.last_request
            .lock()
            .get(telescope_id)
            .is_none_or(|at| at.elapsed() > IDLE_AFTER)
    }
}

/// Decode a frame and build its display payload. Nothing is stretched or
/// subtracted: a sample is its value over the largest its bit depth holds.
pub fn build_linear_payload(
    data: &[u8],
    width: u32,
    height: u32,
) -> Result<(FrameSource, Vec<u8>), String> {
    let (source, image) = if data.starts_with(&[0xff, 0xd8]) {
        (FrameSource::Jpeg, decode_jpeg(data)?)
    } else {
        let frame = decode_raw_frame(data, width, height)?;
        let source = if frame.raw_sensor {
            FrameSource::RawSensor
        } else {
            FrameSource::Raw
        };
        (source, frame.image)
    };

    let options = DisplayPayloadOptions {
        max_dim: MAX_DIM,
        hist_bins: HIST_BINS,
        pixel_format: PixelFormat::F16,
        // Where a client's colour controls start: ESC adds neither.
        green_removal: 0.0,
        saturation: 1.0,
    };
    Ok((source, build_display_payload(&image, &options)))
}

fn decode_jpeg(data: &[u8]) -> Result<Image, String> {
    let rgb = image::load_from_memory_with_format(data, image::ImageFormat::Jpeg)
        .map_err(|e| format!("Failed to decode the JPEG frame: {e}"))?
        .to_rgb8();
    let (w, h) = (rgb.width() as usize, rgb.height() as usize);
    let mut planes = [
        Vec::with_capacity(w * h),
        Vec::with_capacity(w * h),
        Vec::with_capacity(w * h),
    ];
    for px in rgb.pixels() {
        for (plane, &v) in planes.iter_mut().zip(px.0.iter()) {
            plane.push(v as f64 / 255.0);
        }
    }
    Ok(Image::new_rgb(w, h, planes))
}

/// Start the task that turns a telescope's frames into payloads, unless one
/// is already reading this client.
fn ensure_watcher(state: &Arc<AppState>, telescope_id: &str, client: Arc<SeestarClient>) {
    let key = Arc::as_ptr(&client) as usize;
    {
        let mut watchers = state.frames.watchers.lock();
        if watchers.get(telescope_id) == Some(&key) {
            return;
        }
        watchers.insert(telescope_id.to_string(), key);
    }

    let cache = state.frames.clone();
    let id = telescope_id.to_string();
    // Subscribe before returning, so a frame that arrives while the task is
    // starting is not missed.
    let mut frames = client.subscribe_frames();
    let mut events = client.subscribe_events();
    // Not kept alive from here: the watcher ends with the client.
    let asker = Arc::downgrade(&client);
    drop(client);
    tokio::spawn(async move {
        use scopinator_seestar::connection::imaging::request_id;
        use scopinator_seestar::event::SeestarEvent;

        info!("linear frames: watching '{id}'");
        let mut stack = StackFollower::default();
        let mut events_open = true;
        loop {
            let frame = tokio::select! {
                frame = tokio::time::timeout(IDLE_AFTER, frames.recv()) => match frame {
                    Ok(Ok(frame)) => frame,
                    Ok(Err(RecvError::Lagged(n))) => {
                        debug!("linear frames: '{id}' skipped {n} frames");
                        continue;
                    }
                    Ok(Err(RecvError::Closed)) => break,
                    Err(_) if cache.idle(&id) => break,
                    Err(_) => continue,
                },
                event = events.recv(), if events_open => {
                    match event {
                        Ok(SeestarEvent::Stack(data)) => {
                            if stack.on_stack_event(data.state.as_deref(), data.stacked_frame) {
                                // The answer comes back among the frames
                                // above; only a refusal is of interest here.
                                if let Some(client) = asker.upgrade() {
                                    let (id, n) = (id.clone(), data.stacked_frame);
                                    tokio::spawn(async move {
                                        if let Err(e) = client.get_stacked_image().await {
                                            debug!("linear frames: '{id}': stack of {n} not fetched: {e}");
                                        }
                                    });
                                }
                            }
                        }
                        Ok(_) | Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => events_open = false,
                    }
                    continue;
                }
            };
            if cache.idle(&id) {
                break;
            }
            if !frame.header.is_image() {
                continue;
            }
            if let Some((stacking, at)) = cache.noted_stage(&id) {
                stack.on_stage(stacking, at);
            }
            if !stack.on_image(request_id::is_stack(frame.header.request_id), Instant::now()) {
                // A single exposure, while the stack is on screen
                continue;
            }
            let (width, height) = (frame.header.width as u32, frame.header.height as u32);
            let data = match frame.image_bytes() {
                Ok(data) => data,
                Err(e) => {
                    warn!("linear frames: '{id}': {e}");
                    continue;
                }
            };
            // One at a time: the next frame waits, and if several arrive
            // meanwhile the channel drops the oldest.
            let (cache_for_build, id_for_build) = (cache.clone(), id.clone());
            let built = tokio::task::spawn_blocking(move || {
                cache_for_build.publish(&id_for_build, &data, width, height)
            })
            .await;
            match built {
                Ok(Ok(frame)) => debug!(
                    "linear frames: '{id}' {width}x{height} {} → {} bytes",
                    frame.source.as_str(),
                    frame.payload.len()
                ),
                Ok(Err(e)) => warn!("linear frames: '{id}': {e}"),
                Err(e) => warn!("linear frames: '{id}': build task failed: {e}"),
            }
        }
        let mut watchers = cache.watchers.lock();
        if watchers.get(&id) == Some(&key) {
            watchers.remove(&id);
        }
        info!("linear frames: stopped watching '{id}'");
    });
}

/// Does `If-None-Match` name this ETag? (Weak comparison, as the header asks.)
fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .map(|v| v.trim().trim_start_matches("W/"))
        .any(|v| v == "*" || v == etag)
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|coding| {
            let mut parts = coding.split(';').map(str::trim);
            let name = parts.next().unwrap_or("");
            let refused = parts.any(|p| matches!(p, "q=0" | "q=0.0" | "q=0.00" | "q=0.000"));
            (name.eq_ignore_ascii_case("gzip") || name == "*") && !refused
        })
}

/// 200 with the payload; 304 when `If-None-Match` names the newest frame;
/// 204 when no frame has arrived yet; 404 for a telescope that is not known.
pub async fn frame_handler(
    State(state): State<Arc<AppState>>,
    Path(telescope_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let client = {
        let telescopes = state.telescopes.read();
        match telescopes.get(&telescope_id) {
            Some(telescope) => telescope.client.clone(),
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    format!("Telescope '{telescope_id}' not found"),
                )
                    .into_response();
            }
        }
    };
    state.frames.touch(&telescope_id);
    if let Some(client) = client {
        ensure_watcher(&state, &telescope_id, client);
    }

    let builder = Response::builder()
        .header(header::CACHE_CONTROL, "no-cache")
        .header(header::VARY, "Accept-Encoding")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(
            header::ACCESS_CONTROL_EXPOSE_HEADERS,
            "ETag, X-Frame-Source",
        );

    let Some(frame) = state.frames.get(&telescope_id) else {
        return builder
            .status(StatusCode::NO_CONTENT)
            .body(Body::empty())
            .unwrap();
    };
    let builder = builder
        .header(header::ETAG, &frame.etag)
        .header("X-Frame-Source", frame.source.as_str());

    if etag_matches(&headers, &frame.etag) {
        return builder
            .status(StatusCode::NOT_MODIFIED)
            .body(Body::empty())
            .unwrap();
    }

    let builder = builder
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream");
    if accepts_gzip(&headers) {
        let for_gzip = frame.clone();
        // Compressing ten megabytes takes long enough to keep off the
        // async threads; it happens once per frame.
        if let Ok(body) = tokio::task::spawn_blocking(move || for_gzip.gzipped()).await {
            return builder
                .header(header::CONTENT_ENCODING, "gzip")
                .body(Body::from(body))
                .unwrap();
        }
    }
    builder.body(Body::from(frame.payload.clone())).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ConnectionStatus, TelescopeConnection};
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::io::Read;
    use tower::ServiceExt;

    const W: usize = 6;
    const H: usize = 4;

    /// A 16-bit RGB frame, every sample `base`, except pixel (2, 1) which is
    /// R 65535, G 32768, B 0.
    fn rgb16(base: u16) -> Vec<u8> {
        let mut data = Vec::new();
        for i in 0..W * H {
            let px = if i == W + 2 {
                [65535, 32768, 0]
            } else {
                [base; 3]
            };
            for v in px {
                data.extend_from_slice(&v.to_le_bytes());
            }
        }
        data
    }

    /// The header of a payload, and its samples by channel.
    fn parse(payload: &[u8]) -> (serde_json::Value, Vec<Vec<f32>>) {
        let header_len = u32::from_le_bytes(payload[..4].try_into().unwrap()) as usize;
        let header: serde_json::Value =
            serde_json::from_slice(&payload[4..4 + header_len]).unwrap();
        let channels = header["channels"].as_u64().unwrap() as usize;
        let n = (header["width"].as_u64().unwrap() * header["height"].as_u64().unwrap()) as usize;
        let hist = header["histBins"].as_u64().unwrap() as usize * 4 * channels;
        let pixels = &payload[4 + header_len + hist..];
        assert_eq!(pixels.len(), channels * n * 2, "f16 planar pixels");
        let planes = (0..channels)
            .map(|c| {
                pixels[c * n * 2..(c + 1) * n * 2]
                    .chunks(2)
                    .map(|b| half::f16::from_le_bytes([b[0], b[1]]).to_f32())
                    .collect()
            })
            .collect();
        (header, planes)
    }

    #[test]
    fn a_16_bit_rgb_frame_becomes_a_linear_payload() {
        let (source, payload) = build_linear_payload(&rgb16(1000), W as u32, H as u32).unwrap();
        assert_eq!(source, FrameSource::Raw);
        let (header, planes) = parse(&payload);
        assert_eq!(header["version"], 2);
        assert_eq!(header["width"], W);
        assert_eq!(header["height"], H);
        assert_eq!(header["fullWidth"], W);
        assert_eq!(header["channels"], 3);
        assert_eq!(header["pixelFormat"], "f16");
        assert_eq!(header["histBins"], 4096);
        assert_eq!(header["stats"].as_array().unwrap().len(), 3);
        assert_eq!(header["greenRemoval"], 0.0);
        assert_eq!(header["saturation"], 1.0);

        // The known pixel survives, by bit depth and nothing else
        let i = W + 2;
        assert_eq!(planes[0][i], 1.0);
        assert!((planes[1][i] - 32768.0 / 65535.0).abs() < 1e-3);
        assert_eq!(planes[2][i], 0.0);
        // and the background is where it was: not stretched, not subtracted
        assert!((planes[0][0] - 1000.0 / 65535.0).abs() < 1e-5);
        let median = header["stats"][0]["median"].as_f64().unwrap();
        assert!((median - 1000.0 / 65535.0).abs() < 1e-9, "{median}");
    }

    #[test]
    fn a_mono_frame_has_one_channel() {
        let data: Vec<u8> = (0..W * H).map(|i| (i * 10) as u8).collect();
        let (source, payload) = build_linear_payload(&data, W as u32, H as u32).unwrap();
        assert_eq!(source, FrameSource::Raw);
        let (header, planes) = parse(&payload);
        assert_eq!(header["channels"], 1);
        assert_eq!(planes.len(), 1);
        assert!((planes[0][5] - 50.0 / 255.0).abs() < 1e-3);
    }

    #[test]
    fn a_sensor_mosaic_is_marked_and_halved() {
        let data = vec![0x10u8; W * H * 2];
        let (source, payload) = build_linear_payload(&data, W as u32, H as u32).unwrap();
        assert_eq!(source, FrameSource::RawSensor);
        let (header, _) = parse(&payload);
        assert_eq!(header["width"], W / 2);
        assert_eq!(header["height"], H / 2);
        assert_eq!(header["channels"], 3);
    }

    #[test]
    fn a_jpeg_preview_is_decoded_and_marked() {
        let img = image::RgbImage::from_pixel(16, 8, image::Rgb([200, 100, 50]));
        let mut jpeg = std::io::Cursor::new(Vec::new());
        img.write_to(&mut jpeg, image::ImageFormat::Jpeg).unwrap();
        // the header's dimensions are not trusted for a JPEG
        let (source, payload) = build_linear_payload(jpeg.get_ref(), 999, 999).unwrap();
        assert_eq!(source, FrameSource::Jpeg);
        let (header, planes) = parse(&payload);
        assert_eq!(
            (header["width"].as_u64(), header["height"].as_u64()),
            (Some(16), Some(8))
        );
        assert!((planes[0][0] - 200.0 / 255.0).abs() < 0.03);
        assert!((planes[2][0] - 50.0 / 255.0).abs() < 0.03);
    }

    #[test]
    fn a_large_frame_is_averaged_down_to_the_cap() {
        let (w, h) = (4100u32, 10u32);
        let data = vec![128u8; (w * h) as usize];
        let (_, payload) = build_linear_payload(&data, w, h).unwrap();
        let (header, _) = parse(&payload);
        assert_eq!(header["fullWidth"], 4100);
        assert!(header["width"].as_u64().unwrap() <= 2048);
    }

    fn state_with(id: &str) -> Arc<AppState> {
        let state = Arc::new(AppState::default());
        state.telescopes.write().insert(
            id.to_string(),
            TelescopeConnection {
                id: id.to_string(),
                host: "127.0.0.1".into(),
                port: 4700,
                protocol: "seestar".into(),
                name: "test".into(),
                status: ConnectionStatus::Connected,
                client: None,
            },
        );
        state
    }

    async fn get(
        state: &Arc<AppState>,
        path: &str,
        request_headers: &[(&str, &str)],
    ) -> (StatusCode, HeaderMap, Vec<u8>) {
        let mut request = Request::builder().uri(path);
        for (name, value) in request_headers {
            request = request.header(*name, *value);
        }
        let response = crate::streaming::create_router()
            .with_state(state.clone())
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let (parts, body) = response.into_parts();
        let body = body.collect().await.unwrap().to_bytes().to_vec();
        (parts.status, parts.headers, body)
    }

    #[tokio::test]
    async fn an_unknown_telescope_is_404_and_no_frame_yet_is_204() {
        let state = state_with("scope");
        let (status, _, _) = get(&state, "/frame/other", &[]).await;
        assert_eq!(status, StatusCode::NOT_FOUND);

        let (status, headers, body) = get(&state, "/frame/scope", &[]).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        assert!(body.is_empty());
        assert!(headers.get(header::ETAG).is_none());
    }

    #[tokio::test]
    async fn the_frame_is_served_with_an_etag_that_changes_only_with_the_frame() {
        let state = state_with("scope");
        let published = state
            .frames
            .publish("scope", &rgb16(1000), W as u32, H as u32)
            .unwrap();

        let (status, headers, body) = get(&state, "/frame/scope", &[]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_TYPE], "application/octet-stream");
        assert_eq!(headers["x-frame-source"], "raw");
        assert!(headers.get(header::CONTENT_ENCODING).is_none());
        let etag = headers[header::ETAG].to_str().unwrap().to_string();
        assert!(etag.starts_with('"') && etag.ends_with('"'), "{etag}");
        assert_eq!(body, published.payload.to_vec());
        let (header_json, _) = parse(&body);
        assert_eq!(header_json["width"], W);

        // Asking again: the same frame, the same ETag
        let (_, headers, _) = get(&state, "/frame/scope", &[]).await;
        assert_eq!(headers[header::ETAG], etag.as_str());

        // A new frame, even with identical content, is a new ETag
        state
            .frames
            .publish("scope", &rgb16(2000), W as u32, H as u32)
            .unwrap();
        let (status, headers, body) =
            get(&state, "/frame/scope", &[("if-none-match", &etag)]).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(headers[header::ETAG], etag.as_str());
        let (_, planes) = parse(&body);
        assert!((planes[0][0] - 2000.0 / 65535.0).abs() < 1e-5);
    }

    #[tokio::test]
    async fn a_matching_if_none_match_is_304_with_no_body() {
        let state = state_with("scope");
        let frame = state
            .frames
            .publish("scope", &rgb16(1000), W as u32, H as u32)
            .unwrap();

        for value in [
            frame.etag.clone(),
            format!("W/{}", frame.etag),
            format!("\"something-else\", {}", frame.etag),
            "*".to_string(),
        ] {
            let (status, headers, body) =
                get(&state, "/frame/scope", &[("if-none-match", &value)]).await;
            assert_eq!(status, StatusCode::NOT_MODIFIED, "{value}");
            assert!(body.is_empty());
            assert_eq!(headers[header::ETAG], frame.etag.as_str());
        }

        let (status, _, _) = get(
            &state,
            "/frame/scope",
            &[("if-none-match", "\"something-else\"")],
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }

    #[tokio::test]
    async fn gzip_only_for_a_client_that_accepts_it() {
        let state = state_with("scope");
        let frame = state
            .frames
            .publish("scope", &rgb16(1000), W as u32, H as u32)
            .unwrap();

        let (status, headers, body) =
            get(&state, "/frame/scope", &[("accept-encoding", "br, gzip")]).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CONTENT_ENCODING], "gzip");
        let mut inflated = Vec::new();
        flate2::read::GzDecoder::new(&body[..])
            .read_to_end(&mut inflated)
            .unwrap();
        assert_eq!(inflated, frame.payload.to_vec());

        for refused in ["identity", "br", "gzip;q=0"] {
            let (_, headers, body) =
                get(&state, "/frame/scope", &[("accept-encoding", refused)]).await;
            assert!(headers.get(header::CONTENT_ENCODING).is_none(), "{refused}");
            assert_eq!(body, frame.payload.to_vec());
        }
    }

    #[tokio::test]
    async fn frames_are_kept_per_telescope() {
        let state = state_with("a");
        state.telescopes.write().insert(
            "b".into(),
            TelescopeConnection {
                id: "b".into(),
                host: "127.0.0.1".into(),
                port: 4700,
                protocol: "seestar".into(),
                name: "b".into(),
                status: ConnectionStatus::Disconnected,
                client: None,
            },
        );
        state
            .frames
            .publish("a", &rgb16(1000), W as u32, H as u32)
            .unwrap();
        let (status, _, _) = get(&state, "/frame/a", &[]).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _, _) = get(&state, "/frame/b", &[]).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
    }

    #[test]
    fn the_stack_is_asked_for_when_another_frame_has_been_stacked() {
        let mut stack = StackFollower::default();
        // stacking, nothing stacked yet
        assert!(!stack.on_stack_event(Some("working"), 0));
        assert!(stack.on_stack_event(Some("frame_complete"), 1));
        // the same count again (a dropped frame) is not asked for twice
        assert!(!stack.on_stack_event(Some("frame_complete"), 1));
        assert!(stack.on_stack_event(None, 2));
        // joined in the middle of a session: the first count seen is asked for
        let mut late = StackFollower::default();
        assert!(late.on_stack_event(Some("frame_complete"), 57));
    }

    #[test]
    fn single_exposures_are_left_out_while_a_stack_is_shown() {
        let mut stack = StackFollower::default();
        let t0 = Instant::now();
        // before any stacked image, the stream is shown
        assert!(stack.on_image(false, t0));
        assert!(stack.on_image(true, t0));
        assert!(!stack.on_image(false, t0 + Duration::from_secs(10)));
        assert!(stack.on_image(true, t0 + Duration::from_secs(20)));
        assert!(!stack.on_image(false, t0 + Duration::from_secs(30)));
    }

    /// Stopping a stack from the telescope's own app sent nothing this
    /// recognised as the end; the view's stage, read with the status, did.
    #[test]
    fn the_stream_comes_back_when_the_status_says_the_stack_is_over() {
        let t0 = Instant::now();
        let mut stack = StackFollower::default();
        assert!(stack.on_stack_event(Some("frame_complete"), 12));
        assert!(stack.on_image(true, t0));

        // read before the stacked image arrived: says nothing about now
        stack.on_stage(false, t0 - Duration::from_secs(2));
        assert!(!stack.on_image(false, t0 + Duration::from_secs(1)));
        // still stacking
        stack.on_stage(true, t0 + Duration::from_secs(2));
        assert!(!stack.on_image(false, t0 + Duration::from_secs(3)));
        // live view again
        stack.on_stage(false, t0 + Duration::from_secs(4));
        assert!(stack.on_image(false, t0 + Duration::from_secs(5)));
        // and a new stack is followed from its first frame
        assert!(stack.on_stack_event(Some("frame_complete"), 1));
    }

    #[test]
    fn the_stream_comes_back_when_the_stack_ends() {
        let t0 = Instant::now();
        for end in ["cancel", "complete", "fail"] {
            let mut stack = StackFollower::default();
            assert!(stack.on_stack_event(Some("frame_complete"), 3));
            assert!(stack.on_image(true, t0));
            assert!(!stack.on_stack_event(Some(end), 3));
            assert!(stack.on_image(false, t0), "{end}");
            // and the next stack is asked for from its first frame
            assert!(stack.on_stack_event(Some("frame_complete"), 1), "{end}");
        }

        // An end nobody reported, then a new stack counting from one: its
        // first image is asked for, and the stream shows until it arrives
        let mut stack = StackFollower::default();
        assert!(stack.on_stack_event(Some("frame_complete"), 9));
        assert!(stack.on_image(true, t0));
        assert!(stack.on_stack_event(Some("frame_complete"), 1));
        assert!(stack.on_image(false, t0));

        // An end nobody reported, then silence: the stream comes back after a while
        let mut stack = StackFollower::default();
        assert!(stack.on_stack_event(Some("frame_complete"), 9));
        assert!(stack.on_image(true, t0));
        assert!(!stack.on_image(false, t0 + STACK_STALE_AFTER - Duration::from_secs(1)));
        assert!(stack.on_image(false, t0 + STACK_STALE_AFTER));
        assert!(stack.on_image(false, t0 + STACK_STALE_AFTER + Duration::from_secs(1)));
    }
}
