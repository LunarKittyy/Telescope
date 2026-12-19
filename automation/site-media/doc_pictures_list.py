# What doc_pictures.py makes: add(name, kind, source, x, y, width, rings..., h=height). Numbers are pixels of the source.
TALL = 740

# Windows: browser, SmartScreen, admin and firewall questions, at 1920x1200 and 150 %
BOX = (561, 169, 1357, 912)
add("win-smartscreen-more", "window", "windows/smartscreen-1.png", BOX, 520, 148, 880, (571, 341, 710, 391), radius=0, h=TALL)
add("win-smartscreen-run", "window", "windows/smartscreen-2.png", BOX, 520, 148, 880, (968, 813, 1160, 889), radius=0, h=TALL)
add("win-edge-keep", "window", "windows/10.png", [(1154, 118, 1693, 364), (1626, 268, 1904, 578)], 1140, 96, 800, (1640, 328, 1896, 378))
add("win-edge-keep-anyway", "window", "windows/12.png", [(1161, 175, 1688, 813), (1530, 780, 1690, 836)], 1030, 388, 800, (1522, 784, 1698, 842))
add("win-admin-installer", "window", "windows/uac-installer.png", (618, 297, 1302, 902), 560, 224, 800, (646, 806, 970, 880), radius=0, h=TALL)
add("win-admin-driver", "window", "windows/uac-driver.png", (618, 318, 1302, 881), 560, 203, 800, (646, 785, 970, 860), radius=0, h=TALL)
add("win-smart-app-control", "panel", "windows/sac.png", 180, 318, 797, (204, 634, 914, 782))
add("win-network-private", "panel", "windows/net-private.png", 541, 322, 672, (606, 526, 1176, 664))
add("win-firewall-apps", "panel", "windows/fw-apps-2.png", 530, 274, 872, (542, 506, 1376, 540))

# Phone, 1440 wide
add("android-download-anyway", "window", "phone/a-next.png", (36, 1380, 1404, 1970), 0, 1245, 1440, (884, 1764, 1342, 1900), radius=84)
add("android-blocked", "window", "phone/a-blocked.png", (94, 1294, 1346, 1918), 0, 1176, 1440, (1050, 1746, 1300, 1878), radius=112)
add("android-allow-source", "panel", "phone/a-source-on.png", 0, 835, 1440, (42, 1302, 1424, 1498))
add("android-install", "window", "phone/a-install.png", (94, 1317, 1346, 1893), 0, 1176, 1440, (1094, 1722, 1296, 1854), radius=112)
add("phone-pairing-failed", "window", "phone/t-unreach.png", (122, 1036, 1318, 2176), 0, 940, 1440, radius=42)
add("phone-pair-a-computer", "panel", "phone/t-battery.png", 0, 1135, 1440, (80, 1576, 1360, 1780), h=585)

# Pairing on the computer, scenes at 2x
APK = "https://github.com/LunarKittyy/Telescope/releases/latest/download/Telescope.apk"
add("code-download", "panel", "windows/checklist-narrow.png", 704, 322, 756, h=585, code=((806, 432, 973, 599), APK))
add("checklist", "recode", "site/checklist.webp", (753, 387, 920, 554), APK)
add("checklist-windows", "recode", "site/checklist-windows.webp", (753, 387, 920, 554), APK)
add("code-pairing", "panel", "pairing/pair-ready.png", 0, 0, 920, h=585)
add("pair-firewall-windows", "panel", "pairing/pair-firewall.png", 0, 644, 920, (755, 655, 889, 732), h=270)
add("pair-firewall-linux", "panel", "pairing/pair-ufw.png", 0, 644, 920, (803, 720, 886, 796), h=390)
add("pair-usb", "panel", "pairing/pair-usb-phone.png", 0, 644, 920, (108, 720, 304, 794), h=243)

