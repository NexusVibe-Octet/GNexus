//! HID I/O thread with hot-plug support.
//!
//! Life cycle:
//! ```text
//!   ┌──────────────┐  open OK   ┌───────────────────────────┐
//!   │ Disconnected │──────────▶ │ Session: read → track →    │
//!   │ (retry every │            │ emit events; drain cmds    │
//!   │  reconnect_  │ ◀──────────│ (any I/O error ends it)    │
//!   │  interval)   │  error     └───────────────────────────┘
//!   └──────────────┘  → release_all() + Disconnected
//! ```
//! The daemon never panics on unplug: the session ends, held keys are
//! released, and the worker goes back to polling `hidapi` until the G13
//! reappears.
//!
//! LCD images (992 bytes, ~24 ms on the wire) are written by a second thread
//! ("g13-lcd") through its own handle: written here, they would hold back the
//! key reads for that long at every frame. Only the newest image is sent. The
//! backlight has its own too ("g13-light"): an effect sends a colour every
//! 30 ms, 1.7 ms each.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use std::sync::Mutex;

use g13_core::{BacklightReport, G13_PID, G13InputReport, G13LcdBuffer, RgbColor};
use hidapi::{HidDevice, HidError, HidResult};

use super::tracker::InputTracker;
use super::{DeviceCommand, DeviceEvent};
use crate::usb;

/// How long the engine gets to send its last commands on exit.
const LAST_COMMANDS: Duration = Duration::from_millis(1000);

/// How input reports are obtained.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadMode {
    /// Blocking reads on the Interrupt IN endpoint (`read_timeout`). Lowest
    /// latency and CPU; the default.
    Interrupt,
    /// Actively request report 0x01 (`HidD_GetInputReport`) at a fixed rate.
    /// This is what the exploration CLI's `monitor` command uses; kept as a
    /// fallback in case the interrupt pipe misbehaves on a given setup.
    Poll,
}

#[derive(Debug, Clone)]
pub struct HidConfig {
    pub read_mode: ReadMode,
    /// Read timeout (Interrupt) or polling period (Poll). Also bounds the
    /// latency of outgoing commands.
    pub io_interval: Duration,
    /// Delay between reconnection attempts while unplugged.
    pub reconnect_interval: Duration,
    /// Raw-unit noise filter for stick events.
    pub stick_hysteresis: u8,
}

impl Default for HidConfig {
    fn default() -> Self {
        Self {
            read_mode: ReadMode::Interrupt,
            io_interval: Duration::from_millis(5),
            reconnect_interval: Duration::from_millis(1000),
            stick_hysteresis: 3,
        }
    }
}

/// A new handle on the G13.
fn open_g13() -> HidResult<HidDevice> {
    let list = usb::logitech_devices()?;
    let info = list.iter().find(|d| d.product_id() == G13_PID);
    let info = info.ok_or_else(|| HidError::HidApiError { message: "not plugged in".into() })?;
    usb::open(info.path())
}

/// Why a session ended.
enum SessionEnd {
    Shutdown,
    EngineGone,
    Io(HidError),
}

pub struct HidWorker {
    cfg: HidConfig,
    events: Sender<DeviceEvent>,
    commands: Receiver<DeviceCommand>,
    shutdown: Arc<AtomicBool>,
    tracker: InputTracker,
}

impl HidWorker {
    /// Spawn the worker thread.
    pub fn spawn(
        cfg: HidConfig,
        events: Sender<DeviceEvent>,
        commands: Receiver<DeviceCommand>,
        shutdown: Arc<AtomicBool>,
    ) -> std::io::Result<JoinHandle<()>> {
        let tracker = InputTracker::new(cfg.stick_hysteresis);
        let mut worker = Self { cfg, events, commands, shutdown, tracker };
        thread::Builder::new().name("g13-hid".into()).spawn(move || worker.run())
    }

    fn stopping(&self) -> bool {
        self.shutdown.load(Ordering::Relaxed)
    }

