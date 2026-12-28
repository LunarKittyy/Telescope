//! Listens for the services other devices announce on the network (mDNS), for as long as the app runs.
//!
//! The library ends a search for good when names come faster than they're read. A busy moment on the network would then leave the app without new phones
//! until it's restarted, so the search is started again a little later. Its queue of commands is short, and one it has no room for is sent again.

use mdns_sd::{Error, Receiver, ServiceDaemon, ServiceEvent};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::Duration;

/// How long a network that was too busy is left alone.
const PAUSE: Duration = Duration::from_secs(10);
/// How long until a full queue of commands is tried again.
const ROOM_AGAIN: Duration = Duration::from_millis(20);

/// Listens until it's dropped.
pub struct Listening {
    daemon: ServiceDaemon,
    /// Its end wakes the thread out of a pause.
    _alive: Sender<()>,
}

impl Drop for Listening {
    fn drop(&mut self) {
        // Ends the search's channel, which wakes the thread for the last time
        if let Err(Error::Again) = self.daemon.shutdown() {
            let daemon = self.daemon.clone();
            let _ = std::thread::Builder::new().name("lan-close".into()).spawn(move || {
                while let Err(Error::Again) = daemon.shutdown() {
                    std::thread::sleep(ROOM_AGAIN);
                }
            });
        }
    }
}

/// Calls `heard` with everything that happens to a kind of service, and with None when what was heard so far no longer counts. None without multicast.
pub fn listen(service_type: &'static str, heard: impl FnMut(Option<ServiceEvent>) + Send + 'static) -> Option<Listening> {
    let daemon = ServiceDaemon::new().ok()?;
    let events = daemon.browse(service_type).ok()?;
    let (alive, ended) = mpsc::channel();
    let again = {
        let daemon = daemon.clone();
        move || search_again(&ended, PAUSE, || daemon.browse(service_type))
    };
    std::thread::Builder::new().name("lan-listen".into()).spawn(move || follow(events, again, heard)).ok()?;
    Some(Listening { daemon, _alive: alive })
}

/// A new search after a pause, tried until it works. None when nobody listens any more or the library is gone.
fn search_again<T>(ended: &mpsc::Receiver<()>, pause: Duration, mut browse: impl FnMut() -> mdns_sd::Result<T>) -> Option<T> {
    while ended.recv_timeout(pause) == Err(RecvTimeoutError::Timeout) {
        match browse() {
            Ok(events) => return Some(events),
            Err(Error::DaemonShutdown) => return None,
            Err(e) => log::info!("Couldn't search the network again yet: {e}"),
        }
    }
    None
}

