//! Cameras with Telescope's camera API: what is read from their answers, hostile ones, and the whole way with docs/development/pretend_camera.py.

use super::camera::Asking;
use super::camera_api::{BadAnswer, Camera};
use super::http_tests::{jpeg, multipart, reply, serve};
use super::*;
use serde_json::json;
use std::io::{Read, Write};
use std::time::{Duration, Instant};
use telescope_core::source::MISSING_CONTROLS;

fn camera(controls: Value) -> Camera {
    Camera::read(json!({"telescope": 1, "name": "Desk", "video": "/stream", "controls": controls}).to_string().as_bytes()).unwrap()
}

fn everything() -> Value {
    json!({
        "zoom": {"value": 1.5, "min": 1, "max": 4}, "torch": {"value": true},
        "exposureMode": {"value": "manual", "options": ["continuous", "manual"]}, "exposureTime": {"value": 0.01, "min": 0.0001, "max": 0.033},
        "iso": {"value": 400, "options": [100, 200, 400, 800]}, "exposureCompensation": {"value": -0.5, "min": -2, "max": 2, "step": 0.5},
        "whiteBalanceMode": {"value": "continuous", "options": ["continuous", "manual"]}, "colorTemperature": {"value": 4000, "min": 2500, "max": 9000},
        "focusMode": {"value": "manual", "options": ["manual", "continuous"]}, "focusDistance": {"value": 0.5, "min": 0.1, "max": 10},
        "aperture": {"value": 2.8, "options": [8, 1.8, 2.8, 4]},
        "pan": {"value": 0, "min": -90, "max": 90, "unit": "°"}, "resolution": {"value": "1080p", "options": ["1080p", "720p"], "label": "Resolution"},
        "temperature": {"value": 41.5, "unit": "°C"}, "nightLight": {"value": false},
    })
}

fn has(state: &Value, control: &str) -> bool {
    !state[MISSING_CONTROLS].as_array().unwrap().contains(&json!(control))
}

#[test]
fn known_controls_take_the_cards_shape_and_the_rest_are_told_as_the_camera_has_them() {
    let state = camera(everything()).to_state();
    telescope_core::models::PhoneState::from_value(&state).expect("a state the window takes");
    let lens = &state["cameras"][0];
    for control in ["exposure", "iso", "shutter", "brightness", "white_balance", "focus", "torch"] {
        assert!(has(&state, control), "{control}");
    }
    assert!(!has(&state, "tint") && !has(&state, "stabilization"));
    assert_eq!((state["auto"].clone(), state["iso"].clone(), state["shutter_ns"].clone()), (json!(false), json!(400), json!(10_000_000)));
    assert_eq!((lens["shutterMinNs"].clone(), lens["isoMax"].clone(), lens["zoomRatioMax"].clone()), (json!(100_000), json!(800), json!(4.0)));
    assert_eq!((state["ae_comp"].clone(), lens["aeCompMin"].clone(), lens["aeCompStep"].clone()), (json!(-1), json!(-4), json!(0.5)));
    assert_eq!((state["wb_manual"].clone(), state["focus_distance"].clone(), lens["minFocusDistance"].clone()), (json!(false), json!(2.0), json!(10.0)));
    assert_eq!((state["aperture"].clone(), state["aperture_stops"].clone(), state["zoom_ratio"].clone()), (json!(2.8), json!([1.8, 2.8, 4.0, 8.0]), json!(1.5)));
    let own: Vec<&str> = state["own_controls"].as_array().unwrap().iter().map(|c| c["label"].as_str().unwrap()).collect();
    assert_eq!(own, ["Pan", "Resolution", "Night light"]);

    // A value without its mode, or a mode without its values, has no place on the card
    let state = camera(json!({"exposureTime": {"value": 0.01, "min": 0.001, "max": 0.1}, "focusMode": {"value": "manual", "options": ["continuous", "manual"]}})).to_state();
    assert!(!has(&state, "exposure") && !has(&state, "focus"));
    assert_eq!(state["own_controls"].as_array().unwrap().len(), 2);
}

#[test]
fn what_the_card_sends_becomes_the_cameras_own_names_units_and_nearest_values() {
    let camera = camera(everything());
    for (body, changes) in [
        (json!({"action": "zoom", "ratio": 9.0}), json!({"zoom": 4.0})),
        (json!({"action": "torch", "value": "0"}), json!({"torch": false})),
        (json!({"action": "auto"}), json!({"exposureMode": "continuous"})),
        (json!({"action": "exposure", "iso": 500, "shutter": 16_666_667}), json!({"exposureMode": "manual", "exposureTime": 0.0166667, "iso": 400})),
        (json!({"action": "exposure_hold"}), json!({"exposureMode": "manual"})),
        (json!({"action": "ae_comp", "value": 3}), json!({"exposureCompensation": 1.5})),
        (json!({"action": "wb_kelvin", "kelvin": 2000, "tint": 5}), json!({"whiteBalanceMode": "manual", "colorTemperature": 2500.0})),
        (json!({"action": "focus_distance", "value": 4.0}), json!({"focusDistance": 0.25})),
        (json!({"action": "focus_distance", "value": 0.0}), json!({"focusDistance": 10.0})),
        (json!({"action": "aperture", "value": 5.0}), json!({"aperture": 4})),
        (json!({"action": "own_control", "name": "resolution", "value": "720p"}), json!({"resolution": "720p"})),
        (json!({"action": "own_control", "name": "resolution", "value": "8K"}), json!({})),
        (json!({"action": "own_control", "name": "temperature", "value": 3}), json!({})),
        (json!({"action": "own_control", "name": "reboot", "value": true}), json!({})),
        (json!({"action": "ois", "value": "1"}), json!({})),
        (json!({"action": "zoom", "ratio": null}), json!({})),
    ] {
        assert_eq!(Value::Object(camera.changes(&body).into_iter().collect()), changes, "{body}");
    }
}

