use super::*;

fn phone(token: &str) -> PairedPhone {
    PairedPhone { id: "phone".into(), name: "Phone".into(), token: token.into(), ips: vec!["192.168.1.20".into()], active_ip: None, cert_sha256: String::new() }
}

fn engine() -> Engine {
    let mut engine = Engine::default();
    engine.configure(Config { id: "desktop".into(), version: "3.6.0".into(), phones: vec![phone("secret")] }, 0.0);
    engine.local = vec!["192.168.1.10".into()];
    engine.peers.get_mut("phone").unwrap().capable = true;
    engine
}

fn nonce(n: u32) -> String { format!("{n:032x}") }
fn source() -> SocketAddr { "192.168.1.20:7483".parse().unwrap() }
fn local() -> IpAddr { "192.168.1.10".parse().unwrap() }

#[derive(Default)]
struct FakeTransport(Vec<Send>);
impl Transport for FakeTransport {
    fn send(&mut self, send: Send) { self.0.push(send); }
}

#[test]
fn fake_clock_visits_each_schedule_phase_and_coalesces_hints() {
    let mut schedule = Schedule::new(0.0);
    assert!(schedule.due(0.0, 0.5));
    assert!(!schedule.due(1.9, 0.5));
    assert!(schedule.due(2.0, 0.5));
    assert!(schedule.due(10.0, 0.5));
    assert_eq!(schedule.next, 15.0);
    assert!(schedule.due(180.0, 0.5));
    assert_eq!(schedule.next, 225.0);
    schedule.hint(181.0);
    assert!(schedule.due(181.0, 0.5));
    schedule.hint(181.1);
    assert!(!schedule.due(181.1, 0.5));
    assert!(schedule.due(183.0, 0.5));
}

#[test]
fn worker_deadlines_follow_probes_and_adapter_scans() {
    assert_eq!(Engine::default().wait_for(100.0, 105.0), Duration::from_secs(5));
    let mut engine = engine();
    assert_eq!(engine.wait_for(0.0, 5.0), Duration::ZERO);
    engine.tick(0.0, || nonce(1));
    assert_eq!(engine.wait_for(0.5, 5.0), Duration::from_millis(1300));
    assert_eq!(engine.wait_for(0.5, 0.75), Duration::from_millis(250));
    assert_eq!(engine.wait_for(2.0, 5.0), Duration::ZERO);
    engine.tick(180.0, || nonce(1));
    assert_eq!(engine.wait_for(180.0, 185.0), Duration::from_secs(5));
}

#[test]
fn idle_socket_waits_for_packets_and_rearms_after_reading() {
    let poller = Arc::new(Poller::new().unwrap());
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_nonblocking(true).unwrap();
    let target = socket.local_addr().unwrap();
    let sockets = Sockets(vec![(target.ip(), socket)], poller);
    // SAFETY: Sockets unregisters the socket before dropping it.
    unsafe { sockets.1.add(&sockets.0[0].1, Event::readable(0)) }.unwrap();
    let (armed, waiting) = std::sync::mpsc::channel();
    let (woke, received) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let mut ready = Events::new();
        for _ in 0..2 {
            armed.send(()).unwrap();
            sockets.wait(&mut ready, Some(Duration::from_secs(5))).unwrap();
            let mut bytes = [0; 16];
            let (len, _) = sockets.0[0].1.recv_from(&mut bytes).unwrap();
            woke.send(bytes[..len].to_vec()).unwrap();
        }
    });
    let sender = UdpSocket::bind("127.0.0.1:0").unwrap();
    for _ in 0..2 {
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(received.recv_timeout(Duration::from_millis(50)).is_err(), "an idle socket woke the worker");
        sender.send_to(b"probe", target).unwrap();
        assert_eq!(received.recv_timeout(Duration::from_secs(5)).unwrap().as_slice(), b"probe");
    }
    worker.join().unwrap();
}

