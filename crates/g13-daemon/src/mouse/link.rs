//! HID++ 2.0 over hidapi: request / reply on the receiver's (or the cable's)
//! long-report collection, and onboard memory read / write.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::CString;
use std::time::{Duration, Instant};

use hidapi::HidDevice;
use logi_hidpp::features as f;
use logi_hidpp::{DIRECT, Message, Request};

use crate::usb;

/// Normal reply timeout (a wireless mouse answers in a few ms).
pub const TIMEOUT: Duration = Duration::from_millis(400);
/// On battery, a mouse left still for a few seconds saves power: it answers everything, but
/// up to 1.5 s late (measured), then normally again as long as it is spoken to. Silent for
/// this long, it is not there.
pub const PATIENT_TIMEOUT: Duration = Duration::from_secs(2);
/// While looking for devices: most indices behind a receiver are empty.
pub const PROBE_TIMEOUT: Duration = Duration::from_millis(120);

/// Consecutive read / write errors before the collection counts as gone (receiver
/// unplugged, or re-created by Windows after standby). A device that merely does not
/// answer gives no such error.
const MAX_IO_ERRORS: u32 = 3;
/// Pause after a read error: on a dead handle they come back at once.
const IO_ERROR_PAUSE: Duration = Duration::from_millis(20);
const NO_REPLY: &str = "pas de réponse";
const HIDPP10_ERROR: &str = "erreur HID++ 1.0";

/// Did a request fail because the device was not there to answer it (asleep, off, out
/// of range: silence, or an error from the receiver itself), rather than refuse it?
pub fn unanswered(error: &str) -> bool {
    error == NO_REPLY || error.starts_with(HIDPP10_ERROR)
}

/// The two operations [`Link`] needs from a HID handle (the tests use a simulated mouse).
pub trait HidIo: Send {
    fn write(&self, data: &[u8]) -> Result<(), String>;
    /// Bytes read, 0 when nothing came within `ms`.
    fn read_timeout(&self, buf: &mut [u8], ms: i32) -> Result<usize, String>;
}

impl HidIo for HidDevice {
    fn write(&self, data: &[u8]) -> Result<(), String> {
        HidDevice::write(self, data).map(drop).map_err(|e| e.to_string())
    }
    fn read_timeout(&self, buf: &mut [u8], ms: i32) -> Result<usize, String> {
        HidDevice::read_timeout(self, buf, ms).map_err(|e| e.to_string())
    }
}

/// One HID++ device: the open collection + its device index.
pub struct Link {
    pub dev: Box<dyn HidIo>,
    pub index: u8,
    pub timeout: Duration,
    /// HID++ software id of our requests (tools use another one than G13 Studio).
    pub sw_id: u8,
    /// Notifications (software id 0) received while waiting for a reply: kept for [`Link::event`].
    events: RefCell<VecDeque<Event>>,
    io_errors: Cell<u32>,
    /// Messages received from the device itself since the link was opened.
    heard: Cell<u64>,
}

/// A notification of the device: (feature index, function / event number, data).
pub type Event = (u8, u8, [u8; 16]);

impl Link {
    pub fn new(dev: impl HidIo + 'static, index: u8, timeout: Duration) -> Self {
        Self {
            dev: Box::new(dev),
            index,
            timeout,
            sw_id: logi_hidpp::SW_ID,
            events: RefCell::default(),
            io_errors: Cell::new(0),
            heard: Cell::new(0),
        }
    }

    /// The collection itself is gone (receiver or cable unplugged): open it again.
    pub fn gone(&self) -> bool {
        self.io_errors.get() >= MAX_IO_ERRORS
    }

    /// Like [`Link::gone`], after a failed request: an I/O error is confirmed at once
    /// instead of waiting for the next requests.
    pub fn confirm_gone(&self) -> bool {
        while self.io_errors.get() > 0 && !self.gone() {
            // success resets the counter
            if let Ok(Some(m)) = self.read(Duration::from_millis(1))
                && let Some(e) = self.notification(&m)
            {
                self.events.borrow_mut().push_back(e);
            }
        }
        self.gone()
    }

    /// Goes up with every message of the device itself: a sleeping mouse that speaks is awake.
    pub fn heard(&self) -> u64 {
        self.heard.get()
    }

