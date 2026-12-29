use super::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn c920() -> Vec<Mode> {
    vec![
        Mode::new("YUYV", 640, 480, &[5.0, 10.0, 15.0, 30.0]),
        Mode::new("YUYV", 1280, 720, &[5.0, 10.0]),
        Mode::new("YUYV", 1920, 1080, &[5.0]),
        Mode::new("MJPG", 640, 480, &[15.0, 30.0]),
        Mode::new("MJPG", 1280, 720, &[15.0, 30.0, 60.0]),
        Mode::new("MJPG", 1920, 1080, &[15.0, 30.0]),
        Mode::new("MJPG", 3840, 2160, &[15.0, 30.0]),
    ]
}

fn choice(f: &str, w: u32, h: u32, fps: f64) -> Option<Choice> {
    Some(Choice { fourcc: f.into(), width: w, height: h, fps })
}

#[test]
fn raw_is_used_where_it_keeps_the_frame_rate() {
    assert_eq!(choose(&c920(), Some((640, 480)), 30.0), choice("YUYV", 640, 480, 30.0));
}

#[test]
fn mjpeg_is_used_where_raw_cant_keep_up() {
    assert_eq!(choose(&c920(), Some((1920, 1080)), 30.0), choice("MJPG", 1920, 1080, 30.0));
    assert_eq!(choose(&c920(), Some((1280, 720)), 60.0), choice("MJPG", 1280, 720, 60.0));
}

#[test]
fn auto_takes_the_largest_size_up_to_1080p_that_keeps_the_rate() {
    assert_eq!(choose(&c920(), None, 30.0), choice("MJPG", 1920, 1080, 30.0));
    let raw_only = [Mode::new("YUYV", 640, 480, &[30.0]), Mode::new("YUYV", 1920, 1080, &[5.0])];
    assert_eq!(choose(&raw_only, None, 30.0), choice("YUYV", 640, 480, 30.0));
}

#[test]
fn auto_falls_back_to_the_fastest_size_when_none_keeps_the_rate() {
    let slow = [Mode::new("YUYV", 640, 480, &[15.0]), Mode::new("YUYV", 1280, 720, &[10.0])];
    assert_eq!(choose(&slow, None, 30.0), choice("YUYV", 640, 480, 15.0));
}

#[test]
fn a_size_the_camera_lacks_takes_the_next_bigger_one() {
    assert_eq!(choose(&c920(), Some((1024, 576)), 30.0).unwrap().width, 1280);
    assert_eq!(choose(&c920(), Some((7680, 4320)), 30.0).unwrap().width, 3840);
}

#[test]
fn rates_close_to_the_wanted_one_count_and_the_next_faster_is_asked_for() {
    let ntsc = [Mode::new("YUYV", 1280, 720, &[29.97, 59.94])];
    assert_eq!(choose(&ntsc, Some((1280, 720)), 30.0).unwrap().fps, 29.97);
    assert_eq!(choose(&ntsc, Some((1280, 720)), 50.0).unwrap().fps, 59.94);
    assert_eq!(choose(&ntsc, Some((1280, 720)), 120.0).unwrap().fps, 59.94);
}

#[test]
fn formats_we_cant_read_are_ignored() {
    assert_eq!(choose(&[Mode::new("H264", 1920, 1080, &[30.0])], None, 30.0), None);
}

#[test]
fn sizes_and_rates_for_the_card() {
    assert_eq!(sizes(&c920())[..2], [(3840, 2160), (1920, 1080)]);
    assert_eq!(rates(&c920(), Some((1280, 720))), [60, 30, 15, 10, 5]);
    assert_eq!(rates(&c920(), None)[0], 60);
}

fn c920_windows() -> Vec<Mode> {
    vec![
        Mode::new("MJPG", 1920, 1080, &[30.0]),
        Mode::new("MJPG", 640, 480, &[30.0]),
        Mode::new("YUYV", 2304, 1536, &[2.0]),
        Mode::new("YUYV", 2304, 1296, &[2.0]),
        Mode::new("YUYV", 1920, 1080, &[5.0]),
        Mode::new("YUYV", 640, 480, &[30.0]),
    ]
}

#[test]
fn sizes_that_never_reach_a_usable_rate_are_not_offered() {
    assert_eq!(sizes(&c920_windows()), [(1920, 1080), (640, 480)]);
}

#[test]
fn a_size_offers_only_the_rates_it_has() {
    assert_eq!(rates(&c920_windows(), Some((1920, 1080))), [30, 5]);
    assert_eq!(rates(&c920_windows(), Some((640, 480))), [30]);
}

#[test]
fn a_camera_with_only_slow_sizes_keeps_them_all() {
    let slow = [Mode::new("YUYV", 1280, 720, &[5.0]), Mode::new("YUYV", 640, 480, &[10.0])];
    assert_eq!(sizes(&slow), [(1280, 720), (640, 480)]);
}

#[test]
fn auto_ignores_the_slow_sizes_too() {
    let got = choose(&c920_windows(), None, 30.0).unwrap();
    assert_eq!((got.width, got.height), (1920, 1080));
}

#[test]
fn a_choice_describes_itself() {
    assert_eq!(choice("MJPG", 1920, 1080, 30.0).unwrap().describe(), "1920×1080, MJPEG, 30 fps");
    assert_eq!(choice("RAW", 1280, 720, 29.97).unwrap().describe(), "1280×720, 29.97 fps");
}

#[test]
fn telescopes_own_and_loopback_cameras_are_virtual() {
    assert!(is_virtual_on("Telescope", "", true) && is_virtual_on("Telescope #3", "", true));
    assert!(is_virtual_on("Phone Camera", "", true) && is_virtual_on("Phone Camera 3", "", true), "setups from before the rename");
    let names = own_names(true);
    assert!(["Telescope", "Telescope #4", "Phone Camera", "Phone Camera 4"].iter().all(|n| names.iter().any(|o| o == n)), "{names:?}");
    assert!(is_virtual_on("Anything", "v4l2 loopback", true));
    assert!(!is_virtual_on("HD Pro Webcam C920", "uvcvideo", true));
}

#[test]
fn virtual_cameras_are_told_apart_by_name() {
    for linux in [true, false] {
        let mut names = vec!["OBS Virtual Camera", "XSplit VCam"];
        if !linux {
            names.extend(["Telescope", "Telescope #2", "Unity Video Capture"]);
        }
        for n in names {
            assert!(is_virtual_on(n, "", linux), "{n}");
        }
        assert!(!is_virtual_on("Integrated Camera", "", linux) && !is_virtual_on("Cam Link 4K", "", linux));
    }
}

