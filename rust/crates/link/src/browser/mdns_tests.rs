use super::*;

const NAME: &str = "studio.local";

fn lan() -> Vec<Interface> {
    private_interfaces([("eth0".to_string(), Ipv4Addr::new(192, 168, 1, 20), Ipv4Addr::new(255, 255, 255, 0)),
                        ("docker0".to_string(), Ipv4Addr::new(172, 17, 0, 1), Ipv4Addr::new(255, 255, 0, 0)),
                        ("tailscale0".to_string(), Ipv4Addr::new(100, 90, 1, 2), Ipv4Addr::new(255, 255, 255, 255)),
                        ("wlan0".to_string(), Ipv4Addr::new(9, 9, 9, 9), Ipv4Addr::new(255, 255, 255, 0))])
}

fn from(ip: [u8; 4], port: u16) -> SocketAddr {
    SocketAddr::from((ip, port))
}

#[test]
fn only_private_networks_of_this_computer_count() {
    assert_eq!(lan(), [Interface { address: Ipv4Addr::new(192, 168, 1, 20), netmask: Ipv4Addr::new(255, 255, 255, 0) }]);
}

#[test]
fn a_question_for_the_name_is_answered_with_the_address_on_the_askers_network() {
    let (data, to, out_of) = reply(&query(7, "Studio.local", A), from([192, 168, 1, 33], PORT), NAME, &lan()).unwrap();
    assert_eq!((to, out_of), (from([224, 0, 0, 251], PORT), Ipv4Addr::new(192, 168, 1, 20)));
    let answered = parse(&data).unwrap();
    assert!(answered.response && answered.id == 0 && answered.questions.is_empty());
    let record = &answered.answers[0];
    assert_eq!((record.name.as_str(), record.kind, record.ttl, record.data.as_slice()), (NAME, A, 120, &[192u8, 168, 1, 20][..]));
    assert_eq!(data[data.len() - 4..], [192, 168, 1, 20]);
    assert!(answers_for(&data, from([192, 168, 1, 33], PORT), NAME, &lan()));
}

#[test]
fn an_old_style_resolver_and_a_unicast_question_are_answered_to_the_asker() {
    let asker = from([192, 168, 1, 33], 49152);
    let (data, to, _) = reply(&query(7, NAME, A), asker, NAME, &lan()).unwrap();
    let answered = parse(&data).unwrap();
    assert_eq!((to, answered.id, answered.questions.len(), answered.answers.len()), (asker, 7, 1, 1));
    let mut unicast = query(0, NAME, A);
    let class = unicast.len() - 2;
    unicast[class] |= 0x80;
    let asker = from([192, 168, 1, 33], PORT);
    assert_eq!(reply(&unicast, asker, NAME, &lan()).unwrap().1, asker);
}

#[test]
fn nothing_else_is_answered() {
    let asker = from([192, 168, 1, 33], PORT);
    assert!(reply(&query(0, "other.local", A), asker, NAME, &lan()).is_none(), "another name");
    assert!(reply(&query(0, NAME, 28), asker, NAME, &lan()).is_none(), "only an IPv4 address is given");
    for outside in [[10, 0, 0, 5], [100, 90, 1, 9], [172, 17, 0, 2], [8, 8, 4, 4]] {
        assert!(reply(&query(0, NAME, A), from(outside, PORT), NAME, &lan()).is_none(), "{outside:?}");
    }
    let (answer, ..) = reply(&query(0, NAME, A), asker, NAME, &lan()).unwrap();
    assert!(reply(&answer, asker, NAME, &lan()).is_none(), "an answer is never answered");
}

#[test]
fn broken_messages_are_left_alone() {
    let whole = query(0, NAME, A);
    for cut in 0..whole.len() {
        assert!(parse(&whole[..cut]).is_none_or(|m| m.questions.is_empty()), "{cut}");
    }
    // A name that points at itself
    let mut looped = query(0, NAME, A)[..12].to_vec();
    looped.extend([0xc0, 12, 0, 1, 0, 1]);
    assert!(parse(&looped).is_none());
    assert!(parse(&vec![0; MAX_MESSAGE + 1]).is_none());
    // A record whose length says more than there is
    let mut long = vec![0, 0, 0x84, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, b'a', 0];
    long.extend([0, 1, 0, 1, 0, 0, 0, 9, 0xff, 0xff, 1, 2]);
    assert!(parse(&long).is_none());
}

#[test]
fn it_takes_the_name_only_when_nobody_answers_to_it() {
    assert_eq!(verdict(false, false), State::Answering);
    assert_eq!(verdict(true, false), State::Computer);
    assert_eq!(verdict(false, true), State::Taken);
    assert_eq!(verdict(true, true), State::Taken);
}

#[test]
fn an_answer_counts_only_from_this_network_about_an_address_and_not_as_a_goodbye() {
    let answered = answer(0, NAME, Ipv4Addr::new(192, 168, 1, 33), false);
    let peer = from([192, 168, 1, 33], PORT);
    assert!(answers_for(&answered, peer, NAME, &lan()));
    assert!(!answers_for(&answered, from([8, 8, 4, 4], PORT), NAME, &lan()), "from somewhere else");
    assert!(!answers_for(&answered, from([192, 168, 1, 33], 49152), NAME, &lan()), "not from the mDNS port");
    // The record ends in: class (2), life (4), length (2), address (4)
    let end = answered.len();
    let mut goodbye = answered.clone();
    goodbye[end - 10..end - 6].fill(0);
    assert!(!answers_for(&goodbye, peer, NAME, &lan()), "a goodbye");
    let mut text = answered.clone();
    text[end - 13] = 16;
    assert!(!answers_for(&text, peer, NAME, &lan()), "a TXT record isn't an address");
    let mut chaos = answered;
    chaos[end - 11] = 3;
    assert!(!answers_for(&chaos, peer, NAME, &lan()), "another class");
}

#[test]
fn two_asking_at_once_are_settled_by_the_later_address() {
    let peer = from([192, 168, 1, 33], PORT);
    let theirs = |last| probe(NAME, &[Ipv4Addr::new(192, 168, 1, last)]);
    assert!(outranked(&theirs(33), peer, NAME, &lan()), "theirs is later than .20");
    assert!(!outranked(&theirs(5), peer, NAME, &lan()), "ours is later");
    assert!(!outranked(&theirs(20), peer, NAME, &lan()), "our own, heard back");
    assert!(!outranked(&query(0, NAME, A), peer, NAME, &lan()), "a question that claims nothing");
    assert!(!outranked(&theirs(33), peer, "other.local", &lan()));
    assert_eq!(parse(&theirs(33)).unwrap().questions[0].kind, ANY);
}

#[test]
fn two_on_two_shared_networks_never_both_give_way() {
    let mask = Ipv4Addr::new(255, 255, 255, 0);
    let host = |a: u8, b: u8| [Ipv4Addr::new(192, 168, 1, a), Ipv4Addr::new(192, 168, 2, b)];
    let on = |addresses: [Ipv4Addr; 2]| addresses.map(|address| Interface { address, netmask: mask });
    // Each is the later one on one of the two networks
    let (one, two) = (host(10, 20), host(20, 10));
    let lost = |ours: [Ipv4Addr; 2], theirs: [Ipv4Addr; 2], net: usize| {
        outranked(&probe(NAME, &theirs), SocketAddr::from((theirs[net], PORT)), NAME, &on(ours))
    };
    for net in 0..2 {
        assert_ne!(lost(one, two, net), lost(two, one, net), "network {net}");
    }
    assert_eq!(lost(one, two, 0), lost(one, two, 1), "the same answer on both");
}
