//! The camera controls against a phone that takes packets apart itself.

use super::tests::{packet, peer, CONFIG, HELLO, KEYFRAME};
use super::*;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{channel, Receiver};
use std::thread;

/// A phone with everything.
fn full() -> Value {
    json!({
        "zoom": 2.0, "maxZoom": 10.0, "exposureBias": 0.0, "focusMode": "auto", "lensPosition": 0.4, "camera": "back",
        "whiteBalanceMode": "auto", "whiteBalanceTemperature": 4800, "whiteBalanceTint": 7, "exposureMode": "auto", "isoMode": "auto", "shutterMode": "auto",
        "iso": 320, "shutterSeconds": 0.01, "minISO": 34.0, "maxISO": 3264.0, "minShutterSeconds": 0.0001, "maxShutterSeconds": 0.0333,
        "supportsWhiteBalanceLock": true, "supportsManualExposure": true, "lens": "Main (Wide)", "lenses": ["Ultra Wide (0.5×)", "Main (Wide)"],
        "lensFactors": [0.5, 1.0], "stabilization": "standard", "antiFlicker": "auto", "hasFlashlight": true, "battery": 81, "codec": "h264",
    })
}

/// What every version of LensLink sends.
fn old() -> Value {
    json!({"zoom": 1.0, "maxZoom": 5.0, "exposureBias": 0.0, "focusMode": "auto", "lensPosition": 0.5, "whiteBalanceMode": "auto",
           "whiteBalanceTemperature": 5000, "supportsWhiteBalanceLock": true, "exposureMode": "auto", "iso": 100, "shutterSeconds": 0.02,
           "minISO": 34, "maxISO": 3000, "minShutterSeconds": 0.0001, "maxShutterSeconds": 0.0333, "supportsManualExposure": true, "codec": "h264"})
}

fn with(mut state: Value, changes: Value) -> Value {
    for (key, value) in changes.as_object().unwrap() {
        state[key] = value.clone();
    }
    state
}

fn picture(state: &Value) -> Vec<u8> {
    [packet(1, false, HELLO), packet(8, false, state.to_string().as_bytes()), packet(2, false, CONFIG), packet(3, true, KEYFRAME)].concat()
}

/// The next CONTROL command after the greeting each connection starts with.
fn command(socket: &mut TcpStream) -> Value {
    let command = any_command(socket);
    if command["cmd"] == "identify" { any_command(socket) } else { command }
}

/// The next CONTROL command, whose header is checked byte for byte.
fn any_command(socket: &mut TcpStream) -> Value {
    let mut header = [0; 20];
    socket.read_exact(&mut header).unwrap();
    assert_eq!(&header[..8], b"OBSC\x01\x07\0\0");
    let mut payload = vec![0; u32::from_be_bytes(header[16..].try_into().unwrap()) as usize];
    socket.read_exact(&mut payload).unwrap();
    serde_json::from_slice(&payload).unwrap()
}

fn say(socket: &mut TcpStream, state: &Value) {
    socket.write_all(&packet(8, false, state.to_string().as_bytes())).unwrap();
}

/// Keeps reading the feed, as a stream's worker does.
fn run(mut feed: Box<dyn VideoFeed>) -> thread::JoinHandle<()> {
    thread::spawn(move || while feed.read().is_ok() {})
}

fn told(client: &dyn ControlClient) -> Receiver<(Value, bool)> {
    let (tx, rx) = channel();
    client.watch(Box::new(move |state, whole| { tx.send((state, whole)).ok(); }));
    rx
}

/// The commands a phone in `state` gets for these bodies, all sent before it's connected.
fn sent(state: Value, bodies: Vec<Value>, count: usize) -> Vec<Value> {
    let (tx, rx) = channel();
    let (source, peer) = peer(move |mut socket| {
        socket.write_all(&picture(&state)).unwrap();
        assert_eq!(any_command(&mut socket)["cmd"], "identify");
        (0..count).for_each(|_| tx.send(any_command(&mut socket)).unwrap());
        socket.set_read_timeout(Some(Duration::from_millis(150))).unwrap();
        assert!(socket.read(&mut [0]).is_err(), "another command");
    });
    let client = source.control_client().unwrap();
    bodies.iter().for_each(|body| client.send(body).unwrap());
    let reading = run(source.open_feed().unwrap().1);
    let commands = rx.iter().collect();
    peer.join().unwrap();
    reading.join().unwrap();
    commands
}