#[test]
fn a_card_name_with_its_cut_off_repeat_is_tidied() {
    assert_eq!(tidy_name("HP 320 FHD Webcam: HP 320 FHD W"), "HP 320 FHD Webcam");
    assert_eq!(tidy_name("Integrated Camera: Integrated C"), "Integrated Camera");
    assert_eq!(tidy_name("Integrated Camera: Integrated I"), "Integrated Camera", "cut off inside another word");
    assert_eq!(tidy_name("USB Video: USB Video"), "USB Video");
    assert_eq!(tidy_name("HD Pro Webcam C920"), "HD Pro Webcam C920");
    assert_eq!(tidy_name("Cam Link 4K: Video"), "Cam Link 4K: Video");
}

fn dev(key: &str, name: &str, loc: &str) -> Device {
    Device { key: key.into(), name: name.into(), location: loc.into(), modes: Vec::new() }
}

#[test]
fn an_infrared_camera_says_so_by_its_usb_name_or_its_grey_pictures() {
    let (grey, colour) = ([Mode::new("GREY", 640, 360, &[15.0])], webcam().1);
    let usb = |interface: &str| UsbTexts { product: "Integrated Camera".into(), interface: interface.into(), ..UsbTexts::default() };
    let cut = "Integrated Camera: Integrated I";
    assert_eq!(camera_name(cut, &usb("Integrated IR Camera"), &colour), "Integrated Camera (infrared)");
    assert_eq!(camera_name(cut, &UsbTexts::default(), &grey), "Integrated Camera (infrared)");
    assert_eq!(camera_name("Integrated Camera: Integrated C", &usb("Integrated Camera"), &colour), "Integrated Camera");
    assert_eq!(camera_name(cut, &UsbTexts::default(), &colour), "Integrated Camera", "the cut off name alone is no sign");
    assert_eq!(camera_name("Integrated IR Camera", &UsbTexts::default(), &grey), "Integrated IR Camera");
    assert_eq!(camera_name("Sirius Webcam: Third", &UsbTexts { interface: "FIRST".into(), ..UsbTexts::default() }, &colour), "Sirius Webcam: Third");
}

#[test]
fn a_name_that_says_nothing_is_swapped_for_what_usb_knows() {
    let usb = |vendor: &str, product: &str, listed: &str| UsbTexts { vendor: vendor.into(), product: product.into(), listed: listed.into(), interface: String::new() };
    let colour = webcam().1;
    assert_eq!(camera_name("UVC Camera (046d:0825)", &usb("046d", "", "Webcam C270"), &colour), "Webcam C270");
    assert_eq!(camera_name("UVC Camera (046d:0825)", &usb("046d", "", ""), &colour), "UVC Camera (046d:0825)");
    assert_eq!(camera_name("USB Video: USB Video", &usb("534d", "USB Video", ""), &colour), "Capture card");
    assert_eq!(camera_name("USB Video: USB Video", &usb("1234", "USB Video", ""), &colour), "USB Video");
    assert_eq!(camera_name("A Webcam With A Very Long Name ", &usb("1234", "A Webcam With A Very Long Name Indeed", ""), &colour), "A Webcam With A Very Long Name");
    assert_eq!(camera_name("A Webcam With A Very Long Name I", &usb("1234", "A Webcam With A Very Long Name Indeed", ""), &colour), "A Webcam With A Very Long Name Indeed");
}

#[test]
fn cameras_of_one_model_keep_their_numbers_whatever_order_they_come_in() {
    let (a, b, c) = (|| dev("a", "C270", "/dev/video0"), || dev("b", "C270", "/dev/video2"), || dev("c", "Brio", "/dev/video4"));
    let mut numbers = HashMap::new();
    let named = |mut devices: Vec<Device>, numbers: &mut HashMap<String, u32>| {
        let news = tell_apart(&mut devices, numbers);
        (devices.iter().map(|d| d.key.clone() + " " + &d.name).collect::<Vec<_>>(), news)
    };
    let list = |names: &[&str]| names.iter().map(|n| n.to_string()).collect::<Vec<_>>();
    // b was there alone first, so it stays the plain one
    assert_eq!(named(vec![b(), c()], &mut numbers), (list(&["b C270", "c Brio"]), false));
    assert_eq!(named(vec![a(), b(), c()], &mut numbers), (list(&["a C270 (2)", "b C270", "c Brio"]), true));
    assert_eq!(named(vec![c(), b(), a()], &mut numbers), (list(&["c Brio", "b C270", "a C270 (2)"]), false));
    assert_eq!(named(vec![a()], &mut numbers), (list(&["a C270 (2)"]), false), "alone it's still called what it was");
    // The next start knows only the saved numbers
    let mut saved = HashMap::from([("a".to_string(), 2)]);
    assert_eq!(named(vec![a(), b()], &mut saved).0, ["a C270 (2)", "b C270"]);
}

#[test]
fn v4l2_structs_match_the_kernel() {
    assert_eq!((CAP_SIZE, FMTDESC_SIZE, FRMSIZE_SIZE, FRMIVAL_SIZE), (104, 64, 44, 52));
    assert_eq!(VIDIOC_QUERYCAP, 0x8068_5600);
    assert_eq!(VIDIOC_ENUM_FMT, 0xC040_5602);
    assert_eq!(VIDIOC_ENUM_FRAMESIZES, 0xC02C_564A);
    assert_eq!(VIDIOC_ENUM_FRAMEINTERVALS, 0xC034_564B);
}

struct FakeDriver;