#[test]
fn a_camera_that_says_nonsense_gets_nowhere() {
    let refused = |text: &str| Camera::read(text.as_bytes()).unwrap_err();
    for text in ["", "[]", "<html>", "{\"telescope\": 1", "{}", r#"{"telescope": "1"}"#, r#"{"telescope": 0}"#, r#"{"telescope": 1, "controls": {"zoom": {"value": 1e999}}}"#] {
        assert_eq!(refused(text), BadAnswer::NotACamera, "{text}");
    }
    assert_eq!(refused(&("[".repeat(60_000))), BadAnswer::NotACamera, "nested deep");
    assert_eq!(refused(r#"{"telescope": 2}"#), BadAnswer::TooNew);

    // What makes no sense is left out alone: reversed, empty and endless ranges too
    let long = "x".repeat(65);
    let state = camera(json!({
        "zoom": {"value": 2, "min": 4, "max": 1}, "tiny": {"value": 0, "min": 0, "max": 5e-324}, "aperture": {"value": 2, "options": [2, 2]}, "torch": {"value": "on"}, "exposureCompensation": {"value": 0, "min": 0, "max": 0},
        "huge": {"value": 1, "min": 0, "max": 1e300}, "none": {}, "null": {"value": null}, "list": 5, long.as_str(): {"value": true}, "": {"value": true}, "a\nb": {"value": true},
        "label": {"value": true, "label": format!("<b>\u{202e}{long}")}, "menu": {"value": {"deep": long}, "options": ["a", long, null, {}, "\u{202e}", "b\u{202e}"]},
        "fine": {"value": 1, "min": 0, "max": 10, "step": 1e-9}, "outside": {"value": 99, "min": 0, "max": 10, "step": 5},
    })).to_state();
    telescope_core::models::PhoneState::from_value(&state).unwrap();
    let own: BTreeMap<&str, &Value> = state["own_controls"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap(), c)).collect();
    assert_eq!(own.keys().copied().collect::<Vec<_>>(), ["aperture", "fine", "label", "menu", "outside"]);
    assert_eq!(own["label"]["label"], format!("b{}", "x".repeat(63)));
    assert_eq!((own["menu"]["options"].clone(), own["menu"]["value"].clone()), (json!(["a"]), Value::Null));
    assert_eq!((own["fine"]["step"].clone(), own["fine"]["decimals"].clone()), (json!(0.1), json!(1)));
    assert_eq!(own["outside"]["value"], 10.0);

    let many: serde_json::Map<String, Value> = (0..500).map(|i| (format!("c{i}"), json!({"value": i, "options": (0..500).collect::<Vec<_>>()}))).collect();
    let state = camera(many.into()).to_state();
    assert_eq!(state["own_controls"].as_array().unwrap().len(), 64);
    assert_eq!(state["own_controls"][0]["options"].as_array().unwrap().len(), 64);
}

#[test]
fn numbers_the_card_has_no_dial_for_are_shown_with_the_cameras_own() {
    // An ESP32's gain, an exposure in milliseconds and an endless compensation
    let state = camera(json!({
        "exposureMode": {"value": "manual", "options": ["continuous", "manual"]}, "iso": {"value": 5, "min": 0, "max": 20}, "exposureTime": {"value": 100, "min": 50, "max": 1200},
        "exposureCompensation": {"value": 0, "min": -1e9, "max": 1e9, "step": 1e6}, "aperture": {"value": 2, "min": 1.8, "max": 22},
    })).to_state();
    assert!(["exposure", "iso", "shutter", "brightness"].iter().all(|c| !has(&state, c)) && state.get("aperture_stops").is_none());
    assert_eq!(state["own_controls"].as_array().unwrap().len(), 5);
    // From 100 to 110 there's one stop, and a dial needs two
    let narrow = json!({"exposureMode": {"value": "manual", "options": ["continuous", "manual"]}, "iso": {"value": 100, "min": 100, "max": 110}});
    assert!(!has(&camera(narrow).to_state(), "iso"));
    // One with nothing to control has nothing for the card
    assert_eq!(camera(json!({})).to_state(), json!({MISSING_CONTROLS: telescope_core::source::CONTROLS}));
}

/// A camera of the API: its document, how long each answer takes and what it was asked, on a thread per connection.
struct Fake {
    port: u16,
    document: Arc<Mutex<Value>>,
    asked: Arc<Mutex<Vec<(String, Value)>>>,
}

impl Fake {
    /// `answer` can stand in for the document: a whole HTTP answer to a request's first line and body.
    fn new(controls: Value, takes: Duration, answer: impl Fn(&str, &Value) -> Option<Vec<u8>> + Send + Sync + 'static) -> Fake {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let fake = Fake {
            port: listener.local_addr().unwrap().port(), asked: Arc::default(),
            document: Arc::new(Mutex::new(json!({"telescope": 1, "name": "Desk", "video": "/stream", "controls": controls}))),
        };
        let (document, asked, answer) = (fake.document.clone(), fake.asked.clone(), Arc::new(answer));
        std::thread::spawn(move || {
            for mut conn in listener.incoming().flatten() {
                let (document, asked, answer) = (document.clone(), asked.clone(), answer.clone());
                std::thread::spawn(move || {
                    let mut request = Vec::new();
                    let mut byte = [0u8; 1];
                    while !request.ends_with(b"\r\n\r\n") && conn.read(&mut byte).unwrap_or(0) == 1 {
                        request.push(byte[0]);
                    }
                    let request = String::from_utf8_lossy(&request).to_ascii_lowercase();
                    let length = request.split("content-length: ").nth(1).and_then(|l| l.lines().next()?.parse().ok()).unwrap_or(0);
                    let mut body = vec![0; length];
                    conn.read_exact(&mut body).unwrap();
                    let changes = serde_json::from_slice(&body).unwrap_or(Value::Null);
                    asked.lock().unwrap().push((request.clone(), changes.clone()));
                    if request.contains(" /stream") {
                        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=frame\r\n\r\n");
                        while conn.write_all(format!("--frame\r\nContent-Length: {}\r\n\r\n", jpeg(1).len()).as_bytes()).and_then(|()| conn.write_all(&jpeg(1))).is_ok() {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        return;
                    }
                    std::thread::sleep(takes);
                    let reply = answer(&request, &changes).unwrap_or_else(|| {
                        let mut document = document.lock().unwrap();
                        for (name, value) in changes.as_object().into_iter().flatten() {
                            document["controls"][name]["value"] = value.clone();
                        }
                        super::camera_tests::answer(document.clone())
                    });
                    let _ = conn.write_all(&reply);
                });
            }
        });
        fake
    }

    fn address(&self) -> String {
        format!("127.0.0.1:{}{}", self.port, camera_api::PATH)
    }

    fn changes(&self) -> Vec<Value> {
        self.asked.lock().unwrap().iter().map(|(_, changes)| changes.clone()).filter(|c| !c.is_null()).collect()
    }
}

/// Less patience than the app has, so the tests wait less.
const QUICK: Asking = Asking { answer: Duration::from_secs(1), every: Duration::from_millis(500) };

#[test]
fn the_app_asks_every_three_seconds_and_waits_five_for_an_answer() {
    assert_eq!(Asking::default(), Asking { answer: Duration::from_secs(5), every: Duration::from_secs(3) });
}

fn typed(address: &str, key: &str) -> NetworkSource {
    let NetworkStream::Http { url } = parse_http(&address::with_scheme(address)).unwrap() else { unreachable!() };
    let saved = Saved { key: Key(key.into()), ..Saved::new("http", url.clone()) };
    NetworkSource { saved: Mutex::new(Some(saved)), control: Arc::new(Control::asking(QUICK)), ..NetworkSource::new(tests::Scripted::new(vec![]), NetworkStream::Http { url }) }
}

fn answer(document: Value) -> Vec<u8> {
    reply("200 OK", "application/json", document.to_string().as_bytes())
}

/// Waits for something to become true, for at most ten seconds.
fn wait_for(what: &str, done: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !done() {
        assert!(Instant::now() < end, "{what} took too long");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// The card as a stream's start has it: told each state.
fn card_of(source: &NetworkSource) -> (Box<dyn ControlClient>, Arc<Mutex<Vec<Value>>>) {
    let (card, told) = (source.control_client().unwrap(), Arc::new(Mutex::new(Vec::new())));
    let log = told.clone();
    source.prepare(true);
    card.watch(Box::new(move |state, _| log.lock().unwrap().push(state)));
    (card, told)
}

#[test]
fn video_is_opened_as_before_and_the_api_is_only_asked_where_there_is_none() {
    // Video at the address itself: nothing else is asked, whatever that camera makes of an address it doesn't know
    let (port, seen) = serve(|_| multipart(&[jpeg(1)]));
    for address in [format!("127.0.0.1:{port}"), format!("http://127.0.0.1:{port}/video"), format!("http://me:pw@127.0.0.1:{port}")] {
        seen.lock().unwrap().clear();
        let (codec, mut feed) = typed(&address, "").open_feed().unwrap();
        assert_eq!((codec, feed.read().unwrap().data), (Codec::Mjpeg, jpeg(1)));
        assert_eq!(seen.lock().unwrap().len(), 1, "{address}");
    }
    // A camera's bare address leads to its page or to nothing
    for page in [reply("200 OK", "text/html", b"<!doctype html>"), reply("404 Not Found", "text/plain", b"no")] {
        let fake = Fake::new(json!({}), Duration::ZERO, move |request, _| request.starts_with("get / ").then(|| page.clone()));
        let (_, mut feed) = typed(&format!("127.0.0.1:{}", fake.port), "").open_feed().unwrap();
        assert_eq!(feed.read().unwrap().data, jpeg(1));
    }
    // One of another kind says what it said before
    for (status, says) in [("401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"cam\"", "user name or password"), ("404 Not Found", "nothing at that address"), ("500 Oh", "(500)")] {
        let (port, _) = serve(move |_| reply(status, "text/html", b""));
        let source = typed(&format!("127.0.0.1:{port}"), "");
        assert!(source.open_feed().is_err());
        assert!(source.waiting_text().contains(says), "{}", source.waiting_text());
    }
    // The API's own path is never taken for anything else
    let source = typed(&format!("127.0.0.1:{port}/telescope/camera"), "");
    assert!(source.open_feed().is_err());
    assert!(source.waiting_text().contains("can't read"), "{}", source.waiting_text());
}

#[test]
fn a_camera_leads_nowhere_but_to_itself_and_its_key_stays_with_it() {
    let (elsewhere, visits) = serve(|_| multipart(&[jpeg(9)]));
    let away = format!("http://localhost:{elsewhere}/x");
    let redirect = format!("HTTP/1.1 302 Found\r\nLocation: {away}\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").into_bytes();
    let playlist = format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n{away}\n#EXTINF:1,\n{away}\n").into_bytes();
    let video = |url: &str| answer(json!({"telescope": 1, "video": url}));
    for (what, api, moved) in [
        ("the API redirects", redirect.clone(), vec![]), ("the video is elsewhere", video(&away), vec![]), ("the video redirects", video("/moved"), redirect.clone()),
        ("a playlist leads away", video("/moved"), reply("200 OK", "application/x-mpegurl", &playlist)),
        ("no video", video(""), vec![]), ("a file", video("file:///etc/passwd"), vec![]), ("another protocol", video("rtsp://127.0.0.1/x"), vec![]), ("a login in the host", video(&format!("http://127.0.0.1@localhost:{elsewhere}/x")), vec![]),
    ] {
        let (port, seen) = serve(move |request| if request.starts_with("GET /moved") { moved.clone() } else { api.clone() });
        let source = typed(&format!("127.0.0.1:{port}/telescope/camera"), "s3cret");
        let error = source.open_feed().err().expect(what);
        assert!(!format!("{error}{}{}{:?}", source.waiting_text(), source.url(), source.saved()).contains("s3cret"), "{what}");
        assert!(seen.lock().unwrap().iter().all(|r| r.to_ascii_lowercase().contains("authorization: bearer s3cret")), "{what}");
    }
    assert!(visits.lock().unwrap().is_empty(), "nothing went to the other address");

    // Another port of the camera is the camera, and the video there gets the key as well
    let (port, seen) = serve(|_| multipart(&[jpeg(1)]));
    let (api, _) = serve(move |_| answer(json!({"telescope": 1, "video": format!("http://127.0.0.1:{port}/stream")})));
    assert!(typed(&format!("127.0.0.1:{api}/telescope/camera"), "s3cret").open_feed().is_ok());
    assert!(seen.lock().unwrap()[0].to_ascii_lowercase().contains("bearer s3cret"));
}

#[test]
fn a_camera_that_never_answers_or_never_ends_holds_nothing_up() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let source = Arc::new(typed(&format!("{}{}", listener.local_addr().unwrap(), camera_api::PATH), ""));
    let (open, card) = (OpenStop::default(), source.control_client().unwrap());
    let opening = { let (source, open) = (source.clone(), open.clone()); std::thread::spawn(move || source.open_feed_stoppable(&open).err()) };
    std::thread::sleep(Duration::from_millis(100));
    let started = Instant::now();
    card.send(&json!({"action": "zoom", "ratio": 2.0})).unwrap();
    assert!(card.state().is_err());
    assert!(started.elapsed() < Duration::from_millis(50), "the window waited {:?}", started.elapsed());
    open.stop();
    assert_eq!(opening.join().unwrap().unwrap(), "Network stream: stopped");
    assert!(started.elapsed() < Duration::from_secs(1), "{:?}", started.elapsed());

    let long = answer(json!({"telescope": 1, "name": "x".repeat(80_000)}));
    let (port, _) = serve(move |_| long.clone());
    assert!(typed(&format!("127.0.0.1:{port}/telescope/camera"), "").open_feed().is_err());

    // A byte now and then keeps every single read in time
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("{}{}", listener.local_addr().unwrap(), camera_api::PATH);
    std::thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\n\r\n{");
        while conn.write_all(b" ").is_ok() {
            std::thread::sleep(Duration::from_millis(50));
        }
    });
    let started = Instant::now();
    assert!(typed(&address, "").open_feed().is_err());
    assert!(started.elapsed() < Duration::from_secs(3), "{:?}", started.elapsed());
}

#[test]
fn a_dragged_slider_on_a_slow_camera_sends_few_changes_and_ends_where_it_was_let_go() {
    let fake = Fake::new(json!({"zoom": {"value": 1, "min": 1, "max": 4}}), Duration::from_millis(150), |_, _| None);
    let source = typed(&fake.address(), "");
    let (card, told) = card_of(&source);
    let _feed = source.open_feed().unwrap();
    wait_for("the first state", || !told.lock().unwrap().is_empty());
    let mut slowest = Duration::ZERO;
    for step in 0..100 {
        let at = Instant::now();
        card.send(&json!({"action": "zoom", "ratio": 1.0 + f64::from(step) * 0.02})).unwrap();
        slowest = slowest.max(at.elapsed());
        std::thread::sleep(Duration::from_millis(5));
    }
    wait_for("the last value", || told.lock().unwrap().last().unwrap()["zoom_ratio"] == 2.98);
    let changes = fake.changes();
    assert!(changes.len() <= 10, "{} changes", changes.len());
    assert!(slowest < Duration::from_millis(50), "the window waited {slowest:?}");
    // What was told on the way never went back
    let zooms: Vec<f64> = told.lock().unwrap().iter().map(|s| s["zoom_ratio"].as_f64().unwrap()).collect();
    assert!(zooms.is_sorted(), "{zooms:?}");
}

#[test]
fn a_change_the_camera_turns_down_goes_back_on_the_card_with_its_reason() {
    let fake = Fake::new(everything(), Duration::ZERO, |_, changes| changes.get("exposureMode").map(|_| reply("409 No", "application/json", br#"{"error": "Lens cap is on"}"#)));
    let source = typed(&fake.address(), "");
    let (card, told) = card_of(&source);
    let _feed = source.open_feed().unwrap();
    wait_for("the first state", || !told.lock().unwrap().is_empty());
    let before = told.lock().unwrap()[0].clone();
    card.send(&json!({"action": "auto"})).unwrap();
    wait_for("the reason", || told.lock().unwrap().last().unwrap()["refused_text"] == "Lens cap is on");
    let now = told.lock().unwrap().last().unwrap().clone();
    assert_eq!(now["auto"], false);
    assert!(now["revs"]["exposure"].as_u64() > before["revs"]["exposure"].as_u64(), "the card only takes back what has a new number");
    assert_eq!(now["origin"]["exposure"], "phone");
    // The next change that works takes the reason away, and the refused one isn't tried again
    card.send(&json!({"action": "torch", "value": "0"})).unwrap();
    wait_for("the reason to go", || told.lock().unwrap().last().unwrap()["refused_text"] == "");
    assert_eq!(fake.changes(), [json!({"exposureMode": "continuous"}), json!({"torch": false})]);
}

#[test]
fn a_change_the_camera_hung_up_on_is_made_again() {
    let hung_up = std::sync::atomic::AtomicBool::new(false);
    let fake = Fake::new(json!({"torch": {"value": false}}), Duration::ZERO, move |_, changes| (!changes.is_null() && !hung_up.swap(true, Ordering::SeqCst)).then(Vec::new));
    let source = typed(&fake.address(), "");
    let (card, told) = card_of(&source);
    let _feed = source.open_feed().unwrap();
    wait_for("the first state", || !told.lock().unwrap().is_empty());
    card.send(&json!({"action": "torch", "value": "1"})).unwrap();
    wait_for("the torch", || told.lock().unwrap().last().unwrap()["torch"] == true);
    assert_eq!(fake.changes(), [json!({"torch": true}), json!({"torch": true})]);
}

#[test]
fn the_card_shows_where_the_camera_really_got_to() {
    let at = |zoom: f64| json!({"zoom": {"value": zoom, "min": 1, "max": 4}});
    let short = answer(json!({"telescope": 1, "video": "/stream", "controls": at(1.9)}));
    let fake = Fake::new(at(1.0), Duration::ZERO, move |_, _| Some(short.clone()));
    let source = typed(&fake.address(), "");
    let (card, told) = card_of(&source);
    let _feed = source.open_feed().unwrap();
    wait_for("the first state", || !told.lock().unwrap().is_empty());
    // Nothing about the camera changes, only the card went to 4
    for _ in 0..2 {
        let (count, rev) = { let told = told.lock().unwrap(); (told.len(), told.last().unwrap()["revs"]["zoom"].as_u64()) };
        card.send(&json!({"action": "zoom", "ratio": 4.0})).unwrap();
        wait_for("the answer", || told.lock().unwrap().len() > count);
        let now = told.lock().unwrap().last().unwrap().clone();
        assert_eq!((now["zoom_ratio"].clone(), now["origin"]["zoom"].clone()), (json!(1.9), json!("phone")));
        assert!(now["revs"]["zoom"].as_u64() > rev);
    }
}

#[test]
fn controls_end_with_the_video_and_two_cameras_keep_to_themselves() {
    let lamp = || json!({"torch": {"value": false}});
    let (one, two) = (Fake::new(lamp(), Duration::ZERO, |_, _| None), Fake::new(lamp(), Duration::ZERO, |_, _| None));
    let (first, second) = (typed(&one.address(), "one"), typed(&two.address(), "two"));
    let ((card, told), (_other, other_told)) = (card_of(&first), card_of(&second));
    let (feed, _other_feed) = (first.open_feed().unwrap(), second.open_feed().unwrap());
    wait_for("both states", || !told.lock().unwrap().is_empty() && !other_told.lock().unwrap().is_empty());
    card.send(&json!({"action": "torch", "value": "1"})).unwrap();
    wait_for("the torch", || told.lock().unwrap().last().unwrap()["torch"] == true);
    assert!(two.changes().is_empty() && other_told.lock().unwrap().iter().all(|s| s["torch"] == false));
    assert!(one.asked.lock().unwrap().iter().all(|(r, _)| r.contains("bearer one")) && two.asked.lock().unwrap().iter().all(|(r, _)| r.contains("bearer two")));

    // The video's end is the controls' too
    drop(feed);
    wait_for("the end", || card.state().is_err());
    let asked = one.asked.lock().unwrap().len();
    card.send(&json!({"action": "torch", "value": "0"})).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(one.asked.lock().unwrap().len(), asked);
}

/// The pretend camera of the docs, run as people would run it.
#[cfg(unix)]
mod pretend {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, ChildStdout, Command, Stdio};
    use std::sync::mpsc::{channel, Receiver};
    use telescope_core::media::{DecodeOptions, FrameReader};
    use telescope_core::testing::FakeHost;

    const KEY: &str = "open-sesame";

    struct Pretend {
        child: Child,
        port: u16,
    }

    impl Pretend {
        fn run(args: &[&str]) -> (Child, BufReader<ChildStdout>) {
            let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/development/pretend_camera.py");
            let mut child = Command::new("python3").env("TMPDIR", telescope_core::testing::scratch_dir("pretend-camera")).args(["-B", script]).args(args).stdin(Stdio::null()).stdout(Stdio::piped()).spawn().expect("python3 starts");
            let said = BufReader::new(child.stdout.take().unwrap());
            (child, said)
        }

        /// The kind and port of the next camera the script says it has started.
        fn next(said: &mut impl BufRead) -> (String, u16) {
            let mut line = String::new();
            said.read_line(&mut line).unwrap();
            let port = line.trim().rsplit(':').next().and_then(|port| port.parse().ok()).expect("it says where it is");
            (line.split(' ').next().unwrap().to_lowercase(), port)
        }

        fn start(name: &str, port: u16) -> Pretend {
            let (child, mut said) = Pretend::run(&["--name", name, "--key", KEY, "--port", &port.to_string()]);
            Pretend { child, port: Pretend::next(&mut said).1 }
        }

        /// One of its other kinds, `pace` times as fast as for people.
        fn kind(kind: &str, pace: &str) -> Pretend {
            let (child, mut said) = Pretend::run(&["--kind", kind, "--pace", pace, "--port", "0"]);
            Pretend { child, port: Pretend::next(&mut said).1 }
        }

        fn address(&self) -> String {
            format!("127.0.0.1:{}", self.port)
        }

        /// A change made on the device, not from Telescope.
        fn change(&self, changes: Value) {
            let url = format!("http://127.0.0.1:{}/telescope/camera", self.port);
            ureq::post(url).header("Authorization", format!("Bearer {KEY}")).send(changes.to_string()).unwrap();
        }

        /// The status a web page of another site gets for the same change.
        fn change_from_a_web_page(&self, origin: &str) -> u16 {
            let url = format!("http://127.0.0.1:{}/telescope/camera", self.port);
            let agent: ureq::Agent = ureq::Agent::config_builder().http_status_as_error(false).build().into();
            let sent = agent.post(url).header("Authorization", format!("Bearer {KEY}")).header("Origin", origin).send(r#"{"zoom": 4}"#);
            sent.unwrap().status().as_u16()
        }
    }

    impl Drop for Pretend {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    /// Hands the plugin what its threads posted until `done`, for at most ten seconds.
    fn until<T>(plugin: &mut NetworkStreamPlugin, host: &mut FakeHost, what: &str, done: impl Fn(&NetworkStreamPlugin, &FakeHost) -> Option<T>) -> T {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            for (token, data) in host.take_posted() {
                plugin.on_event(host, &Event::Posted { owner: PLUGIN_NAME.into(), token, data });
            }
            if let Some(found) = done(plugin, host) {
                return found;
            }
            assert!(Instant::now() < end, "{what} took too long");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The first told state that `fits`.
    fn told(states: &Receiver<(Value, bool)>, what: &str, fits: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(10);
        loop {
            let (state, _) = states.recv_timeout(end.saturating_duration_since(Instant::now())).unwrap_or_else(|_| panic!("never told: {what}"));
            if fits(&state) {
                return state;
            }
        }
    }

    /// The average red, green and blue of the newest picture, once the ones already on their way have passed.
    fn colour(reader: &mut dyn FrameReader) -> [f64; 3] {
        let mut rgb = Vec::new();
        for _ in 0..6 {
            let frame = reader.read().expect("a picture").frame;
            rgb = telescope_media::FfmpegMedia.scaler().rgb(&frame, 64, 48);
        }
        [0, 1, 2].map(|part| rgb.iter().skip(part).step_by(3).map(|v| f64::from(*v)).sum::<f64>() / (rgb.len() / 3) as f64)
    }

    fn reader(opened: (Codec, Box<dyn VideoFeed>)) -> Box<dyn FrameReader> {
        let decoder = telescope_media::FfmpegMedia.decoder(opened.0, &DecodeOptions::default()).unwrap();
        telescope_media::FfmpegMedia.frame_reader(opened.1, decoder).unwrap()
    }

    #[test]
    fn a_camera_is_added_asked_for_its_key_seen_changed_lost_and_back() {
        let name = format!("Pretend {}", std::process::id());
        let camera = Pretend::start(&name, 0);
        let mut plugin = NetworkStreamPlugin::new(Arc::new(telescope_media::FfmpegMedia), None);
        let mut host = FakeHost::new();
        plugin.setup(&mut host);

        plugin.on_event(&mut host, &Event::SourceAddressEntered { kind: KIND.into(), choice: "http".into(), address: format!("127.0.0.1:{}", camera.port) });
        let source = host.stream_sources.last().unwrap().clone();

        // It asks for its key, turns down a wrong one and takes the right one without another start
        assert!(source.prepare(true));
        let client = source.control_client().unwrap();
        let (tell, states) = channel();
        client.watch(Box::new(move |state, whole| { let _ = tell.send((state, whole)); }));
        client.send(&json!({"action": "auto"})).unwrap(); // what a card nobody touched sends at a start
        let opening = { let source = source.clone(); std::thread::spawn(move || source.open_feed()) };
        assert_eq!(told(&states, "a key is wanted", |s| s["needs_key"] == true)["key_refused"], false);
        client.send(&json!({"action": "camera_key", "value": "guess"})).unwrap();
        told(&states, "the wrong key was turned down", |s| s["key_refused"] == true);
        client.send(&json!({"action": "camera_key", "value": KEY})).unwrap();
        let mut picture = reader(opening.join().unwrap().unwrap());
        told(&states, "the camera", |s| s["aperture"] == 2.8 && s["own_controls"][0]["label"] == "Night light");
        until(&mut plugin, &mut host, "saving the key", |p, _| (p.added.saved[0].key.0 == KEY && p.added.saved[0].name() == name).then_some(()));
        assert!(!format!("{:?}{:?}", host.events, plugin.added.saved).contains(KEY), "the key is only in the settings");
        let mut again = NetworkStreamPlugin::new(Arc::new(telescope_media::FfmpegMedia), None);
        again.set_config(&plugin.get_config()).unwrap();
        assert_eq!(again.added.saved, plugin.added.saved);

        // Each control changes the picture
        let plain = colour(picture.as_mut());
        client.send(&json!({"action": "torch", "value": "1"})).unwrap();
        told(&states, "the torch", |s| s["torch"] == true);
        let lit = colour(picture.as_mut());
        assert!(lit[1] > plain[1] * 1.3, "{plain:?} {lit:?}");
        client.send(&json!({"action": "own_control", "name": "nightLight", "value": 100})).unwrap();
        told(&states, "the night light", |s| s["own_controls"][0]["value"] == 100.0);
        assert!(colour(picture.as_mut())[2] < lit[2] * 0.6);

        // A web page can't change it, also one that hides where it's from
        assert_eq!(["https://example.org", "null"].map(|origin| camera.change_from_a_web_page(origin)), [403, 403]);

        // A change on the device is told as the camera's own
        camera.change(json!({"zoom": 3, "nightLight": 0}));
        let state = told(&states, "the zoom from the device", |s| s["zoom_ratio"] != 1.0);
        assert_eq!(state["zoom_ratio"], 3.0, "the page's 4 was refused");
        assert_eq!(state["origin"]["zoom"], "phone");

        // It goes away and comes back without its settings: what was set here returns, what was set there doesn't
        let port = camera.port;
        drop(camera);
        while picture.read().is_ok() {}
        drop(picture);
        assert!(source.open_feed().is_err());
        assert!(source.waiting_text().contains("Can't reach"), "{}", source.waiting_text());
        while states.try_recv().is_ok() {}
        let camera = Pretend::start(&name, port);
        let source = host.stream_sources.last().unwrap().clone();
        let mut picture = reader(source.open_feed().unwrap());
        let state = told(&states, "the torch again", |s| s["torch"] == true);
        assert_eq!((state["zoom_ratio"].clone(), state["own_controls"][0]["value"].clone()), (json!(1.0), json!(0.0)));
        assert!(colour(picture.as_mut())[1] > plain[1] * 1.3);

        // The key isn't for another address
        let id = plugin.added.saved[0].id.clone();
        plugin.on_event(&mut host, &Event::SourceAddressChanged { source_id: id, address: format!("127.0.0.1:{}", port ^ 1) });
        assert!(!plugin.get_config().to_string().contains(KEY) && !plugin.added.saved[0].camera);
        drop(camera);
    }

    /// What the card was told last.
    fn last(told: &Mutex<Vec<Value>>) -> Value {
        told.lock().unwrap().last().cloned().unwrap_or_default()
    }

    /// Streams from a kind: the camera, its source, the card with what it's told, and the video.
    fn stream(kind: &str, pace: &str) -> (Pretend, NetworkSource, Box<dyn ControlClient>, Arc<Mutex<Vec<Value>>>, Box<dyn VideoFeed>) {
        let camera = Pretend::kind(kind, pace);
        let source = typed(&camera.address(), "");
        let (card, told) = card_of(&source);
        let (_, feed) = source.open_feed().unwrap();
        wait_for("the first state", || !told.lock().unwrap().is_empty());
        (camera, source, card, told, feed)
    }

    #[test]
    fn every_kind_gives_a_picture_and_its_controls_by_its_bare_address() {
        let (child, mut said) = Pretend::run(&["--all", "--port", "0"]);
        let _all = Pretend { child, port: 0 };
        let mut kinds: BTreeMap<String, u16> = (0..10).map(|_| Pretend::next(&mut said)).collect();
        assert_eq!(kinds.len(), 10, "{kinds:?}");
        let opened: Vec<_> = std::mem::take(&mut kinds).into_iter().map(|(kind, port)| std::thread::spawn(move || {
            // The slow kind answers a second late
            let control = Arc::new(Control::asking(Asking { answer: Duration::from_secs(2), ..QUICK }));
            let source = NetworkSource { control, ..typed(&format!("127.0.0.1:{port}"), if kind == "locked" { "cat" } else { "" }) };
            let (_card, told) = card_of(&source);
            let (_, mut feed) = source.open_feed().unwrap_or_else(|e| panic!("{kind}: {e}"));
            assert!(feed.read().unwrap().data.starts_with(b"\xff\xd8"), "{kind}");
            wait_for(&kind, || !told.lock().unwrap().is_empty());
            let state = last(&told);
            (kind, state)
        })).collect();
        for (kind, state) in opened.into_iter().map(|thread| thread.join().unwrap()) {
            let own: Vec<&str> = state["own_controls"].as_array().into_iter().flatten().map(|c| c["label"].as_str().unwrap()).collect();
            let expected: &[&str] = match kind.as_str() {
                "plain" => &["Night light"],
                "everything" => &["Look", "Pan", "Night light", "Wiper", "Lens heater"],
                "swap" => &[],
                // The mode has no automatic Telescope knows, and numbers in quotes are left out
                "sloppy" => &["Torch", "Exposure mode", "Exposure time", "Led_ring"],
                _ => &[],
            };
            assert_eq!(own, expected, "{kind}");
            if kind == "least" {
                assert_eq!(state[MISSING_CONTROLS], json!(telescope_core::source::CONTROLS));
            }
            if kind == "everything" {
                let known = ["exposure", "iso", "shutter", "brightness", "white_balance", "focus", "torch"];
                assert!(known.iter().all(|c| has(&state, c)) && state["aperture"] == 2.8, "{state}");
            }
        }
    }

    #[test]
    fn a_camera_can_send_h265() {
        let Some(video) = telescope_media::test_h265(&[60, 90, 120, 150, 180, 210], 320, 240, 2) else { return };
        let video = [&b"HTTP/1.1 200 OK\r\nContent-Type: video/h265\r\n\r\n"[..], &video.concat().repeat(20)].concat();
        let fake = Fake::new(json!({}), Duration::ZERO, move |request, _| request.contains(" /live ").then(|| video.clone()));
        fake.document.lock().unwrap()["video"] = json!("/live");
        let source = NetworkSource { media: Arc::new(telescope_media::FfmpegMedia), ..typed(&fake.address(), "") };
        let opened = source.open_feed().unwrap();
        assert_eq!(opened.0, Codec::H265);
        assert_eq!(reader(opened).read().expect("a picture").frame.width, 320);
    }

    #[test]
    fn a_ring_turned_on_the_camera_moves_the_card_and_is_left_where_it_is() {
        let (_camera, _source, card, told, _feed) = stream("ring", "8");
        let exposure = last(&told)["revs"]["exposure"].clone();
        for turn in 1..=2 {
            let zoom = last(&told)["zoom_ratio"].clone();
            wait_for("a turn", || last(&told)["zoom_ratio"] != zoom);
            assert_eq!(last(&told)["origin"]["zoom"], "phone", "turn {turn}");
        }
        assert_eq!(last(&told)["revs"]["exposure"], exposure, "what automatic does is no change");
        // One made here loses to the next turn, without a fight
        card.send(&json!({"action": "aperture", "value": 8.0})).unwrap();
        wait_for("the aperture", || last(&told)["aperture"] == 8.0);
        wait_for("the ring's click", || last(&told)["aperture"] != 8.0);
    }

    #[test]
    fn a_zoom_that_takes_its_time_stays_where_it_was_put_on_the_card() {
        let (_camera, _source, card, told, _feed) = stream("motor", "2");
        let seen = told.lock().unwrap().len();
        card.send(&json!({"action": "zoom", "ratio": 3.0})).unwrap();
        std::thread::sleep(Duration::from_millis(1800));
        let zooms: Vec<Value> = told.lock().unwrap()[seen..].iter().map(|s| s["zoom_ratio"].clone()).collect();
        assert!(!zooms.is_empty() && zooms.iter().all(|z| *z == 3.0), "{zooms:?}");
        assert!(told.lock().unwrap()[seen..].iter().all(|s| s["origin"]["zoom"] == "computer"), "it only went where it was sent");
    }

    #[test]
    fn a_camera_that_forgets_and_hangs_up_gets_its_settings_back() {
        let (_camera, source, card, told, mut feed) = stream("slow", "8");
        card.send(&json!({"action": "zoom", "ratio": 2.0})).unwrap();
        card.send(&json!({"action": "torch", "value": "1"})).unwrap();
        wait_for("both changes", || last(&told)["zoom_ratio"] == 2.0 && last(&told)["torch"] == true);
        while feed.read().is_ok() {}
        drop(feed);
        told.lock().unwrap().clear();
        let end = Instant::now() + Duration::from_secs(10);
        let _feed = loop {
            match source.open_feed() {
                Ok(feed) => break feed,
                Err(e) => assert!(Instant::now() < end, "{e}"),
            }
        };
        wait_for("both settings", || last(&told)["zoom_ratio"] == 2.0 && last(&told)["torch"] == true);
    }

    #[test]
    fn controls_come_and_go_with_the_lens() {
        let (_camera, _source, card, told, _feed) = stream("swap", "6");
        let first = |s: &Value| s["aperture_stops"].is_array() && has(s, "torch") && s["cameras"][0]["zoomRatioMax"] == 2.0;
        let second = |s: &Value| s["aperture_stops"].is_null() && !has(s, "torch") && s["cameras"][0]["zoomRatioMax"] == 10.0 && s["own_controls"][0]["label"] == "Macro";
        wait_for("the first lens", || first(&last(&told)));
        card.send(&json!({"action": "aperture", "value": 4})).unwrap();
        wait_for("the second lens", || second(&last(&told)));
        // Meant for the lens that's gone
        card.send(&json!({"action": "aperture", "value": 1.8})).unwrap();
        card.send(&json!({"action": "own_control", "name": "macro", "value": true})).unwrap();
        wait_for("its switch", || last(&told)["own_controls"][0]["value"] == true);
        wait_for("the first lens again", || first(&last(&told)));
        assert_eq!(last(&told)["refused_text"], "");
    }

    #[test]
    fn a_camera_that_only_says_ok_shows_its_changes_at_once() {
        let (_camera, _source, card, told, _feed) = stream("sloppy", "1");
        assert_eq!((last(&told)["zoom_ratio"].clone(), last(&told)["aperture_stops"].clone()), (json!(1.0), json!([1.8, 2.8, 4.0])));
        let ring = |s: &Value| s["own_controls"].as_array().unwrap().iter().find(|c| c["name"] == "led_ring").unwrap()["value"].clone();
        let sent = Instant::now();
        card.send(&json!({"action": "own_control", "name": "led_ring", "value": 9})).unwrap();
        wait_for("the ring", || ring(&last(&told)) == 9.0);
        assert!(sent.elapsed() < Duration::from_secs(1), "{:?}", sent.elapsed());
    }

    #[test]
    fn controls_that_stop_answering_say_so_while_the_picture_runs_on() {
        let (_camera, _source, card, told, mut feed) = stream("busy", "1");
        let sent = Instant::now();
        card.send(&json!({"action": "zoom", "ratio": 2.0})).unwrap();
        wait_for("the note", || last(&told)["refused_text"] != "");
        assert!(sent.elapsed() < Duration::from_secs(6), "{:?}", sent.elapsed());
        feed.read().unwrap();
    }
}
