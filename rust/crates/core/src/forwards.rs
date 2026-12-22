//! Telescope's open adb forwards and reverses, one locked file for each running copy. An unlocked file is a gone copy's, safe to clean up.

use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Runs adb with these words. Its output, or None when it failed.
pub type Adb<'a> = dyn Fn(&[&str]) -> Option<String> + Send + Sync + 'a;

/// How long ending the app waits for adb.
const QUIT_WAIT: Duration = Duration::from_secs(3);
/// A record is a few lines. A bigger file is damaged.
const MAX_RECORD: u64 = 64 << 10;
const SUFFIX: &str = ".json";

/// One forward or reverse. `listen` is the end that listens (this computer's for a forward, the phone's for a reverse).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forward {
    pub serial: String,
    pub reverse: bool,
    pub listen: String,
    pub target: String,
}

impl Forward {
    fn kind(&self) -> &'static str {
        if self.reverse { "reverse" } else { "forward" }
    }

    /// Whether these are the same tunnel. A forward's port is this computer's, whichever phone it goes to.
    fn replaces(&self, other: &Forward) -> bool {
        self.reverse == other.reverse && self.listen == other.listen && (!self.reverse || self.serial == other.serial)
    }

    fn remove(&self, adb: &Adb) -> bool {
        adb(&["-s", &self.serial, self.kind(), "--remove", &self.listen]).is_some()
    }
}

/// This copy's record. The file is there only while it lists something.
pub struct Record {
    folder: PathBuf,
    held: Option<(File, PathBuf)>,
    open: Vec<Forward>,
}

impl Record {
    pub fn new(folder: PathBuf) -> Record {
        Record { folder, held: None, open: Vec::new() }
    }

    pub fn made(&mut self, forward: Forward) {
        self.open.retain(|f| !forward.replaces(f));
        self.open.push(forward);
        self.write();
    }

    pub fn gone(&mut self, serial: &str, reverse: bool, listen: &str) {
        let gone = Forward { serial: serial.into(), reverse, listen: listen.into(), target: String::new() };
        let before = self.open.len();
        self.open.retain(|f| !gone.replaces(f));
        if self.open.len() != before {
            self.write();
        }
    }

    fn write(&mut self) {
        if self.open.is_empty() {
            if let Some((_, path)) = self.held.take() {
                let _ = std::fs::remove_file(path);
            }
            return;
        }
        if let Err(e) = self.try_write() {
            log::warn!("Couldn't write down the open adb forwards, a killed Telescope may leave them: {e}");
        }
    }

    fn try_write(&mut self) -> io::Result<()> {
        if self.held.is_none() {
            self.held = Some(create(&self.folder)?);
        }
        let Some((file, _)) = self.held.as_mut() else { return Ok(()) };
        let text = serde_json::to_vec(&self.open)?;
        file.seek(SeekFrom::Start(0))?;
        file.write_all(&text)?;
        file.set_len(text.len() as u64)
    }

    /// Removes everything listed, giving adb a few seconds.
    pub fn remove_all(&mut self, adb: Arc<Adb<'static>>) {
        let (tx, rx) = mpsc::channel();
        for forward in self.open.clone() {
            let (adb, tx) = (adb.clone(), tx.clone());
            std::thread::spawn(move || {
                let removed = forward.remove(&*adb);
                let _ = tx.send((forward, removed));
            });
        }
        drop(tx);
        let deadline = Instant::now() + QUIT_WAIT;
        while let Ok((forward, removed)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
            if removed {
                self.open.retain(|f| f != &forward);
            }
        }
        // What's still listed stays written, for the next start
        self.write();
    }
}

/// A new record file, locked before it gets the name a start looks for.
fn create(folder: &Path) -> io::Result<(File, PathBuf)> {
    std::fs::create_dir_all(folder)?;
    let unique = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let name = format!("{}-{unique}", std::process::id());
    let (hidden, path) = (folder.join(format!("{name}.new")), folder.join(format!("{name}{SUFFIX}")));
    let file = OpenOptions::new().read(true).write(true).create_new(true).open(&hidden)?;
    file.try_lock().map_err(io::Error::from)?;
    std::fs::rename(&hidden, &path)?;
    Ok((file, path))
}