impl Ioctl for FakeDriver {
    fn call(&self, request: u32, b: &mut [u8]) -> bool {
        let formats = ["MJPG", "H264", "YUYV"];
        match request {
            VIDIOC_ENUM_FMT => {
                let i = u32_at(b, 0) as usize;
                if i >= formats.len() {
                    return false;
                }
                put_u32(b, 44, code(formats[i]));
                true
            }
            VIDIOC_ENUM_FRAMESIZES => {
                let (i, c) = (u32_at(b, 0), fourcc(u32_at(b, 4)));
                let vals: Vec<u32> = match (c.as_str(), i) {
                    ("MJPG", 0) => vec![1, 1280, 720, 0, 0, 0, 0],
                    ("MJPG", 1) => vec![1, 1920, 1080, 0, 0, 0, 0],
                    ("YUYV", 0) => vec![3, 320, 1920, 8, 240, 1080, 8],
                    _ => return false,
                };
                for (k, v) in vals.iter().enumerate() {
                    put_u32(b, 8 + k * 4, *v);
                }
                true
            }
            VIDIOC_ENUM_FRAMEINTERVALS => {
                let (i, c, w, h) = (u32_at(b, 0), fourcc(u32_at(b, 4)), u32_at(b, 8), u32_at(b, 12));
                let vals: Vec<u32> = match (c.as_str(), w, h, i) {
                    ("MJPG", 1280, 720, 0) => vec![1, 1, 30],
                    ("MJPG", 1280, 720, 1) => vec![1, 1, 60],
                    ("MJPG", 1920, 1080, 0) => vec![1, 1001, 30000],
                    ("MJPG", _, _, _) => return false,
                    (_, _, _, 0) => vec![3, 1, 30, 1, 1, 1, 30],
                    _ => return false,
                };
                for (k, v) in vals.iter().enumerate() {
                    put_u32(b, 16 + k * 4, *v);
                }
                true
            }
            _ => false,
        }
    }
}

#[test]
fn modes_are_read_from_the_driver() {
    let modes = list_modes(&FakeDriver);
    assert!(modes.contains(&Mode::new("MJPG", 1280, 720, &[30.0, 60.0])));
    assert!(modes.contains(&Mode::new("MJPG", 1920, 1080, &[29.97])));
    let yuyv: Vec<(u32, u32)> = modes.iter().filter(|m| m.fourcc == "YUYV").map(|m| (m.width, m.height)).collect();
    assert_eq!(yuyv, [(640, 480), (1280, 720), (1920, 1080)]);
    assert_eq!(modes.iter().find(|m| m.fourcc == "YUYV").unwrap().fps, [5.0, 10.0, 15.0, 20.0, 24.0, 25.0, 30.0]);
    assert!(modes.iter().all(|m| m.fourcc != "H264"));
}

fn node(sysfs: &Path, name: &str, label: &str, loopback: bool) -> PathBuf {
    let folder = sysfs.join(name);
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join("name"), format!("{label}\n")).unwrap();
    std::fs::write(folder.join("dev"), "81:0\n").unwrap();
    if loopback {
        std::fs::write(folder.join("max_openers"), "10\n").unwrap();
    }
    folder
}

type Answer = (Option<(String, String, bool)>, Vec<Mode>);

fn webcam() -> Answer {
    (Some(("uvcvideo".into(), "HD Webcam".into(), true)), vec![Mode::new("MJPG", 1280, 720, &[30.0])])
}

fn answer(driver: &str, card: &str, captures: bool, modes: Vec<Mode>) -> Answer {
    (Some((driver.into(), card.into(), captures)), modes)
}

struct Rig {
    answers: Arc<Mutex<HashMap<String, Answer>>>,
    opened: Arc<Mutex<Vec<String>>>,
    keys: Arc<Mutex<HashMap<String, String>>>,
}

fn scanner(sysfs: &Path, allow: bool) -> (LinuxScanner, Rig) {
    let rig = Rig { answers: Arc::default(), opened: Arc::default(), keys: Arc::default() };
    let (a, o, k) = (rig.answers.clone(), rig.opened.clone(), rig.keys.clone());
    let open: OpenNode = Box::new(move |path: &str| {
        let name = Path::new(path).file_name().unwrap().to_string_lossy().to_string();
        o.lock().unwrap().push(name.clone());
        a.lock().unwrap().get(&name).cloned()
    });
    let s = LinuxScanner::new(&sysfs.to_string_lossy(), "/dev", Some(allow), open, Box::new(move || k.lock().unwrap().clone()));
    (s, rig)
}

