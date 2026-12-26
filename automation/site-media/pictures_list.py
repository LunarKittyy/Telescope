# What pictures.py makes. app(name, source, "Button to outline"...): the card a button is on, cut to the size the guides use. A button is named by its English text, a card by its component ("CameraCard").
# source is one of the app's scenes (`telescope-rs scenes --list`) or one of the cards below. Shot.crop in pictures.py has the other words.
sys.path.insert(0, str(HERE / "clips"))
from states import lens, state

def card(source, plugin, **settings):
    """One card 400 wide with these settings; _state is what the phone says and _props go straight on the card."""
    SOURCES[source] = (("--card", plugin, "--card-width", "400"), settings)

def app(name, source, *outlined, **kw):
    LIST[name] = (source, "crop", outlined, kw)

def whole(name, source, size=None, **kw):
    LIST[name] = (source, "whole", (size,), kw)

def hand(how, covers, *names):
    for name in names:
        HAND[name] = (covers, how)

for mm, id in ((15, "2"), (23, "0"), (85, "4")):
    SOURCES[f"window-{mm}"] = (("--site-window",), state(id, auto=False, iso=400, shutter_ns=8_000_000))

SOURCES["window-idle"] = (("--site-window",), state("0", _idle=True))

# Setting up and pairing
SOURCES["setup"] = (("--setup-clip",), state("0"))
whole("checklist", "setup", 1310, box=(0, 58.67, 873.33, 578.67))
app("code-download", "setup", at="OnboardingCard", margin=0, above=-113, h=585)
app("code-pairing", "pair-ready", at="DialogFrame", margin=0, h=585)
app("pair-firewall-windows", "pair-firewall", "Allow", margin=0, above=11, h=330)
app("pair-firewall-linux", "pair-ufw", "Copy", margin=0, above=40, h=450)
app("pair-usb", "pair-usb-phone", "Pair Pixel 8", margin=0, above=40, h=300)
app("add-source-phone", "add-source-android-dark", "Telescope app", margin=0)
app("pairing-required", "connection-not-paired", ("Add a source", {"area": "ConnectionCard"}), h=308)
app("cant-reach", "connection-unreachable", at="ConnectionCard", h=308)
app("connected-usb", "connection-ready-usb", at="ConnectionCard", h=308)
app("webcam-busy", "connection-webcam-busy", at="ConnectionCard", w=360, h=275)
app("checklist-secure-boot", "checklist-secure-boot", ("Copy", {"area": "OnboardingCard"}), above=140)
app("start-streaming", "window-idle", "Start streaming", at="CameraCard", above=12)
app("list-browser-camera", "sources-picker", "Browser camera", w=400, above=10, h=300)
app("list-webcam", "sources-picker", "HD USB Camera", w=400, above=44, h=300)

# Settings
app("sources-eye-off", "sources-settings", "Show Integrated Camera in the picker", above=185, margin=5)
app("module-load", "setup-module-not-loaded", "Load", margin=5)
app("module-buttons", "setup-module-not-loaded", ["Load", "Unload"], margin=5)
app("module-startup", "setup-module-not-loaded", "Load when the computer starts", margin=5, row=True)
app("module-unload", "setup-module-ready", "Unload", margin=5)
app("copy-diagnostics", "r2set-about-narrow", ("Copy", {"area": "AboutSettings"}))
app("report-a-bug", "r2set-about-narrow", "Report a bug")
app("graphics-card", "r2set-video-narrow", "Graphics card", h=324)
app("power-saving", "r2set-video-narrow", "Power-saving effects", above=14, row=True, h=310)
app("canvas-size", "r2set-video-narrow", "Canvas size", above=78, h=310)
app("udp-switch", "r2set-streaming-narrow", "UDP on Wi-Fi", row=True, h=290)
app("plugin-switch", "r2set-plugins-narrow", ("Photos", {"role": "switch"}), above=172)
app("plugin-restart", "r2set-plugins-narrow", "Restart now", w=448, above=150, h=390)
app("shortcut-open", "r2set-shortcuts-narrow", "Open", h=330)
whole("settings-plugins", "settings-plugins", 1410)
whole("shortcuts", "presets-shortcuts", 1200, box=(0, 0, 800, 506))
whole("mcp", "mcp-settings", 1200, box=(0, 0, 800, 460))
whole("presets", "presets-menu", 1080)

# The Camera card
three = [lens("2", False, label="Back ~15mm", focalMm=15, hasOis=False), lens("0"), lens("4", False, label="Back ~85mm", focalMm=85)]
card("camera", "camera_control", _state=state("0"))
card("camera-manual", "camera_control", _state=state("0", auto=False, iso=400, shutter_ns=8_000_000))
card("camera-one-lens", "camera_control", _state=state("0", cameras=three[1:2]))
card("camera-simple", "camera_control", _state=state("0", cameras=[*(c | {"current": False} for c in three[:2]), lens("1", label="Front ~26mm", facing="front", focalMm=26, hasOis=False, supportsManualSensor=False)]))
app("lenses-three", "camera", "Lens", margin=16)
app("lenses-one", "camera-one-lens", "Lens", margin=16)
app("camera-manual", "camera-manual", "Exposure: Manual", margin=16, above=65)
app("camera-hold", "camera-simple", "Exposure: Hold", margin=16, above=65)
app("brightness", "camera", "Brightness", row=True, above=52, h=248)
app("white-balance-auto", "camera", "White balance: Auto", above=36, h=366)
app("white-balance-manual", "camera", "White balance: Manual", above=36, h=366)
app("focus-manual", "camera", "Focus: Manual", above=9, h=246)

