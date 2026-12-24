//! Pairing over the network: Add on a phone found by its announcement sends it a request and both screens show a six-digit
//! code. The person clicks Codes match here and taps Accept on the phone. The phone's PairRequests.kt is the other half.
//!
//! The code works like Bluetooth's numeric comparison. This computer commits to its nonce, the phone answers with its own, then
//! this computer reveals its nonce. The code covers both nonces, the token's hash and the certificate this computer saw. A
//! machine in the middle has to show this computer another certificate. Neither side's nonce can be picked after seeing the
//! other's. Its two halves show the same code by a one in a million chance. The token itself only goes out with Codes match,
//! to the certificate the code covers. Nothing is saved on either side until both people confirmed.

use crate::https::{self, Error, PhoneAuth, Request};
use crate::phones::UsbTunnels;
use crate::session_client::SESSION_PROTOCOL;
use crate::util;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use telescope_core::i18n::{tr, Fields};
use telescope_core::link::{FoundPhone, NetworkPairing, PairAnswer, PairRefused, UsbHello};
use telescope_core::source::PairedPhone;

/// The phone's session port, where it takes pair requests.
const PORT: u16 = 7480;
const STEP_TIMEOUT: Duration = Duration::from_secs(5);
/// The phone holds a wait open for up to 15 s.
const WAIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Before asking again after an error, which can come at once.
const RETRY_PAUSE: Duration = Duration::from_secs(1);
/// How long the dialog waits for an answer before it gives up, a little past the phone's own 60 s.
pub const ANSWER_LIMIT: Duration = Duration::from_secs(70);

/// What this computer sends first: its nonce stays hidden until the phone has sent its own.
pub fn commit(nonce: &str) -> String {
    util::sha256_hex(format!("telescope-pair-commit-v1\n{nonce}").as_bytes())
}

/// The six digits both screens show.
pub fn code(cert_sha256: &str, phone_id: &str, computer_id: &str, token_sha256: &str, computer_nonce: &str, phone_nonce: &str) -> String {
    let text = format!("telescope-pair-code-v1\n{cert_sha256}\n{phone_id}\n{computer_id}\n{token_sha256}\n{computer_nonce}\n{phone_nonce}");
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    let first: [u8; 8] = digest.as_ref()[..8].try_into().expect("a SHA-256 has 32 bytes");
    format!("{:06}", u64::from_be_bytes(first) % 1_000_000)
}

/// "123 456": two halves are easier to compare at a glance.
pub fn shown(code: &str) -> String {
    if code.len() == 6 { format!("{} {}", &code[..3], &code[3..]) } else { code.to_string() }
}

