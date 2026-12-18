//! Whether this computer's firewall keeps phones out and what lets them in. Phones only connect to this computer for QR pairing,
//! the Browser camera, On Air and presence: everything else goes from here to the phone, which a firewall here doesn't stop.
//! Nothing here changes a firewall by itself. Windows gets a button that asks for admin, Linux a command to paste.

use serde::{Deserialize, Serialize};
use std::time::Duration;

/// The ports phones reach this computer on, besides the pairing port: the Browser camera page and On Air (TCP).
const TCP_PORTS: [u16; 2] = [7481, 7482];
/// Presence (UDP).
const UDP_PORT: u16 = 7483;
/// The Windows rule's name. Allowing again replaces the rule of that name.
pub const RULE_NAME: &str = "Telescope (local network)";
const CHECK_TIMEOUT: Duration = Duration::from_secs(15);

/// The firewall that's in the way.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Firewall {
    /// Windows Firewall on a network Windows treats as Public, with nothing letting Telescope in there.
    WindowsPublic,
    /// ufw is on. Its rules need root to read, which leaves open whether it lets Telescope in.
    Ufw,
    /// firewalld is running and its zone doesn't open the pairing port.
    Firewalld,
}

/// A firewall that keeps phones out, or may.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocked {
    pub firewall: Firewall,
    /// It blocks for sure. Otherwise it's only on, worth naming once pairing is slow to arrive.
    pub known: bool,
    /// Linux: what opens Telescope's ports, to paste in a terminal.
    pub command: String,
}

/// What the check reads and runs, for tests to stand in for.
pub trait System {
    /// (exit code, stdout), None when the program couldn't run or took too long.
    fn run(&self, program: &str, args: &[String]) -> Option<(i32, String)>;
    fn read(&self, path: &str) -> Option<String>;
}

fn tcp_ports(pairing: u16) -> Vec<u16> {
    let mut ports = vec![pairing];
    ports.extend(TCP_PORTS.iter().filter(|p| **p != pairing));
    ports
}

/// ufw's command for Telescope's ports.
fn ufw_command(pairing: u16) -> String {
    let tcp = tcp_ports(pairing).iter().map(|p| format!("sudo ufw allow {p}/tcp")).collect::<Vec<_>>().join(" && ");
    format!("{tcp} && sudo ufw allow {UDP_PORT}/udp")
}

/// firewalld's command for Telescope's ports, in the default zone, now and after a restart.
fn firewalld_command(pairing: u16) -> String {
    let tcp: String = tcp_ports(pairing).iter().map(|p| format!(" --add-port={p}/tcp")).collect();
    format!("sudo firewall-cmd --permanent{tcp} --add-port={UDP_PORT}/udp && sudo firewall-cmd --reload")
}

/// Linux: ufw when it's on, else firewalld when it runs and its default zone doesn't open the pairing port (a range counts).
pub fn check_linux(sys: &dyn System, pairing: u16) -> Option<Blocked> {
    let ufw_on = sys.read("/etc/ufw/ufw.conf").is_some_and(|conf| conf.lines().any(|l| l.trim().eq_ignore_ascii_case("ENABLED=yes")));
    if ufw_on {
        return Some(Blocked { firewall: Firewall::Ufw, known: false, command: ufw_command(pairing) });
    }
    let (rc, state) = sys.run("firewall-cmd", &["--state".into()])?;
    if rc != 0 || state.trim() != "running" {
        return None;
    }
    // Asking needs no root; an answer that isn't yes or no (no polkit agent over SSH, say) tells nothing
    let (_, open) = sys.run("firewall-cmd", &[format!("--query-port={pairing}/tcp")])?;
    (open.trim() == "no").then(|| Blocked { firewall: Firewall::Firewalld, known: true, command: firewalld_command(pairing) })
}

/// PowerShell's quoting for a literal string.
fn ps_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// A script for PowerShell's -EncodedCommand, which needs no quoting on the way.
fn encoded(script: &str) -> String {
    crate::util::base64(&script.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<u8>>())
}

