#!/usr/bin/env bash
# Tries the zipped Telescope.app on a CI Mac the way someone without developer tools would get it. Homebrew is hidden and there is no
# source tree. The app is unzipped into Downloads and opened with `open`, then quit, a few times over. The script fetches the Browser
# camera page and streams from LensLink's test phone, announced over Bonjour and over a stand-in cable (fake_usbmuxd.py). It moves
# /opt/homebrew away and refuses to run outside CI.
# Usage: test_macos_app.sh ZIP LENSLINK_DIR OUT
# LENSLINK_DIR comes from crates/streams/tests/lenslink/fetch.py. Screenshots and logs go into OUT.
set -uo pipefail

[ "${CI:-}" = true ] || { echo "Only for a CI machine: it hides Homebrew and replaces Telescope's settings" >&2; exit 2; }
zip=${1:?the zip}
lenslink=${2:?the test phone folder}
out=${3:?the output folder}
mkdir -p "$out"
downloads=${HOME:?}/Downloads
app=$downloads/Telescope.app
config=$HOME/.config/telescope
failures=0
background=()

say() { echo; echo "=== $*"; }
pass() { echo "PASS: $*" | tee -a "$out/results.txt"; }
fail() { echo "FAIL: $*" | tee -a "$out/results.txt"; failures=$((failures + 1)); }
info() { echo "INFO: $*" | tee -a "$out/results.txt"; }

hidden=()
hide() {
    if [ -e "$1" ]; then
        sudo mv "$1" "$1.hidden" && hidden+=("$1")
    fi
}
restore() {
    for folder in ${hidden[@]+"${hidden[@]}"}; do sudo mv "$folder.hidden" "$folder"; done
    for process in ${background[@]+"${background[@]}"}; do kill "$process" 2>/dev/null; done
    pkill -x telescope-rs 2>/dev/null
}
trap restore EXIT

cat > "$out/windows.swift" <<'EOF'
import CoreGraphics
let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
for window in windows {
    let bounds = window["kCGWindowBounds"] as? [String: Any] ?? [:]
    print("\(window["kCGWindowOwnerName"] ?? "?") layer=\(window["kCGWindowLayer"] ?? "?") size=\(bounds["Width"] ?? 0)x\(bounds["Height"] ?? 0)")
}
EOF
cat > "$out/click.swift" <<'EOF'
import CoreGraphics
import Foundation
// Clicks the right-hand button of the prompt UserNotificationCenter shows
let windows = CGWindowListCopyWindowInfo([.optionOnScreenOnly], kCGNullWindowID) as? [[String: Any]] ?? []
for window in windows where window["kCGWindowOwnerName"] as? String == "UserNotificationCenter" {
    let b = window["kCGWindowBounds"] as? [String: CGFloat] ?? [:]
    let point = CGPoint(x: b["X"]! + b["Width"]! * 0.73, y: b["Y"]! + b["Height"]! - 30)
    for type in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
        CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
        Thread.sleep(forTimeInterval: 0.3)
    }
}
EOF
swiftc -o "$out/click" "$out/click.swift"
# Reads the app's window the way VoiceOver does: "ax dump" lists what is in it, "ax click NAME" clicks the leftmost button of that name
cat > "$out/ax.swift" <<'EOF'
import AppKit
import ApplicationServices
func read(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
}
func text(_ element: AXUIElement, _ name: String) -> String { read(element, name) as? String ?? "" }
func frame(_ element: AXUIElement) -> CGRect {
    var origin = CGPoint.zero, size = CGSize.zero
    if let value = read(element, kAXPositionAttribute) { AXValueGetValue(value as! AXValue, .cgPoint, &origin) }
    if let value = read(element, kAXSizeAttribute) { AXValueGetValue(value as! AXValue, .cgSize, &size) }
    return CGRect(origin: origin, size: size)
}
func walk(_ element: AXUIElement, _ visit: (AXUIElement) -> Void) {
    visit(element)
    for child in read(element, kAXChildrenAttribute) as? [AXUIElement] ?? [] { walk(child, visit) }
}
let arguments = CommandLine.arguments
guard let target = NSWorkspace.shared.runningApplications.first(where: { $0.executableURL?.lastPathComponent == "telescope-rs" }) else { exit(2) }
let app = AXUIElementCreateApplication(target.processIdentifier)
var all: [AXUIElement] = []
// The app only fills its tree once something has asked for it, so the first read finds little more than the window
for _ in 0..<10 {
    all = []
    walk(read(app, kAXWindowsAttribute).map { ($0 as! [AXUIElement]) }?.first ?? app) { all.append($0) }
    if all.count > 15 { break }
    Thread.sleep(forTimeInterval: 1)
}
if arguments[1] == "dump" {
    print("trusted=\(AXIsProcessTrusted()) elements=\(all.count)")
    for e in all {
        let enabled = read(e, kAXEnabledAttribute) as? Bool ?? true
        let names = [text(e, kAXTitleAttribute), text(e, kAXDescriptionAttribute), text(e, kAXValueAttribute), text(e, kAXHelpAttribute)]
        if names.allSatisfy({ $0.isEmpty }) { continue }
        print("\(text(e, kAXRoleAttribute))\(enabled ? "" : " (greyed)") | \(names.joined(separator: " | "))")
    }
} else {
    let named = all.filter { e in
        text(e, kAXRoleAttribute) == kAXButtonRole && [text(e, kAXTitleAttribute), text(e, kAXDescriptionAttribute)].contains(arguments[2])
    }
    guard let found = named.min(by: { frame($0).minX < frame($1).minX }) else { exit(1) }
    target.activate(options: [])
    Thread.sleep(forTimeInterval: 0.5)
    let point = CGPoint(x: frame(found).midX, y: frame(found).midY)
    for type in [CGEventType.mouseMoved, .leftMouseDown, .leftMouseUp] {
        CGEvent(mouseEventSource: nil, mouseType: type, mouseCursorPosition: point, mouseButton: .left)?.post(tap: .cghidEventTap)
        Thread.sleep(forTimeInterval: 0.3)
    }
}
EOF
# Compiled up front: a slow first compile mustn't eat into the waits
swiftc -o "$out/windows" "$out/windows.swift"
swiftc -o "$out/ax" "$out/ax.swift"