fn is_nonce(value: &str) -> bool {
    value.len() == 32 && value.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// How the requests reach the phone: its hello over TLS with any certificate (and which one it was), then POSTs pinned to it.
pub trait PairWire: Send + Sync {
    fn hello(&self) -> Result<(Value, String), Error>;
    fn post(&self, path: &str, body: &Value, timeout: Duration) -> Result<Value, Error>;
}

/// The real phone at an address, or at the end of the direct cable link.
struct HttpsWire {
    base: String,
    pin: std::sync::Mutex<String>,
}

/// The session port over the cable, held until the pairing is over.
pub struct CableForward {
    tunnels: Arc<UsbTunnels>,
    serial: String,
    local: u16,
}

impl CableForward {
    pub fn open(tunnels: Arc<UsbTunnels>, serial: &str) -> Option<CableForward> {
        let local = tunnels.acquire(serial, PORT)?;
        Some(CableForward { tunnels, serial: serial.to_string(), local })
    }
}

impl Drop for CableForward {
    fn drop(&mut self) {
        self.tunnels.release(&self.serial, PORT);
    }
}

struct CableWire {
    https: HttpsWire,
    _forward: CableForward,
}

impl PairWire for CableWire {
    fn hello(&self) -> Result<(Value, String), Error> {
        self.https.hello()
    }

    fn post(&self, path: &str, body: &Value, timeout: Duration) -> Result<Value, Error> {
        self.https.post(path, body, timeout)
    }
}

impl PairWire for HttpsWire {
    fn hello(&self) -> Result<(Value, String), Error> {
        let mut resp = PhoneAuth::look_unpinned(&format!("{}/v1/hello", self.base), STEP_TIMEOUT)?;
        let cert = resp.peer_sha256.clone().filter(|c| https::is_fingerprint(c)).ok_or(Error::PinMismatch)?;
        *self.pin.lock().unwrap() = cert.clone();
        Ok((resp.json()?, cert))
    }

    fn post(&self, path: &str, body: &Value, timeout: Duration) -> Result<Value, Error> {
        let url = format!("{}{path}", self.base);
        let body = body.to_string();
        let auth = PhoneAuth::new("", &self.pin.lock().unwrap());
        auth.json(Request::post(&url, body.as_bytes(), timeout).without_token())
    }
}

/// A request the phone took, with its code showing on the phone.
pub struct Asked {
    wire: Box<dyn PairWire>,
    session: String,
    code: String,
    phone: PairedPhone,
    /// Over the cable: whether it's still there. A network drops and comes back, an unplugged phone has forgotten the request.
    there: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl NetworkPairing for Asked {
    fn code(&self) -> String {
        self.code.clone()
    }

    fn confirm(&self) -> bool {
        let sent = self.wire.post("/v1/pair/confirm", &json!({"session": self.session, "token": self.phone.token}), STEP_TIMEOUT);
        sent.is_ok_and(|answer| answer["ok"].as_bool() == Some(true))
    }

    fn wait(&self) -> PairAnswer {
        match self.wire.post("/v1/pair/wait", &json!({"session": self.session}), WAIT_TIMEOUT) {
            Ok(answer) => match answer["state"].as_str().unwrap_or_default() {
                "pending" => PairAnswer::Pending,
                "accepted" => PairAnswer::Accepted { phone: self.phone.clone() },
                "declined" => PairAnswer::Declined,
                "expired" => PairAnswer::Expired,
                "cancelled" => PairAnswer::Cancelled,
                _ => PairAnswer::Failed,
            },
            // A dropped connection is asked again; the dialog's own limit ends a phone that's gone for good
            Err(Error::Http(_)) => PairAnswer::Failed,
            Err(_) if self.there.as_ref().is_some_and(|there| !there()) => PairAnswer::Failed,
            Err(_) => {
                std::thread::sleep(RETRY_PAUSE);
                PairAnswer::Pending
            }
        }
    }

    fn cancel(&self) {
        let _ = self.wire.post("/v1/pair/cancel", &json!({"session": self.session}), STEP_TIMEOUT);
    }
}

fn refused_by(e: &Error) -> PairRefused {
    match (e, e.status()) {
        (_, Some(403)) => PairRefused::LocalOnly,
        // The phone is there but nothing listens: its app isn't open
        (Error::Io(io), _) if io.kind() == std::io::ErrorKind::ConnectionRefused => PairRefused::Unavailable,
        _ => PairRefused::Unreachable,
    }
}

/// This computer as it introduces itself, with the token it has from a pairing before.
pub struct Us<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub saved_token: Option<String>,
}

/// Asks the phone at this address to pair: hello, request, reveal. The request ends here when anything doesn't add up.
pub fn ask(phone: &FoundPhone, us: &Us, addresses: &[String]) -> Result<Asked, PairRefused> {
    let wire = HttpsWire { base: format!("https://{}:{PORT}", phone.address), pin: std::sync::Mutex::default() };
    ask_over(Box::new(wire), phone, us, addresses)
}

pub fn ask_over(wire: Box<dyn PairWire>, phone: &FoundPhone, us: &Us, addresses: &[String]) -> Result<Asked, PairRefused> {
    let (hello, cert) = wire.hello().map_err(|e| refused_by(&e))?;
    // Another phone at that address now: the announcement was stale
    if hello["phoneId"].as_str() != Some(phone.id.as_str()) {
        return Err(PairRefused::Unreachable);
    }
    match hello["protocol"].as_i64().unwrap_or_default().cmp(&SESSION_PROTOCOL) {
        std::cmp::Ordering::Less => return Err(PairRefused::Outdated),
        std::cmp::Ordering::Greater => return Err(PairRefused::Newer),
        std::cmp::Ordering::Equal => {}
    }
    let name = util::clean_name(hello["phoneName"].as_str().unwrap_or_default());
    let token = util::token_urlsafe(32);
    let ours = util::random_hex(16);
    let listed: Vec<&str> = addresses.iter().map(String::as_str).filter(|a| crate::net::valid_ipv4(a)).take(4).collect();
    // Only the token's hash goes now: the token itself waits for Codes match
    let token_sha256 = util::sha256_hex(token.as_bytes());
    let mut request = json!({"computer_id": us.id, "computer_name": us.name, "token_sha256": token_sha256,
                             "addresses": listed.join(","), "commit": commit(&ours)});
    if let Some(old) = &us.saved_token {
        request["proof"] = json!(util::same_pairing_proof(old, &phone.id, &cert, us.id, &token_sha256));
    }
    let opened = wire.post("/v1/pair/request", &request, STEP_TIMEOUT).map_err(|e| refused_by(&e))?;
    if opened["ok"].as_bool() != Some(true) {
        return Err(match opened["error"].as_str().unwrap_or_default() {
            "unavailable" => PairRefused::Unavailable,
            "wait" => PairRefused::Wait(opened["seconds"].as_u64().unwrap_or(10).clamp(1, 600) as u32),
            _ => PairRefused::Unreachable,
        });
    }
    let session = opened["session"].as_str().unwrap_or_default().to_string();
    let theirs = opened["nonce"].as_str().unwrap_or_default().to_string();
    if session.is_empty() || session.len() > 64 || !is_nonce(&theirs) {
        return Err(PairRefused::Unreachable);
    }
    // Only now, with the phone's nonce in hand, does ours go out
    let revealed = wire.post("/v1/pair/reveal", &json!({"session": session, "nonce": ours}), STEP_TIMEOUT).map_err(|e| refused_by(&e))?;
    if revealed["ok"].as_bool() != Some(true) {
        return Err(PairRefused::Unreachable);
    }
    let code = code(&cert, &phone.id, us.id, &token_sha256, &ours, &theirs);
    let phone = PairedPhone { id: phone.id.clone(), name: if name.is_empty() { phone.name.clone() } else { name }, token,
                              ips: vec![phone.address.clone()], active_ip: Some(phone.address.clone()), cert_sha256: cert };
    Ok(Asked { wire, session, code, phone, there: None })
}

/// The same for the phone at the other end of the direct cable link, which said this hello. It's saved without an address.
pub fn ask_over_cable(forward: CableForward, hello: &UsbHello, us: &Us, there: Box<dyn Fn() -> bool + Send + Sync>)
                      -> Result<Asked, PairRefused> {
    let wire = CableWire { https: HttpsWire { base: format!("https://127.0.0.1:{}", forward.local), pin: std::sync::Mutex::default() }, _forward: forward };
    let addresses: Vec<String> = crate::net::pairing_addresses().into_iter().map(|a| a.ip).collect();
    over_cable(Box::new(wire), hello, us, &addresses, there)
}

fn over_cable(wire: Box<dyn PairWire>, hello: &UsbHello, us: &Us, addresses: &[String],
              there: Box<dyn Fn() -> bool + Send + Sync>) -> Result<Asked, PairRefused> {
    let phone = FoundPhone { id: hello.phone_id.clone(), name: hello.name.clone(), address: String::new() };
    let mut asked = ask_over(wire, &phone, us, addresses)?;
    if asked.phone.cert_sha256 != hello.cert_sha256 {
        asked.cancel();
        return Err(PairRefused::Unreachable);
    }
    (asked.phone.ips, asked.phone.active_ip, asked.there) = (Vec::new(), None, Some(there));
    Ok(asked)
}

/// Where the dialog stands with one phone found on the network.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    /// The request is on its way.
    Asking,
    /// The phone took it: the code shows on both screens until the person answers on both. confirmed: Codes match was clicked here.
    Showing { code: String, since: f64, confirmed: bool },
    Paired,
    Refused(PairRefused),
    Ended(PairAnswer),
    /// Nobody answered within ANSWER_LIMIT.
    TimedOut,
}

