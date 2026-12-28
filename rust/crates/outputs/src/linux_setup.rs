//! Setting up v4l2loopback: loading it with Telescope's settings, at boot too if asked, adding and
//! removing the extra cameras, each behind one password prompt. Nothing here runs as root by itself: pkexec asks, sudo
//! is only tried where it can't ask, and otherwise the command to paste into a terminal comes back.

use telescope_core::accessory::{PRODUCT_PATTERN, VENDOR_PATTERN};
use telescope_core::i18n::Fields;
use telescope_core::i18n::{and_list, n_, tr};
use telescope_core::output::SetupResult;

pub const PHONE_DEV: &str = "/dev/video11";
pub const OBS_DEV: &str = "/dev/video10";
pub const PERSIST_MODPROBE_CONF: &str = "/etc/modprobe.d/99-telescope-v4l2loopback.conf";
pub const PERSIST_MODULES_CONF: &str = "/etc/modules-load.d/99-telescope-v4l2loopback.conf";
/// Keeps the module out of dracut's initramfs (Fedora), which would load it before the options in /etc count.
pub const PERSIST_DRACUT_CONF: &str = "/etc/dracut.conf.d/99-telescope-v4l2loopback.conf";
/// There where dracut builds the initramfs.
const DRACUT_CONFS: &str = "/etc/dracut.conf.d";
/// The rule that lets whoever is at this computer open a phone in USB accessory mode (a phone in that mode gets no permission of
/// its own), which is what Telescope's direct USB link needs. The cameras don't depend on it and it doesn't depend on them.
pub use telescope_core::accessory::{RULE as USB_RULE, RULE_PATH as USB_RULE_PATH};
/// What OBS's own node is called.
pub const OBS_LABEL: &str = "OBS Virtual Camera";
/// What the cameras were called before they matched Windows. Old boot files and a module loaded under them still say so.
pub const OLD_LABEL: &str = "Phone Camera";

/// What apps list slot's camera as on Linux: the same as on Windows ("Telescope", "Telescope #2").
pub fn slot_label(slot: u32) -> String {
    crate::wincam::slot_label(slot)
}

/// What slot's camera was called by older versions ("Phone Camera", "Phone Camera 2").
pub fn old_slot_label(slot: u32) -> String {
    if slot == 0 { OLD_LABEL.into() } else { format!("{OLD_LABEL} {}", slot + 1) }
}

/// Both names of slot's camera, the current one first.
pub fn slot_labels(slot: u32) -> [String; 2] {
    [slot_label(slot), old_slot_label(slot)]
}

/// Which cameras the module is loaded with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// OBS's node and Telescope's own.
    Base,
    /// Those and the extra cameras too.
    Extras,
}

impl Shape {
    fn slots(self) -> u32 {
        match self {
            Shape::Base => 1,
            Shape::Extras => crate::MAX_SLOTS,
        }
    }
}

/// v4l2loopback's settings for loading it now and at boot, in this order.
pub fn params(shape: Shape) -> [(&'static str, String); 4] {
    let labels: Vec<String> = std::iter::once(OBS_LABEL.to_string()).chain((0..shape.slots()).map(slot_label)).collect();
    [
        ("devices", labels.len().to_string()),
        ("video_nr", (10..10 + labels.len()).map(|n| n.to_string()).collect::<Vec<_>>().join(",")),
        ("card_label", labels.join(",")),
        ("exclusive_caps", "1".into()),
    ]
}

const CTL: &str = "v4l2loopback-ctl";
/// What v4l2loopback-ctl asks for a new camera, there from 0.13 on. Without it only loading the module again changes the cameras.
const CONTROL_DEV: &str = "/dev/v4l2loopback";
/// How many programs hold one of the module's cameras.
const REFCNT: &str = "/sys/module/v4l2loopback/refcnt";
const PARAMETERS: &str = "/sys/module/v4l2loopback/parameters";
/// The most cameras the module takes.
const MOST_CAMERAS: usize = 8;

const NEEDS_FREE: &str = n_("The v4l2loopback on this computer can only change its cameras while nothing uses them.");

pub const NO_PROMPT: &str = n_("Telescope couldn't ask for your password here. Run this in a terminal, then try again.");
pub use telescope_core::output::SETUP_CANCELLED as CANCELLED;

/// What the setup reads and runs, so tests can stand in for the system.
pub trait System {
    /// (exit code, stdout, stderr); -1 when the program isn't there, -2 on a timeout.
    fn run(&self, cmd: &[String], timeout_s: u64) -> (i32, String, String);
    fn which(&self, program: &str) -> bool;
    fn exists(&self, path: &str) -> bool;
    /// Whether Telescope's main camera is there to stream to, under whatever number.
    fn camera_ready(&self) -> bool;
    /// The .conf files in /etc/modprobe.d with what they say (None for one that can't be read).
    fn modprobe_confs(&self) -> Vec<(String, Option<String>)>;
    /// A file's bytes, None when it can't be read.
    fn read(&self, path: &str) -> Option<Vec<u8>>;
    /// The number and name of each v4l2loopback camera there is, lowest number first.
    fn loopbacks(&self) -> Vec<(u32, String)>;
    /// Whether Telescope has one of these nodes open, and the other programs that do as far as this user can see.
    fn camera_users(&self, numbers: &[u32]) -> (bool, Vec<String>);
    /// What v4l2loopback-ctl says it can do.
    fn ctl_help(&self) -> String {
        self.run(&[CTL.into(), "--help".into()], 2).1
    }
    /// A moment for a camera that was just let go.
    fn wait_a_moment(&self) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// A camera as the module is loaded with it.
#[derive(Clone, Debug, PartialEq)]
struct Camera {
    number: u32,
    name: String,
    exclusive: bool,
}

fn node(number: u32) -> String {
    format!("/dev/video{number}")
}

/// Loads the module with exactly these cameras.
fn load_cameras(cameras: &[Camera]) -> Step {
    // The module splits the names at every comma and has no way to escape one
    let name = |c: &Camera| c.name.split(',').map(str::trim).collect::<Vec<_>>().join(" ");
    let list = |of: &dyn Fn(&Camera) -> String| cameras.iter().map(of).collect::<Vec<_>>().join(",");
    Step::Run(format!("modprobe v4l2loopback devices={} video_nr={} card_label={} exclusive_caps={}", cameras.len(),
                      list(&|c| c.number.to_string()), quote(&list(&name)), list(&|c| u8::from(c.exclusive).to_string())))
}

/// One step of a root operation.
#[derive(Clone, Debug, PartialEq)]
pub enum Step {
    Run(String),
    /// Writes one line of text to a file.
    Write(String, String),
    /// Needs no root (a sleep between steps).
    Pause(String),
    /// Steps that make one change, and what takes it back when one of them fails, so trying again starts over.
    Apply(Vec<Step>, Vec<Step>),
}

fn param(shape: Shape, name: &str) -> String {
    params(shape).into_iter().find(|(k, _)| *k == name).map(|(_, v)| v).unwrap_or_default()
}

/// Python's shlex.quote.
pub fn quote(s: &str) -> String {
    if s.is_empty() {
        return "''".into();
    }
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c)) {
        return s.into();
    }
    format!("'{}'", s.replace('\'', "'\"'\"'"))
}

/// The `options v4l2loopback ...` line as written to modprobe.d.
pub fn options_line(shape: Shape) -> String {
    format!("options v4l2loopback devices={} video_nr={} card_label=\"{}\" exclusive_caps={}\n",
            param(shape, "devices"), param(shape, "video_nr"), param(shape, "card_label"), param(shape, "exclusive_caps"))
}

/// The options line in a boot file's text, if it has one.
fn options_in(text: &str) -> Option<&str> {
    text.lines().map(str::trim).find(|l| l.starts_with("options v4l2loopback"))
}

/// Whether a boot file's text asks for the extra cameras (under either name).
fn text_has_extras(text: &str) -> bool {
    options_in(text).is_some_and(|l| l.contains(&slot_label(1)) || l.contains(&old_slot_label(1)))
}

/// The script pkexec runs.
pub fn script(steps: &[Step]) -> String {
    steps.iter().map(|s| match s {
        Step::Write(path, line) => format!("printf '%s\\n' {} > {path}", quote(line)),
        Step::Run(cmd) | Step::Pause(cmd) => cmd.clone(),
        Step::Apply(steps, undo) => format!("{{ {} || {{ {}; false; }}; }}", script(steps), script(undo)),
    }).collect::<Vec<_>>().join(" && ")
}

/// The same steps as a command a person can paste into a terminal.
pub fn manual_command(steps: &[Step]) -> String {
    steps.iter().map(|s| match s {
        Step::Write(path, line) => format!("echo {} | sudo tee {path} > /dev/null", quote(line)),
        Step::Pause(cmd) => cmd.clone(),
        Step::Run(cmd) => format!("sudo {cmd}"),
        // The first undo step is enough by hand, and fish has no braces to group more. It ends in false so the command still fails
        Step::Apply(steps, undo) => format!("{} || sudo sh -c {}", manual_command(steps), quote(&format!("{}; false", script(&undo[..1])))),
    }).collect::<Vec<_>>().join(" && ")
}

fn ok(message: impl Into<String>) -> SetupResult {
    SetupResult { ok: true, message: message.into(), command: None }
}

fn failed(message: impl Into<String>) -> SetupResult {
    SetupResult { ok: false, message: message.into(), command: None }
}

/// A phone already in accessory mode keeps its old permissions until udev looks at it again.
fn udev_trigger() -> Step {
    Step::Run(format!("udevadm trigger --subsystem-match=usb --attr-match=idVendor={VENDOR_PATTERN} --attr-match='idProduct={PRODUCT_PATTERN}'"))
}

fn loaded() -> SetupResult {
    ok(tr("Loaded: {phone} + {obs}").field("phone", PHONE_DEV).field("obs", OBS_DEV))
}

fn not_installed() -> String {
    tr("v4l2loopback isn't installed. Install it via your package manager (v4l2loopback-dkms on Debian/Ubuntu/Arch, v4l2loopback via RPM Fusion on Fedora/Nobara), then try again.")
}

/// What to show when loading failed. enrol: the command that enrols the module's key is shown with it.
fn load_error(why: String, enrol: bool) -> String {
    if why.to_lowercase().contains("not found") {
        return not_installed();
    }
    if key_rejected(&why) {
        return tr(if enrol { KEY_REJECTED } else { KEY_REJECTED_NO_COMMAND });
    }
    why
}

/// What modprobe says when Secure Boot refuses a module whose signing key this computer doesn't trust.
fn key_rejected(why: &str) -> bool {
    let why = why.to_lowercase();
    why.contains("key was rejected") || why.contains("required key not available")
}

const KEY_REJECTED: &str = n_("Secure Boot blocked the virtual camera because this computer doesn't trust the key its module is signed with. Run this in a terminal, restart and pick Enroll MOK on the blue screen, then try again.");
const KEY_REJECTED_NO_COMMAND: &str = n_("Secure Boot blocked the virtual camera because this computer doesn't trust the key its module is signed with. Secure Boot in the docs has the steps to enrol that key.");

/// Secure Boot's EFI variable: four bytes of attributes, then 1 while it's on.
const SECURE_BOOT_VAR: &str = "/sys/firmware/efi/efivars/SecureBoot-8be4df61-93ca-11d2-aa0d-00e098032b8c";
/// Where the kernel shows that it refuses modules it can't check. Secure Boot alone doesn't turn that on everywhere (Arch).
const LOCKDOWN: &str = "/sys/kernel/security/lockdown";
const SIG_ENFORCE: &str = "/sys/module/module/parameters/sig_enforce";
/// The certificates DKMS signs modules with, its own and Ubuntu's. Anyone can read them, and the signer's name is in them.
const DKMS_CERTS: [&str; 2] = ["/var/lib/dkms/mok.pub", "/var/lib/shim-signed/mok/MOK.der"];
/// Fedora's akmods keeps a certificate per key here, in a file named after the signer. Only root can look inside.
const AKMODS_CERTS: &str = "/etc/pki/akmods/certs";
/// There on image-based systems (Silverblue, Bazzite), where packages aren't installed with dnf.
const OSTREE_BOOTED: &str = "/run/ostree-booted";
const KERNEL_RELEASE: &str = "/proc/sys/kernel/osrelease";
/// The yum repo file RPM Fusion's free repository adds.
const RPMFUSION_REPO: &str = "/etc/yum.repos.d/rpmfusion-free.repo";
const RPMFUSION_ADD: &str = "sudo dnf install https://mirrors.rpmfusion.org/free/fedora/rpmfusion-free-release-$(rpm -E %fedora).noarch.rpm";

/// Whether Secure Boot lets v4l2loopback load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecureBoot {
    /// It's off, or the module is signed with a key the kernel trusts (or nobody can tell).
    Fine,
    /// The module isn't signed at all.
    Unsigned,
    /// Signed with a key that isn't enrolled. The command enrols it ("" when its certificate isn't found).
    NotEnrolled { command: String },
    /// The key is queued for enrolment, which finishes in the blue screen at the next start.
    Pending,
}

impl SecureBoot {
    /// The short name SetupStatus carries ("" for Fine).
    pub fn name(&self) -> &'static str {
        match self {
            SecureBoot::Fine => "",
            SecureBoot::Unsigned => "unsigned",
            SecureBoot::NotEnrolled { .. } => "not_enrolled",
            SecureBoot::Pending => "pending",
        }
    }
}