#[test]
fn every_control_change_wakes_the_worker() {
    let poller = Arc::new(Poller::new().unwrap());
    let controls = Arc::new(Controls::default());
    assert!(controls.poller.set(poller.clone()).is_ok());
    let presence = Presence { controls };
    let (armed, waiting) = std::sync::mpsc::channel();
    let (woke, received) = std::sync::mpsc::channel();
    let (begin, proceed) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        let sockets = Sockets(Vec::new(), poller);
        let mut ready = Events::new();
        for change in 0..5 {
            armed.send(()).unwrap();
            if change == 0 { proceed.recv_timeout(Duration::from_secs(5)).unwrap(); }
            sockets.wait(&mut ready, Some(Duration::from_secs(10))).unwrap();
            woke.send(()).unwrap();
        }
    });
    for change in 0..5 {
        waiting.recv_timeout(Duration::from_secs(5)).unwrap();
        match change {
            0 => presence.configure("desktop".into(), "3.6.0".into(), vec![phone("secret")]),
            1 => presence.capability("phone", true),
            2 => presence.hint(),
            3 => presence.checked(&phone("secret"), true),
            _ => presence.stop(),
        }
        if change == 0 { begin.send(()).unwrap(); }
        received.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    worker.join().unwrap();
}

#[test]
fn mac_covers_all_fields_and_never_contains_the_token() {
    let encoded = encode("q", "phone", "desktop", &nonce(1), "3.6.0", &["192.168.1.20".into()], "secret").unwrap();
    assert!(!String::from_utf8_lossy(&encoded).contains("secret"));
    assert!(String::from_utf8_lossy(&encoded).ends_with("4ffb45918a4d12c2148314eb126b1eb4416743880ce41e4453c338836814f1f9"));
    assert!(Packet::parse(&encoded).unwrap().authenticated("secret"));
    assert!(!Packet::parse(&encoded).unwrap().authenticated("other"));
    for (old, new) in [("TP1", "TP2"), ("\nq\n", "\na\n"), ("phone", "other"), ("desktop", "another"), ("3.6.0", "3.7.0"), ("192.168.1.20", "192.168.1.21")] {
        let changed = String::from_utf8(encoded.clone()).unwrap().replace(old, new);
        assert!(!Packet::parse(changed.as_bytes()).is_some_and(|packet| packet.authenticated("secret")));
    }
}

#[test]
fn unsolicited_answers_expiry_and_replays_do_not_prove_reachability() {
    let mut engine = engine();
    let answer = encode("a", "phone", "desktop", &nonce(1), "3.7.0", &[], "secret").unwrap();
    assert!(engine.receive(&answer, source(), local(), 0.0, nonce(2)).1.is_none());
    engine.question("phone", source(), Some(local()), 0.0, nonce(1)).unwrap();
    let event = engine.receive(&answer, source(), local(), 1.0, nonce(2)).1.unwrap();
    assert_eq!(event, PresenceEvent::Reachable { phone_id: "phone".into(), address: "192.168.1.20".into(), addresses: vec![], version: "3.7.0".into() });
    assert!(engine.receive(&answer, source(), local(), 2.0, nonce(2)).1.is_none());
    let request = encode("q", "phone", "desktop", &nonce(4), "3.7.0", &[], "secret").unwrap();
    assert_eq!(engine.receive(&request, source(), local(), 2.0, nonce(5)).0.len(), 1, "a confirmed return path does not start a reply loop");
    engine.question("phone", source(), Some(local()), 2.0, nonce(1)).unwrap();
    assert!(engine.receive(&answer, source(), local(), 12.0, nonce(2)).1.is_none());
}

#[test]
fn request_gets_bounded_answer_and_return_challenge_without_changing_schedule() {
    let mut engine = engine();
    let request = encode("q", "phone", "desktop", &nonce(1), "", &[], "secret").unwrap();
    let mut transport = FakeTransport::default();
    let (sends, event) = engine.receive(&request, source(), local(), 50.0, nonce(2));
    assert!(event.is_none());
    dispatch(&mut transport, sends);
    assert_eq!(transport.0.len(), 2);
    assert!(transport.0.iter().all(|send| send.local == Some(local()) && send.target == source()));
    assert_eq!(engine.peers["phone"].schedule.interacted, 0.0);
    assert!(engine.receive(&request, source(), local(), 52.0, nonce(3)).0.is_empty());
    assert!(engine.receive(&request, source(), local(), 52.0, nonce(3)).1.is_none());
}

#[test]
fn revocation_and_token_rotation_invalidate_pending_and_replay_state() {
    let mut engine = engine();
    engine.question("phone", source(), None, 0.0, nonce(1));
    engine.configure(Config { id: "desktop".into(), version: "3.6.0".into(), phones: vec![phone("new-secret")] }, 1.0);
    assert!(engine.pending.is_empty());
    let old = encode("a", "phone", "desktop", &nonce(1), "3.6.0", &[], "secret").unwrap();
    assert!(engine.receive(&old, source(), local(), 2.0, nonce(2)).1.is_none());
    engine.configure(Config { id: "desktop".into(), version: "3.6.0".into(), phones: vec![] }, 3.0);
    assert!(engine.pending.is_empty());
    assert!(engine.receive(&old, source(), local(), 4.0, nonce(2)).1.is_none());
}