/// One Add on a found phone, from the request to the answer. `try_id` ties what threads post back to this try.
#[derive(Clone, Debug, PartialEq)]
pub struct Flow {
    pub phone: FoundPhone,
    pub try_id: u64,
    pub step: Step,
}

/// What the dialog shows for a step: the code (or ""), a status line, its kind ("", "ok", "warn", "err"), whether Codes match
/// is offered and whether Try again is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct View {
    pub code: String,
    pub status: String,
    pub kind: &'static str,
    pub confirm: bool,
    pub retry: bool,
}

impl Flow {
    pub fn new(phone: FoundPhone, try_id: u64) -> Flow {
        Flow { phone, try_id, step: Step::Asking }
    }

    /// The phone's answer to the request: true when the code now shows and the answer is worth waiting for.
    pub fn asked(&mut self, try_id: u64, result: Result<String, PairRefused>, now: f64) -> bool {
        if try_id != self.try_id || self.step != Step::Asking {
            return false;
        }
        match result {
            Ok(code) => {
                self.step = Step::Showing { code, since: now, confirmed: false };
                true
            }
            Err(why) => {
                self.step = Step::Refused(why);
                false
            }
        }
    }

    /// Codes match was clicked for this try: true when the token should go out now.
    pub fn confirmed(&mut self, try_id: u64) -> bool {
        match &mut self.step {
            Step::Showing { confirmed, .. } if try_id == self.try_id && !*confirmed => {
                *confirmed = true;
                true
            }
            _ => false,
        }
    }

