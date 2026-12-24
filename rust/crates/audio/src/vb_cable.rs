//! Fetching VB-Audio Virtual Cable and opening its setup. VB-Cable isn't part of
//! Telescope: its readme doesn't allow putting it inside another setup without VB-Audio's agreement, so their setup
//! runs as it is, with its own windows, and the card says whose it is before anything is fetched.

use ring::digest::{Context, SHA256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, SystemTime};
use telescope_core::admin_start::{self, NotStarted};
use telescope_core::i18n::tr;

pub const VB_CABLE_URL: &str = "https://vb-audio.com/Cable/";
/// The pack VB-Audio's page links, pinned: a newer one fails the check and the card goes back to the link above.
pub const VB_CABLE_PACK_URL: &str = "https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip";
pub const VB_CABLE_PACK_SHA256: &str = "b950e39f01af1d04ea623c8f6d8eb9b6ea5c477c637295fabf20631c85116bfb";
/// The setup in the pack. It reads the driver files beside it.
pub const VB_CABLE_SETUP: &str = "VBCABLE_Setup_x64.exe";
// What VB-Audio asks anyone passing VB-Cable on to say (the pack's readme.txt)
pub const VB_CABLE_ORIGIN: &str = "The origin of VB-CABLE : www.vb-cable.com.";
pub const VB_CABLE_DONATIONWARE: &str = "VB-CABLE is a donationware, all participations are welcome.";
const PACK: &str = "VBCABLE_Driver_Pack.zip";
/// The pack is a few MB; anything far bigger isn't it.
const MAX_PACK: u64 = 64 << 20;

/// What the pack has to hash to and how big it may be (tests pin their own).
#[derive(Clone, Debug)]
pub struct Pins {
    pub pack_sha256: String,
    pub max_pack: u64,
}

impl Default for Pins {
    fn default() -> Self {
        Pins { pack_sha256: VB_CABLE_PACK_SHA256.into(), max_pack: MAX_PACK }
    }
}

/// Why a download didn't come.
#[derive(Debug)]
pub enum FetchError {
    /// Reached, but it said no.
    Http(u16),
    Certificate(String),
    Offline(String),
    Other(String),
}

pub type Fetch = Arc<dyn Fn(&str, Duration) -> Result<Box<dyn Read>, FetchError> + Send + Sync>;

/// How often a download looks whether it should stop.
const LOOK: Duration = Duration::from_millis(50);

/// The real web, through the system's certificate store (telescope.web.urlopen).
pub fn web(url: &str, timeout: Duration) -> Result<Box<dyn Read>, FetchError> {
    let tls = ureq::tls::TlsConfig::builder().root_certs(ureq::tls::RootCerts::PlatformVerifier).build();
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .tls_config(tls)
        .https_only(true)
        // Not timeout_global: that would cap the whole download, so a slow but moving one would fail. A stall is what times out
        .timeout_resolve(Some(timeout)).timeout_connect(Some(timeout)).timeout_send_request(Some(timeout)).timeout_recv_response(Some(timeout)).timeout_per_read(Some(timeout))
        .user_agent(concat!("Telescope/", env!("CARGO_PKG_VERSION")))
        .build()
        .into();
    let response = agent.get(url).call().map_err(fetch_error)?;
    Ok(Box::new(response.into_body().into_reader()))
}

fn is_certificate(e: &rustls::Error) -> bool {
    matches!(e, rustls::Error::InvalidCertificate(_) | rustls::Error::InvalidCertRevocationList(_))
}

fn fetch_error(e: ureq::Error) -> FetchError {
    match e {
        ureq::Error::StatusCode(code) => FetchError::Http(code),
        ureq::Error::Rustls(ref inner) if is_certificate(inner) => FetchError::Certificate(e.to_string()),
        ureq::Error::Io(ref io) if io.get_ref().and_then(|i| i.downcast_ref::<rustls::Error>()).is_some_and(is_certificate) => {
            FetchError::Certificate(e.to_string())
        }
        ureq::Error::Io(_) | ureq::Error::Timeout(_) | ureq::Error::HostNotFound | ureq::Error::ConnectionFailed => {
            FetchError::Offline(e.to_string())
        }
        other => FetchError::Other(other.to_string()),
    }
}

