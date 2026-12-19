//! Whether this computer's firewall keeps phones out and what lets them in. Phones only connect to this computer for QR pairing,
//! the Browser camera, On Air and presence: everything else goes from here to the phone, which a firewall here doesn't stop.
//! Nothing here changes a firewall by itself. Windows gets a button that asks for admin, Linux a command to paste.

use serde::{Deserialize, Serialize};
use std::net::Ipv4Addr;
use std::time::Duration;
use telescope_core::powershell;

/// The ports phones reach this computer on: pairing (another free one when it's taken), the Browser camera page and On Air (TCP).
const TCP_PORTS: [u16; 3] = [crate::pairing::PAIRING_PORT, 7481, 7482];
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
    /// A Windows Firewall rule that blocks Telescope on the network in use.
    WindowsRule,
    /// ufw is on. Its rules need root to read, which leaves open whether it lets Telescope in.
    Ufw,
    /// firewalld is running and its zone doesn't open the pairing port, or won't say without a password.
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
    /// (exit code, stdout), None when the program couldn't run or took longer than limit.
    fn run(&self, program: &str, args: &[String], limit: Option<Duration>) -> Option<(i32, String)>;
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

/// firewalld's command for Telescope's ports in the default zone, now and after a restart. It takes both: --reload would drop
/// what other programs opened until the next restart. A pairing port that's only this time's stays out of the lasting one.
fn firewalld_command(pairing: u16) -> String {
    let open = |tcp: &[u16]| tcp.iter().map(|p| format!(" --add-port={p}/tcp")).collect::<String>() + &format!(" --add-port={UDP_PORT}/udp");
    format!("sudo firewall-cmd{} && sudo firewall-cmd --permanent{}", open(&tcp_ports(pairing)), open(&TCP_PORTS))
}

/// Linux: ufw when it's on, else firewalld when it runs and its default zone doesn't open the pairing port (a range counts).
/// Looking never asks for a password: what can't be told without one counts as may block.
pub fn check_linux(sys: &dyn System, pairing: u16) -> Option<Blocked> {
    let ufw_on = sys.read("/etc/ufw/ufw.conf").is_some_and(|conf| conf.lines().any(|l| l.trim().eq_ignore_ascii_case("ENABLED=yes")));
    if ufw_on {
        return Some(Blocked { firewall: Firewall::Ufw, known: false, command: ufw_command(pairing) });
    }
    // Not firewall-cmd: where the policy wants a password for a question it asks for it on the spot, even for --state
    let (_, state) = sys.run("systemctl", &["is-active".into(), "firewalld".into()], Some(CHECK_TIMEOUT))?;
    if state.trim() != "active" {
        return None;
    }
    let blocked = |known| Some(Blocked { firewall: Firewall::Firewalld, known, command: firewalld_command(pairing) });
    // pkcheck only ever says whether polkit would allow it, so firewalld is asked when it would answer straight away
    let may_ask = sys.run("pkcheck", &pkcheck_args(), Some(CHECK_TIMEOUT)).is_some_and(|(rc, _)| rc == 0);
    if may_ask {
        match sys.run("busctl", &query_port_args(pairing), Some(CHECK_TIMEOUT)) {
            Some((0, open)) if open.trim() == "b true" => return None,
            Some((0, open)) if open.trim() == "b false" => return blocked(true),
            _ => {}
        }
    }
    blocked(false)
}

/// Whether this process may ask firewalld what its zones open.
fn pkcheck_args() -> Vec<String> {
    ["--action-id", "org.fedoraproject.FirewallD1.config.info", "--process", &std::process::id().to_string()].map(String::from).to_vec()
}

/// firewalld's queryPort for a TCP port in the default zone (the empty name).
fn query_port_args(port: u16) -> Vec<String> {
    let port = port.to_string();
    ["--system", "call", "org.fedoraproject.FirewallD1", "/org/fedoraproject/FirewallD1", "org.fedoraproject.FirewallD1.zone",
     "queryPort", "sss", "", &port, "tcp"].map(String::from).to_vec()
}