# The other cards
card("stream", "stream_output", bitrate_mbps=-1, _state=state("0"))
card("stream-heavy", "stream_output", format="mjpeg", jpeg_quality=85, _state=state("0", codec="mjpeg"))
card("transforms", "transforms", _state=state("0"))
card("transforms-turned", "transforms", rotation="180", _state=state("0"))
card("share", "spout_send", _props={"visible": True, "enabled": True, "checked": True, "transparent-shown": True, "transparent": True, "status-kind": "status_ok", "status-text": "Sharing 1920 × 1080"})
card("monitoring", "monitoring")
card("stargazer", "stargazer", _state=state("0"), _props={"run-enabled": True, "status": "Ready", "focus-text": "Now 12.6, best 12.7"})
card("cinema", "cinema", peaking=True, guides="thirds", _state=state("0"))
card("teleprompter", "notes", sets=["Hi, and welcome back.\nToday it is all about better light.\nTurn the desk towards the window.\nThen move the lamp behind the camera."], _state=state("0", notes=True))
card("background", "background", mode="blur", _state=state("0"))
card("desk", "desk")
card("chroma", "chroma_key")
app("format-light", "stream", "Format: Light", h=520)
app("bitrate-dynamic", "stream", "Bitrate", row=True, h=540)
app("jpeg-quality", "stream-heavy", "JPEG quality", row=True, h=540)
app("mirror", "transforms", "Mirror", h=400)
app("rotate-180", "transforms-turned", "Rotation: 180°", h=302)
app("spout-transparent", "share", "Transparent background", margin=16, row=True, h=330)
app("auto-rotate", "transforms", "Auto-rotate: Any way", h=400)
app("phone-limits", "monitoring", "Battery under: Stop the stream", margin=16)
app("stargazer-start", "stargazer", "Start", h=740)
app("cinema-card", "cinema", "Focus peaking")
app("teleprompter-send", "teleprompter", "Send to phone", h=900)
app("background-blur", "background", "Background: Blur")
app("desk-mark", "desk", "Mark the sheet", margin=16)
app("chroma-screen", "chroma", "Screen", margin=16)
app("phototrap-zone", "phototrap-shot", "Draw zone", margin=16, h=440)
app("photos-take", "photos-dslr", "Take photo", margin=16, h=410)
app("webcam-manual", "webcam-usb", (": Manual", {"nth": 1}), margin=16)
whole("photos-phone", "photos-phone", 960)
whole("phototrap-shot", "phototrap-shot", 960)
whole("webcam-dslr", "webcam-dslr", 640)
whole("webcam-usb", "webcam-usb", 640)

# The Microphone card
def microphone(source, meter, gain=0, **props):
    card(source, "microphone", enabled=True, gain_db=gain, _props={"on": True, "here": True, "active": True, "gain": gain, "gain-text": f"+{gain} dB" if gain else "0 dB", "nr": True, "meter": meter} | props)
speech = {"peak": 0.55, "rms": 0.42, "hold": 0.62, "lit": "green"}
microphone("mic", speech)
microphone("mic-loud", {"peak": 1.0, "rms": 0.86, "hold": 1.0, "lit": "red", "red": True}, 12)
microphone("mic-louder", speech, 4)
microphone("mic-muted", {"peak": 0.5, "rms": 0.4, "hold": 0.5, "muted": True}, muted=True)
microphone("mic-no-cable", {}, **{"fix-shown": True, "fix-text": "Install VB-Cable", "status-short": "VB-Cable required", "status-kind": "status_warn"})
METER = (48, 59, 279, 77)  # it has no name. From the card's corner
app("mic-meter", "mic", METER, at="MicrophoneCard", margin=16)
app("mic-too-loud", "mic-loud", METER, at="MicrophoneCard", margin=16)
app("mic-gain", "mic", "Gain", margin=16, row=True)
app("mic-mute", "mic-muted", "Mute", margin=16)
app("mic-noise", "mic", "Noise reduction", margin=16, row=True)
app("mic-on", "mic", "Phone microphone", margin=16)
app("mic-install-cable", "mic-no-cable", "Install VB-Cable", margin=16, above=190)
whole("mic", "mic-louder", 920)

hand("a photo run through Desk mode by clips/straighten.py", "rust/crates/effects/src/sheet.rs", "steps/straighten-box.webp", "steps/straighten-done.webp")

# Made by hand, with the code whose look they show. pictures.py says which may be old, never touches them
PHONE = "android/app/src/main/res/layout android/app/src/main/res/values/strings.xml"
hand("a photo of the phone app", PHONE, *(f"steps/{n}.webp" for n in ("phone-battery-allow", "phone-copy-diagnostics", "phone-moon", "phone-pair-a-computer", "phone-pairing-failed", "phone-settings", "wait-for-computer")))
hand("the phone in the how-to clip, made by phone.py", PHONE, "automation/site-media/phone")
hand("Settings on Windows", "rust/crates/setup/ui/setup.slint", "steps/driver-install.webp", "steps/graphics-api.webp")
hand("the checklist on Windows", "rust/crates/shell/ui/cards/onboarding.slint", "steps/checklist-windows.webp")
hand("a banner during a stream", "rust/crates/shell/ui/frame.slint", "steps/banner-battery.webp", "steps/banner-camera-taken.webp")
hand("the wait screen in OBS", "rust/crates/outputs/src/wait_screen.rs", "steps/wait-screen.webp")
hand("a page in a browser", "rust/crates/effects/web/on-air.html", "steps/onair.webp")
hand("a page in a browser", "rust/crates/link/web/index.html", "steps/browser-page.webp")
hand("a clip, see README.md", "rust/crates/shell/ui/frame.slint rust/crates/shell/ui/cards/onboarding.slint", "setup.mp4")
hand("a clip, see README.md", "rust/crates/shell/ui/cards/camera.slint", "pro.avif", "lenses.mp4")