fn sysfs() -> PathBuf {
    let dir = telescope_core::testing::scratch_dir("webcams").join("video4linux");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[cfg(unix)]
#[test]
fn scanning_lists_capture_nodes_and_skips_the_rest() {
    let root = sysfs();
    node(&root, "video0", "HD Webcam", false);
    node(&root, "video1", "HD Webcam", false);
    node(&root, "video2", "Encoder", false);
    node(&root, "video10", "OBS Virtual Camera", true);
    node(&root, "video11", "Telescope", true);
    let (mut s, rig) = scanner(&root, false);
    rig.answers.lock().unwrap().extend([("video0".into(), webcam()), ("video1".into(), answer("uvcvideo", "HD Webcam", false, vec![])),
                                         ("video2".into(), answer("encoder", "Encoder", true, vec![]))]);
    rig.keys.lock().unwrap().insert("/dev/video0".into(), "Vendor_HD_Webcam_123".into());
    let found = s.scan();
    assert_eq!(found, [dev("Vendor_HD_Webcam_123", "HD Webcam", "/dev/video0")]);
    assert_eq!(found[0].modes, webcam().1);
    let opened = rig.opened.lock().unwrap();
    assert!(!opened.contains(&"video10".to_string()) && !opened.contains(&"video11".to_string()));
}

#[test]
fn a_node_that_answered_badly_once_is_asked_again() {
    let root = sysfs();
    node(&root, "video0", "HD Webcam", false);
    let (mut s, rig) = scanner(&root, false);
    // QUERYCAP failed this time
    rig.answers.lock().unwrap().insert("video0".into(), (None, Vec::new()));
    assert!(s.scan().is_empty());
    rig.answers.lock().unwrap().insert("video0".into(), webcam());
    assert_eq!(s.scan().len(), 1, "it shows up on the next scan, no replug needed");
    assert_eq!(*rig.opened.lock().unwrap(), ["video0", "video0"]);
    // Asked a few times, and then the answer is kept
    node(&root, "video1", "Encoder", false);
    rig.answers.lock().unwrap().insert("video1".into(), answer("encoder", "Encoder", true, vec![]));
    for _ in 0..6 {
        s.scan();
    }
    assert_eq!(rig.opened.lock().unwrap().iter().filter(|n| *n == "video1").count(), 3);
}

#[test]
fn a_node_is_only_opened_again_once_it_was_replaced() {
    let root = sysfs();
    let folder = node(&root, "video0", "HD Webcam", false);
    let (mut s, rig) = scanner(&root, false);
    rig.answers.lock().unwrap().insert("video0".into(), webcam());
    assert_eq!(s.scan().len(), 1);
    assert_eq!(s.scan().len(), 1);
    assert_eq!(*rig.opened.lock().unwrap(), ["video0"]);
    std::fs::remove_dir_all(&folder).unwrap();
    assert!(s.scan().is_empty());
    node(&root, "video0", "Brio", false);
    rig.answers.lock().unwrap().insert("video0".into(), answer("uvcvideo", "Brio", true, webcam().1));
    assert_eq!(s.scan().iter().map(|d| d.name.clone()).collect::<Vec<_>>(), ["Brio"]);
}

#[cfg(unix)]
fn usb(tmp: &Path, sysfs: &Path, name: &str, port: &str, serial: &str) {
    let usb = tmp.join("devices").join("pci0000:00").join(port);
    let iface = usb.join(format!("{port}:1.0"));
    std::fs::create_dir_all(&iface).unwrap();
    std::fs::write(usb.join("idVendor"), "046d\n").unwrap();
    std::fs::write(usb.join("idProduct"), "0892\n").unwrap();
    if !serial.is_empty() {
        std::fs::write(usb.join("serial"), format!("{serial}\n")).unwrap();
    }
    std::fs::write(iface.join("bInterfaceNumber"), "00\n").unwrap();
    std::os::unix::fs::symlink(&iface, node(sysfs, name, "HD Pro Webcam C920", false).join("device")).unwrap();
}

#[cfg(unix)]
#[test]
fn usb_webcams_are_keyed_from_sysfs_without_waiting_for_udev() {
    let root = sysfs();
    usb(root.parent().unwrap(), &root, "video0", "8-4", "ABC123");
    let (mut s, rig) = scanner(&root, false);
    rig.answers.lock().unwrap().insert("video0".into(), webcam());
    assert_eq!(s.scan()[0].key, "usb-046d:0892-ABC123-if00");
}

#[cfg(unix)]
#[test]
fn a_webcam_is_named_from_sysfs_without_being_opened_again() {
    let root = sysfs();
    usb(root.parent().unwrap(), &root, "video0", "8-4", "ABC123");
    let port = root.parent().unwrap().join("devices/pci0000:00/8-4");
    std::fs::write(port.join("dev"), "189:5\n").unwrap();
    std::fs::write(port.join("8-4:1.0/interface"), "Integrated IR Camera\n").unwrap();
    let (mut s, rig) = scanner(&root, false);
    s.udev = root.parent().unwrap().join("udev");
    rig.answers.lock().unwrap().insert("video0".into(), answer("uvcvideo", "Integrated Camera: Integrated I", true, webcam().1));
    assert_eq!((s.scan()[0].name.as_str(), s.scan()[0].name.as_str()), ("Integrated Camera (infrared)", "Integrated Camera (infrared)"));
    assert_eq!(rig.opened.lock().unwrap().len(), 1);

    std::fs::create_dir_all(&s.udev).unwrap();
    std::fs::write(s.udev.join("c189:5"), "I:1\nE:ID_MODEL_FROM_DATABASE=Webcam C270\n").unwrap();
    assert_eq!(UsbTexts::of(&root.join("video0"), &s.udev).listed, "Webcam C270");
}

#[cfg(unix)]
#[test]
fn identical_webcams_without_a_serial_are_told_apart_by_their_port() {
    let root = sysfs();
    usb(root.parent().unwrap(), &root, "video0", "8-4", "");
    usb(root.parent().unwrap(), &root, "video2", "8-5", "");
    let (mut s, rig) = scanner(&root, false);
    s.devices = root.parent().unwrap().join("devices");
    rig.answers.lock().unwrap().extend([("video0".into(), webcam()), ("video2".into(), webcam())]);
    let keys: Vec<String> = s.scan().into_iter().map(|d| d.key).collect();
    assert_eq!(keys.len(), 2);
    assert_ne!(keys[0], keys[1]);
    assert!(keys.iter().all(|k| k.starts_with("usb-port-") && k.ends_with(":1.0")), "{keys:?}");
}

#[cfg(unix)]
#[test]
fn two_webcams_with_the_same_serial_are_both_listed_and_keep_their_keys() {
    let root = sysfs();
    usb(root.parent().unwrap(), &root, "video0", "8-4", "0001");
    let (mut s, rig) = scanner(&root, false);
    s.devices = root.parent().unwrap().join("devices");
    rig.answers.lock().unwrap().extend([("video0".into(), webcam()), ("video2".into(), webcam())]);
    let first = s.scan().remove(0).key;
    usb(root.parent().unwrap(), &root, "video2", "8-5", "0001");
    let found = s.scan();
    let keys: Vec<String> = found.iter().map(|d| d.key.clone()).collect();
    assert!(keys.len() == 2 && keys[0] == first && keys[1] != first, "{keys:?}");
    assert!(found.iter().all(|d| node_is_still(&root, &s.devices, d)));
    // The second keeps its key when the first is unplugged
    std::fs::remove_dir_all(root.join("video0")).unwrap();
    assert_eq!(s.scan()[0].key, keys[1]);
}

#[cfg(unix)]
#[test]
fn twins_plugged_in_at_start_keep_their_keys_however_linux_numbers_them() {
    let key_on_first_port = |nodes: [&str; 2]| {
        let root = sysfs();
        for (node, port) in nodes.into_iter().zip(["8-4", "8-5"]) {
            usb(root.parent().unwrap(), &root, node, port, "0001");
        }
        let (mut s, rig) = scanner(&root, false);
        s.devices = root.parent().unwrap().join("devices");
        rig.answers.lock().unwrap().extend([("video0".into(), webcam()), ("video2".into(), webcam())]);
        let found = s.scan();
        assert_eq!(found.len(), 2);
        found.into_iter().find(|d| d.location.ends_with(nodes[0])).unwrap().key
    };
    assert_eq!(key_on_first_port(["video0", "video2"]), key_on_first_port(["video2", "video0"]));
}

#[cfg(unix)]
#[test]
fn a_webcam_with_two_capture_nodes_is_one_camera_whose_name_stays() {
    let root = sysfs();
    usb(root.parent().unwrap(), &root, "video0", "8-4", "0001");
    let iface = root.parent().unwrap().join("devices/pci0000:00/8-4/8-4:1.0");
    std::os::unix::fs::symlink(iface, node(&root, "video2", "HD Pro Webcam C920", false).join("device")).unwrap();
    let (mut s, rig) = scanner(&root, false);
    rig.answers.lock().unwrap().extend([("video0".into(), webcam()), ("video2".into(), webcam())]);
    let mut numbers = HashMap::new();
    let names: Vec<String> = (0..4).flat_map(|_| {
        let mut found = s.scan();
        tell_apart(&mut found, &mut numbers);
        found.into_iter().map(|d| d.name)
    }).collect();
    assert!(names.len() == 4 && names.iter().all(|n| *n == names[0]), "{names:?}");
}

#[cfg(unix)]
#[test]
fn a_key_that_fell_back_to_the_node_is_looked_up_again() {
    let root = sysfs();
    node(&root, "video2", "HD Webcam", false);
    let (mut s, rig) = scanner(&root, false);
    rig.answers.lock().unwrap().insert("video2".into(), webcam());
    assert_eq!(s.scan()[0].key, "video2");
    rig.keys.lock().unwrap().insert("/dev/video2".into(), "Vendor_HD_Webcam".into());
    assert_eq!(s.scan()[0].key, "Vendor_HD_Webcam");
    assert_eq!(rig.opened.lock().unwrap().len(), 1);
}

#[test]
fn a_node_that_cant_be_opened_is_tried_again() {
    let root = sysfs();
    node(&root, "video0", "HD Webcam", false);
    let (mut s, rig) = scanner(&root, false);
    assert!(s.scan().is_empty());
    rig.answers.lock().unwrap().insert("video0".into(), webcam());
    assert_eq!(s.scan().len(), 1);
}

#[cfg(unix)]
#[test]
fn other_loopback_cameras_can_be_let_in_for_testing_but_never_virtual_ones() {
    let root = sysfs();
    node(&root, "video10", "Fake Webcam", true);
    node(&root, "video11", "Telescope", true);
    node(&root, "video12", "OBS Virtual Camera", true);
    let (mut s, rig) = scanner(&root, true);
    rig.answers.lock().unwrap().extend([
        ("video10".into(), answer("v4l2 loopback", "Fake Webcam", true, webcam().1)),
        ("video12".into(), answer("v4l2 loopback", "OBS Virtual Camera", true, webcam().1)),
        ("video11".into(), answer("v4l2 loopback", "Telescope", true, webcam().1)),
    ]);
    assert_eq!(s.scan().iter().map(|d| d.name.clone()).collect::<Vec<_>>(), ["Fake Webcam"]);
    assert_eq!(*rig.opened.lock().unwrap(), ["video10"]);
    s.scan();
    assert_eq!(rig.opened.lock().unwrap().iter().filter(|n| *n == "video10").count(), 2);
}

#[cfg(unix)]
#[test]
fn obss_camera_is_listed_only_while_obs_sends_to_it() {
    let root = sysfs();
    let (obs, own) = (node(&root, "video10", "OBS Virtual Camera", true), node(&root, "video11", "Telescope", true));
    let (mut s, rig) = scanner(&root, false);
    let sending = |modes: Vec<Mode>| answer("v4l2 loopback", "OBS Virtual Camera", true, modes);
    rig.answers.lock().unwrap().insert("video10".into(), sending(vec![Mode::new("YUYV", 1920, 1080, &[60.0])]));
    let set = |folder: &Path, state: &str, format: &str| {
        std::fs::write(folder.join("state"), state).unwrap();
        std::fs::write(folder.join("format"), format).unwrap();
    };
    set(&obs, "output\n", "");
    set(&own, "capture\n", "YUYV:1920x1080@30\n");
    assert!(s.scan().is_empty() && rig.opened.lock().unwrap().is_empty());
    set(&obs, "capture\n", "YUYV:1920x1080@60\n");
    let listed = [dev(OBS_KEY, "OBS Virtual Camera", "/dev/video10")];
    assert_eq!(s.scan(), listed);
    assert_eq!(s.scan(), listed);
    assert_eq!(*rig.opened.lock().unwrap(), ["video10"], "asked once, and Telescope's own never");
    // OBS came back with another size
    set(&obs, "capture\n", "YUYV:1280x720@30\n");
    rig.answers.lock().unwrap().insert("video10".into(), sending(vec![Mode::new("YUYV", 1280, 720, &[30.0])]));
    assert_eq!(s.scan()[0].modes, [Mode::new("YUYV", 1280, 720, &[30.0])]);
    // Another program reads the node and nothing sends to it
    set(&obs, "output\n", "YUYV:1280x720@30\n");
    assert!(s.scan().is_empty());
    // An older v4l2loopback has no state
    std::fs::remove_file(obs.join("state")).unwrap();
    assert_eq!(s.scan().len(), 1);
    std::fs::write(obs.join("format"), "").unwrap();
    assert!(s.scan().is_empty());
}

#[cfg(unix)]
#[test]
fn a_loopback_camera_is_there_only_while_something_sends_to_it() {
    let root = sysfs();
    let folder = node(&root, "video10", "OBS Virtual Camera", true);
    node(&root, "video0", "HD Webcam", false);
    let dev = root.join("dev");
    std::fs::create_dir_all(&dev).unwrap();
    let path = |name: &str| dev.join(name).to_string_lossy().to_string();
    for name in ["video0", "video10"] {
        std::fs::write(path(name), "").unwrap();
    }
    std::fs::write(folder.join("state"), "output\n").unwrap();
    assert!(node_there(&root, &path("video0")) && !node_there(&root, &path("video10")) && !node_there(&root, &path("video1")));
    std::fs::write(folder.join("state"), "capture\n").unwrap();
    assert!(node_there(&root, &path("video10")));
    assert!(is_loopback(&root, &path("video10")) && !is_loopback(&root, &path("video0")));
}

#[cfg(unix)]
#[test]
fn who_uses_finds_the_program_holding_the_device() {
    // The temp folder is a link on macOS, and who_uses follows links
    let dir = std::fs::canonicalize(telescope_core::testing::scratch_dir("proc")).unwrap();
    let device = dir.join("video0");
    std::fs::write(&device, "").unwrap();
    std::fs::create_dir_all(dir.join("proc/4242/fd")).unwrap();
    std::fs::write(dir.join("proc/4242/comm"), "zoom\n").unwrap();
    std::os::unix::fs::symlink(&device, dir.join("proc/4242/fd/7")).unwrap();
    std::fs::create_dir_all(dir.join("proc/self")).unwrap();
    assert_eq!(who_uses(&device.to_string_lossy(), &dir.join("proc").to_string_lossy()), "zoom");
    assert_eq!(who_uses("/nonexistent/video9", &dir.join("proc").to_string_lossy()), "");
}

// ── DSLRs through gphoto2 ────────────────────────────────────────────────────

const DETECTED: &str = "Model                          Port                                             \n----------------------------------------------------------\nNikon DSC D5100 (PTP mode)     usb:001,004             \nMass Storage Camera            usb:001,007             \nCanon EOS 600D                 usb:002,003             \n";

#[test]
fn auto_detect_lists_cameras_that_can_do_live_view() {
    assert_eq!(parse_auto_detect(DETECTED), [("Nikon DSC D5100 (PTP mode)".to_string(), "usb:001,004".to_string()), ("Canon EOS 600D".to_string(), "usb:002,003".to_string())]);
    assert!(parse_auto_detect("").is_empty());
    assert!(parse_auto_detect("Model Port\n------\n").is_empty());
    assert!(parse_auto_detect("some error text with no table\n").is_empty());
}

#[test]
fn a_phone_sharing_its_files_isnt_a_camera() {
    let root = usb_tree("vendor", &[("5-1", 5, 4, "")]);
    std::fs::write(root.join("5-1/idVendor"), "2d95\n").unwrap();
    let vendor = usb_vendor("usb:005,004", &root);
    assert_eq!(vendor.as_deref(), Some("2d95"));
    assert!(!is_camera("USB PTP Class Camera", vendor.as_deref()));
    assert!(!is_camera("Google Inc Pixel (PTP)", Some("18d1")));
    assert!(!is_camera("Apple iPhone (PTP mode)", Some("05ac")));
    assert!(!is_camera("Samsung Galaxy models (MTP)", Some("04e8")));
    assert!(is_camera("Samsung NX1", Some("04e8")));
    // A Canon too new for libgphoto2's list
    assert!(is_camera("USB PTP Class Camera", Some("04a9")));
    assert!(is_camera("Nikon DSC D5100 (PTP mode)", Some("04b0")));
    // sysfs doesn't know the port
    assert!(is_camera("Nikon DSC D5100", None) && !is_camera("USB PTP Class Camera", None));
}

#[test]
fn a_dslr_is_a_webcam_with_one_mjpeg_mode() {
    let found: Vec<Detected> = parse_auto_detect(DETECTED).into_iter().map(|(model, port)| Detected { model, port, identity: String::new() }).collect();
    let devices = gphoto_devices(&found);
    let nikon = devices.iter().find(|d| d.name.starts_with("Nikon")).unwrap();
    assert_eq!(nikon.name, "Nikon D5100");
    assert_eq!(nikon.key, "gphoto2-Nikon DSC D5100 (PTP mode)");
    assert_eq!(nikon.location, "gphoto2:usb:001,004");
    assert!(is_gphoto(&nikon.location) && !is_gphoto("/dev/video0"));
    assert!(nikon.modes.len() == 1 && nikon.modes[0].compressed());
}

/// A fake /sys/bus/usb/devices with one folder per port (name, bus, device number, serial).
fn usb_tree(name: &str, cams: &[(&str, u32, u32, &str)]) -> PathBuf {
    let root = telescope_core::testing::scratch_dir(&format!("sysusb-{name}")).join("new");
    for (folder, bus, dev, serial) in cams {
        let d = root.join(folder);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("busnum"), format!("{bus}\n")).unwrap();
        std::fs::write(d.join("devnum"), format!("{dev}\n")).unwrap();
        std::fs::write(d.join("idVendor"), "04b0\n").unwrap();
        std::fs::write(d.join("idProduct"), "0429\n").unwrap();
        if !serial.is_empty() {
            std::fs::write(d.join("serial"), format!("{serial}\n")).unwrap();
        }
    }
    root
}