    fn run(&mut self) {
        let mut announced_missing = false;
        while !self.stopping() {
            match open_g13() {
                Ok(dev) => {
                    announced_missing = false;
                    log::info!("G13 connected");
                    if self.events.send(DeviceEvent::Connected).is_err() {
                        return;
                    }
                    let writers = Writers::open();
                    let end = self.session(&dev, &writers);
                    drop(writers);
                    drop(dev);

                    // Never leave keys stuck down, whatever ended the session.
                    let events = &self.events;
                    self.tracker.release_all(|e| {
                        let _ = events.send(e);
                    });
                    let _ = self.events.send(DeviceEvent::Disconnected);

                    match end {
                        SessionEnd::Shutdown | SessionEnd::EngineGone => return,
                        SessionEnd::Io(e) => log::warn!("G13 disconnected ({e}); waiting for it to come back"),
                    }
                }
                Err(e) => {
                    if !announced_missing {
                        log::info!("G13 not found ({e}); waiting for it to be plugged in");
                        announced_missing = true;
                    }
                }
            }

            // While unplugged, outgoing commands are meaningless: the engine
            // re-sends its full state on the next `Connected`.
            loop {
                match self.commands.try_recv() {
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            if self.sleep_interruptible(self.cfg.reconnect_interval) {
                return;
            }
        }
    }

    fn session(&mut self, dev: &HidDevice, writers: &Writers) -> SessionEnd {
        let timeout_ms = self.cfg.io_interval.as_millis().clamp(1, i32::MAX as u128) as i32;
        let mut buf = [0u8; 64];

        loop {
            if self.stopping() {
                self.last_commands(dev, writers);
                return SessionEnd::Shutdown;
            }

            let read = match self.cfg.read_mode {
                ReadMode::Interrupt => dev.read_timeout(&mut buf, timeout_ms),
                ReadMode::Poll => {
                    buf[0] = G13InputReport::REPORT_ID;
                    let r = dev.get_input_report(&mut buf[..G13InputReport::REPORT_LEN]);
                    thread::sleep(self.cfg.io_interval);
                    r
                }
            };
            match read {
                Ok(0) => {} // timeout, nothing new
                Ok(n) => {
                    if let Some(report) = G13InputReport::from_bytes(&buf[..n]) {
                        let events = &self.events;
                        let mut engine_gone = false;
                        self.tracker.update(&report, |e| {
                            engine_gone |= events.send(e).is_err();
                        });
                        if engine_gone {
                            return SessionEnd::EngineGone;
                        }
                    } else {
                        log::trace!("ignored report: {:02X?}", &buf[..n]);
                    }
                }
                Err(e) => return SessionEnd::Io(e),
            }

            // Execute pending commands between two reads.
            loop {
                match self.commands.try_recv() {
                    Ok(cmd) => writers.run(dev, cmd),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return SessionEnd::EngineGone,
                }
            }
        }
    }

    /// On exit, the engine still leaves the G13 on the colour of its menu: carry its
    /// commands out until it is gone (at most [`LAST_COMMANDS`]).
    fn last_commands(&self, dev: &HidDevice, writers: &Writers) {
        let end = Instant::now() + LAST_COMMANDS;
        while let Ok(cmd) = self.commands.recv_timeout(end.saturating_duration_since(Instant::now())) {
            writers.run(dev, cmd);
        }
    }

    /// Sleep for `d`, waking early on shutdown. Returns `true` if shutting down.
    fn sleep_interruptible(&self, d: Duration) -> bool {
        let step = Duration::from_millis(50);
        let mut left = d;
        while !left.is_zero() {
            if self.stopping() {
                return true;
            }
            let s = left.min(step);
            thread::sleep(s);
            left -= s;
        }
        self.stopping()
    }
}

/// Writes to the G13 on its own thread and handle; the newest value wins.
struct Writer<T> {
    slot: Arc<Mutex<Option<T>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl<T: Send + 'static> Writer<T> {
    fn spawn(name: &str, dev: HidDevice, write: fn(&HidDevice, T) -> HidResult<()>) -> Option<Self> {
        let slot: Arc<Mutex<Option<T>>> = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (s, st) = (slot.clone(), stop.clone());
        let thread = thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                loop {
                    // read before the slot: what was sent just before the stop is still written
                    let stopping = st.load(Ordering::Acquire);
                    let next = s.lock().unwrap().take();
                    match next {
                        Some(v) => {
                            // an error means the G13 is gone: the read loop ends the session
                            if let Err(e) = write(&dev, v) {
                                log::debug!("{} write failed: {e}", thread::current().name().unwrap_or_default());
                            }
                        }
                        None if stopping => break,
                        None => thread::park_timeout(Duration::from_millis(200)),
                    }
                }
            })
            .map_err(|e| log::warn!("no {name} thread ({e}): written inline"))
            .ok()?;
        Some(Self { slot, stop, thread: Some(thread) })
    }

    fn send(&self, v: T) {
        *self.slot.lock().unwrap() = Some(v);
        if let Some(t) = &self.thread {
            t.thread().unpark();
        }
    }
}

impl<T> Drop for Writer<T> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            t.thread().unpark();
            let _ = t.join();
        }
    }
}

/// The writers of a session (without them, the read loop writes).
struct Writers {
    lcd: Option<Writer<Box<G13LcdBuffer>>>,
    light: Option<Writer<RgbColor>>,
}

impl Writers {
    fn open() -> Self {
        Self {
            lcd: open_g13().ok().and_then(|d| Writer::spawn("g13-lcd", d, |d, fb: Box<G13LcdBuffer>| d.write(fb.as_report()).map(|_| ()))),
            light: open_g13().ok().and_then(|d| Writer::spawn("g13-light", d, |d, c: RgbColor| set_backlight(d, c))),
        }
    }

    /// Hand `cmd` to its writer, or carry it out here.
    fn run(&self, dev: &HidDevice, cmd: DeviceCommand) {
        match (cmd, self) {
            (DeviceCommand::DrawLcd(fb), Self { lcd: Some(w), .. }) => w.send(fb),
            (DeviceCommand::SetBacklight(c), Self { light: Some(w), .. }) => w.send(c),
            (cmd, _) => match execute(dev, &cmd) {
                Ok(()) => log::debug!("sent {:?}", CommandKind(&cmd)),
                // A failing feature report usually means the device is gone;
                // the next read will confirm and end the session.
                Err(e) => log::warn!("command {:?} failed: {e}", CommandKind(&cmd)),
            },
        }
    }
}

fn set_backlight(dev: &HidDevice, c: RgbColor) -> HidResult<()> {
    dev.send_feature_report(BacklightReport::new(c).as_bytes())
}

fn execute(dev: &HidDevice, cmd: &DeviceCommand) -> Result<(), HidError> {
    match cmd {
        DeviceCommand::SetMKeyLeds(leds) => dev.send_feature_report(&leds.to_report()),
        DeviceCommand::SetBacklight(color) => set_backlight(dev, *color),
        DeviceCommand::DrawLcd(fb) => dev.write(fb.as_report()).map(|_| ()),
    }
}

/// Debug helper that avoids dumping 992-byte LCD frames into the log.
struct CommandKind<'a>(&'a DeviceCommand);

impl std::fmt::Debug for CommandKind<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.0 {
            DeviceCommand::DrawLcd(_) => f.write_str("DrawLcd"),
            other => write!(f, "{other:?}"),
        }
    }
}