# Cards and settings, scenes at 2x
add("lenses-three", "panel", "card/camera_control-000.png", 0, 0, 800, (124, 128, 744, 258))
add("lenses-one", "panel", "card/camera_control-003.png", 0, 0, 800, (124, 128, 744, 258))
add("camera-manual", "panel", "card/camera_control-001.png", 0, 122, 800, (430, 250, 744, 330))
add("camera-hold", "panel", "card/camera_control-002.png", 0, 122, 800, (430, 250, 744, 330))
add("sources-eye-off", "panel", "app/sources-settings.png", 510, 721, 1060, (1456, 1082, 1536, 1162))
add("webcam-manual", "panel", "app/webcam-usb.png", 0, 20, 960, (510, 344, 905, 424))
add("start-streaming", "panel", "window.png", 1716, 0, 884, (2205, 12, 2579, 107))
add("module-load", "panel", "app/setup-module-not-loaded.png", 510, 96, 1060, (1264, 204, 1390, 288))
add("module-buttons", "panel", "app/setup-module-not-loaded.png", 510, 96, 1060, (1264, 204, 1538, 288))
add("module-unload", "panel", "live/v2.png", 510, 96, 890, (1190, 204, 1350, 290))
add("module-startup", "panel", "app/setup-module-not-loaded.png", 510, 96, 1060, (540, 358, 1542, 436))
add("checklist-secure-boot", "panel", "app/checklist-secure-boot.png", 880, 226, 830, (1256, 512, 1336, 592))

# The settings on Windows in a narrow window, at 1920x1200 and 150 %
add("driver-install", "panel", "windows/set-driver.png", 480, 150, 580, (850, 236, 1022, 304))
add("win-camera-list", "panel", "windows/cams.png", 600, 290, 710, (612, 498, 1302, 612))
add("copy-diagnostics", "panel", "windows/nabout.png", 480, 520, 580, (918, 694, 1022, 762))
add("report-a-bug", "panel", "windows/nabout.png", 480, 520, 580, (854, 752, 1022, 820))
add("graphics-api", "panel", "windows/nvideo.png", 484, 352, 560, (703, 408, 1020, 470), h=512)
add("graphics-card", "panel", "live/v1.png", 505, 96, 880, (808, 356, 1352, 438), h=324)
add("win-firewall-allow", "window", "windows/firewall-1.png", (628, 254, 1290, 874), 559, 194, 800, (655, 782, 961, 847), radius=0, h=TALL)
add("wait-screen", "panel", "windows/obs3.png", 716, 106, 916)

# Settings in a narrow window, scenes at 2x
add("power-saving", "panel", "live/v1.png", 505, 502, 880, (535, 512, 1355, 586), h=310)
add("udp-switch", "panel", "app/r2set-streaming-narrow.png", 505, 20, 880, (535, 213, 1355, 278), h=290)
add("plugin-switch", "panel", "app/r2set-plugins-narrow.png", 505, 20, 880, (1236, 464, 1352, 518))
add("plugin-restart", "panel", "live/v4.png", 505, 905, 915, (1167, 1226, 1390, 1318), h=390)
add("shortcut-open", "panel", "app/r2set-shortcuts-narrow.png", 505, 470, 880, (1215, 588, 1352, 646), h=330)

# The app with a phone streaming, at 2x
add("format-light", "panel", "live/tall.png", 29, 462, 808, (128, 796, 472, 884), h=520)
add("bitrate-dynamic", "panel", "live/tall.png", 29, 462, 808, (114, 874, 822, 958), h=520)
add("jpeg-quality", "panel", "live/heavy.png", 29, 462, 808, (114, 874, 822, 958), h=520)
add("mirror", "panel", "live/heavy.png", 29, 1010, 808, (128, 1109, 472, 1206), h=400)
add("auto-rotate", "panel", "live/heavy.png", 29, 1010, 808, (592, 1279, 806, 1358), h=400)
add("white-balance-auto", "panel", "live/heavy.png", 1894, 672, 836, (1995, 740, 2353, 819), h=366)
add("banner-camera-taken", "panel", "live/s-taken.png", 26, 273, 900, h=440)
add("banner-battery", "panel", "live/s-battery.png", 10, 120, 1160, (820, 186, 1050, 266))
add("phone-limits", "panel", "card/monitoring-000.png", 0, 0, 800, (432, 208, 748, 302))
add("pairing-required", "panel", "app/connection-not-paired.png", 21, 138, 816, (728, 165, 808, 245), h=308)
add("cant-reach", "panel", "app/connection-unreachable.png", 21, 138, 816, h=308)
add("webcam-busy", "panel", "app/connection-webcam-busy.png", 20, 16, 720, h=275)