fn seen(root: &Path, ports: &[&str]) -> Vec<Device> {
    let found: Vec<Detected> = ports.iter().map(|p| Detected { model: "Nikon D5100".into(), port: p.to_string(), identity: usb_identity(p, root).unwrap_or_default() }).collect();
    gphoto_devices(&found)
}

#[test]
fn a_dslr_keeps_its_key_when_a_second_one_of_its_model_comes_and_goes() {
    let root = usb_tree("twins", &[("1-2", 1, 4, ""), ("1-3", 1, 9, "")]);
    let one = seen(&root, &["usb:001,004"]);
    let two = seen(&root, &["usb:001,004", "usb:001,009"]);
    let back = seen(&root, &["usb:001,004"]);
    let first = |d: &[Device]| d.iter().find(|d| d.location == "gphoto2:usb:001,004").unwrap().key.clone();
    assert_eq!(first(&one), first(&two));
    assert_eq!(first(&one), first(&back));
    assert_ne!(two[0].key, two[1].key);
    assert_eq!(first(&one), "gphoto2-usb-port-1-2");
    // The order gphoto2 lists them in doesn't move the "(2)"
    let flipped = seen(&root, &["usb:001,009", "usb:001,004"]);
    let name_of = |d: &[Device], loc: &str| {
        let mut d = d.to_vec();
        tell_apart(&mut d, &mut HashMap::new());
        d.iter().find(|d| d.location == loc).unwrap().name.clone()
    };
    assert_eq!(name_of(&two, "gphoto2:usb:001,009"), name_of(&flipped, "gphoto2:usb:001,009"));
}