/// Passes on what is heard, and goes on with what `again` gives when a search ends, until that is nothing.
fn follow(mut events: Receiver<ServiceEvent>, mut again: impl FnMut() -> Option<Receiver<ServiceEvent>>, mut heard: impl FnMut(Option<ServiceEvent>)) {
    loop {
        while let Ok(event) = events.recv() {
            heard(Some(event));
        }
        let Some(next) = again() else { return };
        log::info!("The search for phones on the network ended by itself, searching again");
        heard(None);
        events = next;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdns_sd::{IfKind, ServiceInfo};
    use std::net::Ipv4Addr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Instant;

    #[test]
    fn a_dropped_listener_ends_its_thread() {
        let (alive, ended) = mpsc::channel::<()>();
        let Some(listening) = listen("_telescope-end._tcp.local.", move |_| { let _ = &alive; }) else { return };
        drop(listening);
        // The thread holds the callback, so its sender goes when the thread does
        assert_eq!(ended.recv_timeout(Duration::from_secs(30)), Err(RecvTimeoutError::Disconnected));
    }

    #[test]
    fn a_new_search_is_tried_until_there_is_room_for_it() {
        let (alive, ended) = mpsc::channel();
        let mut answers = vec![Ok(5), Err(Error::Again), Err(Error::Msg("no".into())), Err(Error::Again)];
        assert_eq!(search_again(&ended, Duration::from_millis(1), || answers.pop().unwrap()), Some(5));
        assert_eq!(search_again(&ended, Duration::from_millis(1), || Err::<(), _>(Error::DaemonShutdown)), None);
        drop(alive);
        assert_eq!(search_again(&ended, PAUSE, || -> mdns_sd::Result<()> { panic!("nobody listens any more") }), None);
    }

    #[test]
    fn a_listener_dropped_while_the_library_is_busy_ends_its_thread_too() {
        for _ in 0..5 {
            let (alive, ended) = mpsc::channel::<()>();
            let Some(listening) = listen("_telescope-busy._tcp.local.", move |_| { let _ = &alive; }) else { return };
            let daemon = listening.daemon.clone();
            // More questions than it answers, from two sides, until the listener is gone
            let stop = AtomicBool::new(false);
            std::thread::scope(|scope| {
                for _ in 0..2 {
                    scope.spawn(|| while !stop.load(Ordering::SeqCst) { let _ = daemon.get_metrics(); });
                }
                until("the queue never filled up", 20, || matches!(daemon.get_metrics(), Err(Error::Again)));
                drop(listening);
                stop.store(true, Ordering::SeqCst);
            });
            assert_eq!(ended.recv_timeout(Duration::from_secs(30)), Err(RecvTimeoutError::Disconnected));
        }
    }

    #[test]
    fn a_search_that_ends_by_itself_starts_again_with_an_empty_list() {
        const KIND: &str = "_telescope-again._tcp.local.";
        let Ok(daemon) = ServiceDaemon::new() else { return };
        // Stopped at once, which leaves a few events and then the end
        let stopped = || {
            let events = daemon.browse(KIND).unwrap();
            daemon.stop_browse(KIND).unwrap();
            events
        };
        let mut searches = vec![stopped()];
        let mut heard = Vec::new();
        follow(stopped(), || searches.pop(), |event| heard.push(event.is_none()));
        assert_eq!(heard.iter().filter(|&&over| over).count(), 1, "{heard:?}");
        assert!(!heard[0] && !heard[heard.len() - 1], "{heard:?}");
        let _ = daemon.shutdown();
    }

    /// A library that only hears and speaks on this computer's own loopback, so nothing goes out on the network.
    fn quiet() -> Option<ServiceDaemon> {
        let daemon = ServiceDaemon::new().ok()?;
        daemon.disable_interface(IfKind::All).ok()?;
        daemon.enable_interface(IfKind::LoopbackV4).ok()?;
        Some(daemon)
    }

    fn count(daemon: &ServiceDaemon, what: &str) -> i64 {
        daemon.get_metrics().ok().and_then(|counts| counts.recv().ok()).and_then(|counts| counts.get(what).copied()).unwrap_or(0)
    }

    fn until(what: &str, seconds: u64, mut done: impl FnMut() -> bool) {
        let started = Instant::now();
        while !done() {
            assert!(started.elapsed() < Duration::from_secs(seconds), "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    const POINTER: u16 = 12;
    const TEXT: u16 = 16;
    const PLACE: u16 = 33;
    const ADDRESS: u16 = 1;
    type Record = (String, u16, Vec<u8>);

    fn name(of: &str) -> Vec<u8> {
        of.trim_end_matches('.').split('.').flat_map(|part| [&[part.len() as u8], part.as_bytes()].concat()).chain([0]).collect()
    }

    fn pointer(kind: &str, instance: &str) -> Record {
        (kind.into(), POINTER, name(instance))
    }

    /// Where an instance is and what it says about itself.
    fn details(instance: &str, host: &str) -> [Record; 3] {
        let place = [&[0, 0, 0, 0, 0x13, 0x88], &name(host)[..]].concat();
        [(instance.into(), PLACE, place), (instance.into(), TEXT, b"\x04id=1".to_vec()), (host.into(), ADDRESS, vec![127, 0, 0, 1])]
    }

    /// Announcements as other devices send them, one message a call.
    struct Others(socket2::Socket);

    impl Others {
        fn new() -> Others {
            let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
            socket.set_multicast_if_v4(&Ipv4Addr::LOCALHOST).unwrap();
            socket.bind(&std::net::SocketAddr::from((Ipv4Addr::LOCALHOST, 0)).into()).unwrap();
            Others(socket)
        }

        fn say(&self, records: &[Record]) {
            self.say_for(records, 4500);
        }

        /// For so many seconds, 0 to say goodbye.
        fn say_for(&self, records: &[Record], seconds: u32) {
            let mut message = [0, 0, 0x84, 0, 0, 0, 0, records.len() as u8, 0, 0, 0, 0].to_vec();
            for (of, what, data) in records {
                message.extend(name(of));
                // Only a pointer is shared by several devices
                let class: u16 = if *what == POINTER { 1 } else { 0x8001 };
                message.extend([what.to_be_bytes(), class.to_be_bytes()].concat());
                message.extend(seconds.to_be_bytes());
                message.extend((data.len() as u16).to_be_bytes());
                message.extend(data);
            }
            let group = std::net::SocketAddr::from((Ipv4Addr::new(224, 0, 0, 251), 5353)).into();
            // Windows calls the network unreachable for a moment now and then
            until("can't send on the loopback", 20, || self.0.send_to(&message, &group).is_ok());
            // As fast as a big network, and slow enough for a busy computer to hear all of it
            std::thread::sleep(Duration::from_micros(300));
        }
    }

    fn resolved(events: &Receiver<ServiceEvent>, instance: &str, wait: Duration) -> bool {
        let by = Instant::now() + wait;
        while let Ok(event) = events.recv_deadline(by) {
            if matches!(&event, ServiceEvent::ServiceResolved(info) if info.get_fullname() == instance) {
                return true;
            }
        }
        false
    }

    /// Says it until the instance is found, since a busy computer loses messages.
    fn found(others: &Others, records: &[Record], events: &Receiver<ServiceEvent>, instance: &str) -> bool {
        (0..40).any(|_| {
            others.say(records);
            resolved(events, instance, Duration::from_millis(500))
        })
    }

    #[test]
    fn a_phone_on_a_network_full_of_other_devices_is_found() {
        const KIND: &str = "_telescope-crowd._tcp.local.";
        let Some(search) = quiet() else { return };
        let (events, others) = (search.browse(KIND).unwrap(), Others::new());
        let crowd = |from: usize| {
            for n in from..from + 1000 {
                others.say(&details(&format!("printer {n}._ipp._tcp.local."), &format!("printer-{n}.local.")));
            }
        };
        let phone = |n: usize| (format!("phone {n}.{KIND}"), format!("phone-{n}.local."));
        crowd(0);
        until("hears nothing on the loopback", 20, || count(&search, "cached-srv") > 0);
        let (first, host) = phone(1);
        assert!(found(&others, &[&[pointer(KIND, &first)], &details(&first, &host)[..]].concat(), &events, &first), "not found behind 1000 others");
        crowd(1000);
        // Its address comes first and where it leads to last, with others in between
        let (second, host) = phone(2);
        let [place, text, address] = details(&second, &host);
        for _ in 0..3 {
            others.say(std::slice::from_ref(&address));
            others.say(&[place.clone(), text.clone()]);
        }
        for n in 0..50 {
            others.say(&details(&format!("late {n}._ipp._tcp.local."), &format!("late-{n}.local.")));
        }
        assert!(found(&others, &[pointer(KIND, &second)], &events, &second), "not found when its address came first");
        crowd(2000);
        // Nothing of the first one was pushed out: a new address for it is a change that is told
        assert!(found(&others, &[(phone(1).1, ADDRESS, vec![127, 0, 0, 2])], &events, &first), "forgotten because of others");
        assert!(count(&search, "cached-srv") <= 800 && count(&search, "cached-addr") <= 800);
        let _ = search.shutdown();
    }

    #[test]
    fn a_phone_is_found_after_many_other_kinds_of_service() {
        const KIND: &str = "_telescope-kinds._tcp.local.";
        let Some(search) = quiet() else { return };
        let others = Others::new();
        // Heard while something else was searched for
        let _other = search.browse("_telescope-first._tcp.local.").unwrap();
        let mut kinds = vec![pointer("_telescope-first._tcp.local.", "one._telescope-first._tcp.local.")];
        kinds.extend((0..40).map(|n| pointer(&format!("_kind{n}._tcp.local."), &format!("thing._kind{n}._tcp.local."))));
        until("hears nothing on the loopback", 20, || {
            others.say(&kinds);
            count(&search, "cached-ptr") > 0
        });
        let events = search.browse(KIND).unwrap();
        until("not searching", 20, || matches!(events.try_recv(), Ok(ServiceEvent::SearchStarted(_))));
        let phone = format!("phone.{KIND}");
        assert!(found(&others, &[&[pointer(KIND, &phone)], &details(&phone, "phone-kinds.local.")[..]].concat(), &events, &phone));
        let _ = search.shutdown();
    }

    #[test]
    fn a_phone_is_found_among_names_that_dont_answer_any_more() {
        const KIND: &str = "_telescope-gone._tcp.local.";
        let (Some(search), Some(phone)) = (quiet(), quiet()) else { return };
        let (events, others) = (search.browse(KIND).unwrap(), Others::new());
        until("never filled up", 20, || {
            for n in 0..450 {
                others.say(&[pointer(KIND, &format!("gone {n}.{KIND}"))]);
            }
            count(&search, "cached-ptr") >= 400
        });
        let mut service = ServiceInfo::new(KIND, "here", "telescope-here.local.", "127.0.0.1", 5000, None).unwrap();
        service.set_requires_probe(false);
        phone.register(service).unwrap();
        assert!(resolved(&events, &format!("here.{KIND}"), Duration::from_secs(30)));
        let _ = phone.shutdown();
        let _ = search.shutdown();
    }

    #[test]
    fn a_search_keeps_a_limited_number_of_names_and_has_room_again() {
        const KIND: &str = "_telescope-many._tcp.local.";
        let Some(search) = quiet() else { return };
        let (_events, others) = (search.browse(KIND).unwrap(), Others::new());
        // Each is said until it was heard, since a busy computer loses messages
        let all = |seconds: u32| (0..450).for_each(|n| others.say_for(&[pointer(KIND, &format!("phone {n}.{KIND}"))], seconds));
        until("never filled up", 20, || {
            all(4500);
            count(&search, "cached-ptr") >= 400
        });
        std::thread::sleep(Duration::from_millis(500));
        assert_eq!(count(&search, "cached-ptr"), 400);
        until("still full", 40, || {
            all(0);
            // One that said goodbye goes a second later
            (0..30).any(|_| {
                std::thread::sleep(Duration::from_millis(100));
                count(&search, "cached-ptr") == 0
            })
        });
        let _ = search.shutdown();
    }
}