    /// Next message of the collection, waiting up to `wait` for one.
    fn read(&self, wait: Duration) -> Result<Option<Message>, String> {
        let mut buf = [0u8; 64];
        match self.dev.read_timeout(&mut buf, wait.as_millis().max(1) as i32) {
            Ok(n) => {
                self.io_errors.set(0);
                let msg = (n > 0).then(|| Message::parse(&buf[..n])).flatten();
                if let Some(Message::Reply { device, .. } | Message::Error { device, .. }) = msg
                    && device == self.index
                {
                    self.heard.set(self.heard.get() + 1);
                }
                Ok(msg)
            }
            Err(e) => {
                self.io_errors.set(self.io_errors.get().saturating_add(1));
                std::thread::sleep(IO_ERROR_PAUSE);
                Err(format!("lecture : {e}"))
            }
        }
    }

    /// The notification `msg` holds, if it is one of this device.
    fn notification(&self, msg: &Message) -> Option<Event> {
        match *msg {
            Message::Reply { device, feature_index, function, sw_id: 0, data } if device == self.index => {
                Some((feature_index, function, data))
            }
            _ => None,
        }
    }

    /// Send a request and wait for its own answer (other programs' replies are skipped).
    pub fn call(&self, feature_index: u8, function: u8, params: &[u8]) -> Result<[u8; 16], String> {
        self.call_with(feature_index, function, params, self.timeout, &mut |e| {
            let mut q = self.events.borrow_mut();
            if q.len() < 256 {
                q.push_back(e);
            }
        })
    }

    /// Like [`Link::call`], but the notifications that come before the answer are handed
    /// over at once: a button pressed meanwhile does not wait for the answer.
    pub fn call_with(
        &self,
        feature_index: u8,
        function: u8,
        params: &[u8],
        timeout: Duration,
        on_event: &mut dyn FnMut(Event),
    ) -> Result<[u8; 16], String> {
        let req = Request::new(self.index, feature_index, function, params).with_sw_id(self.sw_id);
        if let Err(e) = self.dev.write(&req.to_bytes()) {
            self.io_errors.set(self.io_errors.get().saturating_add(1));
            return Err(format!("écriture : {e}"));
        }
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(NO_REPLY.into());
            }
            let Some(msg) = self.read(left)? else { continue };
            if let Some(e) = self.notification(&msg) {
                on_event(e);
            }
            if !req.matches(&msg) {
                continue;
            }
            return match msg {
                Message::Reply { data, .. } => Ok(data),
                Message::Error { code, .. } => Err(format!("erreur HID++ {code:?}")),
                Message::Error10 { code, .. } => Err(format!("{HIDPP10_ERROR} (0x{code:02X})")),
                Message::Other { .. } => continue,
            };
        }
    }

    /// Next notification of the device, waiting up to `wait` for one (see [`Link::gone`]
    /// for a collection that no longer exists).
    pub fn event(&self, wait: Duration) -> Option<Event> {
        if let Some(e) = self.events.borrow_mut().pop_front() {
            return Some(e);
        }
        let msg = self.read(wait).ok()??;
        self.notification(&msg)
    }

    /// Index of feature `id`, if the device has it.
    pub fn feature(&self, id: u16) -> Option<u8> {
        let d = self.call(0, 0, &id.to_be_bytes()).ok()?;
        f::root_get_feature(&d).map(|r| r.index)
    }

    pub fn name(&self) -> Option<String> {
        let i = self.feature(f::DEVICE_NAME)?;
        let len = self.call(i, 0, &[]).ok()?[0] as usize;
        let mut bytes = Vec::new();
        while bytes.len() < len {
            let d = self.call(i, 1, &[bytes.len() as u8]).ok()?;
            bytes.extend_from_slice(&d[..(len - bytes.len()).min(16)]);
        }
        Some(String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_string())
    }

    /// Read a whole sector of the onboard memory (feature index `oi` = 0x8100).
    pub fn read_sector(&self, oi: u8, sector: u16, size: u16) -> Result<Vec<u8>, String> {
        read_sector(size, sector, |p| self.call(oi, 5, p))
    }

    /// Write a whole sector (address, 16-byte chunks, end), then read it back
    /// and compare. Factory sectors (0x0100+) are refused.
    pub fn write_sector(&self, oi: u8, sector: u16, data: &[u8]) -> Result<(), String> {
        if sector >= 0x0100 {
            return Err("secteur d'usine : écriture refusée".into());
        }
        let len = data.len() as u16;
        self.call(oi, 6, &[(sector >> 8) as u8, sector as u8, 0, 0, (len >> 8) as u8, len as u8])?;
        for chunk in data.chunks(16) {
            self.call(oi, 7, chunk)?;
        }
        self.call(oi, 8, &[])?;
        let back = self.read_sector(oi, sector, len)?;
        if back != data {
            return Err(format!("secteur 0x{sector:04X} : la relecture ne correspond pas"));
        }
        Ok(())
    }
}