#[test]
fn each_control_sends_its_command() {
    let each = [
        (json!({"action": "auto"}), json!({"cmd": "exposure", "mode": "auto"})),
        (json!({"action": "exposure", "iso": 400, "shutter": 4_000_000}), json!({"cmd": "exposure", "mode": "manual", "iso": 400, "shutterSeconds": 0.004})),
        (json!({"action": "exposure", "iso": 400, "shutter": 4_000_000, "half": "iso"}),
         json!({"cmd": "exposure", "isoMode": "manual", "shutterMode": "auto", "iso": 400})),
        (json!({"action": "exposure_hold"}), json!({"cmd": "lock", "target": "exposure", "on": true})),
        (json!({"action": "ae_comp", "value": -5}), json!({"cmd": "exposure_bias", "value": -0.5})),
        (json!({"action": "wb_auto"}), json!({"cmd": "white_balance", "mode": "auto"})),
        (json!({"action": "wb_kelvin", "kelvin": 5600, "tint": 12}), json!({"cmd": "white_balance", "mode": "locked", "temperature": 5600, "tint": 12})),
        (json!({"action": "wb_hold"}), json!({"cmd": "lock", "target": "whiteBalance", "on": true})),
        (json!({"action": "wb_point_hold", "x": 0.25, "y": 0.75}), json!({"cmd": "white_balance", "mode": "calibrate", "x": 0.25, "y": 0.75})),
        (json!({"action": "focus_mode", "value": "continuous"}), json!({"cmd": "focus", "mode": "auto"})),
        (json!({"action": "focus_hold"}), json!({"cmd": "lock", "target": "focus", "on": true})),
        (json!({"action": "zoom", "ratio": 2.5, "crop": 1.0, "x": 0.5, "y": 0.5}), json!({"cmd": "zoom", "value": 2.5})),
        (json!({"action": "camera", "id": "Ultra Wide (0.5×)"}), json!({"cmd": "selectLens", "label": "Ultra Wide (0.5×)"})),
        (json!({"action": "torch", "value": "1"}), json!({"cmd": "flashlight", "on": true})),
        (json!({"action": "stabilization", "value": "cinematic"}), json!({"cmd": "stabilization", "mode": "cinematic"})),
        (json!({"action": "anti_flicker", "value": "50"}), json!({"cmd": "anti_flicker", "mode": "50"})),
    ];
    // Each waits a moment for a command too many, so they go side by side
    thread::scope(|scope| {
        for (body, command) in &each {
            scope.spawn(move || assert_eq!(sent(full(), vec![body.clone()], 1), std::slice::from_ref(command), "{body}"));
        }
    });
    // The distance goes with the mode, however the card orders them
    let manual = sent(full(), vec![json!({"action": "focus_distance", "value": 8.0}), json!({"action": "focus_mode", "value": "manual"})], 2);
    assert_eq!(manual.last(), Some(&json!({"cmd": "focus", "mode": "locked", "lensPosition": 0.2})));
}

#[test]
fn an_old_phone_gets_values_for_locks_and_nothing_it_doesnt_know() {
    let bodies = ["stabilization", "anti_flicker", "torch", "camera", "low_light", "stats"].map(|a| json!({"action": a, "value": "off", "id": "Nope"}));
    let bodies = [bodies.to_vec(), vec![json!({"action": "exposure_hold"}), json!({"action": "wb_hold"}), json!({"action": "focus_hold"})]].concat();
    assert_eq!(sent(old(), bodies, 3), [
        json!({"cmd": "exposure", "mode": "manual", "iso": 100, "shutterSeconds": 0.02}),
        json!({"cmd": "white_balance", "mode": "locked", "temperature": 5000, "tint": 0}),
        json!({"cmd": "focus", "mode": "locked", "lensPosition": 0.5}),
    ]);
    let missing = state::Snapshot::parse(&old()).to_state()["missing_controls"].clone();
    assert_eq!(missing, json!(["low_light", "black_level_lock", "noise_reduction", "sharpening", "stabilization", "anti_flicker", "torch"]));
}