say "This Mac"
sw_vers | tee "$out/system.txt"
uname -m | tee -a "$out/system.txt"

say "Hide Homebrew"
hide /opt/homebrew
hide /usr/local/opt
hide /usr/local/Cellar
hide /usr/local/lib
export PATH=/usr/bin:/bin:/usr/sbin:/sbin
command -v brew && fail "brew is still on the path"

say "Unzip into Downloads"
rm -rf "${app:?}"
ditto -x -k "$zip" "$downloads"
if codesign --verify --deep --strict "$app"; then pass "the signature is intact after unzipping"; else fail "the signature is broken after unzipping"; fi
codesign -dv "$app" 2>&1 | grep -e Identifier -e Signature
info "Gatekeeper on this runner: $(spctl --status 2>&1)"
info "Gatekeeper's own verdict: $(spctl --assess --type execute -v "$app" 2>&1 | tr '\n' ' ')"

running() { pgrep -x telescope-rs >/dev/null; }
telescope_window() { "$out/windows" | grep -E '^Telescope layer=0 size=[0-9]{3,}' ; }
shot() { screencapture -x "$out/$1.png" || echo "no screenshot"; }
log_file=${TMPDIR:-/tmp}/telescope-$(id -un)/telescope.log
start() {
    # In the background: open doesn't return while macOS shows a warning about the app
    open --stdout "$out/$1.stdout.txt" --stderr "$out/$1.stderr.txt" "$app" ${2:+--args $2} &
    sleep 5
}
quit() {
    osascript -e 'tell application "Telescope" to quit' || echo "the quit request failed"
    for _ in $(seq 20); do
        running || { pass "$1: quit when asked"; return; }
        sleep 1
    done
    fail "$1: still running 20 s after being asked to quit"
    pkill -x telescope-rs
    sleep 3
    pkill -9 -x telescope-rs
}
stays() {
    for _ in $(seq 30); do
        telescope_window >/dev/null && break
        sleep 1
    done
    sleep "$2"
    "$out/windows" | tee "$out/$1.windows.txt"
    if telescope_window >/dev/null && running; then pass "$1: the window is up after $2 s: $(telescope_window | head -1)"; else fail "$1: no window after $2 s"; fi
    shot "$1"
}
prompted() { "$out/windows" | grep -q '^UserNotificationCenter'; }
allow_prompt() {
    prompted || return 0
    info "$1: macOS asked for permission (see $1.png)"
    "$out/click"
    sleep 3
    if prompted; then fail "$1: couldn't press Allow on the permission prompt"; else info "$1: pressed Allow"; fi
    shot "$1-allowed"
}
loaded_libraries() {
    # Every library mapped into the process that isn't macOS's own has to come out of the bundle
    local outside
    vmmap "$(pgrep -x telescope-rs)" 2>/dev/null | grep -o ' /[A-Za-z].*\.dylib' | cut -c2- | sort -u > "$out/libraries.txt"
    outside=$(grep -v -e '^/usr/lib/' -e '^/System/' -e '^/Library/Apple/' -e '/Telescope\.app/Contents/' "$out/libraries.txt")
    grep '/Telescope\.app/' "$out/libraries.txt"
    if ! grep -q '/Telescope\.app/Contents/Frameworks/libavcodec' "$out/libraries.txt"; then
        fail "FFmpeg wasn't loaded from the bundle"
    elif [ -n "$outside" ]; then
        fail "libraries from outside the bundle: $outside"
    else
        pass "FFmpeg is loaded from inside the bundle and nothing comes from outside macOS"
    fi
}

