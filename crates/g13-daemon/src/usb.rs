//! Finding the Logitech devices without disturbing the others.
//!
//! `HidApi::refresh_devices` asks *every* HID device of the computer for its
//! strings, which are real USB requests on Windows. Repeated every few seconds
//! while a mouse or a headset is missing, they made the RGB controller of a
//! motherboard restart its cycle (issue #8). Here:
//!
//! - only Logitech devices are described (the others are never sent a request);
//! - on Windows, nothing at all is opened while the list of HID interfaces, as the
//!   system knows it, has not changed: the previous answer still holds.
//!
//! The three device threads share this one hidapi context (its C side keeps a
//! global error string and is not made for calls at the same time); each one still
//! owns the handles it opens.

use std::ffi::CStr;
use std::sync::{Mutex, PoisonError};

use hidapi::{DeviceInfo, HidApi, HidDevice, HidResult};

use crate::platform;

/// USB vendor id of Logitech.
pub const LOGITECH: u16 = 0x046D;

struct Bus {
    api: HidApi,
    /// Every HID interface the system listed when `api`'s devices were read; `None`:
    /// read them again next time.
    seen: Option<Vec<String>>,
}

static BUS: Mutex<Option<Bus>> = Mutex::new(None);

/// Run `f` on the shared context, created at the first call. Creating it is the only
/// full listing of the HID devices (hidapi offers no other way), once per run.
fn with_bus<T>(f: impl FnOnce(&mut Bus) -> HidResult<T>) -> HidResult<T> {
    let mut bus = BUS.lock().unwrap_or_else(PoisonError::into_inner);
    let bus = match &mut *bus {
        Some(b) => b,
        empty => {
            let mut api = HidApi::new()?;
            api.reset_devices()?;
            empty.insert(Bus { api, seen: None })
        }
    };
    f(bus)
}

/// The Logitech HID collections present now.
pub fn logitech_devices() -> HidResult<Vec<DeviceInfo>> {
    let now = platform::hid_interfaces();
    with_bus(|bus| {
        if now.is_none() || bus.seen != now {
            bus.seen = None;
            bus.api.reset_devices()?;
            bus.api.add_devices(LOGITECH, 0)?;
            // one just plugged in may not open yet: only a complete list is kept
            // (the virtual devices of LGS / G HUB are Logitech's without a 046d in their path)
            let found: Vec<String> =
                bus.api.device_list().map(|d| d.path().to_string_lossy().to_lowercase()).collect();
            bus.seen = now.filter(|all| all.iter().filter(|p| p.contains("vid_046d")).all(|p| found.contains(p)));
        }
        Ok(bus.api.device_list().cloned().collect())
    })
}

/// Open a collection listed by [`logitech_devices`].
pub fn open(path: &CStr) -> HidResult<HidDevice> {
    with_bus(|bus| bus.api.open_path(path))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// On a computer with Logitech devices: `cargo test -p g13-daemon --lib usb -- --ignored --nocapture`
    #[test]
    #[ignore = "needs Logitech devices"]
    fn finds_what_a_full_listing_finds() {
        use std::time::Instant;
        let key = |d: &DeviceInfo| (d.path().to_owned(), d.product_id(), d.usage_page(), d.usage());
        let t = Instant::now();
        let api = HidApi::new().unwrap();
        let mut all: Vec<_> = api.device_list().filter(|d| d.vendor_id() == LOGITECH).map(key).collect();
        println!("full listing: {:?} ({} devices, {} Logitech)", t.elapsed(), api.device_list().count(), all.len());
        logitech_devices().unwrap(); // creates the context
        with_bus(|b| {
            b.seen = None;
            Ok(())
        })
        .unwrap();
        let t = Instant::now();
        let mut ours: Vec<_> = logitech_devices().unwrap().iter().map(key).collect();
        println!("Logitech only: {:?}", t.elapsed());
        let t = Instant::now();
        assert_eq!(logitech_devices().unwrap().len(), ours.len());
        println!("nothing changed: {:?}", t.elapsed());
        all.sort();
        ours.sort();
        assert_eq!(all, ours);
        assert!(!ours.is_empty());
        #[cfg(windows)]
        assert!(BUS.lock().unwrap().as_ref().unwrap().seen.is_some(), "the list is kept");
    }
}
