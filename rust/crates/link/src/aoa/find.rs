//! Which of the things on the USB ports are Android phones, told from what the kernel already knows about them. Nothing is opened or
//! asked, so looking never disturbs a file transfer, a camera or a headset.

use super::usb::is_accessory_id;
use std::collections::HashMap;
use telescope_core::link::CablePhone;

/// What a device says about itself in its descriptors.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facts {
    pub vendor: u16,
    pub product: u16,
    pub manufacturer: String,
    pub name: String,
    pub serial: String,
    /// Class, subclass, protocol and name of each interface.
    pub interfaces: Vec<(u8, u8, u8, String)>,
}

/// adb's interface: a phone with USB debugging on.
pub(super) const ADB: (u8, u8, u8) = (0xff, 0x42, 0x01);
/// Pictures and files: a phone's File transfer or Photos, a camera, a music player.
const MEDIA: (u8, u8, u8) = (0x06, 0x01, 0x01);

/// Makers whose devices with a media interface are phones or tablets with Android.
const PHONE_MAKERS: [u16; 24] = [
    0x18d1, // Google
    0x04e8, // Samsung
    0x2717, // Xiaomi
    0x12d1, // Huawei
    0x339b, // Honor
    0x22b8, // Motorola
    0x2a70, // OnePlus
    0x22d9, // Oppo and Realme
    0x2d95, // Vivo
    0x0fce, // Sony's phones
    0x1004, // LG
    0x0bb4, // HTC
    0x0b05, // Asus
    0x17ef, // Lenovo
    0x19d2, // ZTE and Nubia
    0x1bbb, // Alcatel and TCL
    0x2ae5, // Fairphone
    0x2e04, // Nokia
    0x0e8d, // MediaTek, which many small makers leave in
    0x05c6, // Qualcomm, likewise
    0x2a45, // Meizu
    0x2970, // Wiko
    0x0489, // Foxconn
    0x1ebf, // Coolpad
];

/// Makers of cameras, players, watches and headsets that show the same interfaces, and Apple.
const OTHER_MAKERS: [u16; 18] = [
    0x05ac, // Apple
    0x04a9, // Canon
    0x04b0, // Nikon
    0x04cb, // Fujifilm
    0x07b4, // Olympus
    0x33a2, // OM System
    0x04da, // Panasonic
    0x054c, // Sony's cameras and players
    0x25fb, // Pentax
    0x05ca, // Ricoh
    0x1a98, // Leica
    0x1003, // Sigma
    0x07cf, // Casio
    0x2672, // GoPro
    0x2ca3, // DJI
    0x2e1a, // Insta360
    0x091e, // Garmin
    0x2833, // Meta's headsets
];

fn is_phone(d: &Facts) -> bool {
    if is_accessory_id(d.vendor, d.product) {
        return true;
    }
    if OTHER_MAKERS.contains(&d.vendor) {
        return false;
    }
    d.interfaces.iter().any(|(class, sub, protocol, name)| match (*class, *sub, *protocol) {
        ADB => true,
        // Android names its file transfer "MTP". The other names and makers are cameras and players
        MEDIA => name == "MTP" || PHONE_MAKERS.contains(&d.vendor),
        // The same from older kernels, under a class anyone may use
        (0xff, ..) => name == "MTP",
        _ => false,
    })
}

/// "Google Pixel 8", or just the product when it names its maker already.
fn shown_name(d: &Facts) -> String {
    let clean = |text: &str| crate::util::clean_name(&text.replace('_', " "));
    let (maker, product) = (clean(&d.manufacturer), clean(&d.name));
    let name = if product.to_lowercase().starts_with(&maker.to_lowercase()) { product } else { format!("{maker} {product}") };
    let name = name.trim().to_string();
    if name.is_empty() { "Android".into() } else { name }
}