/// A field of `modinfo`'s output ("signer", "filename").
fn modinfo_field<'a>(out: &'a str, field: &str) -> Option<&'a str> {
    out.lines().find_map(|l| l.strip_prefix(field)?.strip_prefix(':')).map(str::trim).filter(|v| !v.is_empty())
}

/// Whether akmods made the key signer names: <host>_<Unix time>_<8 hex digits>, which is also its certificate's file name.
fn akmods_signer(signer: &str) -> bool {
    let mut parts = signer.rsplitn(3, '_');
    let (Some(id), Some(time), Some(host)) = (parts.next(), parts.next(), parts.next()) else { return false };
    id.len() == 8 && id.chars().all(|c| c.is_ascii_hexdigit()) && time.len() >= 10 && time.chars().all(|c| c.is_ascii_digit())
        && !host.is_empty() && host.chars().all(|c| c.is_ascii_alphanumeric() || "-._".contains(c))
}

/// Whether mokutil's list of certificates names signer as one's common name.
fn lists_signer(list: &str, signer: &str) -> bool {
    let cn = format!("CN={signer}");
    list.lines().any(|l| l.match_indices(&cn).any(|(i, _)| matches!(l[i + cn.len()..].chars().next(), None | Some(',' | '/'))))
}

/// The command that installs v4l2loopback on the distro /etc/os-release describes, None where the docs don't say. headers: Arch's
/// package with the running kernel's headers, which building the module needs.
pub fn install_command(os_release: &str, rpmfusion: bool, headers: &str) -> Option<String> {
    let value = |key: &str| os_release.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix('='))
        .map(|v| v.trim().trim_matches('"').to_lowercase()).unwrap_or_default();
    let (id, like) = (value("ID"), value("ID_LIKE"));
    let is = |name: &str| id == name || like.split_whitespace().any(|l| l == name);
    if id == "nobara" || (is("fedora") && !is("rhel") && rpmfusion) {
        Some("sudo dnf install v4l2loopback".into())
    } else if is("fedora") && !is("rhel") {
        Some(format!("{RPMFUSION_ADD} && sudo dnf install v4l2loopback"))
    } else if is("debian") || is("ubuntu") {
        Some("sudo apt install v4l2loopback-dkms".into())
    } else if is("arch") {
        Some(format!("sudo pacman -S v4l2loopback-dkms {headers}"))
    } else {
        None
    }
}

fn modprobe_step(shape: Shape) -> Step {
    Step::Run(format!("modprobe v4l2loopback devices={} video_nr={} card_label={} exclusive_caps={}",
                      param(shape, "devices"), param(shape, "video_nr"), quote(&param(shape, "card_label")), param(shape, "exclusive_caps")))
}

fn persist_steps(shape: Shape) -> Vec<Step> {
    vec![Step::Write(PERSIST_MODPROBE_CONF.into(), options_line(shape).trim_end().into()),
         Step::Write(PERSIST_MODULES_CONF.into(), "v4l2loopback".into())]
}

/// Builds each kernel's initramfs that has the module again, in the background since one can take a minute.
fn initramfs_step() -> Step {
    Step::Run(format!("sh -c {}", quote(REBUILD_INITRAMFS)))
}

const REBUILD_INITRAMFS: &str = "systemd-run --collect --no-block sh -c \
    \"exec 9>/run/telescope-initramfs; flock 9; cd /usr/lib/modules && for k in *; do \
    lsinitrd -k \\$k | grep -q v4l2loopback.ko && dracut --force --kver \\$k; done\" >/dev/null 2>&1 || true";

/// Groups of steps run whatever happened to the ones before: the exit code says which failed (21, 22, both 23) and a
/// line on stderr keeps their errors apart.
const GROUP_FAILED: i32 = 20;
const NEXT_GROUP: &str = "telescope-next";

fn grouped_script(groups: &[Vec<Step>]) -> String {
    let parts: Vec<String> = groups.iter().enumerate().map(|(i, steps)| format!("{{ {}; }} || failed=$((failed+{}))", script(steps), 1 << i)).collect();
    format!("failed=0; {}; [ $failed = 0 ] || exit $((failed+{GROUP_FAILED}))", parts.join(&format!("; echo {NEXT_GROUP} >&2; ")))
}

fn grouped_command(groups: &[Vec<Step>]) -> String {
    groups.iter().map(|steps| manual_command(steps)).collect::<Vec<_>>().join("; ")
}

pub struct Setup<'a> {
    pub sys: &'a dyn System,
}