/// The unelevated script that says whether a Public network's firewall keeps phones from exe: "public=1 on=1 allow=0 block=1".
pub fn windows_check_script(exe: &str) -> String {
    format!(r#"$env:PSModulePath = [Environment]::GetEnvironmentVariable('PSModulePath', 'Machine')
$exe = {exe}
$public = @(Get-NetConnectionProfile -ErrorAction SilentlyContinue | Where-Object {{ $_.NetworkCategory -eq 'Public' }}).Count -gt 0
$on = (Get-NetFirewallProfile -Name Public -ErrorAction SilentlyContinue).Enabled -ne 'False'
$rules = @(Get-NetFirewallApplicationFilter -ErrorAction SilentlyContinue | Where-Object {{ $_.Program -eq $exe }} | Get-NetFirewallRule |
    Where-Object {{ $_.Direction -eq 'Inbound' -and $_.Enabled -eq 'True' -and ($_.Profile -eq 'Any' -or $_.Profile.ToString() -match 'Public') }})
$allow = @($rules | Where-Object {{ $_.Action -eq 'Allow' }}).Count -gt 0
$block = @($rules | Where-Object {{ $_.Action -eq 'Block' }}).Count -gt 0
"public=$([int]$public) on=$([int]$on) allow=$([int]$allow) block=$([int]$block)""#, exe = ps_quote(exe))
}

/// Windows: blocked when a connected network is Public with its firewall on, with a rule blocking exe there (the one Windows'
/// own prompt adds when only Private was ticked) or none allowing it.
pub fn parse_windows_check(out: &str) -> Option<Blocked> {
    let flag = |name: &str| out.split_whitespace().find_map(|w| w.strip_prefix(name)?.strip_prefix('=')).map(|v| v == "1");
    let (public, on, allow, block) = (flag("public")?, flag("on")?, flag("allow")?, flag("block")?);
    (public && on && (block || !allow)).then_some(Blocked { firewall: Firewall::WindowsPublic, known: true, command: String::new() })
}

/// The script that runs as admin when the person clicks Allow: it takes away the rules that block exe coming in, then lets the
/// local network (never the internet) reach exe on Telescope's own ports, on every kind of network.
pub fn windows_allow_script(exe: &str, pairing: u16) -> String {
    let tcp = tcp_ports(pairing).iter().map(u16::to_string).collect::<Vec<_>>().join(",");
    format!(r#"$ErrorActionPreference = 'Stop'
trap {{ exit 1 }}
$env:PSModulePath = [Environment]::GetEnvironmentVariable('PSModulePath', 'Machine')
$exe = {exe}
$name = {name}
Get-NetFirewallApplicationFilter | Where-Object {{ $_.Program -eq $exe }} | Get-NetFirewallRule |
    Where-Object {{ $_.Direction -eq 'Inbound' -and $_.Action -eq 'Block' }} | Remove-NetFirewallRule
Get-NetFirewallRule -DisplayName $name -ErrorAction SilentlyContinue | Remove-NetFirewallRule
New-NetFirewallRule -DisplayName $name -Direction Inbound -Program $exe -Protocol TCP -LocalPort {tcp} -RemoteAddress LocalSubnet -Profile Any -Action Allow | Out-Null
New-NetFirewallRule -DisplayName $name -Direction Inbound -Program $exe -Protocol UDP -LocalPort {UDP_PORT} -RemoteAddress LocalSubnet -Profile Any -Action Allow | Out-Null
exit 0"#, exe = ps_quote(exe), name = ps_quote(RULE_NAME))
}

/// The firewall in the way of phones reaching this computer, if any. Anything that can't be read counts as nothing in the way.
pub fn check(sys: &dyn System, pairing: u16) -> Option<Blocked> {
    if crate::platform::windows() {
        let exe = std::env::current_exe().ok()?.to_string_lossy().into_owned();
        let (_, out) = sys.run("powershell", &["-NoProfile".into(), "-NonInteractive".into(), "-EncodedCommand".into(), encoded(&windows_check_script(&exe))])?;
        return parse_windows_check(&out);
    }
    check_linux(sys, pairing)
}

/// Windows: runs the allow script as admin after Windows' prompt. Whether it worked; a No at the prompt counts as not.
pub fn allow_on_windows(sys: &dyn System, pairing: u16) -> bool {
    let Ok(exe) = std::env::current_exe() else { return false };
    let script = windows_allow_script(&exe.to_string_lossy(), pairing);
    let elevate = format!("$ErrorActionPreference = 'Stop'; \
        $ps = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\\v1.0\\powershell.exe'; \
        $p = Start-Process $ps -ArgumentList '-NoProfile', '-NonInteractive', '-EncodedCommand', '{}' -Verb RunAs -Wait -PassThru -WindowStyle Hidden; \
        exit $p.ExitCode", encoded(&script));
    sys.run("powershell", &["-NoProfile".into(), "-NonInteractive".into(), "-Command".into(), elevate]).is_some_and(|(rc, _)| rc == 0)
}

/// A system with no firewall to find, where nothing is looked at (unit tests).
pub struct Nothing;

impl System for Nothing {
    fn run(&self, _program: &str, _args: &[String]) -> Option<(i32, String)> {
        None
    }
    fn read(&self, _path: &str) -> Option<String> {
        None
    }
}

/// The system as it is.
pub struct Real;

impl System for Real {
    fn run(&self, program: &str, args: &[String]) -> Option<(i32, String)> {
        use std::process::{Command, Stdio};
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // No console window flashing up for PowerShell (CREATE_NO_WINDOW)
            command.creation_flags(0x0800_0000);
        }
        let mut child = command.spawn().ok()?;
        let stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || std::io::read_to_string(stdout).unwrap_or_default());
        let until = std::time::Instant::now() + CHECK_TIMEOUT;
        // The admin prompt waits on the person: only the check has a limit
        let limited = !args.iter().any(|a| a.contains("-Verb RunAs"));
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) if !limited || std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
            }
        };
        Some((code, reader.join().unwrap_or_default()))
    }

    fn read(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Fake {
        files: Vec<(&'static str, &'static str)>,
        answers: Vec<(&'static str, (i32, &'static str))>,
    }

    impl System for Fake {
        fn run(&self, program: &str, args: &[String]) -> Option<(i32, String)> {
            let line = format!("{program} {}", args.join(" "));
            self.answers.iter().find(|(a, _)| *a == line).map(|(_, (c, o))| (*c, o.to_string()))
        }
        fn read(&self, path: &str) -> Option<String> {
            self.files.iter().find(|(p, _)| *p == path).map(|(_, t)| t.to_string())
        }
    }

    #[test]
    fn ufw_that_is_on_is_named_with_its_command() {
        let fake = Fake { files: vec![("/etc/ufw/ufw.conf", "# comment\nENABLED=yes\nLOGLEVEL=low\n")], ..Fake::default() };
        let blocked = check_linux(&fake, 7479).unwrap();
        assert_eq!((blocked.firewall, blocked.known), (Firewall::Ufw, false), "ufw's rules need root to read");
        assert_eq!(blocked.command, "sudo ufw allow 7479/tcp && sudo ufw allow 7481/tcp && sudo ufw allow 7482/tcp && sudo ufw allow 7483/udp");
        let off = Fake { files: vec![("/etc/ufw/ufw.conf", "ENABLED=no\n")], ..Fake::default() };
        assert_eq!(check_linux(&off, 7479), None);
    }

    #[test]
    fn firewalld_is_named_only_when_its_zone_keeps_the_pairing_port_shut() {
        let zone = |open: &'static str| Fake {
            answers: vec![("firewall-cmd --state", (0, "running\n")), ("firewall-cmd --query-port=7500/tcp", (1, open))],
            ..Fake::default()
        };
        let blocked = check_linux(&zone("no\n"), 7500).unwrap();
        assert_eq!((blocked.firewall, blocked.known), (Firewall::Firewalld, true));
        assert_eq!(blocked.command, "sudo firewall-cmd --permanent --add-port=7500/tcp --add-port=7481/tcp --add-port=7482/tcp --add-port=7483/udp && sudo firewall-cmd --reload");
        assert_eq!(check_linux(&zone("yes\n"), 7500), None, "Fedora Workstation's zone opens 1025-65535");
        assert_eq!(check_linux(&zone("Authorization failed.\n"), 7500), None);
        let stopped = Fake { answers: vec![("firewall-cmd --state", (252, "not running\n"))], ..Fake::default() };
        assert_eq!(check_linux(&stopped, 7479), None);
        assert_eq!(check_linux(&Fake::default(), 7479), None, "neither installed");
    }

    #[test]
    fn windows_counts_a_public_network_as_blocked_unless_a_rule_lets_telescope_in() {
        let blocked = |out| parse_windows_check(out).is_some();
        assert!(blocked("public=1 on=1 allow=0 block=0"), "no rule yet: Windows' prompt only offers Private");
        assert!(blocked("public=1 on=1 allow=1 block=1"), "a block rule wins over an allow rule");
        assert!(!blocked("public=1 on=1 allow=1 block=0"));
        assert!(!blocked("public=0 on=1 allow=0 block=1"), "a Private network");
        assert!(!blocked("public=1 on=0 allow=0 block=0"), "its firewall is off");
        assert!(!blocked("Get-NetConnectionProfile : not found"), "an answer that can't be read");
    }

    #[test]
    fn the_windows_rule_is_for_telescope_alone_and_the_local_network() {
        let script = windows_allow_script(r"C:\Users\O'Neil\Telescope\TelescopeDesktop.exe", 7479);
        assert!(script.contains(r"$exe = 'C:\Users\O''Neil\Telescope\TelescopeDesktop.exe'"));
        for rule in script.lines().filter(|l| l.starts_with("New-NetFirewallRule")) {
            assert!(rule.contains("-Program $exe") && rule.contains("-RemoteAddress LocalSubnet") && rule.contains("-Direction Inbound"), "{rule}");
        }
        assert!(script.contains("-Protocol TCP -LocalPort 7479,7481,7482") && script.contains("-Protocol UDP -LocalPort 7483"));
        let removes = script.find("Where-Object { $_.Direction -eq 'Inbound' -and $_.Action -eq 'Block' } | Remove-NetFirewallRule").unwrap();
        assert!(script[..removes].contains("Where-Object { $_.Program -eq $exe }"), "only Telescope's own block rules go");
    }
}
