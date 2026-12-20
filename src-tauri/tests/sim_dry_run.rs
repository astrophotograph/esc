//! A dry run of the guard against `sawstar-sim`, a simulator that speaks
//! the Seestar protocol and keeps state as a telescope does: it slews, and
//! says where it points. The other guard tests use a mock that replays a
//! recording; this is the nearest thing to a telescope without one.
//!
//! Optional. It needs the simulator's binary, named by the environment
//! variable `SAWSTAR_SIM`; without it the test says so and passes.
//! `just sim-test` builds the simulator and runs this.

use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream};
use std::process::{Child, Command as Process, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Utc;
use eesc_lib::catalog::sun_ra_dec;
use eesc_lib::core::{dispatch, Ctx, NoEvents};
use eesc_lib::guard::sun::separation_deg;
use eesc_lib::state::{AppState, ConnectionStatus, TelescopeConnection};
use scopinator_seestar::command::Command;
use scopinator_seestar::{SeestarClient, SeestarConfig};
use serde_json::{json, Value};

/// How much faster than life the simulator runs. At its 6°/s a slew across
/// the sky then takes about a second.
const TIME_SCALE: u32 = 20;

/// The simulator as a child process, killed when this is dropped: at the
/// end of the test, and also when the test panics.
struct Simulator {
    child: Child,
    control: SocketAddr,
    imaging: SocketAddr,
}

impl Drop for Simulator {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// A port nothing is listening on. Another process could take it before the
/// simulator binds it; then the simulator fails to start and the test says so.
fn free_port() -> u16 {
    TcpListener::bind((Ipv4Addr::LOCALHOST, 0))
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

impl Simulator {
    fn start(binary: &str) -> Self {
        let (control, imaging) = (free_port(), free_port());
        let child = Process::new(binary)
            .args(["-host", "127.0.0.1"])
            .args(["-control-port", &control.to_string()])
            .args(["-image-port", &imaging.to_string()])
            // Everything this test does not use is switched off, so that two
            // runs on one machine do not collide on a fixed port
            .args(["-control2-port", "-1", "-discovery-port", "-1"])
            .args(["-file-port", "-1", "-guider-port", "-1"])
            .args(["-http-port", "-1", "-rtsp-port", "-1"])
            .args(["-updater-port", "-1", "-updater-data-port", "-1"])
            .args(["-admin-addr", ""])
            // No verification exchange and no idle clock: neither is what
            // is being tried here
            .args(["-verify", "off", "-idle-timeout", "0"])
            .args(["-time-scale", &TIME_SCALE.to_string()])
            .arg("-demo-album=false")
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap_or_else(|e| panic!("could not start the simulator at {binary}: {e}"));
        let mut sim = Simulator {
            child,
            control: SocketAddr::from((Ipv4Addr::LOCALHOST, control)),
            imaging: SocketAddr::from((Ipv4Addr::LOCALHOST, imaging)),
        };

        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect_timeout(&sim.control, Duration::from_millis(200)).is_err() {
            if let Some(status) = sim.child.try_wait().unwrap() {
                panic!("the simulator exited at start: {status}");
            }
            assert!(
                Instant::now() < deadline,
                "the simulator did not open its control port"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        sim
    }
}

/// Where the simulator says it points: RA in hours, Dec in degrees.
async fn pointing(client: &SeestarClient) -> (f64, f64) {
    let resp = client
        .send_command(Command::ScopeGetEquCoord)
        .await
        .expect("scope_get_equ_coord");
    let result = resp.result.unwrap_or(Value::Null);
    (
        result["ra"]
            .as_f64()
            .unwrap_or_else(|| panic!("no ra in {result}")),
        result["dec"]
            .as_f64()
            .unwrap_or_else(|| panic!("no dec in {result}")),
    )
}

/// Wait until the mount is within a degree of a place, or panic.
async fn wait_until_at(client: &SeestarClient, ra: f64, dec: f64, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let (now_ra, now_dec) = pointing(client).await;
        if separation_deg(now_ra, now_dec, ra, dec) < 1.0 {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: the mount is at {now_ra} h {now_dec}°, not at {ra} h {dec}°"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// Wait until two readings half a second apart agree, and return the last.
async fn wait_until_still(client: &SeestarClient, what: &str) -> (f64, f64) {
    let deadline = Instant::now() + Duration::from_secs(20);
    let mut last = pointing(client).await;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        let now = pointing(client).await;
        // Tracking keeps RA and Dec fixed, so a mount at rest reads the same
        if separation_deg(last.0, last.1, now.0, now.1) < 0.01 {
            return now;
        }
        assert!(
            Instant::now() < deadline,
            "{what}: the mount never came to rest"
        );
        last = now;
    }
}

#[tokio::test]
async fn the_guard_against_a_simulated_telescope() {
    let Ok(binary) = std::env::var("SAWSTAR_SIM") else {
        println!("skipped: SAWSTAR_SIM is not set (see `just sim-test`)");
        return;
    };
    let sim = Simulator::start(&binary);

    // Connect, as `connect_telescope` does (it is not a core command yet)
    let client = SeestarClient::connect_with_ports_and_config(
        Ipv4Addr::LOCALHOST,
        sim.control,
        sim.imaging,
        SeestarConfig {
            interop_key: None,
            response_timeout: Some(Duration::from_secs(5)),
            ..Default::default()
        },
    )
    .await
    .expect("connect to the simulator");
    client
        .wait_for_connection(Duration::from_secs(5))
        .await
        .expect("control link to the simulator");
    let client = Arc::new(client);

    let state = AppState::default();
    state.telescopes.write().insert(
        "sim".to_string(),
        TelescopeConnection {
            id: "sim".to_string(),
            host: "127.0.0.1".to_string(),
            port: sim.control.port(),
            protocol: "seestar".to_string(),
            name: "sawstar-sim".to_string(),
            status: ConnectionStatus::Connected,
            client: Some(Arc::clone(&client)),
        },
    );
    let ctx = Ctx {
        state: &state,
        events: &NoEvents,
    };
    let goto = |name: &str, ra: f64, dec: f64| json!({ "telescopeId": "sim", "params": { "target_name": name, "ra": ra, "dec": dec } });

    // The Sun now, and an ordinary target on the far side of the sky from it
    let (sun_ra, sun_dec) = sun_ra_dec(Utc::now());
    let (far_ra, far_dec) = ((sun_ra + 12.0).rem_euclid(24.0), 40.0);

    // 1. A goto to an ordinary target goes, and the mount arrives
    let result = dispatch(&ctx, "goto_target", goto("Far", far_ra, far_dec))
        .await
        .expect("goto to an ordinary target");
    assert_eq!(result["success"], true, "{result}");
    wait_until_at(&client, far_ra, far_dec, "ordinary goto").await;
    let before = wait_until_still(&client, "after the ordinary goto").await;

    // 2. A goto to the Sun is refused, and the mount does not move
    let err = dispatch(&ctx, "goto_target", goto("Sun", sun_ra, sun_dec))
        .await
        .expect_err("a goto to the Sun must be refused");
    assert_eq!(err.code, "guard_refused", "{err}");
    assert!(err.message.contains("sun_avoidance"), "{err}");
    tokio::time::sleep(Duration::from_millis(700)).await;
    let after = pointing(&client).await;
    assert!(
        separation_deg(before.0, before.1, after.0, after.1) < 0.01,
        "the mount moved after a refused goto: {before:?} -> {after:?}"
    );

    // 3. Out of range: refused, and the mount does not move
    let err = dispatch(&ctx, "goto_target", goto("Nowhere", 25.0, 10.0))
        .await
        .expect_err("ra 25 must be refused");
    assert_eq!(err.code, "guard_refused", "{err}");
    let after = pointing(&client).await;
    assert!(separation_deg(before.0, before.1, after.0, after.1) < 0.01);

    // 4. A jog asked to run for an hour is held to ten seconds. At this
    // time scale ten seconds pass in half a second and an hour in three
    // minutes, so the mount moving and then coming to rest within a few
    // seconds is the clamp at work.
    let result = dispatch(
        &ctx,
        "telescope_move",
        json!({ "telescopeId": "sim", "direction": "n", "speed": 50, "durationSec": 3600 }),
    )
    .await
    .expect("jog");
    assert_eq!(result["success"], true, "{result}");
    let started = Instant::now();
    let rest = wait_until_still(&client, "after the clamped jog").await;
    assert!(
        started.elapsed() < Duration::from_secs(8),
        "the jog ran for {:?}: it was not held to ten seconds",
        started.elapsed()
    );
    assert!(
        separation_deg(before.0, before.1, rest.0, rest.1) > 0.05,
        "the jog did not move the mount: {before:?} -> {rest:?}"
    );

    // 5. The stops are accepted while a goto is under way
    let result = dispatch(&ctx, "goto_target", goto("Far again", far_ra + 6.0, 10.0))
        .await
        .expect("second goto");
    assert_eq!(result["success"], true, "{result}");
    for stop in ["telescope_stop_move", "telescope_stop_goto"] {
        let result = dispatch(&ctx, stop, json!({ "telescopeId": "sim" }))
            .await
            .unwrap_or_else(|e| panic!("{stop}: {e}"));
        assert_eq!(result["success"], true, "{stop}: {result}");
    }
    wait_until_still(&client, "after the stops").await;

    // 6. With a solar filter confirmed, the goto to the Sun is accepted by
    // the guard and reaches the telescope
    let mut confirmed = goto("Sun", sun_ra, sun_dec);
    confirmed["confirmedSolar"] = json!(true);
    let result = dispatch(&ctx, "goto_target", confirmed)
        .await
        .expect("a confirmed goto to the Sun passes the guard");
    println!("confirmed goto to the Sun: the simulator answered {result}");

    // Disconnect, and the drop guard stops the simulator
    client.shutdown().await;
    drop(sim);
}