/// The phones among these. One without a serial number, or sharing it with another device, can't be told apart after it switches
/// modes and is left out.
pub fn phones_in(devices: &[Facts]) -> Vec<CablePhone> {
    let mut seen: HashMap<&str, u32> = HashMap::new();
    for d in devices {
        *seen.entry(d.serial.as_str()).or_default() += 1;
    }
    let mut phones: Vec<CablePhone> = devices.iter().filter(|d| !d.serial.is_empty() && seen[d.serial.as_str()] == 1 && is_phone(d))
        .map(|d| CablePhone { serial: d.serial.clone(), name: shown_name(d) }).collect();
    phones.sort_by(|a, b| (&a.name, &a.serial).cmp(&(&b.name, &b.serial)));
    phones
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(vendor: u16, names: (&str, &str), interfaces: &[((u8, u8, u8), &str)]) -> Facts {
        Facts { vendor, product: 1, manufacturer: names.0.into(), name: names.1.into(), serial: format!("serial-{vendor:04x}"),
                interfaces: interfaces.iter().map(|((c, s, p), name)| (*c, *s, *p, name.to_string())).collect() }
    }

    fn names(devices: &[Facts]) -> Vec<String> {
        phones_in(devices).into_iter().map(|p| p.name).collect()
    }

    #[test]
    fn phones_are_told_from_everything_else_on_the_usb_ports() {
        let phones = [
            device(0x18d1, ("Google", "Pixel 8"), &[(MEDIA, "MTP")]),
            device(0x04e8, ("SAMSUNG", "SAMSUNG_Android"), &[(MEDIA, "MTP"), (ADB, "ADB Interface")]),
            device(0x2ae5, ("Fairphone", "Fairphone 5"), &[(ADB, "")]),
            device(0x2717, ("Xiaomi", "Redmi"), &[(MEDIA, "PTP")]),
            // A maker nobody listed, on an old kernel
            device(0x9999, ("", "X1"), &[((0xff, 0xff, 0), "MTP")]),
        ];
        assert_eq!(names(&phones), ["Fairphone 5", "Google Pixel 8", "SAMSUNG Android", "X1", "Xiaomi Redmi"]);
        let others = [
            device(0x04b0, ("NIKON", "NIKON DSC D5100"), &[(MEDIA, "")]),
            device(0x04a9, ("Canon Inc.", "Canon Digital Camera"), &[(MEDIA, "MTP")]),
            device(0x05ac, ("Apple Inc.", "iPhone"), &[(MEDIA, "PTP")]),
            device(0x7777, ("Some", "Camera"), &[(MEDIA, "Still Image")]),
            device(0x2833, ("Oculus", "Quest"), &[(ADB, "ADB Interface"), (MEDIA, "MTP")]),
            device(0x04e8, ("Samsung", "Portable SSD T7"), &[((0x08, 0x06, 0x50), "")]),
            device(0x046d, ("Logitech", "Webcam"), &[((0x0e, 0x01, 0), ""), ((0xff, 0, 0), "")]),
            // A phone in its bootloader, which can't switch
            device(0x18d1, ("Google", "Android"), &[((0xff, 0x42, 0x03), "fastboot")]),
        ];
        assert!(names(&others).is_empty(), "{:?}", names(&others));
    }

    #[test]
    fn a_phone_left_in_accessory_mode_is_still_listed() {
        let left = Facts { product: 0x2d00, ..device(0x18d1, ("Google", "Pixel 8"), &[((0xff, 0xff, 0), "Android Accessory Interface")]) };
        assert_eq!(names(&[left]), ["Google Pixel 8"]);
    }

    #[test]
    fn a_phone_that_cant_be_told_from_another_is_left_out() {
        let phone = device(0x0e8d, ("", "Phone"), &[(MEDIA, "MTP")]);
        assert!(names(&[phone.clone(), phone.clone()]).is_empty(), "two with one serial number");
        assert!(names(&[Facts { serial: String::new(), ..phone.clone() }]).is_empty());
        assert_eq!(names(&[Facts { name: String::new(), ..phone }]), ["Android"]);
    }
}