/// What both scripts start with: cmdlets only from Windows' own folders, $exe and whether a rule's program is it.
fn preamble(exe: &str) -> String {
    format!(r#"$ErrorActionPreference = 'Stop'
$env:PSModulePath = [Environment]::GetEnvironmentVariable('PSModulePath', 'Machine')
$exe = {}
function Ours($program) {{ [string]::Equals([Environment]::ExpandEnvironmentVariables("$program"), $exe, 'OrdinalIgnoreCase') }}"#, powershell::text(exe))
}

/// The addresses in the pairing code (its payload) a phone on the same network uses: not a VPN's, which the rule for the local
/// network wouldn't cover either.
pub fn lan_addresses(payload: &str) -> Vec<Ipv4Addr> {
    let payload: serde_json::Value = serde_json::from_str(payload).unwrap_or_default();
    let candidates = payload["candidates"].as_array().cloned().unwrap_or_default();
    candidates.iter().filter(|c| c["kind"] != "tailscale" && !crate::net::looks_like_vpn_interface(c["interface"].as_str().unwrap_or_default()))
        .filter_map(|c| c["ip"].as_str()?.parse().ok()).collect()
}

/// The unelevated script that says, for each network with one of these addresses, whether its firewall lets phones reach exe on the
/// pairing port: "network=4 on=1 allow=0 block=1" (1 domain, 2 Private, 4 Public). Networks without a gateway (a virtual machine's)
/// only count when there are no others. A rule for any program counts as allowing it when it names its ports and has no owner: the
/// ones Windows adds for Store apps name no program either.
pub fn windows_check_script(exe: &str, pairing: u16, addresses: &[Ipv4Addr]) -> String {
    let addresses = addresses.iter().map(|a| format!("'{a}'")).collect::<Vec<_>>().join(", ");
    format!(r#"{preamble}
$port = {pairing}
function Covers($rule) {{
    if ($rule.Protocol -ne 6 -and $rule.Protocol -ne 256) {{ return $false }}
    if ($rule.RemoteAddresses -ne '*' -and $rule.RemoteAddresses -notmatch 'LocalSubnet') {{ return $false }}
    if (-not $rule.LocalPorts -or $rule.LocalPorts -eq '*') {{ return $true }}
    foreach ($part in $rule.LocalPorts -split ',') {{
        if ($part -match '^\s*(\d+)(?:-(\d+))?\s*$') {{
            $last = if ($Matches[2]) {{ $Matches[2] }} else {{ $Matches[1] }}
            if ([int]$Matches[1] -le $port -and $port -le [int]$last) {{ return $true }}
        }}
    }}
    $false
}}
$links = @(Get-NetIPAddress -IPAddress {addresses} -ErrorAction SilentlyContinue | Where-Object {{ $_.PrefixLength -lt 32 }} | ForEach-Object {{ $_.InterfaceIndex }})
$gateways = @(Get-NetRoute -DestinationPrefix '0.0.0.0/0' -ErrorAction SilentlyContinue | ForEach-Object {{ $_.InterfaceIndex }})
$routed = @($links | Where-Object {{ $gateways -contains $_ }})
if ($routed.Count) {{ $links = $routed }}
$kinds = @{{ DomainAuthenticated = 1; Private = 2; Public = 4 }}
$networks = @(Get-NetConnectionProfile | Where-Object {{ $links -contains $_.InterfaceIndex }} | ForEach-Object {{ $kinds["$($_.NetworkCategory)"] }} | Select-Object -Unique)
$firewall = New-Object -ComObject HNetCfg.FwPolicy2
$rules = @(foreach ($rule in $firewall.Rules) {{
    if ($rule.Enabled -and $rule.Direction -eq 1 -and -not $rule.serviceName) {{
        $open = -not $rule.ApplicationName -and $rule.Action -eq 1 -and $rule.LocalPorts -and -not $rule.LocalUserOwner
        if (($open -or (Ours $rule.ApplicationName)) -and (Covers $rule)) {{ $rule }}
    }}
}})
foreach ($network in $networks) {{
    $here = @($rules | Where-Object {{ $_.Profiles -band $network }})
    $allow = @($here | Where-Object {{ $_.Action -eq 1 }}).Count -gt 0
    $block = @($here | Where-Object {{ $_.Action -eq 0 }}).Count -gt 0
    "network=$network on=$([int]$firewall.FirewallEnabled($network)) allow=$([int]$allow) block=$([int]$block)"
}}"#, preamble = preamble(exe))
}

/// Windows: blocked when a network's firewall is on with a rule blocking Telescope there (Windows adds them when its own prompt is
/// cancelled), or on a Public one with no rule allowing it. Without any rule on a Private one Windows' own prompt comes up.
pub fn parse_windows_check(out: &str) -> Option<Blocked> {
    let networks: Vec<(u32, bool, bool)> = out.lines().filter_map(|line| {
        let number = |name: &str| line.split_whitespace().find_map(|w| w.strip_prefix(name)?.strip_prefix('=')?.parse::<u32>().ok());
        let (network, on, allow, block) = (number("network")?, number("on")?, number("allow")?, number("block")?);
        (on == 1).then_some((network, allow == 1, block == 1))
    }).collect();
    let firewall = if networks.iter().any(|(_, _, block)| *block) {
        Firewall::WindowsRule
    } else if networks.iter().any(|(network, allow, _)| *network == 4 && !allow) {
        Firewall::WindowsPublic
    } else {
        return None;
    };
    Some(Blocked { firewall, known: true, command: String::new() })
}

/// The script that runs as admin when the person clicks Allow: it takes away exe's own rules that block it coming in and the ones
/// an earlier Allow added, then lets the local network (never the internet) reach exe on Telescope's own ports, on every kind of network.
pub fn windows_allow_script(exe: &str, pairing: u16) -> String {
    let tcp = tcp_ports(pairing).iter().map(u16::to_string).collect::<Vec<_>>().join(",");
    format!(r#"trap {{ exit 1 }}
{preamble}
$name = {name}
$filters = @(Get-NetFirewallApplicationFilter | Where-Object {{ Ours $_.Program }})
if ($filters.Count) {{
    $filters | Get-NetFirewallRule | Where-Object {{ $_.Direction -eq 'Inbound' -and ($_.Action -eq 'Block' -or $_.DisplayName -eq $name) }} | Remove-NetFirewallRule
}}
New-NetFirewallRule -DisplayName $name -Direction Inbound -Program $exe -Protocol TCP -LocalPort {tcp} -RemoteAddress LocalSubnet -Profile Any -Action Allow | Out-Null
New-NetFirewallRule -DisplayName $name -Direction Inbound -Program $exe -Protocol UDP -LocalPort {UDP_PORT} -RemoteAddress LocalSubnet -Profile Any -Action Allow | Out-Null
exit 0"#, preamble = preamble(exe), name = powershell::text(RULE_NAME))
}

/// The launcher's exit code for a No at the admin prompt (Windows' error 1223).
const REFUSED: i32 = 2;

/// Runs script as admin after Windows' prompt and passes on how it went.
fn elevate_script(script: &str) -> String {
    format!(r#"$start = New-Object Diagnostics.ProcessStartInfo
$start.FileName = Join-Path ([Environment]::SystemDirectory) 'WindowsPowerShell\v1.0\powershell.exe'
$start.Arguments = '{}'
$start.Verb = 'runas'
$start.UseShellExecute = $true
$start.WindowStyle = 'Hidden'
try {{ $admin = [Diagnostics.Process]::Start($start) }} catch {{
    for ($why = $_.Exception; $why; $why = $why.InnerException) {{ if ($why.NativeErrorCode -eq 1223) {{ exit {REFUSED} }} }}
    exit 1
}}
$admin.WaitForExit()
exit $(if ($admin.ExitCode -eq 0) {{ 0 }} else {{ 1 }})"#, powershell::arguments(script).join(" "))
}

/// The firewall in the way of phones reaching this computer, if any. payload is the pairing code's. Anything that can't be read
/// counts as nothing in the way.
pub fn check(sys: &dyn System, pairing: u16, payload: &str) -> Option<Blocked> {
    if crate::platform::windows() {
        let addresses = lan_addresses(payload);
        if addresses.is_empty() {
            return None;
        }
        let exe = std::env::current_exe().ok()?.to_string_lossy().into_owned();
        let (_, out) = sys.run("powershell", &powershell::arguments(&windows_check_script(&exe, pairing, &addresses)), Some(CHECK_TIMEOUT))?;
        return parse_windows_check(&out);
    }
    check_linux(sys, pairing)
}

/// How Allow went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Allowed {
    Yes,
    /// No at the admin prompt.
    Refused,
    /// The prompt couldn't come up or the rules couldn't be changed.
    Failed,
}

/// Windows: runs the allow script as admin after Windows' prompt.
pub fn allow_on_windows(sys: &dyn System, pairing: u16) -> Allowed {
    let Ok(exe) = std::env::current_exe() else { return Allowed::Failed };
    let script = elevate_script(&windows_allow_script(&exe.to_string_lossy(), pairing));
    match sys.run("powershell", &powershell::arguments(&script), None) {
        Some((0, _)) => Allowed::Yes,
        Some((REFUSED, _)) => Allowed::Refused,
        _ => Allowed::Failed,
    }
}

/// A system with no firewall to find, where nothing is looked at (unit tests).
pub struct Nothing;

impl System for Nothing {
    fn run(&self, _program: &str, _args: &[String], _limit: Option<Duration>) -> Option<(i32, String)> {
        None
    }
    fn read(&self, _path: &str) -> Option<String> {
        None
    }
}

/// The system as it is.
pub struct Real;

impl System for Real {
    fn run(&self, program: &str, args: &[String], limit: Option<Duration>) -> Option<(i32, String)> {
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
        let until = limit.map(|l| std::time::Instant::now() + l);
        let code = loop {
            match child.try_wait() {
                Ok(Some(status)) => break status.code().unwrap_or(-1),
                Ok(None) if until.is_none_or(|until| std::time::Instant::now() < until) => std::thread::sleep(Duration::from_millis(50)),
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
    use telescope_core::powershell::testing::{decoded, text_after, ODD};

    #[derive(Default)]
    struct Fake {
        files: Vec<(&'static str, &'static str)>,
        answers: Vec<(&'static str, (i32, &'static str))>,
    }

    impl System for Fake {
        fn run(&self, program: &str, args: &[String], _limit: Option<Duration>) -> Option<(i32, String)> {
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

    /// firewalld running, with what pkcheck exits with and what queryPort prints for port 7500.
    fn firewalld(pkcheck: i32, open: &'static str) -> Fake {
        let line = |program: &str, args: Vec<String>| &*format!("{program} {}", args.join(" ")).leak();
        Fake {
            answers: vec![("systemctl is-active firewalld", (0, "active\n")), (line("pkcheck", pkcheck_args()), (pkcheck, "")),
                          (line("busctl", query_port_args(7500)), (0, open))],
            ..Fake::default()
        }
    }

    #[test]
    fn firewalld_is_named_only_when_its_zone_keeps_the_pairing_port_shut() {
        let blocked = check_linux(&firewalld(0, "b false\n"), 7500).unwrap();
        assert_eq!((blocked.firewall, blocked.known), (Firewall::Firewalld, true));
        assert_eq!(blocked.command, "sudo firewall-cmd --add-port=7500/tcp --add-port=7479/tcp --add-port=7481/tcp --add-port=7482/tcp --add-port=7483/udp \
                    && sudo firewall-cmd --permanent --add-port=7479/tcp --add-port=7481/tcp --add-port=7482/tcp --add-port=7483/udp");
        assert_eq!(check_linux(&firewalld(0, "b true\n"), 7500), None, "Fedora Workstation's zone opens 1025-65535");
        let stopped = Fake { answers: vec![("systemctl is-active firewalld", (3, "inactive\n"))], ..Fake::default() };
        assert_eq!(check_linux(&stopped, 7479), None);
        assert_eq!(check_linux(&Fake::default(), 7479), None, "neither installed");
    }

    #[test]
    fn firewalld_is_never_asked_what_would_bring_up_a_password_prompt() {
        struct Watched(Fake, std::cell::RefCell<Vec<String>>);
        impl System for Watched {
            fn run(&self, program: &str, args: &[String], limit: Option<Duration>) -> Option<(i32, String)> {
                self.1.borrow_mut().push(program.to_string());
                self.0.run(program, args, limit)
            }
            fn read(&self, path: &str) -> Option<String> {
                self.0.read(path)
            }
        }
        // 1: not allowed, 2: only with a password
        for refused in [1, 2] {
            let sys = Watched(firewalld(refused, "b true\n"), Default::default());
            let blocked = check_linux(&sys, 7500).unwrap();
            assert_eq!((blocked.firewall, blocked.known), (Firewall::Firewalld, false), "can't tell, so only may block");
            assert_eq!(*sys.1.borrow(), ["systemctl", "pkcheck"]);
        }
    }

    #[test]
    fn windows_is_blocked_by_a_rule_on_any_network_and_by_none_on_a_public_one() {
        let seen = |out| parse_windows_check(out).map(|b| b.firewall);
        assert_eq!(seen("network=4 on=1 allow=0 block=0"), Some(Firewall::WindowsPublic));
        assert_eq!(seen("network=4 on=1 allow=1 block=1"), Some(Firewall::WindowsRule), "a block rule wins over an allow rule");
        assert_eq!(seen("network=2 on=1 allow=0 block=1"), Some(Firewall::WindowsRule), "Windows' prompt was cancelled on a Private network");
        assert_eq!(seen("network=4 on=1 allow=1 block=0"), None);
        assert_eq!(seen("network=2 on=1 allow=0 block=0"), None, "Windows asks by itself there");
        assert_eq!(seen("network=4 on=0 allow=0 block=1"), None, "its firewall is off");
        assert_eq!(seen("network=2 on=1 allow=1 block=0\r\nnetwork=4 on=1 allow=0 block=0\r\n"), Some(Firewall::WindowsPublic), "two networks");
        assert_eq!(seen("New-Object : not found"), None, "an answer that can't be read");
        assert_eq!(seen(""), None);
    }

    #[test]
    fn only_addresses_a_phone_on_the_same_network_uses_are_looked_at() {
        let payload = serde_json::json!({"candidates": [
            {"ip": "192.168.1.5", "interface": "Wi-Fi", "kind": "lan"},
            {"ip": "10.8.0.2", "interface": "Some VPN", "kind": "lan"},
            {"ip": "100.90.1.2", "interface": "Tailscale", "kind": "tailscale"},
            {"ip": "1'; x", "interface": "Odd", "kind": "lan"},
        ]}).to_string();
        assert_eq!(lan_addresses(&payload), [Ipv4Addr::new(192, 168, 1, 5)]);
        assert!(lan_addresses("not json").is_empty());
        assert!(windows_check_script("x", 7479, &lan_addresses(&payload)).contains("-IPAddress '192.168.1.5' "));
    }

    #[test]
    fn a_folder_name_is_never_part_of_a_script() {
        for odd in ODD {
            let exe = format!(r"C:\Marker {odd}; calc {odd}\TelescopeDesktop.exe");
            let allow = windows_allow_script(&exe, 7479);
            for script in [&allow, &windows_check_script(&exe, 7479, &[Ipv4Addr::LOCALHOST]), &elevate_script(&allow)] {
                assert!(!script.contains("Marker") && !script.contains("calc") && script.is_ascii(), "{odd:?}: {script}");
            }
            assert_eq!(text_after(&allow, "$exe = "), exe);
            let inner = elevate_script(&allow);
            let inner = inner.split("-EncodedCommand ").nth(1).unwrap().split('\'').next().unwrap();
            assert_eq!(decoded(inner), allow);
        }
    }

    #[test]
    fn the_windows_rule_is_for_telescope_alone_and_the_local_network() {
        let script = windows_allow_script(r"C:\Telescope\TelescopeDesktop.exe", 7479);
        for rule in script.lines().filter(|l| l.starts_with("New-NetFirewallRule")) {
            assert!(rule.contains("-Program $exe") && rule.contains("-RemoteAddress LocalSubnet") && rule.contains("-Direction Inbound"), "{rule}");
        }
        assert!(script.contains("-Protocol TCP -LocalPort 7479,7481,7482 ") && script.contains("-Protocol UDP -LocalPort 7483 "));
        assert!(windows_allow_script("x", 50123).contains("-LocalPort 50123,7479,7481,7482 "), "the usual port stays open for the next time");
        assert_eq!(script.matches("Remove-NetFirewallRule").count(), 1);
        assert!(script.contains("$filters = @(Get-NetFirewallApplicationFilter | Where-Object { Ours $_.Program })") && script.contains("$filters | Get-NetFirewallRule |"),
                "only this copy's own rules go");
    }

    #[test]
    fn a_no_at_the_admin_prompt_is_told_from_a_failure() {
        struct Ends(Option<i32>);
        impl System for Ends {
            fn run(&self, _program: &str, _args: &[String], limit: Option<Duration>) -> Option<(i32, String)> {
                assert_eq!(limit, None, "the prompt waits on the person");
                self.0.map(|code| (code, String::new()))
            }
            fn read(&self, _path: &str) -> Option<String> {
                None
            }
        }
        let ended = |code| allow_on_windows(&Ends(code), 7479);
        assert_eq!([ended(Some(0)), ended(Some(2)), ended(Some(1)), ended(Some(-1)), ended(None)],
                   [Allowed::Yes, Allowed::Refused, Allowed::Failed, Allowed::Failed, Allowed::Failed]);
    }
}