say "First open, with the quarantine mark a download gets"
# Safari's mark on a file the person hasn't approved
xattr -r -w com.apple.quarantine "0083;$(printf '%x' "$(date +%s)");Safari;$(uuidgen)" "$app"
sudo spctl --global-enable 2>/dev/null || sudo spctl --master-enable 2>/dev/null
info "Gatekeeper after switching it on: $(spctl --status 2>&1)"
open "$app" > "$out/gatekeeper.open.txt" 2>&1 &
opening=$!
sleep 15
shot gatekeeper
if telescope_window >/dev/null; then
    info "macOS ran the unapproved download without asking (this runner does not enforce Gatekeeper)"
    quit gatekeeper
else
    pass "macOS held the unapproved download behind its warning (see gatekeeper.png)"
fi
# Closes the warning, if there is one
pkill -9 -x CoreServicesUIAgent 2>/dev/null
kill "$opening" 2>/dev/null
pkill -9 -x telescope-rs 2>/dev/null
cat "$out/gatekeeper.open.txt"
# What Open Anyway leaves behind: the same mark with the approved bit set
xattr -r -w com.apple.quarantine "01c3;$(printf '%x' "$(date +%s)");Safari;$(uuidgen)" "$app"
sleep 3

say "Open as a new user"
rm -rf "${config:?}"
start first
sleep 5
if ! running; then
    info "still blocked with the approved mark, removing it"
    shot approved-still-blocked
    pkill -x CoreServicesUIAgent 2>/dev/null
    xattr -dr com.apple.quarantine "$app"
    start first
fi
stays first 25
allow_prompt first
if running; then
    ps -o comm= -p "$(pgrep -x telescope-rs)" | tee "$out/path.txt"
    info "running from $(cat "$out/path.txt")"
    loaded_libraries
    quit first
fi
xattr -dr com.apple.quarantine "$app" 2>/dev/null
if codesign --verify --deep --strict "$app"; then pass "nothing was written into the bundle"; else fail "running it changed the bundle"; fi

say "Browser camera"
mkdir -p "$config"
echo '{"version": 3, "selected_device": "browser", "devices": {}, "plugin_configs": {"connection": {"selected_phone": "browser"}}}' \
    > "$config/telescope_config.json"
start browser
stays browser 20
allow_prompt browser
address=$(ipconfig getifaddr en0 || ipconfig getifaddr en1)
for host in 127.0.0.1 "$address"; do
    code=$(curl -sk -m 20 -o "$out/page-$host.html" -w '%{http_code}' "https://$host:7481/")
    if [ "$code" = 200 ] && grep -qi '<html' "$out/page-$host.html"; then
        pass "the Browser camera page answers over HTTPS on $host:7481"
    else
        fail "https://$host:7481/ gave $code"
    fi
done
echo | openssl s_client -connect 127.0.0.1:7481 2>/dev/null | openssl x509 -noout -subject -enddate -ext subjectAltName
quit browser

dump() { "$out/ax" dump > "$out/$1.ax.txt" 2>&1; cat "$out/$1.ax.txt"; }
click() {
    if ! "$out/ax" click "$1"; then fail "no button called '$1'"; return 1; fi
    sleep 3
}
shows() {
    # A name on the screen right now, as the whole of a title, description or value
    if "$out/ax" dump | grep -F -q "| $1 |"; then pass "the window says '$1'"; else fail "nothing in the window says '$1'"; fi
}

say "LensLink: a test phone announced over Bonjour"
/usr/bin/python3 -u "$lenslink/fake-phone.py" --bind 0.0.0.0 --port 9979 > "$out/fake-phone.txt" 2>&1 &
background+=($!)
dns-sd -R "Fake iPhone" _lenslink._tcp local 9979 > "$out/dns-sd.txt" 2>&1 &
background+=($!)
# Nothing answers at the saved address. Only the announcement can lead the app to the phone
cat > "$config/telescope_config.json" <<'EOF'
{"version": 3, "selected_device": "lenslink:test", "devices": {},
 "plugin_configs": {"connection": {"selected_phone": "lenslink:test"}, "lenslink": {"phones": [
   {"id": "lenslink:test", "name": "Fake iPhone", "numbered": false, "address": "192.0.2.1", "announced": "Fake iPhone"}]}}}