# The Microphone card, 400 wide at 2x
add("mic-meter", "panel", "card/microphone-000.png", 0, 0, 800, (118, 140, 600, 196))
add("mic-too-loud", "panel", "card/microphone-001.png", 0, 0, 800, (118, 140, 600, 196))
add("mic-gain", "panel", "card/microphone-000.png", 0, 0, 800, (54, 210, 752, 282))
add("mic-mute", "panel", "card/microphone-003.png", 0, 0, 800, (472, 46, 554, 132))
add("mic-noise", "panel", "card/microphone-000.png", 0, 0, 800, (54, 358, 752, 436))
add("mic-install-cable", "panel", "card/microphone-002.png", 0, 54, 800, (474, 433, 738, 517))

# The phone app
add("phone-battery-allow", "panel", "phone/t-battery.png", 0, 380, 1440, (1078, 924, 1350, 1100))
add("phone-battery-dialog", "window", "phone/t-batdlg.png", (92, 1240, 1348, 1966), 0, 1175, 1440, (1100, 1806, 1290, 1930), radius=112)
add("phone-moon", "panel", "phone/t-battery.png", 0, 150, 1440, (694, 190, 866, 362), h=275)
add("phone-black", "panel", "phone/t-black.png", 0, 1310, 1440, h=275)
add("phone-settings", "panel", "phone/t-battery.png", 0, 150, 1440, (1226, 190, 1398, 362), h=290)
add("phone-copy-diagnostics", "panel", "phone/t-set.png", 0, 2230, 1440, (84, 2368, 1354, 2552), h=290)
add("chrome-advanced", "panel", "phone/c-warn.png", 0, 2500, 1440, (70, 2772, 1370, 2971), h=290)
add("chrome-proceed", "panel", "phone/c-proceed.png", 0, 1005, 1440, (50, 1198, 644, 1316), h=290)

# OBS on Windows, at 1920x1200 and 150 %
add("obs-plus", "panel", "windows/obs0.png", 12, 885, 470, (15, 1122, 54, 1161))
add("obs-add-type", "panel", "windows/obs-add.png", 192, 600, 560, (203, 806, 578, 850))
add("obs-add-new", "panel", "windows/obs-add.png", 590, 168, 780, (978, 270, 1340, 320))
add("obs-device", "panel", "windows/obs2.png", 424, 548, 640, (632, 605, 1000, 653))

# Guides
add("canvas-size", "panel", "live/v1.png", 505, 502, 880, (808, 660, 1352, 742), h=310)
add("wait-for-computer", "panel", "phone/t-battery.png", 0, 2185, 1440, (1130, 2766, 1356, 2908))
add("connected-usb", "panel", "app/connection-ready-usb.png", 21, 138, 816, h=308)
add("brightness", "panel", "live/heavy.png", 1894, 568, 836, (1990, 666, 2706, 740), h=248)
add("white-balance-manual", "panel", "live/heavy.png", 1894, 672, 836, (2350, 740, 2703, 819), h=366)
add("stargazer-start", "panel", "live/g1.png", 1894, 440, 834, (1996, 960, 2702, 1040), h=TALL)
add("phototrap-zone", "panel", "card/phototrap-000.png", 0, 0, 800, (116, 144, 434, 226), h=440)
add("focus-peaking", "panel", "live/g4.png", 900, 738, 940)
add("cinema-card", "panel", "live/g4.png", 1894, 436, 840, (1995, 541, 2353, 643))
add("teleprompter-send", "panel", "live/t1.png", 1894, 436, 834, (1996, 1190, 2628, 1273), h=844)
add("desk-mark", "panel", "card/desk-000.png", 0, 0, 800, (116, 130, 752, 214))
add("qr-outline", "panel", "live/g3.png", 922, 738, 940)
add("focus-manual", "panel", "live/heavy.png", 1894, 952, 836, (2477, 964, 2705, 1048), h=246)
add("photos-take", "panel", "app/photos-dslr.png", 0, 0, 960, (130, 130, 830, 214), h=410)
add("background-blur", "panel", "live/g2.png", 1894, 436, 834, (2229, 543, 2470, 625))
add("chroma-screen", "panel", "card/chroma_key-000.png", 0, 0, 800, (116, 132, 752, 212))
add("mic-on", "panel", "card/microphone-000.png", 0, 0, 800, (622, 50, 752, 122))
add("list-browser-camera", "panel", "app/sources-picker.png", 0, 272, 800, (42, 278, 540, 332), h=300)
add("list-webcam", "panel", "app/sources-picker.png", 0, 272, 800, (42, 349, 540, 403), h=300)
add("add-source-phone", "panel", "pairing/dialog-add-source.png", 0, 0, 920, (32, 104, 888, 236))