#[test]
fn a_replugged_dslr_keeps_its_key_though_its_device_number_changes() {
    // Same port, new device number: its settings are still its own
    let before = usb_tree("replug-a", &[("1-2", 1, 4, "")]);
    let after = usb_tree("replug-b", &[("1-2", 1, 11, "")]);
    let (a, b) = (seen(&before, &["usb:001,004"]), seen(&after, &["usb:001,011"]));
    assert_eq!(a[0].key, b[0].key);
    assert_ne!(a[0].location, b[0].location);
    // With a serial number it follows the camera to another port too
    let one = usb_tree("serial-a", &[("1-2", 1, 4, "ABC123")]);
    let moved = usb_tree("serial-b", &[("2-1.4", 2, 7, "ABC123")]);
    assert_eq!(seen(&one, &["usb:001,004"])[0].key, seen(&moved, &["usb:002,007"])[0].key);
    assert_eq!(seen(&one, &["usb:001,004"])[0].key, "gphoto2-usb-04b0:0429-ABC123");
    for r in [before, after, one, moved] {
        let _ = std::fs::remove_dir_all(r);
    }
}

#[test]
fn a_dslr_sysfs_doesnt_know_falls_back_to_its_model() {
    let root = usb_tree("none", &[]);
    assert_eq!(usb_identity("usb:001,004", &root), None);
    assert_eq!(usb_identity("serial:/dev/ttyS0", &root), None);
    let devices = seen(&root, &["usb:001,004"]);
    assert_eq!(devices[0].key, "gphoto2-Nikon D5100");
    let twins = seen(&root, &["usb:001,004", "usb:001,009"]);
    assert_ne!(twins[0].key, twins[1].key);
}