/// Removes what copies that are gone left open. A record whose adb can't be asked is kept for another start.
pub fn remove_left(folder: &Path, adb: &Adb) {
    let Ok(files) = std::fs::read_dir(folder) else { return };
    for path in files.flatten().map(|f| f.path()).filter(|p| p.to_string_lossy().ends_with(SUFFIX)) {
        let Ok(mut file) = OpenOptions::new().read(true).write(true).open(&path) else { continue };
        if file.try_lock().is_err() {
            continue; // its Telescope is running
        }
        let mut text = Vec::new();
        if (&mut file).take(MAX_RECORD).read_to_end(&mut text).is_err() {
            continue;
        }
        let left: Vec<Forward> = serde_json::from_slice(&text).unwrap_or_default();
        // Every one is tried, also after one that couldn't be
        if left.iter().filter(|forward| !remove_one(forward, adb)).count() == 0 {
            let _ = std::fs::remove_file(&path);
        }
    }
}

/// Removes one only while adb still lists it as it was made. False when that couldn't be done and is worth another try.
fn remove_one(forward: &Forward, adb: &Adb) -> bool {
    let list = if forward.reverse { adb(&["-s", &forward.serial, "reverse", "--list"]) } else { adb(&["forward", "--list"]) };
    // A reverse goes with its phone's connection. adb can't list it for a phone that isn't there
    let Some(list) = list else { return forward.reverse };
    let there = list.lines().any(|line| {
        let mut words = line.split_whitespace();
        let Some(first) = words.next() else { return false };
        (forward.reverse || first == forward.serial) && words.next() == Some(&forward.listen) && words.next() == Some(&forward.target)
    });
    // Something listening at a reverse's end here is using one just like it, maybe another Telescope
    !there || (forward.reverse && listening(&forward.target)) || forward.remove(adb)
}

fn listening(end: &str) -> bool {
    end.strip_prefix("tcp:").and_then(|port| port.parse::<u16>().ok())
        .is_some_and(|port| TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_millis(300)).is_ok())
}

static RECORD: Mutex<Option<Record>> = Mutex::new(None);

fn record() -> MutexGuard<'static, Option<Record>> {
    RECORD.lock().unwrap_or_else(|e| e.into_inner())
}

/// Where this copy writes its record. Nothing is written down until the app says, and tests leave no files.
pub fn keep_in(folder: PathBuf) {
    record().get_or_insert_with(|| Record::new(folder));
}

pub fn made(serial: &str, reverse: bool, listen: &str, target: &str) {
    if let Some(record) = record().as_mut() {
        record.made(Forward { serial: serial.into(), reverse, listen: listen.into(), target: target.into() });
    }
}

pub fn gone(serial: &str, reverse: bool, listen: &str) {
    if let Some(record) = record().as_mut() {
        record.gone(serial, reverse, listen);
    }
}

