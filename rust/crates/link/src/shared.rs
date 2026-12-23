//! What LinkService and the Connection plugin share: the connection model the stream flow's route calls change, and
//! a way to tell the plugin about it on the host thread (it shows the card and the Start banner).

use crate::connection::{default_computer_name, Connection, StreamFormat, Tunnels};
use crate::phones::STREAM_PORT;
use crate::util::random_hex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;
use telescope_core::host::Poster;
use telescope_core::link::{PhoneStatus, Resolution, RoutePreference, StreamTarget};
use telescope_core::source::{PairedPhone, RouteSpec};

/// Posted when the model changed under the plugin (a route moved, a check landed); data {"save": bool}.
pub const POST_CHANGED: &str = "changed";
/// The presence worker has events for the plugin (Link::presence_wake).
pub const POST_PRESENCE: &str = "presence";
/// Posted when a start (or a dropped stream) can't go on; data is a StartProblem.
pub const POST_START_PROBLEM: &str = "start_problem";

/// Why a stream couldn't start, for the banner the Connection plugin shows.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum StartProblem {
    NoPhone,
    /// The check found the phone can't stream now.
    Unreachable { source_id: String, resolution: Resolution },
    /// adb couldn't open the forward to the phone.
    Forward { source_id: String },
}

/// Checks how a phone can be reached (RouteResolver.resolve); a parameter so tests can answer for it.
pub type Check<'a> = &'a dyn Fn(&PairedPhone, RoutePreference) -> Resolution;

pub struct Shared {
    conn: Mutex<Connection>,
    /// The format the stream flow last started with, which the plugin's UDP switch checks against.
    format: Mutex<StreamFormat>,
    poster: Mutex<Option<Arc<dyn Poster>>>,
    started: Instant,
    /// The model's tunnels, reached without its lock so adb runs with it unlocked.
    tunnels: Arc<dyn Tunnels>,
}