EOF
start lenslink --autostart
stays lenslink 30
allow_prompt lenslink
sleep 15
shot lenslink
cat "$out/fake-phone.txt"
if lsof -nP -iTCP:9979 -sTCP:ESTABLISHED | grep -q '^telescope'; then
    pass "found the phone through Bonjour and holds a connection to it (check lenslink.png for the picture)"
    lsof -nP -iTCP:9979 -sTCP:ESTABLISHED | grep '^telescope' | tee "$out/connection.txt"
else
    fail "no connection to the test phone"
fi
quit lenslink
kill ${background[@]+"${background[@]}"} 2>/dev/null
background=()

say "Cable: the Mac's own usbmuxd, with no iPhone plugged in"
ls -l /var/run/usbmuxd | tee "$out/usbmuxd.txt"
# A phone added over its cable. The card says what's missing, which differs when usbmuxd can't be reached
cat > "$config/telescope_config.json" <<'EOF'
{"version": 3, "selected_device": "lenslink:cable", "devices": {},
 "plugin_configs": {"connection": {"selected_phone": "lenslink:cable"}, "lenslink": {"phones": [
   {"id": "lenslink:cable", "name": "Test iPhone", "numbered": false, "udid": "00008101-000A1B2C3D4E0001"}]}}}
EOF
start cable-real
stays cable-real 15
allow_prompt cable-real
dump cable-real
if grep -q "Plug in the iPhone with a USB cable" "$out/cable-real.ax.txt"; then
    pass "the app reaches the Mac's own usbmuxd at /var/run/usbmuxd, with nothing installed"
else
    fail "the card doesn't ask for the cable"
fi
quit cable-real

say "Cable: Add a source, with a stand-in usbmuxd and LensLink's test phone"
/usr/bin/python3 -u "$lenslink/fake-phone.py" --bind 127.0.0.1 --port 9979 > "$out/cable-phone.txt" 2>&1 &
background+=($!)
/usr/bin/python3 -u "$(dirname "$0")/fake_usbmuxd.py" --port 27099 > "$out/fake-usbmuxd.txt" 2>&1 &
background+=($!)
launchctl setenv USBMUXD_SOCKET_ADDRESS 127.0.0.1:27099
rm -rf "${config:?}"
start cable
stays cable 15
allow_prompt cable
# The + beside Connection
if click "Add a source"; then
    shot add-kinds
    dump add-kinds
    shows "iPhone with LensLink"
    shows "iPhone with Moblin"
fi
if click "iPhone with Moblin"; then
    shot add-moblin
    dump add-moblin
    shows "Plugged in"
    click "Back"
fi
if click "iPhone with LensLink"; then
    shot add-lenslink
    dump add-lenslink
    shows "Plugged in"
fi
if click "Add Test iPhone"; then
    sleep 5
    shot cable-added
    dump cable-added
    if grep -q -F "| Stop streaming |" "$out/cable-added.ax.txt"; then
        info "Add started streaming by itself"
    else
        info "Add didn't start streaming by itself"
    fi
fi
if click "Start streaming"; then
    sleep 15
    shot cable-streaming
    dump cable-streaming
    shows "Stop streaming"
    if grep -q "| Streaming |" "$out/cable-streaming.ax.txt"; then
        pass "streams LensLink's test phone over the stand-in cable (see cable-streaming.png)"
    else
        fail "not streaming over the stand-in cable"
    fi
fi
cat "$out/fake-usbmuxd.txt" "$out/cable-phone.txt"
quit cable
launchctl unsetenv USBMUXD_SOCKET_ADDRESS

say "Logs"
cp "$log_file" "$out/telescope.log" && cat "$out/telescope.log"
cat "$out"/*.stderr.txt
crashes=$(find "$HOME/Library/Logs/DiagnosticReports" -name 'telescope*' 2>/dev/null)
if [ -n "$crashes" ]; then
    fail "crash reports: $crashes"
    cp $crashes "$out/"
else
    pass "no crash reports"
fi
rm -f "${out:?}/windows" "${out:?}/windows.swift" "${out:?}/click" "${out:?}/click.swift" "${out:?}/ax" "${out:?}/ax.swift"

say "Results on $(sw_vers -productVersion)"
cat "$out/results.txt"
[ "$failures" -eq 0 ]