/// Read a whole sector with `call` (function 5 of 0x8100, 16 bytes at a time).
pub fn read_sector(
    size: u16,
    sector: u16,
    mut call: impl FnMut(&[u8]) -> Result<[u8; 16], String>,
) -> Result<Vec<u8>, String> {
    let mut data = vec![0u8; size as usize];
    let mut offset = 0u16;
    while offset < size {
        // a read must stay inside the sector: the last one overlaps
        let at = offset.min(size.saturating_sub(16));
        let d = call(&[(sector >> 8) as u8, sector as u8, (at >> 8) as u8, at as u8])?;
        let end = (at as usize + 16).min(data.len());
        data[at as usize..end].copy_from_slice(&d[..end - at as usize]);
        offset += 16;
    }
    Ok(data)
}

/// A mouse found on a receiver or a cable.
pub struct Mouse {
    pub link: Link,
    pub name: String,
    pub product_id: u16,
    /// Where it was found, to watch for it closely once it falls asleep.
    pub spot: Spot,
}

/// A HID++ collection and a device index on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spot {
    pub path: CString,
    pub index: u8,
}

impl Spot {
    /// Open the spot for a ping. The receiver does not report a mouse waking up
    /// (no 0x41 notification: the LIGHTSPEED link stays up while it sleeps, measured),
    /// but a sleeping mouse does not answer and a woken one answers at once.
    pub fn open(&self) -> Option<Link> {
        let dev = usb::open(&self.path).ok()?;
        Some(Link::new(dev, self.index, PROBE_TIMEOUT))
    }
}

impl Link {
    /// HID++ 2.0 ping: is the device there and awake?
    pub fn ping(&self) -> bool {
        self.call(0, 1, &[0, 0, 0x5A]).is_ok_and(|d| d[0] >= 2)
    }
}

/// The mouse at `spot`, if it is there and awake (without searching the other receivers).
pub fn find_at(spot: &Spot) -> Option<Mouse> {
    let info = usb::logitech_devices().ok()?.into_iter().find(|d| d.path() == spot.path.as_c_str())?;
    let mut link = spot.open()?;
    if !link.ping() {
        return None;
    }
    link.timeout = TIMEOUT;
    // just woken, the mouse answered the ping but may miss the next request (measured):
    // try again at once rather than one search round later
    (0..3).find_map(|_| link.feature(f::ONBOARD_PROFILES))?;
    let name = link.name().unwrap_or_else(|| "souris".into());
    Some(Mouse { link, name, product_id: info.product_id(), spot: spot.clone() })
}

/// Every HID++ 2.0 device with onboard profiles (gaming mice) currently reachable.
pub fn find_mice() -> Vec<Mouse> {
    find_mice_except(None)
}

/// Like [`find_mice`], leaving out the collection `except` (its owner is using it).
pub fn find_mice_except(except: Option<&CString>) -> Vec<Mouse> {
    let mut out = Vec::new();
    let devices = usb::logitech_devices().unwrap_or_else(|e| {
        log::debug!("mouse: device list: {e}");
        Vec::new()
    });
    for info in devices {
        if info.usage_page() != 0xFF00 || info.usage() != 0x0002 || except.is_some_and(|p| p.as_c_str() == info.path()) {
            continue;
        }
        let Ok(dev) = usb::open(info.path()) else { continue };
        let mut link = Link::new(dev, DIRECT, PROBE_TIMEOUT);
        for index in [DIRECT, 1, 2, 3, 4, 5, 6] {
            link.index = index;
            link.timeout = PROBE_TIMEOUT;
            link.events.borrow_mut().clear();
            let is_mouse = link.ping() && {
                link.timeout = TIMEOUT;
                link.feature(f::ONBOARD_PROFILES).is_some()
            };
            if is_mouse {
                let name = link.name().unwrap_or_else(|| "souris".into());
                let spot = Spot { path: info.path().to_owned(), index };
                out.push(Mouse { link, name, product_id: info.product_id(), spot });
                break;
            }
        }
    }
    out
}