    /// An answer from the phone; the phone to save when it was Accept after Codes match here. Pending changes nothing,
    /// unless the wait has run out.
    pub fn answered(&mut self, try_id: u64, answer: PairAnswer, now: f64) -> Option<PairedPhone> {
        let Step::Showing { since, confirmed, .. } = self.step else { return None };
        if try_id != self.try_id {
            return None;
        }
        match answer {
            PairAnswer::Pending if now - since >= ANSWER_LIMIT.as_secs_f64() => self.step = Step::TimedOut,
            PairAnswer::Pending => {}
            // The real phone can't say accepted before it has the token: whatever does isn't it
            PairAnswer::Accepted { .. } if !confirmed => self.step = Step::Ended(PairAnswer::Failed),
            PairAnswer::Accepted { phone } => {
                self.step = Step::Paired;
                return Some(phone);
            }
            other => self.step = Step::Ended(other),
        }
        None
    }

    /// Still waiting on the phone: Cancel has to tell it.
    pub fn waiting(&self) -> bool {
        matches!(self.step, Step::Showing { .. })
    }

    pub fn view(&self) -> View {
        let name = &self.phone.name;
        let says = |status: String, kind: &'static str, retry: bool| View { code: String::new(), status, kind, confirm: false, retry };
        match &self.step {
            Step::Asking => says(tr("Asking {phone}…").field("phone", name), "", false),
            Step::Showing { code, confirmed: false, .. } => View { code: shown(code), kind: "", confirm: true, retry: false,
                status: tr("Check the code on {phone}, then click Codes match.").field("phone", name) },
            Step::Showing { code, confirmed: true, .. } => View { code: shown(code), kind: "", confirm: false, retry: false,
                status: tr("Tap Accept on {phone} to finish.").field("phone", name) },
            Step::Paired => says(String::new(), "ok", false),
            Step::Refused(PairRefused::Unavailable) => says(tr("{phone} isn't taking requests. Is Telescope open?").field("phone", name), "warn", true),
            Step::Refused(PairRefused::Wait(seconds)) => says(tr("{phone} takes new requests again in {seconds} s.")
                .field("phone", name).field("seconds", seconds), "warn", true),
            Step::Refused(PairRefused::LocalOnly) => says(tr("{phone} has Local only on. Pair it over USB or scan the code.").field("phone", name), "warn", false),
            Step::Refused(PairRefused::Newer) => says(tr("Telescope on {phone} is newer than this one. Update Telescope on this computer.").field("phone", name), "warn", false),
            Step::Refused(PairRefused::Outdated) => says(tr("Update the Telescope app on {phone} to pair over the network.").field("phone", name), "warn", false),
            Step::Refused(PairRefused::Unreachable) => says(tr("Couldn't reach {phone}.").field("phone", name), "err", true),
            Step::Ended(PairAnswer::Declined) => says(tr("{phone} declined.").field("phone", name), "err", true),
            Step::Ended(PairAnswer::Expired) | Step::TimedOut => says(tr("{phone} didn't answer.").field("phone", name), "err", true),
            Step::Ended(PairAnswer::Cancelled) => says(tr("Telescope on {phone} closed before an answer.").field("phone", name), "err", true),
            Step::Ended(_) => says(tr("Pairing with {phone} didn't work.").field("phone", name), "err", true),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    const CERT: &str = "abababababababababababababababababababababababababababababababab";
    const NONCE: &str = "0123456789abcdef0123456789abcdef";

    #[test]
    fn the_code_is_the_same_digits_the_phone_works_out() {
        // The vector PairRequestsTest.kt checks too
        let token_sha256 = util::sha256_hex(b"token-0123456789abcdef");
        assert_eq!(code(CERT, "phone-1", "computer-1", &token_sha256, NONCE, "fedcba9876543210fedcba9876543210"), "435970");
        assert_eq!(commit(NONCE), "ca8e35833321dd36b2bbb6637d2d379ae0048cf930983d87c4e8d5fe5813ad0a");
        assert_eq!(shown("435970"), "435 970");
    }

    #[test]
    fn a_phone_with_its_app_closed_refuses_the_connection() {
        let refused = Error::Io(std::io::Error::from(std::io::ErrorKind::ConnectionRefused));
        assert_eq!(refused_by(&refused), PairRefused::Unavailable, "the phone is there with nothing listening");
        assert_eq!(refused_by(&Error::Io(std::io::Error::from(std::io::ErrorKind::TimedOut))), PairRefused::Unreachable);
        assert_eq!(refused_by(&Error::Http(403)), PairRefused::LocalOnly);
    }

    #[test]
    fn every_input_changes_the_code() {
        let base = code(CERT, "p", "c", "t", NONCE, NONCE);
        let other_cert = "cd".repeat(32);
        for changed in [code(&other_cert, "p", "c", "t", NONCE, NONCE), code(CERT, "q", "c", "t", NONCE, NONCE), code(CERT, "p", "d", "t", NONCE, NONCE),
                        code(CERT, "p", "c", "u", NONCE, NONCE), code(CERT, "p", "c", "t", &"f".repeat(32), NONCE), code(CERT, "p", "c", "t", NONCE, &"f".repeat(32))] {
            assert_ne!(base, changed);
        }
    }

    /// A phone that keeps the protocol, recording what it was sent. Its own code is worked out the phone's way.
    struct FakePhone {
        protocol: i64,
        cert: String,
        id: String,
        refuse: Option<&'static str>,
        nonce: String,
        sent: Mutex<Vec<(String, Value)>>,
        phone_code: Mutex<Option<String>>,
        answers: Mutex<VecDeque<&'static str>>,
    }

    fn fake(id: &str, refuse: Option<&'static str>) -> Arc<FakePhone> {
        Arc::new(FakePhone { protocol: SESSION_PROTOCOL, cert: CERT.into(), id: id.into(), refuse, nonce: "f".repeat(32), sent: Mutex::default(),
                             phone_code: Mutex::default(), answers: Mutex::new(VecDeque::from(["pending", "accepted"])) })
    }

    /// The fake phone, reached with a certificate: the phone's own, or a machine in the middle's.
    struct Wire(Arc<FakePhone>, String);

    impl PairWire for Wire {
        fn hello(&self) -> Result<(Value, String), Error> {
            Ok((json!({"phoneId": self.0.id, "phoneName": "Pixel 8", "protocol": self.0.protocol}), self.1.clone()))
        }

        fn post(&self, path: &str, body: &Value, _timeout: Duration) -> Result<Value, Error> {
            let phone = &self.0;
            phone.sent.lock().unwrap().push((path.to_string(), body.clone()));
            Ok(match path {
                "/v1/pair/request" => match phone.refuse {
                    Some(error) => json!({"ok": false, "error": error, "seconds": 7}),
                    None => json!({"ok": true, "session": "s1", "nonce": phone.nonce}),
                },
                "/v1/pair/reveal" => {
                    let request = phone.sent.lock().unwrap()[0].1.clone();
                    let theirs = body["nonce"].as_str().unwrap();
                    assert_eq!(commit(theirs), request["commit"].as_str().unwrap(), "the reveal matches the commitment");
                    assert!(request.get("token").is_none(), "the token itself waits for Codes match");
                    *phone.phone_code.lock().unwrap() = Some(code(&phone.cert, &phone.id, request["computer_id"].as_str().unwrap(),
                                                                  request["token_sha256"].as_str().unwrap(), theirs, &phone.nonce));
                    json!({"ok": true})
                }
                "/v1/pair/confirm" => {
                    let request = phone.sent.lock().unwrap()[0].1.clone();
                    let matches = util::sha256_hex(body["token"].as_str().unwrap().as_bytes()) == request["token_sha256"].as_str().unwrap();
                    json!({"ok": matches})
                }
                "/v1/pair/wait" => json!({"ok": true, "state": phone.answers.lock().unwrap().pop_front().unwrap_or("pending")}),
                _ => json!({"ok": true}),
            })
        }
    }

    fn found() -> FoundPhone {
        FoundPhone { id: "phone-1".into(), name: "Pixel".into(), address: "192.168.1.40".into() }
    }

    fn us(saved_token: Option<&str>) -> Us<'static> {
        Us { id: "computer-1", name: "Desk", saved_token: saved_token.map(str::to_string) }
    }

    #[test]
    fn a_phone_saved_already_gets_a_proof_made_with_its_token() {
        let request_with = |saved| {
            let phone = fake("phone-1", None);
            ask_over(Box::new(Wire(phone.clone(), CERT.into())), &found(), &us(saved), &[]).unwrap();
            let sent = phone.sent.lock().unwrap();
            sent[0].1.clone()
        };
        let request = request_with(Some("old-token"));
        let new = request["token_sha256"].as_str().unwrap();
        assert_eq!(request["proof"], util::same_pairing_proof("old-token", "phone-1", CERT, "computer-1", new));
        assert!(!request.to_string().contains("old-token"));
        assert!(request_with(None).get("proof").is_none());
    }

    #[test]
    fn both_screens_show_the_same_code_and_accept_gives_the_pinned_phone() {
        let phone = fake("phone-1", None);
        let asked = ask_over(Box::new(Wire(phone.clone(), CERT.into())), &found(), &us(None), &["192.168.1.2".into(), "bogus".into()]).unwrap();
        assert_eq!(Some(asked.code()), *phone.phone_code.lock().unwrap());
        let sent = phone.sent.lock().unwrap().clone();
        assert_eq!(sent.iter().map(|(p, _)| p.as_str()).collect::<Vec<_>>(), ["/v1/pair/request", "/v1/pair/reveal"]);
        assert_eq!(sent[0].1["addresses"], "192.168.1.2");
        let nonce = sent[1].1["nonce"].as_str().unwrap();
        assert!(!sent[0].1.to_string().contains(nonce), "the nonce stays hidden until the phone's is in");
        assert_eq!(asked.wait(), PairAnswer::Pending);
        assert!(asked.confirm(), "Codes match sends the token the request committed to");
        let confirm = phone.sent.lock().unwrap().last().unwrap().1.clone();
        let PairAnswer::Accepted { phone: paired } = asked.wait() else { panic!("not accepted") };
        assert_eq!((paired.id.as_str(), paired.name.as_str(), paired.cert_sha256.as_str()), ("phone-1", "Pixel 8", CERT));
        assert_eq!(paired.active_ip.as_deref(), Some("192.168.1.40"));
        assert_eq!(paired.token, confirm["token"].as_str().unwrap());
        assert_eq!(util::sha256_hex(paired.token.as_bytes()), sent[0].1["token_sha256"].as_str().unwrap());
    }

    #[test]
    fn over_the_cable_the_phone_that_said_hello_is_saved_without_an_address() {
        let hello = UsbHello { phone_id: "phone-1".into(), name: "Pixel 8".into(), pairable: true, cert_sha256: CERT.into(), protocol: SESSION_PROTOCOL };
        let phone = fake("phone-1", None);
        let there = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let plugged = there.clone();
        let asked = over_cable(Box::new(Wire(phone.clone(), CERT.into())), &hello, &us(None), &[],
                               Box::new(move || plugged.load(std::sync::atomic::Ordering::SeqCst))).unwrap();
        assert!(asked.confirm());
        *phone.answers.lock().unwrap() = ["accepted"].into();
        let PairAnswer::Accepted { phone: paired } = asked.wait() else { panic!("not accepted") };
        assert_eq!((paired.ips.len(), paired.active_ip, paired.cert_sha256.as_str()), (0, None, CERT));
        // Another phone took its place on the link between the hello and the request
        let swapped = fake("phone-1", None);
        let other = over_cable(Box::new(Wire(swapped.clone(), "cd".repeat(32))), &hello, &us(None), &[], Box::new(|| true));
        assert_eq!(other.err(), Some(PairRefused::Unreachable));
        assert_eq!(swapped.sent.lock().unwrap().last().unwrap().0, "/v1/pair/cancel");
    }

    #[test]
    fn a_phone_that_went_away_is_asked_again_without_a_rush_and_unplugging_ends_the_wait() {
        struct Gone;
        impl PairWire for Gone {
            fn hello(&self) -> Result<(Value, String), Error> {
                Err(Error::PinMismatch)
            }
            fn post(&self, _: &str, _: &Value, _: Duration) -> Result<Value, Error> {
                Err(Error::Io(std::io::ErrorKind::ConnectionReset.into()))
            }
        }
        let asked = |there: bool| Asked { wire: Box::new(Gone), session: "s".into(), code: "1".into(), there: Some(Box::new(move || there)),
            phone: PairedPhone { id: "p".into(), name: "P".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: CERT.into() } };
        let started = std::time::Instant::now();
        assert_eq!(asked(true).wait(), PairAnswer::Pending, "one dropped connection is asked again");
        assert!(started.elapsed() >= RETRY_PAUSE, "the next try would come at once");
        assert_eq!(asked(false).wait(), PairAnswer::Failed);
    }

    #[test]
    fn a_machine_in_the_middle_shows_another_code() {
        // It passes everything on but has to show this computer its own certificate
        let phone = fake("phone-1", None);
        let asked = ask_over(Box::new(Wire(phone.clone(), "cd".repeat(32))), &found(), &us(None), &[]).unwrap();
        assert_ne!(Some(asked.code()), *phone.phone_code.lock().unwrap());
    }

    #[test]
    fn a_refusal_says_why_and_reveals_nothing() {
        for (error, why) in [("unavailable", PairRefused::Unavailable), ("wait", PairRefused::Wait(7)), ("odd", PairRefused::Unreachable)] {
            let phone = fake("phone-1", Some(error));
            assert_eq!(ask_over(Box::new(Wire(phone.clone(), CERT.into())), &found(), &us(None), &[]).err(), Some(why));
            assert_eq!(phone.sent.lock().unwrap().len(), 1);
        }
    }

    #[test]
    fn a_phone_on_another_version_is_not_asked_and_says_which_side_to_update() {
        for (protocol, why, says) in [(SESSION_PROTOCOL - 1, PairRefused::Outdated, "Update the Telescope app on"), (SESSION_PROTOCOL + 1, PairRefused::Newer, "Update Telescope on this computer")] {
            let phone = Arc::new(FakePhone { protocol, ..Arc::into_inner(fake("phone-1", None)).unwrap() });
            assert_eq!(ask_over(Box::new(Wire(phone.clone(), CERT.into())), &found(), &us(None), &[]).err(), Some(why.clone()));
            assert!(phone.sent.lock().unwrap().is_empty());
            let mut flow = Flow::new(found(), 1);
            flow.asked(1, Err(why), 0.0);
            assert!(flow.view().status.contains(says), "{}", flow.view().status);
        }
    }

    #[test]
    fn another_phone_at_the_address_is_not_asked() {
        let phone = fake("someone-else", None);
        assert_eq!(ask_over(Box::new(Wire(phone.clone(), CERT.into())), &found(), &us(None), &[]).err(), Some(PairRefused::Unreachable));
        assert!(phone.sent.lock().unwrap().is_empty());
    }

    #[test]
    fn the_flow_goes_from_asking_to_the_code_to_the_answer() {
        let mut flow = Flow::new(found(), 2);
        assert_eq!(flow.view().status, "Asking Pixel…");
        assert!(!flow.asked(1, Ok("123456".into()), 0.0), "an older try is ignored");
        assert!(flow.asked(2, Ok("123456".into()), 0.0));
        assert_eq!((flow.view().code.as_str(), flow.view().confirm), ("123 456", true));
        assert!(flow.waiting());
        assert_eq!(flow.answered(2, PairAnswer::Pending, 10.0), None);
        assert!(!flow.confirmed(1), "an older try is ignored");
        assert!(flow.confirmed(2));
        assert!(!flow.confirmed(2), "the token goes out once");
        assert!(!flow.view().confirm);
        let phone = PairedPhone { id: "phone-1".into(), name: "Pixel".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: CERT.into() };
        assert_eq!(flow.answered(1, PairAnswer::Accepted { phone: phone.clone() }, 11.0), None, "an older try is ignored");
        assert_eq!(flow.answered(2, PairAnswer::Accepted { phone: phone.clone() }, 11.0), Some(phone.clone()));
        assert_eq!(flow.step, Step::Paired);
        assert_eq!(flow.answered(2, PairAnswer::Accepted { phone }, 12.0), None, "only once");
    }

    #[test]
    fn accepted_before_codes_match_here_saves_nothing() {
        // A fake phone (or one in the middle) can say accepted without anyone comparing codes: it never had the token
        let mut flow = Flow::new(found(), 1);
        flow.asked(1, Ok("123456".into()), 0.0);
        let phone = PairedPhone { id: "phone-1".into(), name: "Pixel".into(), token: "t".into(), ips: vec![], active_ip: None, cert_sha256: CERT.into() };
        assert_eq!(flow.answered(1, PairAnswer::Accepted { phone }, 1.0), None);
        assert_eq!(flow.step, Step::Ended(PairAnswer::Failed));
    }

    #[test]
    fn a_machine_in_the_middle_never_gets_the_token_without_codes_match() {
        let phone = fake("phone-1", None);
        let asked = ask_over(Box::new(Wire(phone.clone(), "cd".repeat(32))), &found(), &us(None), &[]).unwrap();
        let sent = phone.sent.lock().unwrap().clone();
        assert!(sent.iter().all(|(_, body)| !body.to_string().contains(&asked.phone.token)), "only its hash went out");
    }

    #[test]
    fn decline_timeout_and_refusals_offer_another_try() {
        let mut declined = Flow::new(found(), 1);
        declined.asked(1, Ok("123456".into()), 0.0);
        declined.answered(1, PairAnswer::Declined, 5.0);
        assert_eq!((declined.view().status.as_str(), declined.view().kind, declined.view().retry), ("Pixel declined.", "err", true));
        assert!(!declined.waiting());

        let mut silent = Flow::new(found(), 1);
        silent.asked(1, Ok("123456".into()), 0.0);
        silent.answered(1, PairAnswer::Pending, ANSWER_LIMIT.as_secs_f64());
        assert_eq!(silent.step, Step::TimedOut);

        let mut closed = Flow::new(found(), 1);
        assert!(!closed.asked(1, Err(PairRefused::Unavailable), 0.0));
        assert_eq!(closed.view().code, "");
        assert!(closed.view().retry);
        let mut local = Flow::new(found(), 1);
        local.asked(1, Err(PairRefused::LocalOnly), 0.0);
        assert!(!local.view().retry, "trying again changes nothing until Local only is off");
    }
}
