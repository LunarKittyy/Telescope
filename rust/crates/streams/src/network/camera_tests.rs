//! Cameras with Telescope's camera API: what is read from their answers, hostile ones, and the whole way with docs/development/pretend_camera.py.

use super::camera_api::{BadAnswer, Camera};
use super::http_tests::{jpeg, multipart, reply, serve};
use super::*;
use serde_json::json;
use std::time::{Duration, Instant};
use telescope_core::source::MISSING_CONTROLS;

fn camera(controls: Value) -> Camera {
    Camera::read(json!({"telescope": 1, "name": "Desk", "video": "/stream", "controls": controls}).to_string().as_bytes()).unwrap()
}

fn everything() -> Value {
    json!({
        "zoom": {"value": 1.5, "min": 1, "max": 4}, "torch": {"value": true},
        "exposureMode": {"value": "manual", "options": ["continuous", "manual"]}, "exposureTime": {"value": 10, "min": 0.1, "max": 33, "unit": "ms"},
        "iso": {"value": 400, "options": [100, 200, 400, 800]}, "exposureCompensation": {"value": -0.5, "min": -2, "max": 2, "step": 0.5},
        "whiteBalanceMode": {"value": "continuous", "options": ["continuous", "manual"]}, "colorTemperature": {"value": 4000, "min": 2500, "max": 9000},
        "focusMode": {"value": "manual", "options": ["manual", "continuous"]}, "focusDistance": {"value": 0.5, "min": 0.1, "max": 10},
        "aperture": {"value": 2.8, "options": [8, 1.8, 2.8, 4]},
        "pan": {"value": 0, "min": -90, "max": 90, "unit": "°"}, "resolution": {"value": "1080p", "options": ["1080p", "720p"], "label": "Resolution"},
        "temperature": {"value": 41.5, "unit": "°C"},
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
    assert_eq!(own, ["Pan", "Resolution", "temperature"]);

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
        (json!({"action": "exposure", "iso": 500, "shutter": 16_666_667}), json!({"exposureMode": "manual", "exposureTime": 16.6667, "iso": 400})),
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

    // Reversed, empty and endless ranges are values to read, and what makes no sense is left out alone
    let long = "x".repeat(65);
    let state = camera(json!({
        "zoom": {"value": 2, "min": 4, "max": 1}, "aperture": {"value": 2, "options": [2, 2]}, "torch": {"value": "on"}, "exposureCompensation": {"value": 0, "min": 0, "max": 0},
        "huge": {"value": 1, "min": 0, "max": 1e300}, "none": {}, "null": {"value": null}, "list": 5, long.as_str(): {"value": true}, "": {"value": true}, "a\nb": {"value": true},
        "label": {"value": true, "label": format!("<b>\u{202e}{long}")}, "menu": {"value": "a", "options": ["a", long, null, {}, "\u{202e}"]},
        "fine": {"value": 1, "min": 0, "max": 10, "step": 1e-9}, "outside": {"value": 99, "min": 0, "max": 10, "step": 5},
    })).to_state();
    telescope_core::models::PhoneState::from_value(&state).unwrap();
    let own: BTreeMap<&str, &Value> = state["own_controls"].as_array().unwrap().iter().map(|c| (c["name"].as_str().unwrap(), c)).collect();
    assert_eq!(own.keys().copied().collect::<Vec<_>>(), ["aperture", "exposureCompensation", "fine", "huge", "label", "menu", "outside", "torch", "zoom"]);
    for name in ["zoom", "huge", "exposureCompensation"] {
        assert!(own[name].get("min").is_none() && own[name]["value"].is_string(), "{name} is only read");
    }
    assert_eq!(own["label"]["label"], format!("b{}", "x".repeat(63)));
    assert_eq!(own["menu"]["options"], json!(["a"]));
    assert_eq!((own["fine"]["step"].clone(), own["fine"]["decimals"].clone()), (json!(0.1), json!(1)));
    assert_eq!(own["outside"]["value"], 10.0);

    let many: serde_json::Map<String, Value> = (0..500).map(|i| (format!("c{i}"), json!({"value": i, "options": (0..500).collect::<Vec<_>>()}))).collect();
    let state = camera(many.into()).to_state();
    assert_eq!(state["own_controls"].as_array().unwrap().len(), 64);
    assert_eq!(state["own_controls"][0]["options"].as_array().unwrap().len(), 64);
}

#[test]
fn the_video_has_to_be_on_the_camera_itself() {
    let at = |origin: &str, video: &str| Camera::read(json!({"telescope": 1, "video": video}).to_string().as_bytes()).unwrap().video_at(origin);
    let http = |url: &str| Some(NetworkStream::Http { url: url.into() });
    let origin = "http://192.0.2.5:8080";
    assert_eq!(at(origin, "/stream?a=1"), http("http://192.0.2.5:8080/stream?a=1"));
    assert_eq!(at(origin, "stream"), http("http://192.0.2.5:8080/stream"));
    assert_eq!(at(origin, "http://192.0.2.5:81/stream"), http("http://192.0.2.5:81/stream"));
    assert_eq!(at(origin, "rtsp://192.0.2.5:8554/live"), Some(NetworkStream::Rtsp { url: "rtsp://192.0.2.5:8554/live".into() }));
    assert_eq!(at(origin, "//192.0.2.9/x"), http("http://192.0.2.5:8080/192.0.2.9/x"), "still the camera's own path");
    assert_eq!(at("http://Camera.local", "http://camera.local:81/s"), http("http://camera.local:81/s"));
    assert_eq!(at("https://camera.local", "/s"), http("https://camera.local/s"));
    for video in ["", "http://192.0.2.9/stream", "http://127.0.0.1/stream", "http://localhost/x", "http://192.0.2.5@192.0.2.9/x", "http://[::1]/x", "file:///etc/passwd", "srt://192.0.2.5:9000",
                  "/a b", "/a\r\nX: 1", "/x#y", "http://camera.local/x"] {
        assert_eq!(at(origin, video), None, "{video:?}");
    }
    assert_eq!(at("https://camera.local", "http://camera.local/s"), None, "the key would go out in the open");
}

fn typed(address: &str, key: &str) -> NetworkSource {
    let NetworkStream::Http { url } = parse_http(&address::with_scheme(address)).unwrap() else { unreachable!() };
    let saved = Saved { key: Key(key.into()), ..Saved::new("http", url.clone(), false) };
    NetworkSource { saved: Some(saved), ..NetworkSource::new(tests::Scripted::new(vec![]), NetworkStream::Http { url }) }
}

fn answer(document: Value) -> Vec<u8> {
    reply("200 OK", "application/json", document.to_string().as_bytes())
}

#[test]
fn only_an_address_without_a_path_is_asked_and_anything_else_there_is_opened_as_before() {
    let (port, seen) = serve(|request| if request.starts_with("GET /telescope") { reply("404 Not Found", "text/html", b"no") } else { multipart(&[jpeg(1)]) });
    for (address, asked) in [(format!("127.0.0.1:{port}"), 2), (format!("http://127.0.0.1:{port}/video"), 1), (format!("http://me:pw@127.0.0.1:{port}"), 1)] {
        seen.lock().unwrap().clear();
        let (codec, mut feed) = typed(&address, "").open_feed().unwrap();
        assert_eq!((codec, feed.read().unwrap().data), (Codec::Mjpeg, jpeg(1)));
        assert_eq!(seen.lock().unwrap().len(), asked, "{address}");
    }
    // A camera of another kind that wants a user name isn't asked for a key
    let (port, _) = serve(|_| b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"cam\"\r\nConnection: close\r\nContent-Length: 0\r\n\r\n".to_vec());
    let source = typed(&format!("127.0.0.1:{port}"), "");
    assert!(source.open_feed().is_err());
    assert!(source.waiting_text().contains("user name or password"), "{}", source.waiting_text());
    // The API's own path is never taken for anything else
    let (port, _) = serve(|_| multipart(&[jpeg(1)]));
    let source = typed(&format!("127.0.0.1:{port}/telescope/camera"), "");
    assert!(source.open_feed().is_err());
    assert!(source.waiting_text().contains("can't read"), "{}", source.waiting_text());
}

#[test]
fn the_key_and_the_requests_stay_with_the_camera() {
    let (elsewhere, visits) = serve(|_| multipart(&[jpeg(9)]));
    let to = move |place: &str| match place {
        "redirected" => format!("HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{elsewhere}/x\r\nConnection: close\r\nContent-Length: 0\r\n\r\n").into_bytes(),
        "video" => answer(json!({"telescope": 1, "video": format!("http://localhost:{elsewhere}/x")})),
        _ => answer(json!({"telescope": 1, "video": "/moved"})),
    };
    for place in ["redirected", "video", "video redirected"] {
        let redirect = to("redirected");
        let first = to(place);
        let (port, seen) = serve(move |request| if request.starts_with("GET /moved") { redirect.clone() } else { first.clone() });
        let source = typed(&format!("127.0.0.1:{port}/telescope/camera"), "s3cret");
        let error = source.open_feed().err().expect(place);
        assert!(!format!("{error}{}{}{:?}", source.waiting_text(), source.url(), source.saved).contains("s3cret"));
        assert!(seen.lock().unwrap().iter().all(|r| r.to_ascii_lowercase().contains("authorization: bearer s3cret")), "{place}");
    }
    assert!(visits.lock().unwrap().is_empty(), "nothing went to the other address");
}

#[test]
fn a_camera_that_never_answers_or_never_ends_holds_nothing_up() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let source = Arc::new(typed(&listener.local_addr().unwrap().to_string(), ""));
    let (open, client) = (OpenStop::default(), source.control_client().unwrap());
    let started = Instant::now();
    let opening = { let (source, open) = (source.clone(), open.clone()); std::thread::spawn(move || source.open_feed_stoppable(&open).err()) };
    std::thread::sleep(Duration::from_millis(100));
    client.send(&json!({"action": "zoom", "ratio": 2.0})).unwrap();
    assert!(client.state().is_err());
    open.stop();
    assert_eq!(opening.join().unwrap().unwrap(), "Network stream: stopped");
    assert!(started.elapsed() < Duration::from_secs(2), "{:?}", started.elapsed());

    let endless = format!("{{\"telescope\": 1, \"name\": \"{}\"}}", "x".repeat(80_000));
    let (port, _) = serve(move |_| reply("200 OK", "application/json", endless.as_bytes()));
    assert!(typed(&format!("127.0.0.1:{port}/telescope/camera"), "").open_feed().is_err());
}

/// The pretend camera of the docs, run as people would run it.
#[cfg(unix)]
mod pretend {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{channel, Receiver};
    use telescope_core::media::{DecodeOptions, FrameReader};
    use telescope_core::testing::FakeHost;

    const KEY: &str = "open-sesame";

    struct Pretend {
        child: Child,
        address: String,
    }

    impl Pretend {
        fn start(name: &str, port: u16) -> Pretend {
            let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../docs/development/pretend_camera.py");
            let mut child = Command::new("python3").args([script, "--name", name, "--key", KEY, "--port", &port.to_string()])
                .stdin(Stdio::null()).stdout(Stdio::piped()).spawn().expect("python3 starts");
            let mut line = String::new();
            BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
            let address = line.trim().rsplit("http://").next().unwrap().to_string();
            assert!(address.contains(':'), "it says where it is: {line:?}");
            Pretend { child, address }
        }

        fn port(&self) -> u16 {
            self.address.rsplit(':').next().unwrap().parse().unwrap()
        }

        /// A change made on the device, not from Telescope.
        fn change(&self, changes: Value) {
            let url = format!("http://127.0.0.1:{}/telescope/camera", self.port());
            ureq::post(url).header("Authorization", format!("Bearer {KEY}")).send(changes.to_string()).unwrap();
        }

        /// The status a web page of another site gets for the same change.
        fn change_from_a_web_page(&self, origin: &str) -> u16 {
            let url = format!("http://127.0.0.1:{}/telescope/camera", self.port());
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
    fn a_camera_is_found_added_asked_for_its_key_seen_changed_lost_and_back() {
        let name = format!("Pretend {}", std::process::id());
        let camera = Pretend::start(&name, 0);
        let mut plugin = NetworkStreamPlugin::new(Arc::new(telescope_media::FfmpegMedia), None).with_discovery();
        let mut host = FakeHost::new();
        plugin.setup(&mut host);

        // A computer with no network has nothing to announce on, so the address is typed there
        if camera.address.starts_with("127.") {
            plugin.on_event(&mut host, &Event::SourceAddressEntered { kind: KIND.into(), choice: "http".into(), address: camera.address.clone() });
        } else {
            let id = format!("{KIND}:{name}");
            until(&mut plugin, &mut host, "finding it", |p, _| p.found().iter().any(|f| f.id == id).then_some(()));
            plugin.on_event(&mut host, &Event::FoundSourceAdded { source_id: id });
        }
        assert!(plugin.found().iter().all(|f| f.name != name), "an added camera isn't offered again");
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
        let port = camera.port();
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
        drop(camera);
    }
}
