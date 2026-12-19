//! The USB ids of a phone in accessory mode (the direct cable link) and the udev rule that opens them, for the link's check and the setup.

macro_rules! vendor {
    () => {
        "18d1"
    };
}
/// 2d00 and 2d01, and the same two with audio.
macro_rules! products {
    () => {
        "2d0[0145]"
    };
}

pub const VENDOR_ID: u16 = 0x18d1;
/// What the link opens: an accessory, and an accessory with adb.
pub const PRODUCT_IDS: [u16; 2] = [0x2d00, 0x2d01];
pub const VENDOR_PATTERN: &str = vendor!();
pub const PRODUCT_PATTERN: &str = products!();
pub const RULE_PATH: &str = "/etc/udev/rules.d/70-telescope-aoa.rules";
pub const RULE: &str = concat!(r#"SUBSYSTEM=="usb", ATTR{idVendor}==""#, vendor!(), r#"", ATTR{idProduct}==""#, products!(), r#"", TAG+="uaccess""#);