fn sha256(path: &Path) -> std::io::Result<String> {
    let mut f = std::fs::File::open(path)?;
    let mut ctx = Context::new(&SHA256);
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        ctx.update(&buf[..n]);
    }
    Ok(ctx.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect())
}

/// An earlier try's folder, each a few MB. Only ones a day old: a newer one's setup may still be open.
fn clear_old_tries(temp: &Path) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with("telescope-vbcable-") {
            continue;
        }
        let old = entry.metadata().and_then(|m| m.modified()).ok()
            .and_then(|t| SystemTime::now().duration_since(t).ok()).is_some_and(|age| age > Duration::from_secs(86400));
        if old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Deletes a pack and the folder it was downloaded into: the setup runs from a copy, and another try downloads it again.
pub fn clear(pack: &Path) {
    let _ = std::fs::remove_file(pack);
    if let Some(folder) = pack.parent() {
        let _ = std::fs::remove_dir(folder);
    }
}

fn new_folder(temp: &Path) -> std::io::Result<PathBuf> {
    for n in 0..1000u32 {
        let nanos = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
        let path = temp.join(format!("telescope-vbcable-{}{:08x}", std::process::id(), nanos.wrapping_add(n)));
        match std::fs::create_dir(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::other("no free folder"))
}

/// What url holds, in pieces read on a thread of its own: a read can hang for as long as its timeout, and a stop doesn't wait for it.
fn pieces(url: &'static str, fetch: Fetch) -> mpsc::Receiver<Result<Vec<u8>, FetchError>> {
    let (send, pieces) = mpsc::sync_channel(4);
    std::thread::spawn(move || {
        let mut body = match fetch(url, Duration::from_secs(30)) {
            Ok(body) => body,
            Err(e) => return drop(send.send(Err(e))),
        };
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let piece = body.read(&mut buf).map(|n| buf[..n].to_vec()).map_err(|e| FetchError::Other(e.to_string()));
            // An empty one is the end
            let last = !matches!(&piece, Ok(p) if !p.is_empty());
            if send.send(piece).is_err() || last {
                return;
            }
        }
    });
    pieces
}

/// Fetches VB-Audio's pack: its path, or why not. folder None makes a fresh one in temp, which is gone again without a pack to open. Setting stop
/// ends it at once.
pub fn download_vb_cable(folder: Option<&Path>, temp: &Path, fetch: Fetch, pins: &Pins, stop: &AtomicBool) -> Result<PathBuf, String> {
    if let Some(folder) = folder {
        return download_into(folder, fetch, pins, stop);
    }
    clear_old_tries(temp);
    let folder = new_folder(temp).map_err(|e| {
        log::warn!("VB-Cable download: {e}");
        tr("Couldn't download VB-Cable. Try again, or get it from their site.")
    })?;
    let pack = download_into(&folder, fetch, pins, stop);
    if pack.is_err() || stop.load(Ordering::SeqCst) {
        let _ = std::fs::remove_dir_all(&folder);
    }
    pack
}

fn download_into(folder: &Path, fetch: Fetch, pins: &Pins, stop: &AtomicBool) -> Result<PathBuf, String> {
    let pack = folder.join(PACK);
    let fetched = (|| -> Result<(), FetchError> {
        let pieces = pieces(VB_CABLE_PACK_URL, fetch);
        let mut out = std::fs::File::create(&pack).map_err(|e| FetchError::Other(e.to_string()))?;
        let mut got = 0u64;
        loop {
            if stop.load(Ordering::SeqCst) {
                return Err(FetchError::Other("Telescope is closing".into()));
            }
            let piece = match pieces.recv_timeout(LOOK) {
                Ok(piece) => piece?,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(e) => return Err(FetchError::Other(e.to_string())),
            };
            if piece.is_empty() {
                return Ok(());
            }
            got += piece.len() as u64;
            if got > pins.max_pack {
                return Err(FetchError::Other("it's much bigger than VB-Audio's pack".into()));
            }
            std::io::Write::write_all(&mut out, &piece).map_err(|e| FetchError::Other(e.to_string()))?;
        }
    })();
    if let Err(e) = fetched {
        log::warn!("VB-Cable download: {e:?}");
        return Err(match e {
            FetchError::Http(_) => tr("Couldn't download VB-Cable from VB-Audio's site. Try again later, or get it from their site."),
            FetchError::Certificate(_) => tr("Telescope couldn't verify vb-audio.com's certificate. Nothing was downloaded. Security software or a network that inspects HTTPS can cause this."),
            FetchError::Offline(_) => tr("Couldn't reach vb-audio.com. Check the internet connection and try again."),
            FetchError::Other(_) => tr("Couldn't download VB-Cable. Try again, or get it from their site."),
        });
    }
    if sha256(&pack).ok().as_deref() != Some(pins.pack_sha256.as_str()) {
        return Err(tr("VB-Audio's download has changed since this version of Telescope. Get it from their site instead."));
    }
    Ok(pack)
}