#[test]
fn whatever_a_phone_says_makes_a_state_the_window_takes() {
    let wild = with(full(), json!({
        "zoom": -1e300, "maxZoom": 1e300, "exposureBias": 1e300, "lensPosition": -4, "minISO": 900, "maxISO": 1, "iso": -5, "shutterSeconds": 1e300,
        "whiteBalanceTemperature": 1e300, "whiteBalanceTint": "green", "stabilization": "wobbly", "antiFlicker": 50, "focusMode": ["auto"],
        "lens": "x".repeat(5000), "lenses": vec![json!("y".repeat(5000)); 4000], "lensFactors": "many", "battery": 1e300,
    }));
    for state in [full(), old(), json!({}), wild] {
        let state = state::Snapshot::parse(&state).to_state();
        let read = telescope_core::models::PhoneState::from_value(&state).unwrap();
        assert_eq!(read.cameras.iter().filter(|c| c.current).count(), 1);
        assert!(state.to_string().len() < 16 * 1024);
    }
    let state = state::Snapshot::parse(&full()).to_state();
    assert_eq!((&state["cameras"][0]["label"], &state["cameras"][1]["isoMax"]), (&json!("0.5x Ultrawide"), &json!(3264)));
    assert_eq!((&state["iso"], &state["frame_iso"], &state["battery"]), (&Value::Null, &json!(320), &json!(81)));
}

#[test]
fn a_change_on_the_phone_comes_back_as_the_phones_and_one_from_here_as_ours() {
    let (next, steps) = channel::<()>();
    let (source, peer) = peer(move |mut socket| {
        socket.write_all(&picture(&full())).unwrap();
        steps.recv().unwrap();
        let phone = with(full(), json!({"whiteBalanceMode": "locked", "whiteBalanceTemperature": 3200}));
        say(&mut socket, &phone);
        assert_eq!(command(&mut socket)["value"], 0.7);
        say(&mut socket, &with(phone, json!({"exposureBias": 0.7})));
        steps.recv().ok();
    });
    let client = source.control_client().unwrap();
    let states = told(&*client);
    let reading = run(source.open_feed().unwrap().1);
    source.control.skip_ahead(|_| true);
    let wait = || states.recv_timeout(Duration::from_secs(4)).unwrap();
    let (first, whole) = wait();
    assert!(whole);
    next.send(()).unwrap();
    let (state, whole) = wait();
    assert!(!whole);
    assert_eq!(telescope_core::control_groups::phone_moved(&telescope_core::control_groups::revs_of(&first), &state), ["wb"]);
    assert_eq!((&state["wb_mode"], &state["wb_kelvin"], &state["wb_tint"]), (&json!("kelvin"), &json!(3200), &json!(7)));
    client.send(&json!({"action": "ae_comp", "value": 7})).unwrap();
    let (state, _) = wait();
    assert_eq!((&state["ae_comp"], &state["origin"]["exposure"]), (&json!(7), &json!("computer")));
    drop(next);
    peer.join().unwrap();
    reading.join().unwrap();
}

#[test]
fn a_reconnect_gets_the_settings_again_but_not_what_the_phone_changed() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = LensLinkSource::new(listener.local_addr().unwrap());
    let (tx, commands) = channel();
    let control = source.control.clone();
    let phone = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.write_all(&picture(&full())).unwrap();
        let first: Vec<Value> = (0..3).map(|_| command(&mut socket)).collect();
        // The hold froze these, and the zoom was turned back on the phone once ours had long been taken
        let held = with(full(), json!({"exposureMode": "manual", "isoMode": "manual", "shutterMode": "manual", "iso": 250, "zoom": 3.0, "exposureBias": 0.3}));
        say(&mut socket, &held);
        control.skip_ahead(|state| state["zoom_ratio"] == 3.0);
        say(&mut socket, &with(held, json!({"zoom": 1.0})));
        control.skip_ahead(|state| state["zoom_ratio"] == 1.0);
        drop(socket);
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(400))).unwrap();
        socket.write_all(&picture(&full())).unwrap();
        tx.send((first, vec![command(&mut socket), command(&mut socket)])).unwrap();
        assert!(socket.read(&mut [0]).is_err(), "the zoom is the phone's now");
    });
    let client = source.control_client().unwrap();
    for body in [json!({"action": "exposure_hold"}), json!({"action": "ae_comp", "value": 3}), json!({"action": "zoom", "ratio": 3.0})] {
        client.send(&body).unwrap();
    }
    run(source.open_feed().unwrap().1).join().unwrap();
    run(source.open_feed().unwrap().1).join().unwrap();
    phone.join().unwrap();
    let (first, again) = commands.recv().unwrap();
    assert_eq!(first[0]["cmd"], "lock");
    assert_eq!(again, [json!({"cmd": "exposure", "mode": "manual", "iso": 250, "shutterSeconds": 0.01}), json!({"cmd": "exposure_bias", "value": 0.3})]);
}