/// The app is being ended: removes what it still has open.
pub fn remove_mine(adb: Arc<Adb<'static>>) {
    // Taken, so nothing adb finishes meanwhile waits on this
    let taken = record().take();
    if let Some(mut record) = taken {
        record.remove_all(adb);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An adb that lists `forwards` and `reverses` and records what it was asked to remove.
    fn adb(forwards: &'static str, reverses: &'static str) -> (Arc<Adb<'static>>, Arc<Mutex<Vec<String>>>) {
        let removed: Arc<Mutex<Vec<String>>> = Arc::default();
        let seen = removed.clone();
        let run = move |words: &[&str]| {
            if words.contains(&"--remove") {
                seen.lock().unwrap().push(words.join(" "));
                return Some(String::new());
            }
            Some(if words.contains(&"reverse") { reverses } else { forwards }.to_string())
        };
        (Arc::new(run), removed)
    }

    fn forward(listen: &str, target: &str) -> Forward {
        Forward { serial: "ph1".into(), reverse: false, listen: listen.into(), target: target.into() }
    }

    fn records(folder: &Path) -> usize {
        std::fs::read_dir(folder).map_or(0, |d| d.count())
    }

    #[test]
    fn a_killed_copys_forwards_are_removed_and_a_running_ones_are_left() {
        let folder = crate::testing::scratch_dir("forwards-left");
        let (mut killed, mut running) = (Record::new(folder.clone()), Record::new(folder.clone()));
        killed.made(forward("tcp:4001", "tcp:7480"));
        killed.made(forward("tcp:4002", "tcp:8080"));
        running.made(forward("tcp:4003", "tcp:7480"));
        // What a kill does: the lock goes and the file stays
        drop(killed);
        let (adb, removed) = adb("ph1 tcp:4001 tcp:7480\nph1 tcp:4002 tcp:8080\nph1 tcp:4003 tcp:7480\nph1 tcp:5000 tcp:7480\n", "");
        remove_left(&folder, &*adb);
        assert_eq!(*removed.lock().unwrap(), ["-s ph1 forward --remove tcp:4001", "-s ph1 forward --remove tcp:4002"]);
        assert_eq!(records(&folder), 1, "the dead record goes, the running one stays");
        drop(running);
    }

    #[test]
    fn a_port_that_is_now_somebody_elses_is_left_alone() {
        let folder = crate::testing::scratch_dir("forwards-reused");
        let mut killed = Record::new(folder.clone());
        killed.made(forward("tcp:4001", "tcp:7480"));
        killed.made(forward("tcp:4002", "tcp:7480"));
        drop(killed);
        // One port goes elsewhere on this phone now, the other to another phone
        let (adb, removed) = adb("ph1 tcp:4001 tcp:5555\nph2 tcp:4002 tcp:7480\n", "");
        remove_left(&folder, &*adb);
        assert!(removed.lock().unwrap().is_empty());
        assert_eq!(records(&folder), 0);
    }

    #[test]
    fn a_left_reverse_goes_unless_something_here_still_listens_for_it() {
        let folder = crate::testing::scratch_dir("forwards-reverse");
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let used = format!("tcp:{}", server.local_addr().unwrap().port());
        let free = format!("tcp:{}", std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port());
        let mut killed = Record::new(folder.clone());
        for end in [&used, &free] {
            killed.made(Forward { serial: "ph1".into(), reverse: true, listen: end.clone(), target: end.clone() });
        }
        drop(killed);
        let list: &'static str = format!("UsbFfs {used} {used}\nUsbFfs {free} {free}\n").leak();
        let (adb, removed) = adb("", list);
        remove_left(&folder, &*adb);
        assert_eq!(*removed.lock().unwrap(), [format!("-s ph1 reverse --remove {free}")]);
    }

    #[test]
    fn a_record_waits_for_an_adb_that_answers() {
        let folder = crate::testing::scratch_dir("forwards-no-adb");
        let mut killed = Record::new(folder.clone());
        killed.made(forward("tcp:4001", "tcp:7480"));
        drop(killed);
        remove_left(&folder, &|_: &[&str]| None);
        assert_eq!(records(&folder), 1);
    }

    #[test]
    fn ending_removes_what_is_still_open_and_no_record_is_left() {
        let folder = crate::testing::scratch_dir("forwards-end");
        let mut record = Record::new(folder.clone());
        record.made(forward("tcp:4001", "tcp:7480"));
        record.made(forward("tcp:4002", "tcp:8080"));
        record.gone("ph1", false, "tcp:4001");
        let (adb, removed) = adb("", "");
        record.remove_all(adb);
        assert_eq!(*removed.lock().unwrap(), ["-s ph1 forward --remove tcp:4002"]);
        assert_eq!(records(&folder), 0);
    }

    #[test]
    fn an_empty_record_leaves_no_file() {
        let folder = crate::testing::scratch_dir("forwards-empty");
        let mut record = Record::new(folder.clone());
        record.made(forward("tcp:4001", "tcp:7480"));
        assert_eq!(records(&folder), 1);
        record.gone("ph1", false, "tcp:4001");
        assert_eq!(records(&folder), 0);
    }

    #[test]
    fn a_damaged_record_is_thrown_away() {
        let folder = crate::testing::scratch_dir("forwards-damaged");
        std::fs::write(folder.join("1-1.json"), "[{\"serial\":").unwrap();
        remove_left(&folder, &|_: &[&str]| panic!("asked adb about nothing"));
        assert_eq!(records(&folder), 0);
    }
}