#[test]
fn unknown_and_legacy_capabilities_send_nothing_but_still_allow_authenticated_answers() {
    let mut engine = engine();
    engine.peers.get_mut("phone").unwrap().capable = false;
    assert!(engine.tick(0.0, || nonce(1)).is_empty());
    let request = encode("q", "phone", "desktop", &nonce(1), "", &[], "secret").unwrap();
    assert_eq!(engine.receive(&request, source(), local(), 1.0, nonce(2)).0.len(), 2);
    engine.peers.get_mut("phone").unwrap().capable = true;
    let mut transport = FakeTransport::default();
    dispatch(&mut transport, engine.tick(2.0, || nonce(3)));
    assert_eq!(transport.0.len(), 1);
    assert_eq!(transport.0[0].target, source());
}

#[test]
fn a_working_route_is_kept_fresh_while_other_candidates_rotate() {
    let mut engine = engine();
    let peer = engine.peers.get_mut("phone").unwrap();
    peer.phone.ips = vec!["192.168.1.21".into(), "192.168.1.22".into(), "100.64.1.2".into()];
    peer.confirmed = Some((source(), 180.0));
    let mut sequence = 0;
    let sends = engine.tick(180.0, || { sequence += 1; nonce(sequence) });
    assert_eq!(sends.len(), 2);
    assert!(sends.iter().any(|send| send.target == source()));
    assert!(sends.iter().any(|send| send.target.ip().to_string() == "192.168.1.21"));
}

#[test]
fn credential_revision_discards_queued_and_late_events() {
    let controls = Controls::default();
    controls.revision.store(1, Ordering::Release);
    event(&controls, PresenceEvent::Probe { phone_id: "phone".into() }, 1);
    assert_eq!(controls.events.lock().unwrap().len(), 1);
    controls.revision.store(2, Ordering::Release);
    controls.events.lock().unwrap().clear();
    event(&controls, PresenceEvent::Probe { phone_id: "phone".into() }, 1);
    assert!(controls.events.lock().unwrap().is_empty());
    event(&controls, PresenceEvent::Probe { phone_id: "phone".into() }, 2);
    assert_eq!(controls.events.lock().unwrap().len(), 1);
}

#[test]
fn reconfiguration_keeps_schedule_and_version_differences_are_data() {
    let mut engine = engine();
    engine.peers.get_mut("phone").unwrap().schedule.due(0.0, 0.5);
    engine.configure(Config { id: "desktop".into(), version: "3.7.0".into(), phones: vec![phone("secret")] }, 1.0);
    assert_eq!(engine.peers["phone"].schedule.next, 2.0);
    assert_eq!(engine.peers["phone"].schedule.interacted, 0.0);
    let packet = encode("q", "phone", "desktop", &nonce(1), "", &[], "secret").unwrap();
    assert_eq!(Packet::parse(&packet).unwrap().version, "");
    let packet = encode("q", "phone", "desktop", &nonce(1), "3.8.0-nightly.12", &[], "secret").unwrap();
    assert_eq!(Packet::parse(&packet).unwrap().version, "3.8.0-nightly.12");
}

#[test]
fn bounded_candidates_keep_a_tailscale_route() {
    let ips = presence_addresses(["192.168.1.1", "10.0.0.1", "10.1.0.1", "10.2.0.1", "100.64.0.2"].map(str::to_string));
    assert_eq!(ips.len(), 4);
    assert!(ips.contains(&"100.64.0.2".into()));
}

#[test]
fn socket_candidates_keep_all_adapters_while_packets_keep_four_addresses() {
    let scan = || AdapterAddresses::new(["192.168.1.1", "10.0.0.1", "10.1.0.1", "10.2.0.1", "10.3.0.1", "100.64.0.2"].map(str::to_string));
    let initial = scan();
    assert_eq!(initial.bound.len(), 6);
    assert_eq!(initial.advertised.len(), 4);
    assert!(initial.advertised.contains(&"100.64.0.2".into()));
    assert_eq!(scan().bound, initial.bound, "an unchanged scan does not rebuild sockets or reset the fast schedule");
    let mut changed = initial.bound.clone();
    changed[4] = "10.4.0.1".into();
    assert_ne!(AdapterAddresses::new(changed).bound, initial.bound, "changes beyond the advertised four still rebuild sockets");
}