impl Setup<'_> {
    /// Runs a shell script as root with one password prompt. pkexec shows a graphical prompt. Without it (or without
    /// a polkit agent, exit 127) sudo can only be used non-interactively: a GUI app has no terminal to ask in.
    /// The script's exit code and stderr, or why it wasn't run.
    fn elevated(&self, script: String, manual: String, timeout: u64) -> Result<(i32, String), SetupResult> {
        let sh = |pre: &[&str]| pre.iter().map(|s| s.to_string()).chain(["sh".into(), "-c".into(), script.clone()]).collect::<Vec<String>>();
        if self.sys.which("pkexec") {
            let (rc, _, err) = self.sys.run(&sh(&["pkexec"]), timeout);
            if rc == 126 {
                return Err(failed(CANCELLED));
            }
            if rc != 127 {
                return Ok((rc, err));
            }
        }
        if self.sys.which("sudo") {
            let (rc, _, err) = self.sys.run(&sh(&["sudo", "-n"]), timeout);
            if rc == 0 || rc > GROUP_FAILED && rc <= GROUP_FAILED + 3 || !err.to_lowercase().contains("password") {
                return Ok((rc, err));
            }
        }
        Err(SetupResult { ok: false, message: tr(NO_PROMPT), command: Some(manual) })
    }

    pub fn privileged(&self, steps: &[Step], timeout: u64, failed_text: &str) -> SetupResult {
        match self.elevated(script(steps), manual_command(steps), timeout) {
            Err(refused) => refused,
            Ok((0, _)) => ok(""),
            Ok((_, err)) => failed(if err.trim().is_empty() { failed_text.to_string() } else { err.trim().to_string() }),
        }
    }

    /// Up to two independent groups of steps behind one prompt: one failing doesn't stop the other. Why each failed, None where
    /// it worked.
    fn privileged_groups(&self, groups: &[Vec<Step>; 2], timeout: u64, failed_texts: [String; 2]) -> Result<[Option<String>; 2], SetupResult> {
        let (rc, err) = self.elevated(grouped_script(groups), grouped_command(groups), timeout)?;
        let split = err.split_once(NEXT_GROUP);
        let errors = [split.map_or(err.as_str(), |(first, _)| first), split.map_or("", |(_, second)| second)];
        // Anything but the groups' own codes (a timeout, say) says nothing about either having worked
        let mask = match rc {
            0 => 0,
            r if r > GROUP_FAILED && r <= GROUP_FAILED + 3 => r - GROUP_FAILED,
            _ => 3,
        };
        Ok(std::array::from_fn(|i| (mask & (1 << i) != 0).then(|| {
            let why = errors[i].trim();
            let why = if why.is_empty() && mask == 3 { err.trim() } else { why };
            if why.is_empty() { failed_texts[i].clone() } else { why.to_string() }
        })))
    }

    pub fn module_loaded(&self) -> bool {
        let (rc, out, _) = self.sys.run(&["lsmod".into()], 10);
        rc == 0 && out.contains("v4l2loopback")
    }

    /// Whether the v4l2loopback package is installed (loadable), loaded or not.
    pub fn module_installed(&self) -> bool {
        if self.module_loaded() {
            return true;
        }
        let (rc, _, _) = self.sys.run(&["modinfo".into(), "v4l2loopback".into()], 10);
        rc == -1 || rc == 0 // no modinfo on PATH: can't tell, so don't claim it's missing
    }

    /// Whether modinfo says for sure that there's no v4l2loopback to load.
    fn module_missing(&self) -> bool {
        let (rc, _, err) = self.sys.run(&["modinfo".into(), "-F".into(), "filename".into(), "v4l2loopback".into()], 10);
        rc == 1 && err.contains("not found")
    }

    pub fn devices_ready(&self) -> bool {
        self.sys.exists(PHONE_DEV)
    }

    /// The command that installs v4l2loopback here, "" when this distro isn't one the docs cover.
    pub fn install_command(&self) -> String {
        if self.sys.exists(OSTREE_BOOTED) {
            return String::new();
        }
        let release = self.sys.read("/etc/os-release").or_else(|| self.sys.read("/usr/lib/os-release")).unwrap_or_default();
        install_command(&String::from_utf8_lossy(&release), self.sys.exists(RPMFUSION_REPO), &self.arch_headers()).unwrap_or_default()
    }

    /// Arch names the running kernel's package in its modules folder (linux, linux-lts, linux-zen). Its headers are in <package>-headers.
    fn arch_headers(&self) -> String {
        let text = |path: &str| self.sys.read(path).map(|b| String::from_utf8_lossy(&b).trim().to_string());
        let package = text(KERNEL_RELEASE).and_then(|release| text(&format!("/usr/lib/modules/{release}/pkgbase")))
            .filter(|p| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || "-._+".contains(c)));
        format!("{}-headers", package.as_deref().unwrap_or("linux"))
    }

    /// The certificate of the key signer names, None when none of the known ones is for sure that key's.
    fn signing_cert(&self, signer: &str) -> Option<String> {
        let has = |cert: &&&str| self.sys.read(cert).is_some_and(|der| der.windows(signer.len()).any(|w| w == signer.as_bytes()));
        DKMS_CERTS.iter().find(has).map(|c| c.to_string())
            .or_else(|| (akmods_signer(signer) && self.sys.exists(AKMODS_CERTS)).then(|| format!("{AKMODS_CERTS}/{signer}.der")))
    }

    /// Whether Secure Boot will refuse v4l2loopback. A module counts as trusted when the kernel's own modules carry the same signer,
    /// or its key is in the enrolled MOK list. Anything that can't be read counts as fine: the load's own error still says why.
    pub fn secure_boot(&self) -> SecureBoot {
        let text = |path| String::from_utf8_lossy(&self.sys.read(path).unwrap_or_default()).into_owned();
        let on = self.sys.read(SECURE_BOOT_VAR).is_some_and(|v| v.get(4) == Some(&1));
        let locked = text(LOCKDOWN);
        if !on || !(locked.contains("[integrity]") || locked.contains("[confidentiality]") || text(SIG_ENFORCE).trim() == "Y") {
            return SecureBoot::Fine;
        }
        let (rc, out, _) = self.sys.run(&["modinfo".into(), "v4l2loopback".into()], 10);
        if rc != 0 || modinfo_field(&out, "filename").is_none_or(|f| f == "(builtin)") {
            return SecureBoot::Fine;
        }
        let Some(signer) = modinfo_field(&out, "signer") else { return SecureBoot::Unsigned };
        // videodev ships with every kernel that has V4L2, signed with the kernel's own key
        let (rc, kernel, _) = self.sys.run(&["modinfo".into(), "videodev".into()], 10);
        if rc == 0 && modinfo_field(&kernel, "signer") == Some(signer) || signer == "Build time autogenerated kernel key" {
            return SecureBoot::Fine;
        }
        if !self.sys.which("mokutil") {
            return SecureBoot::Fine;
        }
        // An empty list is still an answer (exit 0); a failure tells nothing about the key
        let listed = |flag: &str| {
            let (rc, out, _) = self.sys.run(&["mokutil".into(), flag.into()], 10);
            (rc == 0).then(|| lists_signer(&out, signer))
        };
        match (listed("--list-new"), listed("--list-enrolled")) {
            (_, Some(true)) => SecureBoot::Fine,
            (Some(true), _) => SecureBoot::Pending,
            (Some(false), Some(false)) => SecureBoot::NotEnrolled {
                command: self.signing_cert(signer).map(|cert| format!("sudo mokutil --import {cert}")).unwrap_or_default(),
            },
            _ => SecureBoot::Fine,
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.module_loaded() && self.devices_ready()
    }

    /// Unload v4l2loopback. Fails if any app still holds the device open.
    pub fn unload(&self) -> SetupResult {
        let r = self.privileged(&[Step::Run("modprobe -r v4l2loopback".into())], 30, &tr("modprobe -r failed"));
        if r.ok { ok(tr("Module unloaded")) } else { r }
    }

    /// Unload and load again in one elevated run (one password prompt).
    pub fn reload(&self) -> SetupResult {
        let shape = self.boot_shape();
        let mut steps = vec![Step::Run("modprobe -r v4l2loopback".into()), Step::Pause("sleep 0.5".into()), modprobe_step(shape)];
        steps.extend(self.refresh_steps(shape));
        let r = self.privileged(&steps, 90, &tr("reload failed"));
        if r.ok {
            return ok(format!("{PHONE_DEV} + {OBS_DEV}"));
        }
        let enrol = self.enrol_command(&r.message);
        SetupResult { message: load_error(r.message, enrol.is_some()), command: r.command.or(enrol), ok: false }
    }

    /// Load v4l2loopback with Telescope's settings, and with persist at every boot too, behind one password prompt.
    /// Never unloads an already-running module, since that could break other setups: Telescope's camera is added beside theirs.
    /// Only the cameras: install adds the USB rule.
    pub fn setup(&self, persist: bool) -> SetupResult {
        match self.load_steps(persist, false) {
            Ok((steps, done)) => self.run_load(&steps, done),
            Err(refused) => refused,
        }
    }

    /// Whether cameras can be added to and taken from the module while it runs, which leaves the others to whoever uses them.
    pub fn can_add(&self) -> bool {
        // Before 0.13 the tool is a script that only knows set-fps and the like, and fails with its help on stdout
        self.sys.exists(CONTROL_DEV) && self.sys.which(CTL) && self.sys.ctl_help().contains(&format!("{CTL} add"))
    }

    /// The module's cameras now, with what loading it again needs to bring them back.
    fn cameras(&self) -> Vec<Camera> {
        let list = |name: &str| -> Vec<String> {
            let text = self.sys.read(&format!("{PARAMETERS}/{name}")).unwrap_or_default();
            String::from_utf8_lossy(&text).trim().split(',').map(String::from).collect()
        };
        let (numbers, exclusive) = (list("video_nr"), list("exclusive_caps"));
        // Both are in the order the cameras were made in, and -1 took the lowest number that was free
        let mut unnumbered = (0..numbers.len()).filter(|&i| numbers[i] == "-1");
        self.sys.loopbacks().into_iter().map(|(number, name)| {
            let at = numbers.iter().position(|n| *n == number.to_string()).or_else(|| unnumbered.next());
            Camera { number, name, exclusive: at.and_then(|i| exclusive.get(i)).is_some_and(|x| x == "Y") }
        }).collect()
    }

    /// Whether something has one of the module's cameras open now.
    fn held(&self) -> bool {
        self.sys.read(REFCNT).is_some_and(|n| String::from_utf8_lossy(&n).trim().parse::<u32>().is_ok_and(|n| n > 0))
    }

    /// The same once what Telescope just let go is closed, which takes a moment: not for the window's thread.
    fn stays_held(&self) -> bool {
        (0..10).all(|_| {
            let held = self.held();
            if held {
                self.sys.wait_a_moment();
            }
            held
        })
    }

    /// Whether the module is loaded without Telescope's camera and an app keeps it from being added. One look without waiting, since the window asks.
    pub fn taken(&self) -> bool {
        self.held() && !self.can_add()
    }

    /// Why the module can't be loaded again now: what to stop or close first.
    fn busy_text(&self) -> String {
        let numbers: Vec<u32> = self.sys.loopbacks().iter().map(|c| c.0).collect();
        let (own, apps) = self.sys.camera_users(&numbers);
        let apps = and_list(&apps);
        let what = match (own, apps.is_empty()) {
            (true, true) => tr("Stop all streams and try again."),
            (true, false) => tr("Stop all streams, close {apps} and try again.").field("apps", apps),
            (false, false) => tr("Close {apps} and try again.").field("apps", apps),
            (false, true) => tr("Close every app that uses a virtual camera, such as OBS or a video call, and try again."),
        };
        // First what to do: Settings shows one line, with the rest in its tooltip
        format!("{what} {}", tr(NEEDS_FREE))
    }

    /// The steps that load the module again with `cameras` in place of `now`, which come back if that fails.
    fn change_steps(&self, now: &[Camera], cameras: &[Camera]) -> Result<Vec<Step>, SetupResult> {
        if self.stays_held() {
            return Err(failed(self.busy_text()));
        }
        // Browsers like Chromium leave out a camera that can be written to as well, which Telescope's are without this
        let own = |name: &str| (0..crate::MAX_SLOTS).any(|slot| slot_labels(slot).iter().any(|l| l == name));
        let cameras: Vec<Camera> = cameras.iter().map(|c| Camera { exclusive: c.exclusive || own(&c.name), ..c.clone() }).collect();
        let mut steps = vec![Step::Run("modprobe -r v4l2loopback".into())];
        if !cameras.is_empty() {
            steps.push(Step::Pause("sleep 0.5".into()));
            steps.push(Step::Apply(vec![load_cameras(&cameras)], vec![load_cameras(now)]));
            steps.push(Step::Pause("udevadm settle --timeout=10".into()));
        }
        Ok(steps)
    }

    /// The same with a camera more for each of these slots, each under its usual number where that's free.
    fn add_steps(&self, slots: &[u32]) -> Result<Vec<Step>, SetupResult> {
        let now = self.cameras();
        let mut cameras = now.clone();
        for &slot in slots.iter().filter(|n| !now.iter().any(|c| slot_labels(**n).contains(&c.name))) {
            let free = |n: &u32| !cameras.iter().any(|c| c.number == *n) && !self.sys.exists(&node(*n));
            let Some(number) = (11 + slot..256).find(free) else { continue };
            cameras.push(Camera { number, name: slot_label(slot), exclusive: true });
        }
        if cameras.len() > MOST_CAMERAS {
            return Err(failed(tr("v4l2loopback can't have more than {n} cameras. Remove some of the others first.").field("n", MOST_CAMERAS)));
        }
        self.change_steps(&now, &cameras)
    }

    /// What went wrong, in words when an app opened a camera after the look at who uses them.
    fn change_error(&self, r: SetupResult) -> SetupResult {
        if !r.ok && r.message.contains("is in use") { SetupResult { message: self.busy_text(), ..r } } else { r }
    }

    /// What loading the cameras takes and how to report that it worked, or why it can't be done.
    fn load_steps(&self, persist: bool, extras: bool) -> Result<(Vec<Step>, SetupResult), SetupResult> {
        // The distro's package may load the module at boot, and OBS loads it too, both with OBS's camera alone
        let add = self.module_loaded();
        if add {
            if self.sys.camera_ready() {
                return Err(loaded());
            }
        } else {
            // A password can't help with that, and the boot files would stay behind
            if self.module_missing() {
                return Err(failed(not_installed()));
            }
            for dev in [PHONE_DEV, OBS_DEV] {
                if self.sys.exists(dev) {
                    return Err(failed(tr("{device} already exists and is not a v4l2loopback device.").field("device", dev)));
                }
            }
        }
        let (modprobe_conf, modules_conf) = self.persist_status();
        // Someone else's modprobe.d options would fight ours at boot; leave theirs alone.
        let persist = persist && !(modprobe_conf || modules_conf) && self.conflicting_confs().is_empty();
        // Only where the numbers the extra cameras are loaded under are free: added later they take any
        let extras = extras && (add || !(12..11 + crate::MAX_SLOTS).any(|n| self.sys.exists(&format!("/dev/video{n}"))));
        let shape = if extras { Shape::Extras } else { self.boot_shape() };
        let mut steps = if persist { self.persist_steps(shape) } else { self.refresh_steps(shape) };
        // Loaded without the camera the boot files ask for, so the initramfs still has the module: a restart can cut its build short
        if add && modprobe_conf && self.sys.exists(DRACUT_CONFS) && !steps.contains(&initramfs_step()) {
            steps.push(initramfs_step());
        }
        if !add {
            steps.push(modprobe_step(shape));
            return Ok((steps, loaded()));
        }
        if !self.can_add() {
            let slots: Vec<u32> = (0..if extras { crate::MAX_SLOTS } else { 1 }).collect();
            return Ok(([self.add_steps(&slots)?, steps].concat(), ok(slot_label(0))));
        }
        // Another app's camera may have the usual number, so then any free one: Telescope finds its own by name
        let node = if self.sys.exists(PHONE_DEV) { String::new() } else { format!(" {PHONE_DEV}") };
        steps.push(Step::Run(format!("{CTL} add -x 1 -n {}{node}", quote(&slot_label(0)))));
        steps.extend((1..shape.slots()).filter(|_| extras).map(|n| Step::Run(format!("{CTL} add -n {}", quote(&slot_label(n))))));
        // The new node is root's alone until udev is done with it, and a waiting Start opens it straight away
        steps.push(Step::Pause("udevadm settle --timeout=10".into()));
        Ok((steps, ok(slot_label(0))))
    }

    fn run_load(&self, steps: &[Step], done: SetupResult) -> SetupResult {
        let r = self.change_error(self.privileged(steps, 60, &tr("modprobe failed")));
        if r.ok {
            return done;
        }
        let enrol = self.enrol_command(&r.message);
        SetupResult { message: load_error(r.message, enrol.is_some()), command: r.command.or(enrol), ok: false }
    }

    /// The command that enrols the module's key, when why is Secure Boot refusing it and the key's certificate is where the distros put it.
    fn enrol_command(&self, why: &str) -> Option<String> {
        if !key_rejected(why) {
            return None;
        }
        match self.secure_boot() {
            SecureBoot::NotEnrolled { command } if !command.is_empty() => Some(command),
            _ => None,
        }
    }

    /// Whether the USB rule is in place.
    pub fn usb_rule_installed(&self) -> bool {
        self.sys.exists(USB_RULE_PATH)
    }

    /// Writes the USB rule and has udev read it, if it isn't there yet.
    fn usb_rule_install_steps(&self) -> Vec<Step> {
        if self.usb_rule_installed() {
            return Vec::new();
        }
        let reload = || Step::Run("udevadm control --reload-rules".into());
        // A rule udev didn't take up isn't left behind to pass for set up
        // Readable by everyone whatever the umask, so the link can check it
        let readable = Step::Run(format!("chmod 644 {}", quote(USB_RULE_PATH)));
        vec![Step::Apply(vec![Step::Write(USB_RULE_PATH.into(), USB_RULE.into()), readable, reload(), udev_trigger()],
                         vec![Step::Run(format!("rm -f {}", quote(USB_RULE_PATH))), reload()])]
    }

    fn usb_rule_remove_steps(&self) -> Vec<Step> {
        if !self.usb_rule_installed() {
            return Vec::new();
        }
        vec![Step::Run(format!("rm -f {}", quote(USB_RULE_PATH))), Step::Run("udevadm control --reload-rules".into()), udev_trigger()]
    }

    /// The cameras and the USB rule, whichever of them isn't there yet, behind one password prompt. Each is looked at on its own:
    /// cameras that already work don't stop the rule from being written, a rule that's there doesn't stop the cameras from loading
    /// and neither one failing stops the other.
    pub fn install(&self, persist: bool, extras: bool) -> SetupResult {
        // Cameras that are there (or in the way) stop only the cameras: the USB rule is its own button
        let (load, done) = match self.load_steps(persist, extras) {
            Ok(load) => load,
            Err(refused) => return refused,
        };
        let rule = self.usb_rule_install_steps();
        if rule.is_empty() {
            return self.run_load(&load, done);
        }
        match self.privileged_groups(&[rule, load], 60, [tr("Couldn't change the USB rule"), tr("modprobe failed")]) {
            Err(refused) => refused,
            Ok([rule, cameras]) => {
                let rule = rule.map(|why| tr("The USB link wasn't set up: {message}").field("message", &why));
                match cameras {
                    // The cameras work, so a start waiting on them goes ahead
                    None => match rule {
                        None => done,
                        Some(rule) => ok(format!("{} {rule}", done.message)),
                    },
                    Some(why) => {
                        let why = self.change_error(failed(why)).message;
                        let command = self.enrol_command(&why);
                        SetupResult { command: command.clone(), ..failed(std::iter::once(load_error(why, command.is_some())).chain(rule).collect::<Vec<_>>().join(" ")) }
                    }
                }
            }
        }
    }

    /// The USB rule alone: written or removed behind one password prompt, the cameras untouched.
    pub fn set_usb_rule(&self, on: bool) -> SetupResult {
        let steps = if on { self.usb_rule_install_steps() } else { self.usb_rule_remove_steps() };
        if steps.is_empty() {
            return ok(if on { tr("The USB link is already set up") } else { tr("The USB rule is not installed") });
        }
        let r = self.privileged(&steps, 30, &tr("Couldn't change the USB rule"));
        if !r.ok {
            // By hand it may work, and a terminal shows more of what's wrong
            let command = r.command.or_else(|| (r.message != CANCELLED).then(|| manual_command(&steps)));
            return SetupResult { command, ..r };
        }
        ok(if on { tr("Wrote {path}").field("path", USB_RULE_PATH) } else { tr("Removed {path}").field("path", USB_RULE_PATH) })
    }

    /// Both pieces, whichever are there, behind one password prompt: cameras unloaded, boot files and USB rule removed. A busy
    /// camera stops only the cameras' part.
    pub fn remove_all(&self) -> SetupResult {
        let mut cameras = Vec::new();
        if self.module_loaded() {
            cameras.push(Step::Run("modprobe -r v4l2loopback".into()));
        }
        cameras.extend(self.persist_remove_steps());
        let rule = self.usb_rule_remove_steps();
        let text = tr("Couldn't remove the setup");
        if cameras.is_empty() || rule.is_empty() {
            let steps = [cameras, rule].concat();
            if steps.is_empty() {
                return ok(tr("Not set up"));
            }
            let r = self.privileged(&steps, 60, &text);
            return if r.ok { ok(tr("Removed")) } else { r };
        }
        match self.privileged_groups(&[cameras, rule], 60, [text.clone(), text]) {
            Err(refused) => refused,
            Ok([None, None]) => ok(tr("Removed")),
            Ok([cameras, rule]) => {
                let cameras = cameras.map(|why| tr("The cameras weren't removed: {message}").field("message", &why));
                let rule = rule.map(|why| tr("The USB rule wasn't removed: {message}").field("message", &why));
                failed(cameras.into_iter().chain(rule).collect::<Vec<_>>().join(" "))
            }
        }
    }

    /// Add a v4l2loopback camera for each of these slots, behind one password prompt. Telescope's boot file, if there is
    /// one, asks for the extra cameras from then on.
    pub fn add_devices(&self, slots: &[u32]) -> SetupResult {
        let labels: Vec<String> = slots.iter().map(|n| slot_label(*n)).collect();
        let mut steps = if self.can_add() {
            labels.iter().map(|l| Step::Run(format!("{CTL} add -n {}", quote(l)))).collect()
        } else {
            match self.add_steps(slots) {
                Ok(steps) => steps,
                Err(refused) => return refused,
            }
        };
        steps.extend(self.refresh_steps(Shape::Extras));
        let r = self.change_error(self.privileged(&steps, 60, &tr("v4l2loopback couldn't add the cameras")));
        if r.ok { ok(labels.join(", ")) } else { r }
    }

    /// Take the cameras add_devices added (their /dev/video nodes) away again, behind one password prompt. Telescope's
    /// boot file, if there is one, stops asking for them.
    pub fn remove_devices(&self, devices: &[String]) -> SetupResult {
        let mut steps: Vec<Step> = if self.can_add() {
            devices.iter().map(|d| Step::Run(format!("{CTL} delete {}", quote(d)))).collect()
        } else {
            let now = self.cameras();
            let kept: Vec<Camera> = now.iter().filter(|c| !devices.contains(&node(c.number))).cloned().collect();
            match self.change_steps(&now, &kept) {
                Ok(steps) => steps,
                Err(refused) => return refused,
            }
        };
        steps.extend(self.refresh_steps(Shape::Base));
        let r = self.change_error(self.privileged(&steps, 60, &tr("v4l2loopback couldn't remove them (an app may still have one open)")));
        if r.ok { ok(devices.join(", ")) } else { r }
    }

    /// Whether Telescope's own boot files exist: (modprobe.d, modules-load.d).
    pub fn persist_status(&self) -> (bool, bool) {
        (self.sys.exists(PERSIST_MODPROBE_CONF), self.sys.exists(PERSIST_MODULES_CONF))
    }

    /// Either boot file counts: the switch shows on (_refresh_persist_status).
    pub fn persisted(&self) -> bool {
        let (modprobe, modules) = self.persist_status();
        modprobe || modules
    }

    /// Other modprobe.d files (not ours) that already set v4l2loopback options.
    pub fn conflicting_confs(&self) -> Vec<String> {
        let mut confs = self.sys.modprobe_confs();
        confs.sort();
        confs.into_iter().filter(|(path, text)| {
            path != PERSIST_MODPROBE_CONF && text.as_deref().is_some_and(|t| t.lines().any(|l| {
                let l = l.trim();
                !l.is_empty() && !l.starts_with('#') && l.contains("v4l2loopback")
            }))
        }).map(|(p, _)| p).collect()
    }

    /// What Telescope's own boot file asks for: the extra cameras if it lists them, else the base pair (also with no
    /// file, or one that can't be read).
    pub fn boot_shape(&self) -> Shape {
        match self.own_conf_text() {
            Some(text) if text_has_extras(&text) => Shape::Extras,
            _ => Shape::Base,
        }
    }

    /// The text of Telescope's own modprobe.d file, None if it isn't there or can't be read.
    fn own_conf_text(&self) -> Option<String> {
        if !self.sys.exists(PERSIST_MODPROBE_CONF) {
            return None;
        }
        self.sys.modprobe_confs().into_iter().find(|(path, _)| path == PERSIST_MODPROBE_CONF).and_then(|(_, text)| text)
    }

    fn persist_steps(&self, shape: Shape) -> Vec<Step> {
        [persist_steps(shape), self.dracut_steps()].concat()
    }

    /// Has dracut leave the module out of the initramfs, if it isn't told yet.
    fn dracut_steps(&self) -> Vec<Step> {
        if !self.sys.exists(DRACUT_CONFS) || self.sys.exists(PERSIST_DRACUT_CONF) {
            return Vec::new();
        }
        vec![Step::Write(PERSIST_DRACUT_CONF.into(), "omit_drivers+=\" v4l2loopback \"".into()), initramfs_step()]
    }

    fn persist_files(&self) -> Vec<&'static str> {
        [PERSIST_MODPROBE_CONF, PERSIST_MODULES_CONF, PERSIST_DRACUT_CONF].into_iter().filter(|p| self.sys.exists(p)).collect()
    }

    /// Deletes the boot files that are there, from an initramfs built with them too (Telescope up to 5.4.0 let that happen).
    fn persist_remove_steps(&self) -> Vec<Step> {
        let files = self.persist_files();
        if files.is_empty() {
            return Vec::new();
        }
        let mut steps = vec![Step::Run(format!("rm -f {}", files.iter().map(|p| quote(p)).collect::<Vec<_>>().join(" ")))];
        steps.extend(self.sys.exists(DRACUT_CONFS).then(initramfs_step));
        steps
    }

    /// The steps that bring Telescope's own boot file (never anyone else's) up to shape, if it's there and says
    /// something else. Nothing when it isn't there: switching the boot files on is persist_enable's job.
    fn refresh_steps(&self, shape: Shape) -> Vec<Step> {
        if !self.sys.exists(PERSIST_MODPROBE_CONF) {
            return Vec::new();
        }
        let line = options_line(shape);
        // One we can't read might ask for the extras, so it's left alone rather than guessed over
        let Some(text) = self.own_conf_text() else { return Vec::new() };
        let mut steps = self.dracut_steps();
        if options_in(&text) != Some(line.trim_end()) {
            steps.push(Step::Write(PERSIST_MODPROBE_CONF.into(), line.trim_end().into()));
        }
        steps
    }

    /// Write the boot files, asking for the extra cameras too if they exist right now; nothing to do if the files
    /// are there already.
    pub fn persist_enable(&self, extras: bool) -> SetupResult {
        let (a, b) = self.persist_status();
        if a || b {
            return ok(tr("Already persisted: {path}").field("path", PERSIST_MODPROBE_CONF));
        }
        let conflicts = self.conflicting_confs();
        if !conflicts.is_empty() {
            return failed(tr("Existing v4l2loopback config found in {paths} - remove it first").field("paths", conflicts.join(", ")));
        }
        let shape = if extras { Shape::Extras } else { Shape::Base };
        let r = self.privileged(&self.persist_steps(shape), 30, &tr("Failed to write persistence files"));
        if !r.ok {
            return r;
        }
        ok(tr("Wrote {first} and {second}").field("first", PERSIST_MODPROBE_CONF).field("second", PERSIST_MODULES_CONF))
    }

    /// Remove Telescope's boot files; doesn't unload the running module.
    pub fn persist_disable(&self) -> SetupResult {
        let existing = self.persist_files();
        if existing.is_empty() {
            return ok(tr("Nothing to remove"));
        }
        let r = self.privileged(&self.persist_remove_steps(), 30, &tr("Failed to remove persistence files"));
        if !r.ok {
            return r;
        }
        ok(tr("Removed {paths}").field("paths", existing.join(", ")))
    }
}