#[test]
fn a_dslr_is_present_while_its_usb_node_is() {
    let root = telescope_core::testing::scratch_dir("usb").join("new");
    std::fs::create_dir_all(root.join("001")).unwrap();
    std::fs::write(root.join("001/004"), "").unwrap();
    let root_str = root.to_string_lossy().to_string();
    assert!(gphoto_present("gphoto2:usb:001,004", &root_str));
    assert!(!gphoto_present("gphoto2:usb:001,005", &root_str));
}

#[cfg(target_os = "linux")]
mod gphoto_scanning {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    fn program(name: &str, script: &str) -> String {
        let dir = telescope_core::testing::scratch_dir(&format!("detect-{name}"));
        let path = dir.join("gphoto2");
        std::fs::write(&path, format!("#!/bin/bash\n{script}")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path.to_string_lossy().to_string()
    }

    /// Far more than any look here takes: only a look that hangs gets to it.
    const LIMIT: Duration = Duration::from_secs(60);

    /// Waits for the look the last scan started, if it started one.
    fn finish(scanner: &GphotoScanner) {
        let until = Instant::now() + LIMIT;
        while scanner.look.as_ref().is_some_and(|look| !look.is_finished()) {
            assert!(Instant::now() < until, "the look never ended");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Scans a few times, each one's look over before the next, so every look that was going to happen has.
    fn scan_a_few_times(scanner: &mut GphotoScanner) {
        for _ in 0..5 {
            scanner.scan();
            finish(scanner);
        }
    }

    #[test]
    fn the_scan_never_waits_for_gphoto2_and_finds_the_camera_after() {
        let go = telescope_core::testing::scratch_dir("gphoto-scan-go").join("go");
        let p = program("ok", &format!("until [ -e {} ]; do sleep 0.01; done\ncat <<'EOF'\n{DETECTED}EOF\n", go.display()));
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT);
        assert!(scanner.scan().is_empty());
        assert!(!scanner.look.as_ref().unwrap().is_finished(), "the first scan waited for gphoto2");
        std::fs::write(&go, "").unwrap();
        finish(&scanner);
        assert_eq!(scanner.scan().len(), 2);
        finish(&scanner);
    }

    #[test]
    fn a_camera_found_after_the_scan_returned_says_so() {
        let p = program("wake", &format!("cat <<'EOF'\n{DETECTED}EOF\n"));
        let woken = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let w = woken.clone();
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT)
            .on_change(Arc::new(move || { w.fetch_add(1, std::sync::atomic::Ordering::SeqCst); }));
        scanner.scan();
        finish(&scanner);
        assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), 1);
        scan_a_few_times(&mut scanner);
        assert_eq!(woken.load(std::sync::atomic::Ordering::SeqCst), 1, "the same cameras again are no news");
    }

    fn plug(root: &std::path::Path, name: &str, bus: &str, dev: &str) {
        let d = root.join(name);
        std::fs::create_dir_all(&d).unwrap();
        for (file, value) in [("busnum", bus), ("devnum", dev), ("idVendor", "04a9"), ("idProduct", "32b4")] {
            std::fs::write(d.join(file), format!("{value}\n")).unwrap();
        }
    }

    fn looks(counter: &std::path::Path) -> usize {
        std::fs::read_to_string(counter).map(|t| t.lines().count()).unwrap_or(0)
    }

    #[test]
    fn the_usb_bus_is_only_asked_again_when_a_device_comes_or_goes() {
        let tmp = telescope_core::testing::scratch_dir("gphoto-usb-gate");
        let (root, counter) = (tmp.join("devices"), tmp.join("looks"));
        plug(&root, "1-2", "1", "2");
        std::fs::create_dir_all(root.join("1-2:1.0")).unwrap();
        let p = program("gate", &format!("echo look >> {}\ncat <<'EOF'\n{DETECTED}EOF\n", counter.display()));
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT);
        scanner.usb = Some(folder_look(root.clone()));
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), 1, "the same devices were looked through again");
        // A change gets its look and one more, then it is quiet again
        plug(&root, "1-3", "1", "3");
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), 3, "a new device should get a look and one more, no more");
        std::fs::remove_dir_all(root.join("1-3")).unwrap();
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), 5, "an unplugged device should get a look and one more, no more");
    }

    #[test]
    fn a_computer_with_nothing_on_usb_is_never_looked_through() {
        let tmp = telescope_core::testing::scratch_dir("gphoto-usb-none");
        let (root, counter) = (tmp.join("bus/usb/devices"), tmp.join("looks"));
        std::fs::create_dir_all(tmp.join("bus")).unwrap();
        let p = program("counted", &format!("echo look >> {}\ncat <<'EOF'\n{DETECTED}EOF\n", counter.display()));
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT);
        scanner.usb = Some(folder_look(root.clone()));
        scan_a_few_times(&mut scanner);
        std::fs::create_dir_all(&root).unwrap();
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), 0, "looked for cameras with no USB device there");
        plug(&root, "1-2", "1", "2");
        scan_a_few_times(&mut scanner);
        assert_eq!(scanner.scan().len(), 2);
        std::fs::remove_dir_all(root.join("1-2")).unwrap();
        assert!(scanner.scan().is_empty(), "a camera that was unplugged is still listed");
    }

    /// A look at the USB devices that says what the test tells it to.
    fn told_look(said: &Arc<std::sync::Mutex<Option<String>>>) -> UsbLook {
        let said = said.clone();
        Box::new(move || said.lock().unwrap().clone())
    }

    #[test]
    fn a_camera_swapped_for_another_on_the_same_port_gets_a_look() {
        let tmp = telescope_core::testing::scratch_dir("gphoto-usb-swap");
        let counter = tmp.join("looks");
        let said = Arc::new(std::sync::Mutex::new(Some("USB\\VID_04A9&PID_32B4\\AAA".to_string())));
        let p = program("swap", &format!("echo look >> {}\ncat <<'EOF'\n{DETECTED}EOF\n", counter.display()));
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT);
        scanner.usb = Some(told_look(&said));
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), 1);
        // The same number of devices, one of them another camera: it is the list that changes, not its length
        *said.lock().unwrap() = Some("USB\\VID_04A9&PID_32B5\\BBB".to_string());
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), 3, "a swapped camera should get a look and one more, no more");
    }

    #[test]
    fn a_usb_list_that_cant_be_had_looks_every_time() {
        let tmp = telescope_core::testing::scratch_dir("gphoto-usb-unknown");
        let counter = tmp.join("looks");
        let said = Arc::new(std::sync::Mutex::new(None));
        let p = program("unknown", &format!("echo look >> {}\ncat <<'EOF'\n{DETECTED}EOF\n", counter.display()));
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT);
        scanner.usb = Some(told_look(&said));
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), 5, "with no list to go by, every scan should look");
        // Once it can be had, the same devices stop being looked at again
        *said.lock().unwrap() = Some("USB\\VID_04A9&PID_32B4\\AAA".to_string());
        scan_a_few_times(&mut scanner);
        let settled = looks(&counter);
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), settled);
    }

    #[test]
    fn the_device_managers_id_list_reads_the_same_in_any_order() {
        let list = |ids: &[&str]| ids.iter().flat_map(|id| id.encode_utf16().chain([0])).chain([0]).collect::<Vec<u16>>();
        let a = id_list_text(&list(&["USB\\VID_04A9&PID_32B4\\AAA", "USB\\ROOT_HUB30\\4&29E0ED52&0&0"]));
        assert_eq!(a, id_list_text(&list(&["USB\\ROOT_HUB30\\4&29E0ED52&0&0", "USB\\VID_04A9&PID_32B4\\AAA"])));
        assert_ne!(a, id_list_text(&list(&["USB\\VID_04A9&PID_32B5\\BBB", "USB\\ROOT_HUB30\\4&29E0ED52&0&0"])), "another camera is another list");
        assert_eq!(id_list_text(&[0]), "", "nothing plugged in is an empty list");
    }

    #[test]
    fn a_camera_that_was_not_ready_when_it_appeared_is_found_by_the_second_look() {
        let tmp = telescope_core::testing::scratch_dir("gphoto-usb-late");
        let (root, counter) = (tmp.join("devices"), tmp.join("looks"));
        plug(&root, "1-2", "1", "2");
        // Lists nothing until the first look after the plug-in is over
        let p = program("late", &format!("echo look >> {c}\nif [ -e {c}.plugged ] && [ $(wc -l < {c}) -lt 4 ]; then exit 0; fi\nif [ -e {c}.plugged ]; then cat <<'EOF'\n{DETECTED}EOF\nfi\n", c = counter.display()));
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT);
        scanner.usb = Some(folder_look(root.clone()));
        scan_a_few_times(&mut scanner);
        assert!(scanner.scan().is_empty());
        std::fs::write(tmp.join("looks.plugged"), "").unwrap();
        plug(&root, "1-3", "1", "3");
        scan_a_few_times(&mut scanner);
        assert!(!scanner.scan().is_empty(), "the camera that wasn't ready for the first look was never found");
        assert_eq!(looks(&counter), 4, "two looks at startup, the plug-in's look, then the one more that found it");
    }

    #[test]
    fn a_camera_the_usb_bus_lists_before_gphoto_sees_it_is_found_after_startup() {
        let tmp = telescope_core::testing::scratch_dir("gphoto-usb-startup");
        let (root, counter) = (tmp.join("devices"), tmp.join("looks"));
        plug(&root, "1-2", "1", "2");
        // The camera is on the bus from the start, but only the second look lists it
        let p = program("startup", &format!("echo look >> {c}\nif [ $(wc -l < {c}) -ge 2 ]; then cat <<'EOF'\n{DETECTED}EOF\nfi\n", c = counter.display()));
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT);
        scanner.usb = Some(folder_look(root));
        scan_a_few_times(&mut scanner);
        assert!(!scanner.scan().is_empty(), "an empty first look was kept for ten minutes");
    }

    #[test]
    fn a_look_that_failed_is_tried_again_with_the_same_devices() {
        let tmp = telescope_core::testing::scratch_dir("gphoto-usb-failed");
        let (root, counter) = (tmp.join("devices"), tmp.join("looks"));
        plug(&root, "1-2", "1", "2");
        let p = program("failing", &format!("echo look >> {}\nexit 1\n", counter.display()));
        let mut scanner = GphotoScanner::new(&p, Duration::ZERO, LIMIT);
        scanner.usb = Some(folder_look(root));
        scan_a_few_times(&mut scanner);
        assert_eq!(looks(&counter), 5, "a failed look was not retried");
    }

    #[test]
    fn a_stuck_gphoto2_is_cut_off() {
        let p = program("stuck", "exec sleep 30\n");
        assert_eq!(run_auto_detect(&p, Duration::from_millis(200)), Err(false));
    }

    #[test]
    fn without_gphoto2_nothing_shows() {
        assert_eq!(run_auto_detect("/nonexistent/gphoto2", Duration::from_secs(1)), Err(true));
        let mut scanner = GphotoScanner::new("/nonexistent/gphoto2", Duration::from_millis(10), Duration::from_secs(1));
        for _ in 0..3 {
            assert!(scanner.scan().is_empty());
            finish(&scanner);
        }
    }
}