impl Shared {
    /// A model with a fresh identity until the plugin's set_config brings the saved one.
    pub fn new(tunnels: Arc<dyn Tunnels>) -> Arc<Shared> {
        Arc::new(Shared {
            conn: Mutex::new(Connection::new(random_hex(16), default_computer_name(), tunnels.clone())),
            format: Mutex::default(),
            poster: Mutex::new(None),
            started: Instant::now(),
            tunnels,
        })
    }

    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Seconds on a monotonic clock, as the model's timings want them.
    pub fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn format(&self) -> StreamFormat {
        *self.format.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn set_format(&self, format: StreamFormat) {
        *self.format.lock().unwrap_or_else(|e| e.into_inner()) = format;
    }

    /// The plugin's poster (None once it's gone).
    pub fn set_poster(&self, poster: Option<Arc<dyn Poster>>) {
        *self.poster.lock().unwrap_or_else(|e| e.into_inner()) = poster;
    }

    fn post(&self, token: &str, data: Value) {
        let poster = self.poster.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(poster) = poster {
            poster.post(token, data);
        }
    }

    /// Tells the plugin the presence worker has news (posted as POST_PRESENCE).
    pub fn wake_presence(&self) {
        self.post(POST_PRESENCE, Value::Null);
    }

    /// Opens route's USB forward before the model is locked, so holding it there only counts it; unpin after.
    fn pin(&self, route: &RouteSpec) -> Option<String> {
        let RouteSpec::Usb { serial } = route else { return None };
        self.tunnels.acquire(serial, STREAM_PORT).map(|_| serial.clone())
    }

    fn unpin(&self, pinned: Option<String>) {
        if let Some(serial) = pinned {
            self.tunnels.release(&serial, STREAM_PORT);
        }
    }

    fn changed(&self, save: bool) {
        self.post(POST_CHANGED, json!({"save": save}));
    }

    fn problem(&self, problem: StartProblem) {
        self.post(POST_START_PROBLEM, serde_json::to_value(problem).unwrap_or(Value::Null));
    }

    /// get_stream_info without the virtual camera: check the phone, hold the route, the video URL.
    pub fn start_route(&self, pid: Option<&str>, format: StreamFormat, check: Check) -> Result<StreamTarget, String> {
        self.set_format(format);
        let (phone, preference) = {
            let c = self.conn();
            let pid = pid.map(str::to_string).or_else(|| c.selected_id.clone());
            (pid.and_then(|p| c.phone(Some(&p)).cloned()), c.route_pref)
        };
        let Some(phone) = phone else {
            self.problem(StartProblem::NoPhone);
            return Err("no phone".into());
        };
        // Off the lock: a check takes seconds, and the card keeps drawing meanwhile
        let res = check(&phone, preference);
        let pinned = match (&res.status, &res.route) {
            (PhoneStatus::Ready, Some(route)) => self.pin(route),
            _ => None,
        };
        let mut c = self.conn();
        let save = c.took_start_check(Some(&phone.id), res.clone());
        let route = match (&res.status, &res.route) {
            (PhoneStatus::Ready, Some(route)) => route.clone(),
            _ => {
                drop(c);
                self.changed(save);
                let status = crate::connection::status_name(res.status);
                self.problem(StartProblem::Unreachable { source_id: phone.id.clone(), resolution: res });
                return Err(format!("phone {status}"));
            }
        };
        let url = c.hold_stream_route(&route, Some(&phone.id), format);
        drop(c);
        self.unpin(pinned);
        self.changed(save);
        let Some(video_url) = url else {
            self.problem(StartProblem::Forward { source_id: phone.id.clone() });
            return Err("adb couldn't open a forward".into());
        };
        Ok(StreamTarget { phone, route, video_url })
    }

    pub fn session_target(&self, pid: Option<&str>) -> Option<(PairedPhone, RouteSpec)> {
        match self.conn().session_target(pid) {
            (Some(phone), Some(route)) => Some((phone, route)),
            _ => None,
        }
    }

    pub fn release_stream(&self, pid: &str) {
        self.conn().release_stream(Some(pid), false);
        self.changed(false);
    }

    pub fn prepare_route(&self, pid: &str, route: &RouteSpec) -> Option<String> {
        let format = self.format();
        // On the window's thread: a forward that isn't there to be had at once isn't waited for
        let pinned = match route {
            RouteSpec::Usb { serial } => self.tunnels.acquire_now(serial, STREAM_PORT).map(|_| serial.clone()),
            _ => None,
        };
        let url = self.conn().prepare_stream_route(route, pid, format);
        self.unpin(pinned);
        url
    }

    /// Opens the stream forward to serial ahead of a hand-over, off the UI thread, so prepare_route only counts it.
    pub fn hold_stream_forward(&self, serial: &str) -> bool {
        self.tunnels.acquire(serial, STREAM_PORT).is_some()
    }

    /// Whether the forward hold_stream_forward holds is still good.
    pub fn stream_forward_works(&self, serial: &str) -> bool {
        self.tunnels.works(serial, STREAM_PORT)
    }

    /// Lets go of hold_stream_forward's hold; the forward goes unless a prepared route still uses it.
    pub fn release_stream_forward(&self, serial: &str) {
        self.tunnels.release(serial, STREAM_PORT);
    }

    pub fn commit_route(&self, pid: &str) {
        self.conn().commit_stream_route(pid);
        self.changed(false);
    }

    pub fn drop_route(&self, pid: &str, failed: bool) {
        let now = self.now();
        self.conn().drop_stream_route(Some(pid), failed, now);
        self.changed(false);
    }

    /// recovery_probe: the phone and Connect via snapshotted, then checked off the lock.
    pub fn recovery_check(&self, pid: Option<&str>, check: Check) -> Resolution {
        let (phone, preference) = {
            let c = self.conn();
            let pid = pid.map(str::to_string).or_else(|| c.selected_id.clone());
            (pid.and_then(|p| c.phone(Some(&p)).cloned()), c.route_pref)
        };
        match phone {
            Some(phone) => check(&phone, preference),
            None => Resolution::new(PhoneStatus::Unreachable),
        }
    }

    pub fn accept_recovery(&self, pid: Option<&str>, res: &Resolution) {
        if res.status != PhoneStatus::Ready { return; }
        let save = self.conn().took_start_check(pid, res.clone());
        self.changed(save);
    }

    pub fn presence_version(&self, pid: &str, version: &str) {
        let mut c = self.conn();
        if c.selected_id.as_deref() != Some(pid) { return; }
        let Some(res) = c.resolution.as_mut() else { return };
        if res.phone_version == version { return; }
        res.phone_version = version.to_string();
        c.check_id += 1;
        drop(c);
        self.changed(false);
    }

    pub fn accept_phone_version(&self, phone: &PairedPhone, version: &str) {
        let mut c = self.conn();
        if version.is_empty() || c.selected_id.as_deref() != Some(phone.id.as_str()) { return; }
        if c.phone(Some(&phone.id)).is_none_or(|p| p.token != phone.token || p.cert_sha256 != phone.cert_sha256) { return; }
        let Some(res) = c.resolution.as_mut() else { return };
        if res.phone_version == version { return; }
        res.phone_version = version.to_string();
        c.check_id += 1;
        drop(c);
        self.changed(false);
    }

    pub fn adopt_route(&self, pid: Option<&str>, route: &RouteSpec) -> Option<String> {
        let format = self.format();
        // The old forward goes first, so the same cable back gets a fresh one rather than the one adb dropped
        self.conn().let_go_of_forward(pid);
        let pinned = self.pin(route);
        let url = self.conn().adopt_stream_route(route, pid, format);
        self.unpin(pinned);
        self.changed(false);
        url
    }

    pub fn show_problem(&self, pid: Option<&str>, res: &Resolution) {
        let (pid, save) = {
            let mut c = self.conn();
            let Some(pid) = pid.map(str::to_string).or_else(|| c.selected_id.clone()).filter(|p| c.phone(Some(p)).is_some()) else {
                return;
            };
            let save = c.took_start_check(Some(&pid), res.clone());
            (pid, save)
        };
        self.changed(save);
        self.problem(StartProblem::Unreachable { source_id: pid, resolution: res.clone() });
    }

    pub fn phones(&self) -> Vec<PairedPhone> {
        self.conn().phones.clone()
    }

    pub fn picked_source(&self) -> Option<String> {
        self.conn().selected_id.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::connection::{VIDEO_H264, VIDEO_UDP};
    use std::collections::HashMap;
    use telescope_core::testing::FakeHost;
    use telescope_core::Host;

    #[derive(Default)]
    struct FakeTunnels {
        held: Mutex<HashMap<String, u32>>,
        refuse: bool,
    }

    impl Tunnels for FakeTunnels {
        fn acquire(&self, serial: &str, _remote_port: u16) -> Option<u16> {
            if self.refuse {
                return None;
            }
            *self.held.lock().unwrap().entry(serial.into()).or_insert(0) += 1;
            Some(41000)
        }

        fn release(&self, serial: &str, _remote_port: u16) {
            let mut held = self.held.lock().unwrap();
            let n = held.get_mut(serial).unwrap();
            *n -= 1;
            if *n == 0 {
                held.remove(serial);
            }
        }
    }

    /// Tunnels that note whether adb ran while the connection model was locked (the UI thread waits on that lock).
    #[derive(Default)]
    struct LockWatch {
        shared: std::sync::OnceLock<std::sync::Weak<Shared>>,
        held: Mutex<HashMap<String, (u16, u32)>>,
        forwards: Mutex<Vec<(String, bool)>>,
    }

    impl LockWatch {
        fn locked(&self) -> bool {
            let shared = self.shared.get().and_then(|w| w.upgrade()).unwrap();
            let locked = shared.conn.try_lock().is_err();
            locked
        }
    }

    impl Tunnels for LockWatch {
        fn acquire(&self, serial: &str, _remote_port: u16) -> Option<u16> {
            let mut held = self.held.lock().unwrap();
            if let Some((local, refs)) = held.get_mut(serial) {
                *refs += 1;
                return Some(*local);
            }
            let mut forwards = self.forwards.lock().unwrap();
            forwards.push((serial.into(), self.locked()));
            let local = 41000 + forwards.len() as u16;
            held.insert(serial.into(), (local, 1));
            Some(local)
        }

        fn release(&self, serial: &str, _remote_port: u16) {
            let mut held = self.held.lock().unwrap();
            let (_, refs) = held.get_mut(serial).unwrap();
            *refs -= 1;
            if *refs == 0 {
                held.remove(serial);
            }
        }
    }

    #[test]
    fn adb_opens_forwards_with_the_model_unlocked() {
        let tunnels = Arc::new(LockWatch::default());
        let (shared, _host) = with_phone(tunnels.clone());
        tunnels.shared.set(Arc::downgrade(&shared)).unwrap();
        let other = RouteSpec::Usb { serial: "serial-2".into() };
        shared.start_route(None, H264, &|_, _| ready(usb())).unwrap();
        assert!(shared.prepare_route("id-a", &other).is_some());
        shared.drop_route("id-a", false);
        // Recovery over the same cable: a fresh forward, as adb dropped the old one with the cable
        assert_eq!(shared.adopt_route(None, &usb()).unwrap(), format!("https://127.0.0.1:41003{VIDEO_H264}"));
        let forwards = tunnels.forwards.lock().unwrap().clone();
        let names: Vec<&str> = forwards.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(names, ["serial-1", "serial-2", "serial-1"]);
        assert!(forwards.iter().all(|(_, locked)| !locked), "{forwards:?}");
        shared.release_stream("id-a");
        assert!(tunnels.held.lock().unwrap().is_empty());
    }

    /// adb that can't open a forward, noting whether the model was locked each time it tried.
    #[derive(Default)]
    struct Refusing {
        shared: std::sync::OnceLock<std::sync::Weak<Shared>>,
        tries: Mutex<Vec<bool>>,
    }

    impl Tunnels for Refusing {
        fn acquire(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
            let shared = self.shared.get().and_then(|w| w.upgrade()).unwrap();
            let locked = shared.conn.try_lock().is_err();
            self.tries.lock().unwrap().push(locked);
            None
        }

        // Joins a forward that is there, and there never is one
        fn acquire_now(&self, _serial: &str, _remote_port: u16) -> Option<u16> {
            None
        }

        fn release(&self, _serial: &str, _remote_port: u16) {}
    }

    #[test]
    fn adb_that_fails_is_never_tried_with_the_model_locked() {
        let tunnels = Arc::new(Refusing::default());
        let (shared, _host) = with_phone(tunnels.clone());
        tunnels.shared.set(Arc::downgrade(&shared)).unwrap();
        assert!(shared.start_route(None, H264, &|_, _| ready(usb())).is_err());
        let locked = tunnels.tries.lock().unwrap().clone();
        assert!(locked.iter().all(|locked| !locked), "adb ran with the window's lock held: {locked:?}");
    }

    fn phone(pid: &str) -> PairedPhone {
        PairedPhone { id: pid.into(), name: "Pixel".into(), token: "tok".into(), ips: vec!["10.0.0.5".into()], active_ip: None,
                      cert_sha256: "ab".repeat(32) }
    }

    fn with_phone(tunnels: Arc<dyn Tunnels>) -> (Arc<Shared>, FakeHost) {
        let shared = Shared::new(tunnels);
        shared.conn().on_phone_paired(phone("id-a"), |_| false);
        shared.conn().mark_selected(Some("id-a"));
        let host = FakeHost::new();
        shared.set_poster(host.poster());
        (shared, host)
    }

    fn ready(route: RouteSpec) -> Resolution {
        Resolution { route: Some(route), ..Resolution::new(PhoneStatus::Ready) }
    }

    fn usb() -> RouteSpec {
        RouteSpec::Usb { serial: "serial-1".into() }
    }

    fn wifi() -> RouteSpec {
        RouteSpec::Network { address: "10.0.0.5".into() }
    }

    const H264: StreamFormat = StreamFormat { h264: true, fixed: false };

    fn problems(host: &FakeHost) -> Vec<StartProblem> {
        host.take_posted().into_iter().filter(|(t, _)| t == POST_START_PROBLEM)
            .map(|(_, d)| serde_json::from_value(d).unwrap()).collect()
    }

    #[test]
    fn a_start_holds_the_route_the_check_found_and_says_where_the_video_is() {
        let tunnels = Arc::new(FakeTunnels::default());
        let (shared, host) = with_phone(tunnels.clone());
        let asked = Mutex::new(Vec::new());
        let target = shared.start_route(None, H264, &|p, pref| {
            asked.lock().unwrap().push((p.id.clone(), pref));
            ready(usb())
        }).unwrap();
        assert_eq!(asked.into_inner().unwrap(), vec![("id-a".to_string(), RoutePreference::Auto)]);
        assert_eq!(target.video_url, format!("https://127.0.0.1:41000{VIDEO_H264}"));
        assert_eq!(target.route, usb());
        assert_eq!(shared.session_target(Some("id-a")), Some((phone("id-a"), usb())));
        assert_eq!(tunnels.held.lock().unwrap().get("serial-1"), Some(&1));
        assert!(problems(&host).is_empty());
        shared.release_stream("id-a");
        assert!(tunnels.held.lock().unwrap().is_empty());
    }

    #[test]
    fn start_without_a_phone_explains_and_refuses() {
        let shared = Shared::new(Arc::new(FakeTunnels::default()));
        let host = FakeHost::new();
        shared.set_poster(host.poster());
        assert!(shared.start_route(None, H264, &|_, _| panic!("no check without a phone")).is_err());
        assert_eq!(problems(&host), vec![StartProblem::NoPhone]);
    }

    #[test]
    fn start_on_an_unreachable_phone_shows_the_fix() {
        let (shared, host) = with_phone(Arc::new(FakeTunnels::default()));
        let unreachable = Resolution::new(PhoneStatus::Unreachable);
        assert!(shared.start_route(Some("id-a"), H264, &|_, _| unreachable.clone()).is_err());
        assert_eq!(problems(&host), vec![StartProblem::Unreachable { source_id: "id-a".into(), resolution: unreachable.clone() }]);
        // The card shows what the start found
        assert_eq!(shared.conn().resolution, Some(unreachable));
    }

    #[test]
    fn a_forward_adb_refuses_is_its_own_problem() {
        let (shared, host) = with_phone(Arc::new(FakeTunnels { refuse: true, ..Default::default() }));
        assert!(shared.start_route(None, H264, &|_, _| ready(usb())).is_err());
        assert_eq!(problems(&host), vec![StartProblem::Forward { source_id: "id-a".into() }]);
    }

    #[test]
    fn a_hand_over_and_recovery_go_through_the_shared_model() {
        let tunnels = Arc::new(FakeTunnels::default());
        let (shared, host) = with_phone(tunnels.clone());
        shared.start_route(None, H264, &|_, _| ready(wifi())).unwrap();
        let url = shared.prepare_route("id-a", &usb()).unwrap();
        assert!(url.starts_with("https://127.0.0.1:41000"));
        shared.commit_route("id-a");
        assert_eq!(shared.session_target(None).unwrap().1, usb());
        shared.conn().route_pref = RoutePreference::Wifi;
        assert_eq!(shared.recovery_check(None, &|_, pref| if pref == RoutePreference::Wifi { ready(wifi()) } else { panic!() }), ready(wifi()));
        assert_eq!(shared.adopt_route(None, &wifi()).unwrap(), format!("https://10.0.0.5:8080{VIDEO_UDP}"));
        assert!(tunnels.held.lock().unwrap().is_empty());
        assert!(host.take_posted().iter().any(|(t, _)| t == POST_CHANGED));
    }

    #[test]
    fn recovery_probe_resolves_with_the_chosen_route() {
        let (shared, _host) = with_phone(Arc::new(FakeTunnels::default()));
        shared.conn().route_pref = RoutePreference::Wifi;
        let calls = Mutex::new(Vec::new());
        let res = Resolution { streaming: true, ..ready(wifi()) };
        assert_eq!(shared.recovery_check(None, &|p, pref| {
            calls.lock().unwrap().push((p.id.clone(), pref));
            res.clone()
        }), res);
        assert_eq!(calls.into_inner().unwrap(), vec![("id-a".to_string(), RoutePreference::Wifi)]);
    }

    #[test]
    fn accepted_recovery_stores_the_version_and_invalidates_older_checks() {
        let (shared, host) = with_phone(Arc::new(FakeTunnels::default()));
        let check = shared.conn().check_status(0.0).unwrap();
        let res = Resolution { phone_version: "5.1.4".into(), streaming: true, ..ready(wifi()) };
        assert_eq!(shared.recovery_check(None, &|_, _| res.clone()), res);
        assert!(shared.conn().resolution.is_none(), "the stream flow has not accepted the probe yet");
        shared.accept_recovery(Some("id-a"), &res);
        assert_eq!(shared.conn().resolution, Some(res.clone()));
        shared.conn().on_resolved(check.check_id, "id-a", ready(usb()));
        assert_eq!(shared.conn().resolution, Some(res));
        assert_eq!(host.take_posted(), vec![(POST_CHANGED.into(), json!({"save": true}))]);
    }

    #[test]
    fn recovery_for_another_phone_cannot_replace_the_selected_phones_version() {
        let (shared, _host) = with_phone(Arc::new(FakeTunnels::default()));
        let original = Resolution { phone_version: "5.1.3".into(), ..ready(wifi()) };
        shared.conn().apply_resolution(original.clone());
        shared.accept_recovery(Some("id-b"), &Resolution { phone_version: "5.1.4".into(), ..ready(usb()) });
        assert_eq!(shared.conn().resolution, Some(original));
    }

    #[test]
    fn a_reconnected_phones_version_only_updates_the_current_pairing_and_preserves_the_route() {
        let (shared, host) = with_phone(Arc::new(FakeTunnels::default()));
        let check = shared.conn().check_status(0.0).unwrap();
        let phone = shared.conn().phone(Some("id-a")).unwrap().clone();
        let original = Resolution { phone_version: "5.1.3".into(), streaming: true, ..ready(usb()) };
        shared.conn().apply_resolution(original.clone());
        shared.conn().streaming = true;
        assert!(shared.conn().check_status(1.0).is_none());
        for stale in [
            PairedPhone { id: "id-b".into(), ..phone.clone() },
            PairedPhone { token: "replaced".into(), ..phone.clone() },
            PairedPhone { cert_sha256: "replaced".into(), ..phone.clone() },
        ] {
            shared.accept_phone_version(&stale, "5.1.4");
        }
        shared.accept_phone_version(&phone, "");
        assert_eq!(shared.conn().resolution, Some(original.clone()));
        assert!(host.take_posted().is_empty());
        shared.accept_phone_version(&phone, "5.1.4");
        let updated = Resolution { phone_version: "5.1.4".into(), ..original };
        assert_eq!(shared.conn().resolution, Some(updated.clone()));
        shared.conn().on_resolved(check.check_id, "id-a", ready(wifi()));
        assert_eq!(shared.conn().resolution, Some(updated));
        assert_eq!(host.take_posted(), vec![(POST_CHANGED.into(), json!({"save": false}))]);
    }

    #[test]
    fn a_late_check_cannot_bring_back_a_version_presence_just_replaced() {
        let (shared, _host) = with_phone(Arc::new(FakeTunnels::default()));
        shared.conn().apply_resolution(Resolution { phone_version: "5.1.3".into(), ..ready(wifi()) });
        let check = shared.conn().check_status(0.0).unwrap();
        shared.presence_version("id-a", "5.1.4");
        shared.conn().on_resolved(check.check_id, "id-a", Resolution { phone_version: "5.1.3".into(), ..ready(wifi()) });
        assert_eq!(shared.conn().resolution.as_ref().map(|r| r.phone_version.as_str()), Some("5.1.4"));
    }

    #[test]
    fn a_dropped_stream_that_wont_come_back_says_why() {
        let (shared, host) = with_phone(Arc::new(FakeTunnels::default()));
        let res = Resolution::new(PhoneStatus::NotPaired);
        shared.show_problem(None, &res);
        assert_eq!(problems(&host), vec![StartProblem::Unreachable { source_id: "id-a".into(), resolution: res }]);
        shared.show_problem(Some("gone"), &Resolution::new(PhoneStatus::Unreachable));
        assert!(problems(&host).is_empty());
    }

    #[test]
    fn a_hand_over_on_the_windows_thread_doesnt_wait_for_a_switching_phone() {
        let tunnels = Arc::new(crate::phones::UsbTunnels::new(|_, _| Some(41000), |_, _| {}));
        let gate = tunnels.gate();
        let (shared, _host) = with_phone(tunnels);
        shared.start_route(None, H264, &|_, _| ready(wifi())).unwrap();
        let claim = gate.claim("serial-1", std::time::Duration::ZERO).expect("free");
        let before = Instant::now();
        assert_eq!(shared.prepare_route("id-a", &usb()), None);
        assert!(before.elapsed() < std::time::Duration::from_secs(5), "waited {:?}", before.elapsed());
        drop(claim);
        assert!(shared.hold_stream_forward("serial-1"));
        assert!(shared.prepare_route("id-a", &usb()).is_some());
    }

    #[test]
    fn a_forward_that_died_isnt_reopened_on_the_windows_thread() {
        let opened = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let count = opened.clone();
        let forward = move |_: &str, _| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(41000)
        };
        let tunnels = Arc::new(crate::phones::UsbTunnels::new(forward, |_, _| {}));
        let gate = tunnels.gate();
        let (shared, _host) = with_phone(tunnels);
        shared.start_route(None, H264, &|_, _| ready(wifi())).unwrap();
        assert!(shared.hold_stream_forward("serial-1"));
        gate.mark_dead("serial-1", &[41000]);
        assert!(!shared.stream_forward_works("serial-1"));
        assert_eq!(shared.prepare_route("id-a", &usb()), None);
        assert_eq!(opened.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
}