#[test]
fn a_phone_that_never_answers_or_reads_holds_nothing_up() {
    let (sent, all_sent) = channel();
    let (source, peer) = peer(move |mut socket| {
        socket.write_all(&picture(&full())).unwrap();
        // It does nothing more until everything is sent, so a send that waited for it would never come back
        all_sent.recv_timeout(Duration::from_secs(60)).expect("sending waited for the phone");
        for _ in 0..20 {
            thread::sleep(Duration::from_millis(20));
            socket.write_all(&packet(3, true, KEYFRAME)).unwrap();
        }
    });
    let client = source.control_client().unwrap();
    let mut feed = source.open_feed().unwrap().1;
    for i in 0..20_000 {
        client.send(&json!({"action": "zoom", "ratio": 1.0 + f64::from(i) / 1e4})).unwrap();
    }
    sent.send(()).unwrap();
    for _ in 0..21 {
        feed.read().unwrap();
    }
    peer.join().unwrap();
}

#[test]
fn a_write_that_doesnt_get_through_closes_the_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut socket = DeadlineSocket::connect(listener.local_addr().unwrap(), Instant::now() + Duration::from_secs(2), &OpenStop::default()).unwrap();
    let _phone = listener.accept().unwrap();
    let (writer, data) = (socket.writer(), vec![0; 1 << 20]);
    let started = Instant::now();
    // More than one write: Windows takes a whole one however large, and only the next finds the buffer full
    assert!((0..64).any(|_| writer.write_all(&data, Instant::now() + Duration::from_millis(200)).is_err()));
    assert!(started.elapsed() < Duration::from_secs(1));
    assert!(socket.read_until(&mut [0], None).is_err(), "the reader hears of it");
}

