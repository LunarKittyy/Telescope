# What doc_pictures.py makes: add(name, kind, source, x, y, width, rings..., h=height). Numbers are pixels of the source.
TALL = 740

# Windows: browser, SmartScreen, admin and firewall questions, at 1920x1200 and 150 %
BOX = (561, 169, 1357, 912)
add("win-smartscreen-more", "window", "windows/smartscreen-1.png", BOX, 520, 148, 880, (576, 346, 704, 386), radius=0, h=TALL)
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
add("android-allow-source", "panel", "phone/a-source-on.png", 0, 835, 1440, (50, 1312, 1396, 1488))
add("android-install", "window", "phone/a-install.png", (94, 1317, 1346, 1893), 0, 1176, 1440, (1094, 1722, 1296, 1854), radius=112)
add("phone-pairing-failed", "window", "phone/t-unreach.png", (122, 1036, 1318, 2176), 0, 940, 1440, radius=42)
add("phone-pair-a-computer", "panel", "phone/t-battery.png", 0, 1182, 1440, (80, 1576, 1360, 1780))

# Pairing on the computer, scenes at 2x
add("code-download", "panel", "windows/checklist-narrow.png", 704, 322, 756, h=585)
add("code-pairing", "panel", "pairing/pair-ready.png", 0, 0, 920, h=585)
add("pair-firewall-windows", "panel", "pairing/pair-firewall.png", 0, 644, 920, (755, 655, 889, 732), h=390)
add("pair-firewall-linux", "panel", "pairing/pair-ufw.png", 0, 644, 920, (803, 720, 886, 796), h=390)
add("pair-usb", "panel", "pairing/pair-usb-phone.png", 0, 644, 920, (108, 720, 304, 794), h=330)

# Cards and settings, scenes at 2x
add("lenses-three", "panel", "card/camera_control-000.png", 0, 0, 800, (124, 128, 744, 258))
add("lenses-one", "panel", "card/camera_control-003.png", 0, 0, 800, (124, 128, 744, 258))
add("camera-manual", "panel", "card/camera_control-001.png", 0, 122, 800, (430, 250, 744, 330))
add("camera-hold", "panel", "card/camera_control-002.png", 0, 122, 800, (430, 250, 744, 330))
add("sources-eye-off", "panel", "app/sources-settings.png", 510, 721, 1060, (1456, 1082, 1536, 1162))
add("webcam-manual", "panel", "app/webcam-usb.png", 0, 20, 960, (510, 344, 905, 424))
add("start-streaming", "panel", "window.png", 1716, 0, 884, (2205, 12, 2579, 107))
add("settings-button", "panel", "window.png", 1716, 0, 884, (2110, 12, 2201, 107))
add("module-load", "panel", "app/setup-module-not-loaded.png", 510, 96, 1060, (1264, 204, 1390, 288))
add("module-buttons", "panel", "app/setup-module-not-loaded.png", 510, 96, 1060, (1264, 204, 1538, 288))
add("module-unload", "panel", "app/setup-module-not-loaded.png", 510, 96, 1060, (1384, 204, 1538, 288))
add("module-startup", "panel", "app/setup-module-not-loaded.png", 510, 96, 1060, (540, 358, 1542, 436))
add("checklist-secure-boot", "panel", "app/checklist-secure-boot.png", 880, 226, 830, (1256, 512, 1336, 592))

# The settings on Windows in a narrow window, at 1920x1200 and 150 %
add("driver-install", "panel", "windows/set-driver.png", 480, 150, 580, (850, 236, 1022, 304))
add("win-camera-list", "panel", "windows/cams.png", 600, 290, 710, (612, 498, 1302, 612))
add("copy-diagnostics", "panel", "windows/nabout.png", 480, 520, 580, (918, 694, 1022, 762))
add("report-a-bug", "panel", "windows/nabout.png", 480, 520, 580, (854, 752, 1022, 820))