#[test]
fn malformed_oversized_or_unroutable_packets_are_rejected() {
    assert!(Packet::parse(&vec![b'a'; MAX_PACKET + 1]).is_none());
    assert!(encode("q", "bad\nidentity", "desktop", &nonce(1), "3.6.0", &[], "secret").is_none());
    let bad = encode("q", "phone", "desktop", &nonce(1), "3.6.0", &["127.0.0.1".into()], "secret").unwrap();
    assert!(Packet::parse(&bad).is_none());
}

struct LogLines;

thread_local! {
    static LOG_LINES: std::cell::RefCell<Vec<(log::Level, String)>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl log::Log for LogLines {
    fn enabled(&self, _: &log::Metadata) -> bool { true }
    fn log(&self, record: &log::Record) {
        if record.target() == module_path!().trim_end_matches("::tests") {
            LOG_LINES.with(|lines| lines.borrow_mut().push((record.level(), record.args().to_string())));
        }
    }
    fn flush(&self) {}
}

fn log_lines() -> Vec<String> {
    static LOGGER: std::sync::Once = std::sync::Once::new();
    LOGGER.call_once(|| {
        log::set_logger(&LogLines).unwrap();
        log::set_max_level(log::LevelFilter::Info);
    });
    LOG_LINES.with(|lines| lines.borrow_mut().drain(..).map(|(level, line)| {
        assert_eq!(level, log::Level::Info);
        line
    }).collect())
}

#[test]
fn presence_logs_first_contact_timeout_and_return_without_packet_or_probe_noise() {
    log_lines();
    let mut engine = engine();
    engine.tick(0.0, || nonce(1));
    engine.tick(2.0, || nonce(2));
    assert!(log_lines().is_empty(), "probes and phones never heard from stay quiet");
    let request = |n| encode("q", "phone", "desktop", &nonce(n), "3.7.0", &[], "secret").unwrap();
    engine.receive(&request(3), source(), local(), 3.0, nonce(4));
    assert_eq!(log_lines(), ["Presence: Phone first heard from 192.168.1.20:7483 (phone started the exchange)"]);
    engine.receive(&request(5), source(), local(), 10.0, nonce(6));
    engine.tick(129.9, || nonce(7));
    assert!(log_lines().is_empty(), "fresh traffic extends the timeout without another line");
    engine.tick(130.0, || nonce(8));
    assert_eq!(log_lines(), ["Presence: Phone went quiet; last heard 120.0s ago from 192.168.1.20:7483 (phone started the exchange)"]);
    engine.tick(200.0, || nonce(9));
    assert!(log_lines().is_empty(), "remaining quiet does not repeat the loss");
    let moved = "192.168.1.21:7483".parse().unwrap();
    engine.receive(&request(10), moved, local(), 201.0, nonce(11));
    assert_eq!(log_lines(), ["Presence: Phone heard again from 192.168.1.21:7483 (phone started the exchange)"]);
    engine.receive(&request(12), moved, local(), 202.0, nonce(13));
    assert!(log_lines().is_empty());
}

#[test]
fn only_fresh_authenticated_requests_and_matched_answers_refresh_presence_logs() {
    log_lines();
    let mut engine = engine();
    let answer = encode("a", "phone", "desktop", &nonce(1), "3.7.0", &[], "secret").unwrap();
    engine.receive(&answer, source(), local(), 0.0, nonce(2));
    engine.question("phone", source(), None, 0.0, nonce(1));
    let other = "192.168.1.21:7483".parse().unwrap();
    engine.receive(&answer, other, local(), 1.0, nonce(2));
    assert!(log_lines().is_empty());
    engine.receive(&answer, source(), local(), 1.0, nonce(2));
    assert_eq!(log_lines(), ["Presence: Phone first heard from 192.168.1.20:7483 (desktop started the exchange)"]);
    engine.receive(&answer, source(), local(), 5.0, nonce(2));
    let request = encode("q", "phone", "desktop", &nonce(3), "3.7.0", &[], "wrong-secret").unwrap();
    engine.receive(&request, source(), local(), 10.0, nonce(4));
    engine.question("phone", source(), None, 10.0, nonce(1));
    engine.receive(&answer, source(), local(), 20.0, nonce(2));
    engine.tick(121.0, || nonce(5));
    assert_eq!(log_lines(), ["Presence: Phone went quiet; last heard 120.0s ago from 192.168.1.20:7483 (desktop started the exchange)"]);
    let request = encode("q", "phone", "desktop", &nonce(6), "3.7.0", &[], "secret").unwrap();
    engine.receive(&request, source(), local(), 122.0, nonce(7));
    assert_eq!(log_lines().len(), 1);
    engine.receive(&request, source(), local(), 200.0, nonce(8));
    engine.tick(242.0, || nonce(9));
    assert_eq!(log_lines(), ["Presence: Phone went quiet; last heard 120.0s ago from 192.168.1.20:7483 (phone started the exchange)"]);
}

#[test]
fn unreachable_logs_distinguish_silence_from_a_phone_that_still_sends_requests() {
    log_lines();
    let mut engine = engine();
    engine.checked(&phone("secret"), true, 0.0);
    assert_eq!(log_lines(), ["Phone is unreachable; presence last heard: never since start"]);
    engine.checked(&phone("secret"), true, 1.0);
    assert!(log_lines().is_empty());
    engine.checked(&phone("secret"), false, 2.0);
    let request = encode("q", "phone", "desktop", &nonce(1), "3.7.0", &[], "secret").unwrap();
    let moved = "192.168.1.21:7483".parse().unwrap();
    assert!(engine.receive(&request, moved, local(), 3.0, nonce(2)).1.is_none());
    log_lines();
    engine.checked(&phone("secret"), true, 3.5);
    assert_eq!(log_lines(), ["Phone is unreachable; presence last heard 0.5s ago from 192.168.1.21:7483"]);
    engine.tick(123.0, || nonce(3));
    log_lines();
    engine.checked(&phone("secret"), false, 123.0);
    engine.checked(&phone("secret"), true, 124.0);
    assert_eq!(log_lines(), ["Phone is unreachable; presence last heard 121.0s ago from 192.168.1.21:7483"]);
}

#[test]
fn reconfiguration_keeps_log_state_but_new_credentials_clear_it() {
    log_lines();
    let mut engine = engine();
    let request = |token| encode("q", "phone", "desktop", &nonce(1), "3.7.0", &[], token).unwrap();
    engine.receive(&request("secret"), source(), local(), 1.0, nonce(2));
    engine.checked(&phone("secret"), true, 2.0);
    log_lines();
    let mut renamed = phone("secret");
    renamed.name = "Renamed phone".into();
    engine.configure(Config { id: "desktop".into(), version: "3.7.0".into(), phones: vec![renamed] }, 3.0);
    engine.checked(&phone("secret"), true, 4.0);
    assert!(log_lines().is_empty());
    engine.tick(121.0, || nonce(3));
    assert_eq!(log_lines(), ["Presence: Renamed phone went quiet; last heard 120.0s ago from 192.168.1.20:7483 (phone started the exchange)"]);
    engine.configure(Config { id: "desktop".into(), version: "3.7.0".into(), phones: vec![phone("new-secret")] }, 122.0);
    engine.checked(&phone("secret"), true, 123.0);
    assert!(log_lines().is_empty(), "a check with revoked credentials cannot report the new pairing");
    engine.checked(&phone("new-secret"), true, 123.0);
    assert_eq!(log_lines(), ["Phone is unreachable; presence last heard: never since start"]);
    engine.receive(&request("secret"), source(), local(), 124.0, nonce(4));
    assert!(log_lines().is_empty());
    engine.receive(&request("new-secret"), source(), local(), 125.0, nonce(5));
    assert_eq!(log_lines(), ["Presence: Phone first heard from 192.168.1.20:7483 (phone started the exchange)"]);
}

#[test]
fn a_failure_queued_before_the_wake_callback_still_wakes_and_survives_a_reset() {
    let presence = Presence { controls: Arc::new(Controls::default()) };
    *presence.controls.failure.lock().unwrap() = Some("no poller".into());
    event(&presence.controls, PresenceEvent::Degraded("no poller".into()), 0);
    let woke = Arc::new(AtomicU64::new(0));
    let counter = woke.clone();
    presence.set_wake(Some(Arc::new(move || { counter.fetch_add(1, Ordering::Relaxed); })));
    assert_eq!(woke.load(Ordering::Relaxed), 1);
    presence.configure("desktop".into(), "3.6.0".into(), vec![phone("secret")]);
    assert!(matches!(presence.take_events().as_slice(), [PresenceEvent::Degraded(why)] if why == "no poller"));
}