#[cfg(unix)]
#[test]
fn a_node_taken_by_another_webcam_is_not_the_scanned_one() {
    let tmp = telescope_core::testing::scratch_dir("webcams-replaced");
    let root = tmp.join("video4linux");
    std::fs::create_dir_all(&root).unwrap();
    usb(&tmp, &root, "video0", "1-2", "AAA");
    let devices = tmp.join("devices");
    let key = usb_key(&root.join("video0"), &devices);
    let a = dev(&key, "HD Pro Webcam C920", "/dev/video0");
    assert!(node_is_still(&root, &devices, &a));
    std::fs::remove_dir_all(root.join("video0")).unwrap();
    usb(&tmp, &root, "video0", "1-3", "BBB");
    assert!(!node_is_still(&root, &devices, &a), "another camera answers on the old node");
    assert!(node_is_still(&root, &devices, &dev("Vendor_Cam", "Cam", "/dev/video0")), "only USB keys can be checked");
}

#[cfg(any(target_os = "linux", windows))]
#[test]
fn the_system_scanner_only_looks_for_cameras_when_the_usb_devices_change() {
    assert!(GphotoScanner::system().usb.is_some(), "this system's scanner looks every few seconds whatever is plugged in");
}

#[cfg(windows)]
#[test]
fn the_device_manager_lists_the_usb_devices_the_same_way_twice() {
    let first = windows_usb_devices().expect("the device manager lists USB devices");
    assert_eq!(windows_usb_devices().as_deref(), Some(first.as_str()));
}