/// Starts the setup in a pack as admin.
pub type Start<'a> = &'a dyn Fn(&admin_start::Download) -> Result<(), NotStarted>;

/// Opens VB-Audio's setup as admin out of a checked copy of the pack; "" once it's open, else why not.
pub fn run_vb_cable_setup(pack: &Path, start: Start, pins: &Pins) -> String {
    let changed = || tr("VB-Cable's setup file changed after the check. Telescope didn't open it.");
    // The copy is what counts, this only saves an admin prompt
    if sha256(pack).ok().as_deref() != Some(pins.pack_sha256.as_str()) {
        return changed();
    }
    match start(&admin_start::Download { file: pack, sha256: &pins.pack_sha256, program: Some(VB_CABLE_SETUP), args: "" }) {
        Ok(()) => String::new(),
        Err(NotStarted::Refused) => tr("Windows didn't get permission to install VB-Cable."),
        Err(NotStarted::Changed) => changed(),
        Err(NotStarted::Failed(code)) => {
            log::warn!("VB-Cable setup: error {code}");
            tr("Couldn't open VB-Cable's setup. Try again, or get it from their site.")
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::cell::RefCell;

    fn good() -> Vec<u8> {
        b"VB-Audio's pack".to_vec()
    }

    fn hex(data: &[u8]) -> String {
        ring::digest::digest(&SHA256, data).as_ref().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// The fake pack pinned the way the real one is.
    fn pinned(pack: &[u8]) -> Pins {
        Pins { pack_sha256: hex(pack), max_pack: MAX_PACK }
    }

    type Seen = Arc<std::sync::Mutex<Vec<String>>>;

    fn serving(data: Vec<u8>, seen: &Seen) -> Fetch {
        let seen = seen.clone();
        Arc::new(move |url, _| {
            seen.lock().unwrap().push(url.to_string());
            Ok(Box::new(std::io::Cursor::new(data.clone())))
        })
    }

    fn download(folder: Option<&Path>, temp: &Path, fetch: Fetch, pins: &Pins) -> Result<PathBuf, String> {
        download_vb_cable(folder, temp, fetch, pins, &AtomicBool::new(false))
    }

    pub fn scratch(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("telescope-vbc-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn downloaded(dir: &Path) -> PathBuf {
        let seen = Seen::default();
        download(Some(dir), dir, serving(good(), &seen), &pinned(&good())).unwrap()
    }

    #[test]
    fn the_pack_comes_from_vb_audio() {
        let dir = scratch("pack");
        let seen = Seen::default();
        let pack = download(Some(&dir), &dir, serving(good(), &seen), &pinned(&good())).unwrap();
        assert_eq!(*seen.lock().unwrap(), vec!["https://download.vb-audio.com/Download_CABLE/VBCABLE_Driver_Pack45.zip".to_string()]);
        assert!(pack.starts_with(&dir) && std::fs::read(&pack).unwrap() == good());
    }

    #[test]
    fn a_changed_pack_isnt_used() {
        let dir = scratch("changed");
        let seen = Seen::default();
        let mut changed = good();
        changed.push(b'x');
        let err = download(Some(&dir), &dir, serving(changed, &seen), &pinned(&good())).unwrap_err();
        assert!(err.contains("changed"));
    }

    fn failing(e: fn() -> FetchError) -> Fetch {
        Arc::new(move |_, _| Err(e()))
    }

    #[test]
    fn a_failed_download_says_so_plainly() {
        let dir = scratch("offline");
        let err = download(Some(&dir), &dir, failing(|| FetchError::Offline("no route to host".into())), &Pins::default()).unwrap_err();
        assert_eq!(err, "Couldn't reach vb-audio.com. Check the internet connection and try again.");
    }

    #[test]
    fn an_unchecked_certificate_says_so() {
        let dir = scratch("cert");
        let err = download(Some(&dir), &dir, failing(|| FetchError::Certificate("unable to get local issuer certificate".into())), &Pins::default()).unwrap_err();
        assert!(err.starts_with("Telescope couldn't verify vb-audio.com's certificate"));
        let bad = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        assert!(matches!(fetch_error(ureq::Error::Rustls(bad)), FetchError::Certificate(_)));
    }

    #[test]
    fn a_refused_download_doesnt_blame_the_internet() {
        let dir = scratch("refused");
        let err = download(Some(&dir), &dir, failing(|| FetchError::Http(404)), &Pins::default()).unwrap_err();
        assert!(err.contains("Couldn't download VB-Cable"));
        assert!(matches!(fetch_error(ureq::Error::StatusCode(404)), FetchError::Http(404)));
    }

    #[test]
    fn a_download_far_bigger_than_the_pack_stops() {
        let dir = scratch("big");
        let seen = Seen::default();
        let pins = Pins { max_pack: good().len() as u64 - 1, ..pinned(&good()) };
        let err = download(Some(&dir), &dir, serving(good(), &seen), &pins).unwrap_err();
        assert!(err.contains("Couldn't download VB-Cable"));
    }

    #[test]
    fn the_setup_starts_as_admin_from_the_pack_with_the_pinned_hash() {
        let dir = scratch("admin");
        let pack = downloaded(&dir);
        let calls = RefCell::new(Vec::new());
        let start = |d: &admin_start::Download| {
            // Whatever the file holds by now, the copy has to be the pack that was pinned
            std::fs::write(d.file, b"another file").unwrap();
            calls.borrow_mut().push((d.file.to_path_buf(), d.sha256.to_string(), d.program.map(String::from)));
            Ok(())
        };
        assert_eq!(run_vb_cable_setup(&pack, &start, &pinned(&good())), "");
        assert_eq!(*calls.borrow(), vec![(pack.clone(), hex(&good()), Some("VBCABLE_Setup_x64.exe".to_string()))]);
        assert!(run_vb_cable_setup(&pack, &start, &pinned(&good())).contains("changed"));
        assert_eq!(calls.borrow().len(), 1, "no admin prompt for a file that's already another one");
    }

    #[test]
    fn a_setup_that_didnt_start_says_why() {
        let dir = scratch("uac");
        let pack = downloaded(&dir);
        let says = |why: NotStarted| run_vb_cable_setup(&pack, &|_| Err(why), &pinned(&good()));
        assert_eq!(says(NotStarted::Refused), "Windows didn't get permission to install VB-Cable.");
        assert!(says(NotStarted::Changed).contains("changed after the check"));
        assert!(says(NotStarted::Failed(5)).contains("Couldn't open"));
    }

    #[cfg(unix)] // a folder can't be opened as a file to age it
    #[test]
    fn an_earlier_tries_folder_is_cleared_first() {
        let temp = scratch("earlier");
        let old = temp.join("telescope-vbcable-old");
        std::fs::create_dir(&old).unwrap();
        std::fs::write(old.join("VBCABLE_Setup_x64.exe"), b"x").unwrap();
        let two_days = SystemTime::now() - Duration::from_secs(2 * 86400);
        std::fs::File::open(&old).unwrap().set_modified(two_days).unwrap();
        let recent = temp.join("telescope-vbcable-recent"); // its setup may still be open
        std::fs::create_dir(&recent).unwrap();
        let keep = temp.join("something-else");
        std::fs::create_dir(&keep).unwrap();
        let seen = Seen::default();
        let pack = download(None, &temp, serving(good(), &seen), &pinned(&good())).unwrap();
        assert_eq!(pack.parent().unwrap().parent().unwrap(), temp);
        assert!(!old.exists() && keep.exists() && recent.exists());
    }
}