/// The system as it is.
pub struct Real;

impl System for Real {
    fn run(&self, cmd: &[String], timeout_s: u64) -> (i32, String, String) {
        use std::process::{Command, Stdio};
        let child = Command::new(&cmd[0]).args(&cmd[1..]).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (-1, String::new(), format!("Not found: {}", cmd[0])),
            Err(e) => return (-1, String::new(), e.to_string()),
        };
        let until = std::time::Instant::now() + std::time::Duration::from_secs(timeout_s);
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(20)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return (-2, String::new(), "Timed out".into());
                }
            }
        }
        match child.wait_with_output() {
            Ok(out) => (out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into(), String::from_utf8_lossy(&out.stderr).into()),
            Err(e) => (-1, String::new(), e.to_string()),
        }
    }

    fn which(&self, program: &str) -> bool {
        std::env::var_os("PATH").is_some_and(|path| std::env::split_paths(&path).any(|d| d.join(program).is_file()))
    }

    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(path).exists()
    }

    fn camera_ready(&self) -> bool {
        #[cfg(target_os = "linux")]
        return crate::v4l2::main_camera_ready_in(crate::v4l2::SYSFS, self.exists(PHONE_DEV));
        #[cfg(not(target_os = "linux"))]
        false
    }

    fn modprobe_confs(&self) -> Vec<(String, Option<String>)> {
        let Ok(entries) = std::fs::read_dir("/etc/modprobe.d") else { return Vec::new() };
        entries.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|x| x == "conf"))
            .map(|p| (p.to_string_lossy().to_string(), std::fs::read_to_string(&p).ok())).collect()
    }

    fn read(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    fn ctl_help(&self) -> String {
        // Asked again only once another tool is installed
        static ASKED: std::sync::Mutex<Option<(std::time::SystemTime, String)>> = std::sync::Mutex::new(None);
        let installed = std::env::var_os("PATH").and_then(|path| std::env::split_paths(&path).find_map(|d| std::fs::metadata(d.join(CTL)).ok()?.modified().ok()));
        let mut asked = ASKED.lock().unwrap();
        match (&*asked, installed) {
            (Some((at, help)), Some(now)) if *at == now => help.clone(),
            _ => {
                let (code, help, _) = self.run(&[CTL.into(), "--help".into()], 2);
                *asked = installed.filter(|_| code >= 0).map(|at| (at, help.clone()));
                help
            }
        }
    }

    fn loopbacks(&self) -> Vec<(u32, String)> {
        #[cfg(target_os = "linux")]
        return crate::v4l2::loopbacks_in(crate::v4l2::SYSFS);
        #[cfg(not(target_os = "linux"))]
        Vec::new()
    }

    #[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
    fn camera_users(&self, numbers: &[u32]) -> (bool, Vec<String>) {
        #[cfg(target_os = "linux")]
        return crate::v4l2::users_at(&numbers.iter().map(|n| node(*n)).collect::<Vec<_>>(), std::process::id(), "/proc");
        #[cfg(not(target_os = "linux"))]
        (false, Vec::new())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn either_boot_file_counts_as_persisted() {
        for (existing, persisted) in [(vec![PERSIST_MODPROBE_CONF], true), (vec![PERSIST_MODULES_CONF], true), (vec![], false)] {
            let fake = Fake { existing: existing.iter().map(|p| p.to_string()).collect(), ..Fake::default() };
            assert_eq!(Setup { sys: &fake }.persisted(), persisted, "{existing:?}");
        }
    }

    #[derive(Default)]
    struct Fake {
        tools: Vec<&'static str>,
        results: RefCell<Vec<(i32, String, String)>>,
        calls: RefCell<Vec<(Vec<String>, u64)>>,
        existing: Vec<String>,
        confs: Vec<(String, Option<String>)>,
        lsmod: Option<(i32, String)>,
        files: Vec<(String, Vec<u8>)>,
        ready: bool,
        missing: bool,
        /// v4l2loopback 0.12.7, as Ubuntu 24.04 has it.
        old: bool,
        cameras: Vec<(u32, &'static str)>,
        users: (bool, Vec<String>),
        waits: std::cell::Cell<u32>,
    }

    /// What 0.12.7's v4l2loopback-ctl prints on stdout for anything it doesn't know, `add` included, before it exits with 1.
    const OLD_HELP: &str = "Usage:\n    /usr/bin/v4l2loopback-ctl [command] [args]\n\nCommands:\n     set-fps <FPS> /dev/videoX  Set device fps\n     set-timeout-image <IMAGE> /dev/videoX  Set timeout\n     set-caps <CAPS> /dev/videoX  Fix format for the device\n";

    impl Fake {
        fn with(tools: &[&'static str], results: &[(i32, &str, &str)]) -> Fake {
            Fake {
                tools: tools.to_vec(),
                results: RefCell::new(results.iter().map(|(a, b, c)| (*a, b.to_string(), c.to_string())).collect()),
                ..Fake::default()
            }
        }
        fn calls(&self) -> Vec<(Vec<String>, u64)> {
            self.calls.borrow().iter().filter(|(c, _)| c[0] != "lsmod").cloned().collect()
        }
    }

    impl System for Fake {
        fn run(&self, cmd: &[String], timeout_s: u64) -> (i32, String, String) {
            if cmd[0] == "lsmod" {
                let (rc, out) = self.lsmod.clone().unwrap_or((0, String::new()));
                return (rc, out, String::new());
            }
            if cmd[..2] == ["modinfo", "-F"] {
                return if self.missing { (1, String::new(), "modinfo: ERROR: Module v4l2loopback not found.".into()) } else { (0, String::new(), String::new()) };
            }
            if cmd == [CTL, "--help"] {
                return if self.old { (1, OLD_HELP.into(), String::new()) } else { (0, "  or:  v4l2loopback-ctl add [OPTIONS]\n".into(), String::new()) };
            }
            self.calls.borrow_mut().push((cmd.to_vec(), timeout_s));
            let mut r = self.results.borrow_mut();
            if r.len() > 1 { r.remove(0) } else { r[0].clone() }
        }
        fn which(&self, program: &str) -> bool {
            self.tools.contains(&program)
        }
        fn exists(&self, path: &str) -> bool {
            self.existing.iter().any(|e| e == path) || path == CONTROL_DEV && !self.old && self.which(CTL)
        }
        fn loopbacks(&self) -> Vec<(u32, String)> {
            self.cameras.iter().map(|(n, name)| (*n, name.to_string())).collect()
        }
        fn camera_users(&self, _numbers: &[u32]) -> (bool, Vec<String>) {
            self.users.clone()
        }
        fn wait_a_moment(&self) {
            self.waits.set(self.waits.get() + 1);
        }
        fn camera_ready(&self) -> bool {
            self.ready
        }
        fn modprobe_confs(&self) -> Vec<(String, Option<String>)> {
            self.confs.clone()
        }
        fn read(&self, path: &str) -> Option<Vec<u8>> {
            self.files.iter().find(|(p, _)| p == path).map(|(_, b)| b.clone())
        }
    }

    fn setup(f: &Fake) -> Setup<'_> {
        Setup { sys: f }
    }

    #[test]
    fn a_module_someone_else_loaded_gets_a_camera_added_beside_theirs() {
        // Fedora's package loads it at boot with OBS's camera alone
        let script = |existing: &[&str], persist: bool| {
            let mut f = Fake::with(&["pkexec", "v4l2loopback-ctl"], &[(0, "", "")]);
            (f.lsmod, f.existing) = (Some((0, "v4l2loopback".into())), existing.iter().map(|p| p.to_string()).collect());
            assert_eq!(setup(&f).setup(persist), ok("Telescope"));
            f.calls()[0].0[3].clone().strip_suffix(" && udevadm settle --timeout=10").expect("waits for udev").to_string()
        };
        assert_eq!(script(&[], false), "v4l2loopback-ctl add -x 1 -n Telescope /dev/video11");
        assert_eq!(script(&[PHONE_DEV], false), "v4l2loopback-ctl add -x 1 -n Telescope", "another app's camera has the number");
        let kept = script(&[], true);
        assert!(kept.contains(PERSIST_MODPROBE_CONF) && kept.ends_with("add -x 1 -n Telescope /dev/video11") && !kept.contains("modprobe -r"), "{kept}");

        let mut f = Fake::with(&["pkexec", "v4l2loopback-ctl"], &[(0, "", "")]);
        (f.lsmod, f.ready) = (Some((0, "v4l2loopback".into())), true);
        assert!(setup(&f).setup(false).ok && f.calls().is_empty(), "Telescope's camera is there: nothing to ask a password for");
    }

    #[test]
    fn options_line_contains_every_runtime_parameter() {
        for shape in [Shape::Base, Shape::Extras] {
            let line = options_line(shape);
            assert!(line.starts_with("options v4l2loopback ") && line.ends_with('\n'));
            for (k, v) in params(shape) {
                assert!(line.contains(k) && line.contains(&v));
            }
        }
    }

    #[test]
    fn the_two_shapes_name_the_cameras_like_windows_does() {
        assert_eq!(options_line(Shape::Base),
                   "options v4l2loopback devices=2 video_nr=10,11 card_label=\"OBS Virtual Camera,Telescope\" exclusive_caps=1\n");
        assert_eq!(options_line(Shape::Extras),
                   "options v4l2loopback devices=5 video_nr=10,11,12,13,14 card_label=\"OBS Virtual Camera,Telescope,Telescope #2,Telescope #3,Telescope #4\" exclusive_caps=1\n");
        assert_eq!((old_slot_label(0), old_slot_label(3)), ("Phone Camera".to_string(), "Phone Camera 4".to_string()));
    }

    #[test]
    fn module_loaded() {
        for (rc, out, expected) in [(0, "v4l2loopback 123 0\n", true), (0, "other 123 0\n", false), (1, "v4l2loopback", false)] {
            let f = Fake { lsmod: Some((rc, out.into())), ..Fake::default() };
            assert_eq!(setup(&f).module_loaded(), expected);
        }
    }

    #[test]
    fn device_and_combined_loaded_checks() {
        let f = Fake { lsmod: Some((0, "v4l2loopback".into())), existing: vec![PHONE_DEV.into()], ..Fake::default() };
        assert!(setup(&f).devices_ready() && setup(&f).is_loaded());
        let f = Fake { existing: vec![PHONE_DEV.into()], ..Fake::default() };
        assert!(!setup(&f).is_loaded());
    }

    #[test]
    fn pkexec_runs_the_whole_operation_behind_one_prompt() {
        let f = Fake::with(&["pkexec", "sudo"], &[(0, "", "")]);
        assert_eq!(setup(&f).unload(), ok("Module unloaded"));
        assert_eq!(f.calls(), [(vec!["pkexec".into(), "sh".into(), "-c".into(), "modprobe -r v4l2loopback".into()], 30)]);
    }

    #[test]
    fn cancelling_the_prompt_is_not_an_error_to_explain() {
        let f = Fake::with(&["pkexec", "sudo"], &[(126, "", "")]);
        assert_eq!(setup(&f).unload(), failed(CANCELLED));
        assert_eq!(f.calls().len(), 1);
    }

    #[test]
    fn no_polkit_agent_tries_cached_sudo_then_hands_back_the_command() {
        let f = Fake::with(&["pkexec", "sudo"], &[(127, "", "no agent"), (1, "", "sudo: a password is required")]);
        let r = setup(&f).unload();
        assert_eq!((r.ok, r.message.as_str()), (false, NO_PROMPT));
        assert_eq!(r.command.as_deref(), Some("sudo modprobe -r v4l2loopback"));
        assert_eq!(f.calls()[1].0, ["sudo", "-n", "sh", "-c", "modprobe -r v4l2loopback"]);
        let f = Fake::with(&["pkexec", "sudo"], &[(127, "", ""), (0, "", "")]);
        assert!(setup(&f).unload().ok);
    }

    #[test]
    fn sudo_is_never_run_where_it_could_ask_for_a_password() {
        let f = Fake::with(&["sudo"], &[(1, "", "sudo: a password is required")]);
        let r = setup(&f).reload();
        assert!(f.calls().iter().all(|(c, _)| c[..2] == ["sudo".to_string(), "-n".to_string()]));
        assert!(r.command.unwrap().starts_with("sudo modprobe -r v4l2loopback && sleep 0.5 && sudo modprobe v4l2loopback"));
        let f = Fake::with(&[], &[(0, "", "")]);
        assert_eq!(setup(&f).unload().command.as_deref(), Some("sudo modprobe -r v4l2loopback"));
        assert!(f.calls().is_empty());
    }

    #[test]
    fn other_failures_pass_through() {
        let f = Fake::with(&["pkexec"], &[(1, "", "")]);
        assert_eq!(setup(&f).unload(), failed("modprobe -r failed"));
        assert_eq!(setup(&f).reload(), failed("reload failed"));
    }

    #[test]
    fn reload_uses_shared_parameters() {
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert_eq!(setup(&f).reload(), ok("/dev/video11 + /dev/video10"));
        let (cmd, timeout) = f.calls()[0].clone();
        assert_eq!(cmd[..3], ["pkexec".to_string(), "sh".to_string(), "-c".to_string()]);
        for (_, v) in params(Shape::Base) {
            assert!(cmd[3].contains(&v));
        }
        assert!(cmd[3].contains("card_label=OBS Virtual Camera,Telescope exclusive_caps=1") || cmd[3].contains("card_label='OBS Virtual Camera,Telescope'"));
        assert_eq!(timeout, 90);
    }

    #[test]
    fn load_refuses_a_conflicting_device() {
        let f = Fake { existing: vec![OBS_DEV.into()], ..Fake::default() };
        assert_eq!(setup(&f).setup(false), failed("/dev/video10 already exists and is not a v4l2loopback device."));
    }

    #[test]
    fn load_invokes_modprobe_and_handles_failure() {
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert_eq!(setup(&f).setup(false), ok("Loaded: /dev/video11 + /dev/video10"));
        let (cmd, timeout) = f.calls()[0].clone();
        assert!(cmd[3].starts_with("modprobe v4l2loopback ") && !cmd[3].contains("printf"));
        assert_eq!(timeout, 60);
        let f = Fake::with(&["pkexec"], &[(1, "", "denied")]);
        assert_eq!(setup(&f).setup(false), failed("denied"));
        let f = Fake::with(&["pkexec"], &[(1, "", "modprobe: FATAL: Module v4l2loopback not found")]);
        assert!(setup(&f).setup(false).message.contains("isn't installed"));
    }

    #[test]
    fn a_missing_module_is_told_without_asking_for_a_password() {
        let f = Fake { missing: true, ..Fake::with(&["pkexec"], &[(0, "", "")]) };
        for r in [setup(&f).setup(true), setup(&f).install(true, false)] {
            assert!(!r.ok && r.message.starts_with("v4l2loopback isn't installed"), "{r:?}");
        }
        assert!(f.calls().is_empty(), "{:?}", f.calls());
    }

    #[test]
    fn setup_with_persist_writes_the_boot_config_in_the_same_prompt() {
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert!(setup(&f).setup(true).ok);
        assert_eq!(f.calls().len(), 1);
        let s = &f.calls()[0].0[3];
        assert!(s.contains(PERSIST_MODPROBE_CONF) && s.contains(PERSIST_MODULES_CONF));
        assert!(s.find("printf").unwrap() < s.find("modprobe v4l2loopback").unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn persist_script_writes_the_exact_boot_config() {
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert!(setup(&f).setup(true).ok);
        let s = f.calls()[0].0[3].clone();
        let dir = telescope_core::testing::scratch_dir("persist");
        let local = s.replace("/etc/modprobe.d/", "a-").replace("/etc/modules-load.d/", "b-");
        let writes = local.split(" && modprobe").next().unwrap();
        let st = std::process::Command::new("sh").arg("-c").arg(writes).current_dir(&dir).status().unwrap();
        assert!(st.success());
        assert_eq!(std::fs::read_to_string(dir.join("a-99-telescope-v4l2loopback.conf")).unwrap(), options_line(Shape::Base));
        assert_eq!(std::fs::read_to_string(dir.join("b-99-telescope-v4l2loopback.conf")).unwrap(), "v4l2loopback\n");
    }

    #[test]
    fn dracut_leaves_the_module_out_so_the_boot_files_count() {
        let fake = |more: &[&str], text: Option<&str>| {
            let mut f = Fake { lsmod: Some((0, "v4l2loopback".into())), ..with_boot_file(text.unwrap_or_default()) };
            f.existing.retain(|_| text.is_some());
            f.existing.extend(more.iter().map(|p| p.to_string()));
            f
        };
        let (omit, rebuild) = (format!("> {PERSIST_DRACUT_CONF}"), "dracut --force");
        let current = options_line(Shape::Base);
        let told = [DRACUT_CONFS, PERSIST_DRACUT_CONF];

        let f = fake(&[DRACUT_CONFS], None);
        assert!(setup(&f).persist_enable(false).ok);
        assert!(script_of(&f).find(&omit).expect("written") < script_of(&f).find(rebuild).expect("rebuilt"));
        let f = fake(&[DRACUT_CONFS], Some(&current));
        assert!(setup(&f).setup(false).ok);
        assert!(script_of(&f).contains(&omit) && script_of(&f).matches(rebuild).count() == 1, "a setup from before this gets it too");
        let f = fake(&told, Some(&current));
        assert!(setup(&f).setup(false).ok);
        assert!(!script_of(&f).contains(&omit) && script_of(&f).contains(rebuild), "a rebuild that was cut short is done again");
        let f = fake(&told, Some(&current));
        assert!(setup(&f).add_devices(&[1]).ok);
        assert!(!script_of(&f).contains(rebuild), "the module isn't in there any more");
        for all in [false, true] {
            let f = fake(&told, Some(&current));
            let removed = if all { setup(&f).remove_all() } else { setup(&f).persist_disable() };
            assert!(removed.ok);
            let s = script_of(&f);
            let removed = s.find("rm -f").expect("removes");
            assert!(removed < s.find(rebuild).expect("rebuilds") && s[removed..].contains(PERSIST_DRACUT_CONF), "{s}");
        }
        let f = fake(&[], None);
        assert!(setup(&f).persist_enable(false).ok);
        assert!(!script_of(&f).contains("dracut"), "Ubuntu and Arch have no dracut");
    }

    #[test]
    fn setup_leaves_someone_elses_boot_config_alone() {
        let mut f = Fake::with(&["pkexec"], &[(0, "", "")]);
        f.confs = vec![("/etc/modprobe.d/other.conf".into(), Some("options v4l2loopback devices=1".into()))];
        assert!(setup(&f).setup(true).ok);
        assert!(!f.calls()[0].0[3].contains("printf"));
    }

    #[test]
    fn persist_status_reports_each_file() {
        let f = Fake { existing: vec![PERSIST_MODPROBE_CONF.into()], ..Fake::default() };
        assert_eq!(setup(&f).persist_status(), (true, false));
    }

    #[test]
    fn find_conflicting_configs_skips_ours_comments_and_read_errors() {
        let f = Fake {
            confs: vec![
                ("/etc/modprobe.d/missing.conf".into(), None),
                ("/etc/modprobe.d/conflict.conf".into(), Some("options v4l2loopback devices=1\n".into())),
                ("/etc/modprobe.d/comment.conf".into(), Some("# options v4l2loopback devices=1\n".into())),
                (PERSIST_MODPROBE_CONF.into(), Some("options v4l2loopback devices=2".into())),
            ],
            ..Fake::default()
        };
        assert_eq!(setup(&f).conflicting_confs(), ["/etc/modprobe.d/conflict.conf"]);
    }

    #[test]
    fn persist_enable_is_idempotent_and_refuses_conflicts() {
        let f = Fake { existing: vec![PERSIST_MODPROBE_CONF.into()], ..Fake::default() };
        assert!(setup(&f).persist_enable(false).ok);
        let f = Fake { confs: vec![("/etc/conflict.conf".into(), Some("options v4l2loopback x".into()))], ..Fake::default() };
        let r = setup(&f).persist_enable(false);
        assert!(!r.ok && r.message.contains("/etc/conflict.conf"));
    }

    #[test]
    fn persist_enable_writes_both_files_and_surfaces_errors() {
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert!(setup(&f).persist_enable(false).ok);
        let s = f.calls()[0].0.last().unwrap().clone();
        assert!(s.contains(PERSIST_MODPROBE_CONF) && s.contains(PERSIST_MODULES_CONF) && s.contains(options_line(Shape::Base).trim_end()));
        let f = Fake::with(&["pkexec"], &[(1, "", "")]);
        assert_eq!(setup(&f).persist_enable(false), failed("Failed to write persistence files"));
    }

    #[test]
    fn persist_disable_noop_remove_and_error() {
        let f = Fake::default();
        assert_eq!(setup(&f).persist_disable(), ok("Nothing to remove"));
        let mut f = Fake::with(&["pkexec"], &[(0, "", "")]);
        f.existing = vec![PERSIST_MODPROBE_CONF.into(), PERSIST_MODULES_CONF.into()];
        let r = setup(&f).persist_disable();
        assert!(r.ok && r.message.starts_with("Removed "));
        assert!(f.calls()[0].0[3].starts_with("rm -f "));
        let mut f = Fake::with(&["pkexec"], &[(1, "", "denied")]);
        f.existing = vec![PERSIST_MODPROBE_CONF.into()];
        assert_eq!(setup(&f).persist_disable(), failed("denied"));
    }

    #[test]
    fn adding_cameras_runs_one_privileged_script() {
        let f = Fake::with(&["pkexec", "v4l2loopback-ctl"], &[(0, "", "")]);
        assert_eq!(setup(&f).add_devices(&[1, 2]), ok("Telescope #2, Telescope #3"));
        assert_eq!(f.calls().len(), 1);
        assert!(f.calls()[0].0.last().unwrap().contains("v4l2loopback-ctl add -n 'Telescope #2' && v4l2loopback-ctl add -n 'Telescope #3'"));
    }

    #[test]
    fn several_cameras_picked_are_all_loaded_behind_one_prompt() {
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert!(setup(&f).install(false, true).ok);
        let calls = f.calls();
        assert!(calls.len() == 1 && calls[0].0.last().unwrap().contains("devices=5"), "{calls:?}");
    }

    // ── A driver that can't add or remove cameras while it runs ─────────────────

    const OBS_AND_US: &[(u32, &str)] = &[(10, OBS_LABEL), (11, "Telescope")];

    /// 0.12.7 loaded with these cameras, whose parameters read as the driver shows them, and this many programs holding one.
    fn old_driver(cameras: &[(u32, &'static str)], numbers: &str, exclusive: &str, held: u32) -> Fake {
        let mut f = Fake::with(&["pkexec", CTL], &[(0, "", "")]);
        (f.old, f.cameras, f.lsmod) = (true, cameras.to_vec(), Some((0, "v4l2loopback 45056 0".into())));
        f.existing = cameras.iter().map(|(n, _)| node(*n)).collect();
        f.files = vec![(format!("{PARAMETERS}/video_nr"), format!("{numbers}\n").into()), (format!("{PARAMETERS}/exclusive_caps"), format!("{exclusive}\n").into()),
                       (REFCNT.into(), format!("{held}\n").into())];
        f
    }

    fn ours(held: u32) -> Fake {
        old_driver(OBS_AND_US, "10,11,-1,-1,-1,-1,-1,-1", "Y,N,N,N,N,N,N,N", held)
    }

    const ALL_FIVE: &str = "devices=5 video_nr=10,11,12,13,14 card_label='OBS Virtual Camera,Telescope,Telescope #2,Telescope #3,Telescope #4' exclusive_caps=1,1,1,1,1";

    #[test]
    fn a_tool_that_only_prints_its_help_or_a_driver_without_its_control_device_cant_add() {
        assert!(!setup(&ours(0)).can_add());
        let new = Fake::with(&[CTL], &[(0, "", "")]);
        assert!(setup(&new).can_add());
        let old_tool = Fake { existing: vec![CONTROL_DEV.into()], ..ours(0) };
        assert!(!setup(&old_tool).can_add(), "a newer driver beside the distro's old tool");
        assert!(!setup(&Fake::default()).can_add(), "no tool");
    }

    #[test]
    fn an_old_driver_is_loaded_again_with_all_the_cameras() {
        let f = ours(0);
        assert_eq!(setup(&f).add_devices(&[1, 2, 3]), ok("Telescope #2, Telescope #3, Telescope #4"));
        let s = script_of(&f);
        assert!(f.calls().len() == 1 && s.contains(ALL_FIVE) && !s.contains(CTL), "{s}");
    }

    #[test]
    fn telescopes_own_camera_joins_the_one_obs_loaded_on_an_old_driver() {
        for (extras, more) in [(false, ""), (true, ",Telescope #2,Telescope #3,Telescope #4")] {
            let f = old_driver(&[(0, OBS_LABEL)], "-1,-1,-1,-1,-1,-1,-1,-1", "Y,N,N,N,N,N,N,N", 0);
            assert_eq!(setup(&f).install(true, extras).message, "Telescope");
            let s = only_call(&f);
            assert!(s.contains(&format!("card_label='OBS Virtual Camera,Telescope{more}' exclusive_caps=1,1")) && s.contains("video_nr=0,11"), "{s}");
            assert!(s.find("modprobe v4l2loopback").unwrap() < s.find(PERSIST_MODPROBE_CONF).unwrap(), "no boot files unless it loaded: {s}");
        }
    }

    #[test]
    fn a_number_something_else_has_is_left_to_it() {
        let mut f = old_driver(&[(0, OBS_LABEL), (12, "Other")], "-1,12,-1,-1,-1,-1,-1,-1", "Y,N,N,N,N,N,N,N", 0);
        f.existing.push(PHONE_DEV.into());
        assert!(setup(&f).install(false, true).ok);
        assert!(script_of(&f).contains("video_nr=0,12,13,14,15,16 "), "{}", script_of(&f));
        let full: Vec<(u32, &str)> = (0..6).map(|n| (n, "Other")).collect();
        let f = old_driver(&full, "-1,-1,-1,-1,-1,-1,-1,-1", "N,N,N,N,N,N,N,N", 0);
        assert!(!setup(&f).add_devices(&[1, 2, 3]).ok && f.calls().is_empty());
    }

    #[test]
    fn a_camera_in_use_is_said_before_the_password_with_what_to_do() {
        for (users, says) in [((true, vec![]), "Stop all streams and try again."), ((false, vec!["OBS".to_string()]), "Close OBS and try again."),
                              ((true, vec!["OBS".into(), "zoom".into()]), "Stop all streams, close OBS and zoom and try again."), ((false, vec![]), "Close every app")] {
            let f = Fake { users, ..ours(1) };
            for r in [setup(&f).add_devices(&[1]), setup(&f).remove_devices(&[PHONE_DEV.into()]), setup(&f).install(false, false)] {
                assert!(!r.ok && r.message.starts_with(says), "{r:?}");
            }
            assert!(f.calls().is_empty(), "no prompt");
        }
        // One opened between the look and the password
        let f = Fake { results: vec![(1, String::new(), "modprobe: FATAL: Module v4l2loopback is in use.".into())].into(), ..ours(0) };
        assert!(setup(&f).add_devices(&[1]).message.contains("Close every app"));
    }

    #[test]
    fn the_window_gets_its_answer_at_once_while_an_app_holds_the_camera() {
        let f = ours(1);
        assert!(setup(&f).taken() && f.waits.get() == 0);
        assert!(!setup(&ours(0)).taken(), "free, so Telescope's camera can be added");
        let new = Fake { files: ours(1).files, ..Fake::with(&[CTL], &[(0, "", "")]) };
        assert!(!setup(&new).taken(), "added while it runs");
        assert!(!setup(&f).add_devices(&[1]).ok && f.waits.get() > 0, "changing the cameras waits for Telescope's own to close");
    }

    // 0.12.7 splits "Foo, Inc Cam" into two names, and Telescope's would go to the camera after its own
    #[test]
    fn a_comma_in_another_apps_camera_name_moves_no_name() {
        let f = old_driver(&[(0, "Foo, Inc Cam"), (11, "Telescope")], "-1,11,-1", "N,N,N", 0);
        assert!(setup(&f).add_devices(&[1]).ok);
        let s = script_of(&f);
        assert!(s.contains("card_label='Foo Inc Cam,Telescope,Telescope #2' exclusive_caps=0,1,1"), "{s}");
        assert!(s.contains("card_label='Foo Inc Cam,Telescope' exclusive_caps=0,0"), "the way back too: {s}");
    }

    #[test]
    fn removing_on_an_old_driver_loads_it_without_them() {
        let five = [(10, OBS_LABEL), (11, "Telescope"), (12, "Telescope #2"), (13, "Telescope #3"), (14, "Telescope #4")];
        let f = old_driver(&five, "10,11,12,13,14,-1,-1,-1", "Y,N,N,N,N,N,N,N", 0);
        assert!(setup(&f).remove_devices(&[12, 13, 14].map(node)).ok);
        let s = script_of(&f);
        assert!(s.contains("modprobe v4l2loopback devices=2 video_nr=10,11 card_label='OBS Virtual Camera,Telescope' exclusive_caps=1,1"), "{s}");
        let f = old_driver(&[(12, "Telescope #2")], "12,-1", "N,N", 0);
        assert!(setup(&f).remove_devices(&[node(12)]).ok);
        assert_eq!(script_of(&f), "modprobe -r v4l2loopback", "none left");
    }

    // Runs the scripts for real over a stand-in module: a file with what it was loaded with
    #[cfg(unix)]
    #[test]
    fn a_load_that_fails_brings_the_old_cameras_back() {
        let dir = telescope_core::testing::scratch_dir("old-driver");
        let f = Fake { existing: vec![PERSIST_MODPROBE_CONF.into(), node(10), node(11)], confs: vec![(PERSIST_MODPROBE_CONF.into(), Some(options_line(Shape::Base)))], ..ours(0) };
        assert!(setup(&f).add_devices(&[1, 2, 3]).ok);
        let conf = dir.join("boot.conf");
        let module = "sleep() { :; }; udevadm() { :; }; modprobe() { case \"$1\" in -r) rm loaded;; *) shift; case \"$1\" in $refused) return 1;; esac; echo \"$*\" > loaded;; esac; }; ";
        for by_hand in [false, true] {
            for (refused, cameras) in [("devices=5", 2), ("nothing", 5)] {
                std::fs::write(dir.join("loaded"), "devices=2").unwrap();
                let _ = std::fs::remove_file(&conf);
                let steps = [setup(&f).add_steps(&[1, 2, 3]).unwrap(), setup(&f).refresh_steps(Shape::Extras)].concat();
                let script = if by_hand { format!("sudo() {{ if [ \"$1\" = sh ]; then eval \"$3\"; else \"$@\"; fi; }}; {}", manual_command(&steps)) } else { script_of(&f) };
                let script = script.replace(PERSIST_MODPROBE_CONF, &conf.to_string_lossy());
                let worked = std::process::Command::new("sh").current_dir(&dir).args(["-c", &format!("refused={refused}; {module}{script}")]).status().unwrap().success();
                let loaded = std::fs::read_to_string(dir.join("loaded")).unwrap();
                assert!(loaded.starts_with(&format!("devices={cameras} video_nr=10,11")), "{loaded}");
                assert_eq!((worked, conf.exists()), (cameras == 5, cameras == 5), "the boot file follows what loaded, by hand: {by_hand}");
            }
        }
    }

    #[test]
    fn removing_cameras_deletes_each_in_one_privileged_script() {
        let f = Fake::with(&["pkexec", "v4l2loopback-ctl"], &[(0, "", "")]);
        let devs = vec!["/dev/video11".to_string(), "/dev/video12".to_string()];
        assert_eq!(setup(&f).remove_devices(&devs), ok("/dev/video11, /dev/video12"));
        assert_eq!(f.calls().len(), 1);
        assert!(f.calls()[0].0.last().unwrap().contains("v4l2loopback-ctl delete /dev/video11 && v4l2loopback-ctl delete /dev/video12"));
    }

    /// A fake with our boot file there, saying text, plus the pkexec that runs what it's given.
    fn with_boot_file(text: &str) -> Fake {
        let mut f = Fake::with(&["pkexec", "v4l2loopback-ctl"], &[(0, "", "")]);
        f.existing = vec![PERSIST_MODPROBE_CONF.into(), PERSIST_MODULES_CONF.into()];
        f.confs = vec![(PERSIST_MODPROBE_CONF.into(), Some(text.into()))];
        f
    }

    fn script_of(f: &Fake) -> String {
        f.calls()[0].0.last().unwrap().clone()
    }

    const OLD_BOOT_FILE: &str = "options v4l2loopback devices=2 video_nr=10,11 card_label=\"OBS Virtual Camera,Phone Camera\" exclusive_caps=1\n";

    fn base_write() -> String {
        format!("printf '%s\\n' {} > {PERSIST_MODPROBE_CONF}", quote(options_line(Shape::Base).trim_end()))
    }

    fn extras_write() -> String {
        format!("printf '%s\\n' {} > {PERSIST_MODPROBE_CONF}", quote(options_line(Shape::Extras).trim_end()))
    }

    #[test]
    fn an_old_boot_file_is_rewritten_when_loading_with_or_without_persist() {
        for persist in [true, false] {
            let f = with_boot_file(OLD_BOOT_FILE);
            assert!(setup(&f).setup(persist).ok);
            let s = script_of(&f);
            assert!(s.starts_with(&base_write()), "{s}");
            assert!(s.contains("card_label='OBS Virtual Camera,Telescope'"), "{s}");
            assert!(!s.contains(PERSIST_MODULES_CONF), "only our modprobe file is rewritten: {s}");
        }
    }

    #[test]
    fn an_old_boot_file_is_rewritten_when_reloading() {
        let f = with_boot_file(OLD_BOOT_FILE);
        assert!(setup(&f).reload().ok);
        let s = script_of(&f);
        assert!(s.starts_with("modprobe -r v4l2loopback && sleep 0.5 && modprobe v4l2loopback devices=2 "), "{s}");
        assert!(s.ends_with(&base_write()), "{s}");
        assert_eq!(f.calls().len(), 1, "one prompt");
    }

    #[test]
    fn a_boot_file_that_is_already_current_is_left_alone() {
        for text in [options_line(Shape::Base), options_line(Shape::Extras).trim_end().to_string()] {
            let f = with_boot_file(&text);
            assert!(setup(&f).reload().ok);
            assert!(!script_of(&f).contains("printf"));
            let f = with_boot_file(&text);
            assert!(setup(&f).setup(true).ok);
            assert!(!script_of(&f).contains("printf"));
        }
    }

    #[test]
    fn no_boot_file_is_made_when_loading_without_persist() {
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert!(setup(&f).setup(false).ok);
        assert!(!script_of(&f).contains("printf"));
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert!(setup(&f).reload().ok);
        assert!(!script_of(&f).contains("printf"));
    }

    #[test]
    fn someone_elses_files_are_never_rewritten() {
        let mut f = with_boot_file(OLD_BOOT_FILE);
        f.confs.push(("/etc/modprobe.d/other.conf".into(), Some("options v4l2loopback devices=1 card_label=\"Phone Camera\"\n".into())));
        assert!(setup(&f).reload().ok);
        let s = script_of(&f);
        assert_eq!(s.matches("printf").count(), 1);
        assert!(!s.contains("other.conf"));
        // not even when ours is missing
        let mut f = Fake::with(&["pkexec", "v4l2loopback-ctl"], &[(0, "", "")]);
        f.confs = vec![("/etc/modprobe.d/other.conf".into(), Some(OLD_BOOT_FILE.into()))];
        assert!(setup(&f).reload().ok && setup(&f).add_devices(&[1]).ok && setup(&f).remove_devices(&["/dev/video12".into()]).ok);
        assert!(f.calls().iter().all(|(c, _)| !c.last().unwrap().contains("printf")));
    }

    #[test]
    fn adding_cameras_asks_the_boot_file_for_them_after_they_are_added() {
        let f = with_boot_file(options_line(Shape::Base).trim_end());
        assert!(setup(&f).add_devices(&[1, 2, 3]).ok);
        let s = script_of(&f);
        assert!(s.ends_with(&extras_write()), "{s}");
        assert!(s.find("v4l2loopback-ctl add").unwrap() < s.find("printf").unwrap());
        // from an old file too, and nothing to write once it says so
        let f = with_boot_file(OLD_BOOT_FILE);
        assert!(setup(&f).add_devices(&[1]).ok);
        assert!(script_of(&f).ends_with(&extras_write()));
        let f = with_boot_file(options_line(Shape::Extras).trim_end());
        assert!(setup(&f).add_devices(&[1]).ok);
        assert!(!script_of(&f).contains("printf"));
    }

    #[test]
    fn removing_cameras_takes_them_out_of_the_boot_file() {
        let f = with_boot_file(options_line(Shape::Extras).trim_end());
        assert!(setup(&f).remove_devices(&["/dev/video12".into(), "/dev/video13".into()]).ok);
        let s = script_of(&f);
        assert!(s.ends_with(&base_write()), "{s}");
        assert!(s.find("v4l2loopback-ctl delete").unwrap() < s.find("printf").unwrap());
        let f = with_boot_file(options_line(Shape::Base).trim_end());
        assert!(setup(&f).remove_devices(&["/dev/video12".into()]).ok);
        assert!(!script_of(&f).contains("printf"));
    }

    #[test]
    fn cameras_added_or_removed_without_a_boot_file_make_none() {
        let f = Fake::with(&["pkexec", "v4l2loopback-ctl"], &[(0, "", "")]);
        assert!(setup(&f).add_devices(&[1]).ok && setup(&f).remove_devices(&["/dev/video12".into()]).ok);
        assert!(f.calls().iter().all(|(c, _)| !c.last().unwrap().contains("printf")));
    }

    #[test]
    fn switching_the_boot_files_on_matches_the_cameras_there_now() {
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert!(setup(&f).persist_enable(true).ok);
        assert!(script_of(&f).contains(&quote(options_line(Shape::Extras).trim_end())));
        let f = Fake::with(&["pkexec"], &[(0, "", "")]);
        assert!(setup(&f).persist_enable(false).ok);
        assert!(script_of(&f).contains(&quote(options_line(Shape::Base).trim_end())));
    }

    #[test]
    fn loading_follows_the_shape_the_boot_file_asks_for() {
        let f = with_boot_file(options_line(Shape::Extras).trim_end());
        assert_eq!(setup(&f).boot_shape(), Shape::Extras);
        assert!(setup(&f).reload().ok);
        assert!(script_of(&f).contains("modprobe v4l2loopback devices=5 video_nr=10,11,12,13,14 card_label='OBS Virtual Camera,Telescope,Telescope #2,Telescope #3,Telescope #4' exclusive_caps=1"));
        let f = with_boot_file(options_line(Shape::Extras).trim_end());
        assert!(setup(&f).setup(false).ok);
        assert!(script_of(&f).contains("devices=5"));
        // base for the base shape, the old shape, no file and a file that can't be read
        let mut unreadable = with_boot_file("");
        unreadable.confs = vec![(PERSIST_MODPROBE_CONF.into(), None)];
        for f in [with_boot_file(options_line(Shape::Base).trim_end()), with_boot_file(OLD_BOOT_FILE), Fake::default(), unreadable] {
            assert_eq!(setup(&f).boot_shape(), Shape::Base);
        }
    }

    #[test]
    fn a_boot_file_that_cant_be_read_is_never_rewritten() {
        let mut f = with_boot_file("");
        f.confs = vec![(PERSIST_MODPROBE_CONF.into(), None)];
        assert!(setup(&f).reload().ok);
        assert!(!script_of(&f).contains(PERSIST_MODPROBE_CONF), "{}", script_of(&f));
    }

    // ── The cameras and the USB rule are two pieces, each there or not ──────────

    const RULE_WRITE: &str = "70-telescope-aoa.rules";

    /// One of the four states: v4l2loopback loaded with its files and nodes, and the udev rule, each there or not.
    fn state(cameras: bool, rule: bool) -> Fake {
        let mut f = Fake::with(&["pkexec"], &[(0, "", "")]);
        if cameras {
            f.lsmod = Some((0, "v4l2loopback 61440 0".into()));
            f.ready = true;
            f.existing.extend([PHONE_DEV, OBS_DEV, PERSIST_MODPROBE_CONF, PERSIST_MODULES_CONF].map(String::from));
            f.confs = vec![(PERSIST_MODPROBE_CONF.into(), Some(options_line(Shape::Base)))];
        }
        if rule {
            f.existing.push(USB_RULE_PATH.into());
        }
        f
    }

    fn only_call(f: &Fake) -> String {
        assert_eq!(f.calls().len(), 1, "one password prompt: {:?}", f.calls());
        f.calls()[0].0.last().unwrap().clone()
    }

    #[test]
    fn each_piece_is_found_on_its_own() {
        for (cameras, rule) in [(true, true), (true, false), (false, true), (false, false)] {
            let f = state(cameras, rule);
            let setup = setup(&f);
            assert_eq!((setup.is_loaded(), setup.usb_rule_installed()), (cameras, rule), "cameras {cameras}, rule {rule}");
        }
    }

    #[test]
    fn with_neither_there_one_prompt_sets_up_both() {
        let f = state(false, false);
        assert!(setup(&f).install(true, false).ok);
        let script = only_call(&f);
        assert!(script.contains(RULE_WRITE) && script.contains("udevadm control --reload-rules"));
        assert!(script.contains(PERSIST_MODPROBE_CONF) && script.contains("modprobe v4l2loopback"));
        assert!(script.find(RULE_WRITE).unwrap() < script.find("modprobe v4l2loopback").unwrap());
    }

    #[test]
    fn with_neither_there_one_prompt_removes_nothing() {
        let f = state(false, false);
        assert_eq!(setup(&f).remove_all(), ok("Not set up"));
        assert_eq!(setup(&f).set_usb_rule(false), ok("The USB rule is not installed"));
        assert!(f.calls().is_empty(), "no prompt for nothing");
    }

    #[test]
    fn with_only_the_cameras_there_the_missing_rule_is_the_one_thing_set_up() {
        let f = state(true, false);
        assert!(setup(&f).set_usb_rule(true).ok);
        let script = only_call(&f);
        assert!(script.contains(RULE_WRITE) && script.contains("--reload-rules"));
        assert!(!script.contains("modprobe") && !script.contains("v4l2loopback-ctl"), "the cameras are left alone: {script}");
    }

    #[test]
    fn with_only_the_cameras_there_nothing_is_loaded_again() {
        let f = state(true, false);
        assert_eq!(setup(&f).install(true, false), loaded());
        assert!(f.calls().is_empty());
    }

    #[test]
    fn with_only_the_cameras_there_one_prompt_removes_them_and_has_no_rule_to_touch() {
        let f = state(true, false);
        assert!(setup(&f).remove_all().ok);
        let script = only_call(&f);
        assert!(script.starts_with("modprobe -r v4l2loopback"), "unloaded first, so a busy camera changes nothing: {script}");
        assert!(script.contains(PERSIST_MODPROBE_CONF) && script.contains(PERSIST_MODULES_CONF));
        assert!(!script.contains("udevadm") && !script.contains(USB_RULE_PATH));
    }

    #[test]
    fn with_only_the_rule_there_loading_sets_up_the_cameras_and_leaves_the_rule() {
        let f = state(false, true);
        assert!(setup(&f).install(false, false).ok);
        let script = only_call(&f);
        assert!(script.contains("modprobe v4l2loopback"));
        assert!(!script.contains("udevadm") && !script.contains(RULE_WRITE), "already there: {script}");
    }

    #[test]
    fn with_only_the_rule_there_it_can_be_removed_alone_or_set_up_again_for_free() {
        let f = state(false, true);
        assert_eq!(setup(&f).set_usb_rule(true), ok("The USB link is already set up"));
        assert!(f.calls().is_empty());
        assert!(setup(&f).set_usb_rule(false).ok);
        let script = only_call(&f);
        assert!(script.contains(&format!("rm -f {USB_RULE_PATH}")) && script.contains("--reload-rules"));
        assert!(!script.contains("modprobe"));
    }

    #[test]
    fn with_only_the_rule_there_remove_all_removes_the_rule_and_does_not_unload_what_is_not_loaded() {
        let f = state(false, true);
        assert!(setup(&f).remove_all().ok);
        let script = only_call(&f);
        assert!(script.contains(USB_RULE_PATH) && !script.contains("modprobe"));
    }

    #[test]
    fn with_both_there_each_can_go_alone_or_both_go_in_one_prompt() {
        let f = state(true, true);
        assert_eq!(setup(&f).install(true, false), loaded(), "nothing missing to set up");
        assert!(f.calls().is_empty());
        assert!(setup(&f).set_usb_rule(false).ok);
        let rule_only = only_call(&f);
        assert!(rule_only.contains(USB_RULE_PATH) && !rule_only.contains("modprobe") && !rule_only.contains(PERSIST_MODPROBE_CONF));
        let g = state(true, true);
        assert!(setup(&g).remove_all().ok);
        let all = only_call(&g);
        assert!(all.contains("modprobe -r v4l2loopback") && all.contains(PERSIST_MODPROBE_CONF) && all.contains(USB_RULE_PATH), "{all}");
        assert!(all.find("modprobe -r").unwrap() < all.find(USB_RULE_PATH).unwrap(), "cameras first, then the rule");
    }

    #[test]
    fn a_rule_that_couldnt_be_written_comes_with_the_command_and_a_no_doesnt() {
        for (answer, command) in [((1, "", "read-only file system"), true), ((126, "", ""), false)] {
            let r = setup(&Fake::with(&["pkexec"], &[answer])).set_usb_rule(true);
            assert_eq!((r.ok, r.command.is_some_and(|c| c.contains(USB_RULE_PATH) && c.contains("sudo"))), (false, command), "{answer:?}");
        }
    }

    #[test]
    fn a_change_to_the_rule_reaches_a_phone_already_plugged_in() {
        for (rule, on) in [(false, true), (true, false)] {
            let f = state(true, rule);
            assert!(setup(&f).set_usb_rule(on).ok);
            let script = only_call(&f);
            assert!(script.find("--reload-rules").unwrap() < script.find("udevadm trigger").unwrap(), "{script}");
        }
    }

    #[test]
    fn a_step_that_fails_doesnt_stop_the_other_and_the_script_says_which() {
        let dir = telescope_core::testing::scratch_dir("groups");
        let touch = |name: &str| Step::Run(format!("touch {}", quote(&dir.join(name).to_string_lossy())));
        let fails = Step::Run("false".into());
        for (groups, code, made) in [
            ([vec![fails.clone(), touch("skipped")], vec![touch("second")]], Some(21), "second"),
            ([vec![touch("first")], vec![fails.clone()]], Some(22), "first"),
            ([vec![fails.clone()], vec![fails.clone()]], Some(23), ""),
            ([vec![touch("both")], vec![touch("too")]], Some(0), "too"),
        ] {
            let status = std::process::Command::new("sh").args(["-c", &grouped_script(&groups)]).output().unwrap().status;
            assert_eq!(status.code(), code, "{groups:?}");
            assert!(made.is_empty() || dir.join(made).exists(), "{made} of {groups:?}");
        }
        assert!(!dir.join("skipped").exists(), "a group still stops at its own failure");
    }

    // Runs the script for real, with its paths put where the test can write
    #[cfg(target_os = "linux")]
    #[test]
    fn a_rule_udev_didnt_take_up_is_removed_so_it_can_be_set_up_again() {
        let dir = telescope_core::testing::scratch_dir("rule");
        let rule = dir.join("70-telescope-aoa.rules");
        let steps = setup(&state(true, false)).usb_rule_install_steps();
        let script = script(&steps).replace(USB_RULE_PATH, &rule.to_string_lossy());
        // A stand-in for udevadm that fails at one of its two jobs, or at neither
        for failing in ["control", "trigger", "nothing"] {
            let fake = format!("udevadm() {{ [ \"$1\" != {failing} ]; }}; {script}");
            let worked = std::process::Command::new("sh").args(["-c", &fake]).status().unwrap().success();
            assert_eq!((worked, rule.exists()), (failing == "nothing", failing == "nothing"), "{failing}: {fake}");
        }
    }

    // Runs the script for real, with its paths put where the test can write
    #[cfg(target_os = "linux")]
    #[test]
    fn the_pasted_command_takes_the_rule_away_when_udev_didnt_take_it_up() {
        let dir = telescope_core::testing::scratch_dir("paste");
        let rule = dir.join("70-telescope-aoa.rules");
        let steps = setup(&state(true, false)).usb_rule_install_steps();
        let command = manual_command(&steps).replace(USB_RULE_PATH, &rule.to_string_lossy());
        for (failing, stays) in [("control", false), ("nothing", true)] {
            let fake = format!("sudo() {{ \"$@\"; }}; udevadm() {{ [ \"$1\" != {failing} ]; }}; {command}");
            let worked = std::process::Command::new("sh").args(["-c", &fake]).status().unwrap().success();
            assert_eq!((worked, rule.exists()), (stays, stays), "{failing}: {fake}");
        }
    }

    #[test]
    fn setting_up_both_reports_each_result() {
        let answer = |rc, err: &str| {
            let mut f = state(false, false);
            f.results = vec![(rc, String::new(), err.to_string())].into();
            setup(&f).install(false, false)
        };
        let r = answer(21, "no such directory\ntelescope-next\n");
        assert!(r.ok, "the cameras loaded, so a start goes ahead: {r:?}");
        assert!(r.message.starts_with("Loaded: ") && r.message.ends_with("The USB link wasn't set up: no such directory"), "{r:?}");
        let r = answer(22, "telescope-next\nmodprobe: FATAL: Module v4l2loopback not found\n");
        assert!(!r.ok && r.message.starts_with("v4l2loopback isn't installed") && !r.message.contains("USB link"), "{r:?}");
        let r = answer(23, "read-only\ntelescope-next\nbusy\n");
        assert_eq!(r, failed("busy The USB link wasn't set up: read-only"));
    }

    #[test]
    fn removing_both_reports_each_result() {
        let answer = |rc, err: &str| {
            let mut f = state(true, true);
            f.results = vec![(rc, String::new(), err.to_string())].into();
            setup(&f).remove_all()
        };
        assert_eq!(answer(0, ""), ok("Removed"));
        assert_eq!(answer(21, "in use\ntelescope-next\n"), failed("The cameras weren't removed: in use"));
        assert_eq!(answer(22, "telescope-next\nread-only\n"), failed("The USB rule wasn't removed: read-only"));
    }

    #[test]
    fn a_refused_prompt_for_both_changes_nothing_to_explain() {
        let f = Fake::with(&["pkexec"], &[(126, "", "")]);
        assert_eq!(setup(&f).install(true, false).message, CANCELLED);
        assert_eq!(f.calls().len(), 1);
    }

    #[test]
    fn without_a_prompt_the_command_for_both_comes_back_to_paste() {
        let f = Fake::with(&[], &[(0, "", "")]);
        let r = setup(&f).install(false, false);
        let command = r.command.expect("a command to run in a terminal");
        assert!(command.contains(RULE_WRITE) && command.contains("sudo modprobe v4l2loopback"));
    }

    #[test]
    fn the_install_command_follows_the_distro() {
        let cmd = |release: &str, rpmfusion| install_command(release, rpmfusion, "linux-zen-headers").unwrap_or_default();
        assert_eq!(cmd("ID=ubuntu\nID_LIKE=debian\n", false), "sudo apt install v4l2loopback-dkms");
        assert_eq!(cmd("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n", false), "sudo apt install v4l2loopback-dkms");
        assert_eq!(cmd("ID=endeavouros\nID_LIKE=arch\n", false), "sudo pacman -S v4l2loopback-dkms linux-zen-headers");
        assert_eq!(cmd("ID=nobara\nID_LIKE=\"rhel centos fedora\"\n", false), "sudo dnf install v4l2loopback");
        assert_eq!(cmd("ID=fedora\n", true), "sudo dnf install v4l2loopback");
        assert!(cmd("ID=fedora\n", false).starts_with(RPMFUSION_ADD), "plain Fedora needs RPM Fusion first");
        assert_eq!(cmd("ID=almalinux\nID_LIKE=\"rhel centos fedora\"\n", false), "", "RPM Fusion's Fedora repo isn't for RHEL");
        assert_eq!(cmd("ID=opensuse-tumbleweed\n", false), "");
    }

    /// A computer with Secure Boot on, v4l2loopback signed by signer and the kernel's own modules by the kernel's key.
    fn secure(signer: Option<&str>, mok: &[(i32, &str, &str)]) -> Fake {
        let module = match signer {
            Some(s) => format!("filename: /lib/modules/x/v4l2loopback.ko\nsigner: {s}\nsig_key: 01:02\n"),
            None => "filename: /lib/modules/x/v4l2loopback.ko\n".into(),
        };
        let mut results = vec![(0, module, String::new()), (0, "filename: /lib/modules/x/videodev.ko\nsigner: Distro kernel key\n".into(), String::new())];
        results.extend(mok.iter().map(|(a, b, c)| (*a, b.to_string(), c.to_string())));
        Fake { tools: vec!["mokutil"], results: results.into(), files: vec![(SECURE_BOOT_VAR.into(), vec![6, 0, 0, 0, 1]), (LOCKDOWN.into(), b"none [integrity] confidentiality\n".to_vec())],
               ..Fake::default() }
    }

    #[test]
    fn secure_boot_off_never_blocks() {
        let mut f = secure(None, &[]);
        f.files[0].1[4] = 0;
        assert_eq!(setup(&f).secure_boot(), SecureBoot::Fine);
        f.files.clear();
        assert_eq!(setup(&f).secure_boot(), SecureBoot::Fine, "no EFI variable: a BIOS boot");
        let mut f = secure(None, &[]);
        f.files[1].1 = b"[none] integrity confidentiality\n".to_vec();
        assert_eq!(setup(&f).secure_boot(), SecureBoot::Fine, "this kernel loads unsigned modules anyway");
        f.files.push((SIG_ENFORCE.into(), b"Y\n".to_vec()));
        assert_eq!(setup(&f).secure_boot(), SecureBoot::Unsigned);
    }

    #[test]
    fn secure_boot_tells_unsigned_from_untrusted_from_waiting_for_a_restart() {
        assert_eq!(setup(&secure(None, &[])).secure_boot(), SecureBoot::Unsigned);
        assert_eq!(setup(&secure(Some("Distro kernel key"), &[])).secure_boot(), SecureBoot::Fine, "signed like the kernel's own");
        let enrolled = [(0, "", ""), (0, "Subject: CN=DKMS module signing key", "")];
        assert_eq!(setup(&secure(Some("DKMS module signing key"), &enrolled)).secure_boot(), SecureBoot::Fine);
        let waiting = [(0, "Subject: CN=DKMS module signing key", ""), (0, "", "")];
        assert_eq!(setup(&secure(Some("DKMS module signing key"), &waiting)).secure_boot(), SecureBoot::Pending);
    }

    /// The same computer with nothing queued and only the distro's own key enrolled.
    fn untrusted(signer: &str) -> Fake {
        secure(Some(signer), &[(0, "MokNew is empty", ""), (0, "Subject: CN=Distro CA", "")])
    }

    fn enrol(f: &Fake) -> String {
        match setup(f).secure_boot() {
            SecureBoot::NotEnrolled { command } => command,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn the_key_to_enrol_is_the_one_the_module_is_signed_with() {
        const DKMS: &str = "DKMS module signing key";
        const AKMODS: &str = "studio-pc_1769264957_427eecc8";
        let both = |signer: &str, dkms_name: &str| {
            let mut f = untrusted(signer);
            f.files.push((DKMS_CERTS[0].into(), [b"0\x82", dkms_name.as_bytes(), b"0\x1e"].concat()));
            f.existing = vec![AKMODS_CERTS.into(), DKMS_CERTS[0].into()];
            f
        };
        assert_eq!(enrol(&both(DKMS, DKMS)), "sudo mokutil --import /var/lib/dkms/mok.pub");
        assert_eq!(enrol(&both(AKMODS, DKMS)), "sudo mokutil --import /etc/pki/akmods/certs/studio-pc_1769264957_427eecc8.der", "Fedora can have both");
        assert_eq!(enrol(&both("Someone's own key", DKMS)), "", "neither of them signed it");
        assert_eq!(enrol(&both(DKMS, "An older key")), "");
        let mut ubuntu = untrusted("studio-pc Secure Boot Module Signature key");
        ubuntu.files.push((DKMS_CERTS[1].into(), b"0\x82studio-pc Secure Boot Module Signature key0".to_vec()));
        assert_eq!(enrol(&ubuntu), "sudo mokutil --import /var/lib/shim-signed/mok/MOK.der");
        for odd in ["a b_1769264957_427eecc8", "$(x)_1769264957_427eecc8", "../x_1769264957_427eecc8", "x_1_427eecc8", "x_1769264957_zzzzzzzz"] {
            assert!(!akmods_signer(odd), "{odd}");
        }
    }

    #[test]
    fn a_mokutil_that_fails_doesnt_count_as_not_enrolled() {
        let state = |new: (i32, &str), enrolled: (i32, &str)| {
            setup(&secure(Some("DKMS module signing key"), &[(new.0, new.1, ""), (enrolled.0, enrolled.1, "")])).secure_boot()
        };
        let no_key = (0, "Subject: CN=DKMS module signing key 2");
        assert_eq!(state((1, ""), (1, "")), SecureBoot::Fine);
        assert_eq!(state((0, ""), (-2, "")), SecureBoot::Fine);
        assert_eq!(state((1, ""), no_key), SecureBoot::Fine, "it may be queued already");
        assert_eq!(state((0, ""), no_key), SecureBoot::NotEnrolled { command: String::new() }, "another key whose name starts the same");
    }

    #[test]
    fn image_based_systems_get_no_install_command_and_arch_gets_its_kernels_headers() {
        let file = |path: &str, text: &str| (path.to_string(), text.as_bytes().to_vec());
        let mut bazzite = Fake { files: vec![file("/etc/os-release", "ID=bazzite\nID_LIKE=\"fedora\"\n")], ..Fake::default() };
        assert!(setup(&bazzite).install_command().contains("dnf"));
        bazzite.existing = vec![OSTREE_BOOTED.into()];
        assert_eq!(setup(&bazzite).install_command(), "");
        let arch = |pkgbase: &str| Fake {
            files: vec![file("/etc/os-release", "ID=arch\n"), file(KERNEL_RELEASE, "6.12.1-lts\n"), file("/usr/lib/modules/6.12.1-lts/pkgbase", pkgbase)],
            ..Fake::default()
        };
        assert_eq!(setup(&arch("linux-lts\n")).install_command(), "sudo pacman -S v4l2loopback-dkms linux-lts-headers");
        assert_eq!(setup(&arch("x; reboot\n")).install_command(), "sudo pacman -S v4l2loopback-dkms linux-headers");
    }

    #[test]
    fn a_key_secure_boot_rejects_says_so_with_the_command_that_enrols_it() {
        let load = |cert: &[u8]| {
            let mut f = untrusted("DKMS module signing key");
            f.files.push((DKMS_CERTS[0].into(), cert.to_vec()));
            f.tools.push("pkexec");
            let rejected = (1, String::new(), "modprobe: ERROR: could not insert 'v4l2loopback': Key was rejected by service".to_string());
            f.results.borrow_mut().insert(0, rejected);
            setup(&f).run_load(&[modprobe_step(Shape::Base)], loaded())
        };
        let r = load(b"DKMS module signing key");
        assert_eq!((r.ok, r.message.as_str(), r.command.as_deref()), (false, KEY_REJECTED, Some("sudo mokutil --import /var/lib/dkms/mok.pub")));
        let r = load(b"Another key");
        assert_eq!((r.ok, r.message.as_str(), r.command), (false, KEY_REJECTED_NO_COMMAND, None), "no command to run, so no telling to run one");
    }
}