fn hello(extra: &str) -> Vec<u8> {
    packet(1, false, format!(r#"{{"app":"LensLink","protocol":1,"kind":"camera"{extra}}}"#).as_bytes())
}

#[test]
fn start_and_stop_reach_the_phones_camera_and_its_light() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = LensLinkSource::new(listener.local_addr().unwrap());
    let peer = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        // Not armed: nothing but the greeting comes until it is
        socket.write_all(&hello(r#","standby":true,"armed":false"#)).unwrap();
        let greeting = any_command(&mut socket);
        assert_eq!((&greeting["cmd"], &greeting["obs"], &greeting["transport"]), (&json!("identify"), &json!(""), &json!("lan")));
        assert!(greeting["host"].as_str().is_some_and(|host| !host.contains('.')));
        assert_eq!(any_command(&mut socket), json!({"cmd": "tally", "program": true, "preview": false, "sync": "off"}));
        socket.write_all(&hello(r#","standby":true,"armed":true"#)).unwrap();
        assert_eq!(any_command(&mut socket), json!({"cmd": "start_stream"}));
        socket.write_all(&picture(&full())).unwrap();
        assert_eq!(any_command(&mut socket)["program"], false);
        // A restart: a new connection to a phone that streams by now
        let (mut again, _) = listener.accept().unwrap();
        again.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        again.write_all(&picture(&full())).unwrap();
        assert_eq!(command(&mut again), json!({"cmd": "stop_stream"}), "the camera we started is still ours to turn off");
    });
    source.prepare(true);
    source.control.set_on_air(true);
    let feed = source.open_feed().unwrap().1;
    source.control.set_on_air(false);
    thread::sleep(Duration::from_millis(100));
    drop(feed);
    source.prepare(true);
    let feed = source.open_feed().unwrap().1;
    thread::sleep(Duration::from_millis(100));
    source.stopped();
    drop(feed);
    peer.join().unwrap();
}

#[test]
fn a_stop_while_the_phone_is_away_leaves_its_camera_to_the_next_one() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = LensLinkSource::new(listener.local_addr().unwrap());
    let peer = thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        socket.write_all(&hello(r#","standby":true,"armed":true"#)).unwrap();
        while any_command(&mut socket) != json!({"cmd": "start_stream"}) {}
        socket.write_all(&picture(&full())).unwrap();
        thread::sleep(Duration::from_millis(100));
        drop(socket);
        let (mut again, _) = listener.accept().unwrap();
        again.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        again.write_all(&picture(&full())).unwrap();
        assert_eq!(command(&mut again), json!({"cmd": "stop_stream"}), "nobody turned it off");
    });
    source.prepare(true);
    drop(source.open_feed().unwrap().1);
    source.stopped();
    source.prepare(true);
    let feed = source.open_feed().unwrap().1;
    thread::sleep(Duration::from_millis(100));
    source.stopped();
    drop(feed);
    peer.join().unwrap();
}

#[test]
fn a_camera_started_on_the_phone_is_left_on_and_a_refusal_says_what_to_do() {
    let (source, running) = peer(move |mut socket| {
        socket.write_all(&picture(&full())).unwrap();
        assert_eq!(any_command(&mut socket)["cmd"], "identify");
        assert_eq!(socket.read(&mut [0]).unwrap_or(0), 0, "a command");
    });
    source.prepare(true);
    let feed = source.open_feed().unwrap().1;
    thread::sleep(Duration::from_millis(100));
    source.stopped();
    drop(feed);
    running.join().unwrap();

    let (source, refusing) = peer(move |mut socket| {
        socket.write_all(&hello(r#","standby":true"#)).unwrap();
        assert_eq!(command(&mut socket)["cmd"], "start_stream");
        socket.write_all(&hello(r#","standby":true"#)).unwrap();
        thread::sleep(Duration::from_millis(100));
    });
    source.prepare(true);
    let said = Arc::new(Mutex::new(Vec::new()));
    let hears = said.clone();
    assert!(source.open_feed_stoppable(&OpenStop::with_waiting(move |text| locked(&hears).push(text.to_string()))).is_err());
    assert_eq!(*locked(&said), ["Starting the camera on the iPhone", "Start the camera in LensLink"]);
    refusing.join().unwrap();
}

/// A phone that also says what its picture can be.
fn formats(state: Value) -> Value {
    with(state, json!({"resolution": "1080p", "fps": 30, "resolutions": ["720p", "1080p", "4K"], "frameRates": [30, 60], "quality": "maximum"}))
}

fn picked(mut body: Value) -> Value {
    body["picked"] = true.into();
    body
}

#[test]
fn a_picked_size_and_rate_go_together_and_only_where_the_phone_isnt_there_yet() {
    let size = |w, h| picked(json!({"action": "resolution", "width": w, "height": h}));
    let rate = |fps| picked(json!({"action": "fps_target", "value": fps}));
    assert_eq!(sent(formats(full()), vec![size(1280, 720), rate(60)], 1), [json!({"cmd": "set_format", "resolution": "720p", "fps": 60})]);
    // What it's at, what it doesn't list and what nobody picked
    assert!(sent(formats(full()), vec![size(1920, 1080), rate(30)], 0).is_empty());
    assert!(sent(formats(full()), vec![size(640, 480), rate(25)], 0).is_empty());
    assert!(sent(formats(full()), vec![json!({"action": "resolution", "width": 1280, "height": 720}), json!({"action": "fps_target", "value": 60})], 0).is_empty());
    let quality = |value| picked(json!({"action": "phone_quality", "value": value}));
    assert_eq!(sent(formats(full()), vec![quality("balanced")], 1), [json!({"cmd": "set_quality", "quality": "balanced"})]);
    assert!(sent(formats(full()), vec![quality("maximum"), quality("ultra")], 0).is_empty());
    assert!(sent(full(), vec![size(1280, 720), rate(60), quality("balanced")], 0).is_empty(), "an old phone lists none of it");
}

#[test]
fn a_phones_picture_is_told_like_our_own_and_an_old_one_offers_none() {
    let state = state::Snapshot::parse(&formats(full())).to_state();
    let sizes = json!([{"width": 1280, "height": 720}, {"width": 1920, "height": 1080}, {"width": 3840, "height": 2160}]);
    assert_eq!((&state["own_format"], &state["cameras"][0]["supportedSizes"], &state["frame_rates"]), (&json!(true), &sizes, &json!([30, 60])));
    assert_eq!((&state["stream_width"], &state["stream_fps"], &state["phone_quality"]), (&json!(1920), &json!(30), &json!("maximum")));
    assert!(state::Snapshot::parse(&old()).to_state().get("own_format").is_none());
    let wild = with(full(), json!({"resolutions": ["huge", "0p", "99999x2", 4, "480p"], "frameRates": [0, -1, 1e9, "60", 24], "fps": 1e9, "quality": "best"}));
    let state = state::Snapshot::parse(&wild).to_state();
    assert_eq!((&state["cameras"][0]["supportedSizes"], &state["frame_rates"]), (&json!([{"width": 852, "height": 480}]), &json!([24])));
}

#[test]
fn a_phone_that_refuses_is_asked_once_and_one_that_answers_late_still_gets_it() {
    let (tx, rx) = channel();
    let (source, peer) = peer(move |mut socket| {
        // The state comes well after the picture started
        socket.write_all(&[packet(1, false, HELLO), packet(2, false, CONFIG), packet(3, true, KEYFRAME)].concat()).unwrap();
        thread::sleep(Duration::from_millis(400));
        say(&mut socket, &formats(full()));
        tx.send(command(&mut socket)).unwrap();
        // It stays at its old size, and says so again
        say(&mut socket, &with(formats(full()), json!({"zoom": 3.0})));
        socket.set_read_timeout(Some(Duration::from_millis(300))).unwrap();
        assert!(socket.read(&mut [0]).is_err(), "asked again");
    });
    let client = source.control_client().unwrap();
    client.send(&picked(json!({"action": "resolution", "width": 1280, "height": 720}))).unwrap();
    let reading = run(source.open_feed().unwrap().1);
    assert_eq!(rx.recv_timeout(Duration::from_secs(4)).unwrap(), json!({"cmd": "set_format", "resolution": "720p"}));
    peer.join().unwrap();
    reading.join().unwrap();
}

#[test]
fn a_reconnect_in_the_middle_of_a_change_asks_again_until_the_phone_is_there() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let source = LensLinkSource::new(listener.local_addr().unwrap());
    let ask = json!({"cmd": "set_format", "fps": 60});
    let wanted = ask.clone();
    let phone = thread::spawn(move || {
        // Gone before it did anything with it
        let (mut socket, _) = listener.accept().unwrap();
        socket.write_all(&picture(&formats(full()))).unwrap();
        assert_eq!(command(&mut socket), wanted);
        drop(socket);
        let (mut socket, _) = listener.accept().unwrap();
        socket.write_all(&picture(&formats(full()))).unwrap();
        assert_eq!(command(&mut socket), wanted);
        drop(socket);
        // By now it has made the change, so there is nothing to ask for
        let (mut socket, _) = listener.accept().unwrap();
        socket.set_read_timeout(Some(Duration::from_millis(400))).unwrap();
        socket.write_all(&picture(&with(formats(full()), json!({"fps": 60})))).unwrap();
        assert_eq!(any_command(&mut socket)["cmd"], "identify");
        assert!(socket.read(&mut [0]).is_err(), "sent again though it matches");
    });
    let client = source.control_client().unwrap();
    client.send(&picked(json!({"action": "fps_target", "value": 60}))).unwrap();
    for _ in 0..3 {
        run(source.open_feed().unwrap().1).join().unwrap();
    }
    phone.join().unwrap();
}

#[test]
fn the_phones_mics_are_listed_while_it_sends_them_and_a_listed_one_can_be_picked() {
    let mics = json!({"micEnabled": true, "mic": "auto", "mics": [{"id": "auto", "name": "Automatic"}, {"id": "builtin:2", "name": "Front\u{7}"}, {"name": "no id"}]});
    let state = state::Snapshot::parse(&with(full(), mics.clone())).to_state();
    assert_eq!((&state["mic"], &state["mics"]), (&json!("auto"), &json!([{"id": "auto", "name": "Automatic"}, {"id": "builtin:2", "name": "Front"}])));
    assert!(state::Snapshot::parse(&with(full(), json!({"mics": mics["mics"]}))).to_state().get("mics").is_none(), "its sound is off");
    let pick = |id| json!({"action": "mic", "value": id});
    assert_eq!(sent(with(full(), mics.clone()), vec![pick("builtin:2")], 1), [json!({"cmd": "mic", "id": "builtin:2"})]);
    assert!(sent(with(full(), mics), vec![pick("auto"), pick("port:gone")], 0).is_empty());
}
