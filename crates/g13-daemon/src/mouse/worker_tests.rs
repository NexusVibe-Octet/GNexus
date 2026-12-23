//! The mouse thread against a simulated mouse: it sleeps, wakes up on a button, forgets
//! real time, is unplugged.

use std::sync::Condvar;
use std::sync::mpsc::Sender;

use super::*;
use crate::keycode::KeyCode;
use crate::mouse::link::{HidIo, TIMEOUT};
use crate::mouse::settings::MouseAction;
use crate::platform::mock::{Injected, RecordingInjector};

const ONBOARD: u8 = 1;
const SPY: u8 = 2;
const DPI: u8 = 3;

#[derive(Default)]
struct Sim {
    /// Requests get no answer (the mouse sleeps).
    asleep: bool,
    unplugged: bool,
    /// 1 = its own memory, 2 = host.
    mode: u8,
    spy: bool,
    remap: [u8; 16],
    dpi: u16,
    /// It saves power: the first answer after a pause comes this late.
    late: Duration,
    /// When it answers what it is asked now, and until when it stays attentive.
    listens: Option<Instant>,
    /// What it sends, and when.
    out: VecDeque<(Instant, Vec<u8>)>,
}

impl Sim {
    fn answer(&mut self, r: Vec<u8>) {
        let now = Instant::now();
        let at = match self.listens {
            Some(t) if now < t + Duration::from_millis(100) => t.max(now),
            _ => now + self.late,
        };
        self.listens = Some(at);
        self.out.push_back((at, r));
    }
}

#[derive(Clone, Default)]
struct SimMouse(Arc<(Mutex<Sim>, Condvar)>);

impl SimMouse {
    fn new() -> Self {
        let m = Self::default();
        m.with(|s| (s.mode, s.remap) = (1, host::IDENTITY));
        m
    }

    fn with<R>(&self, f: impl FnOnce(&mut Sim) -> R) -> R {
        let r = f(&mut self.0.0.lock().unwrap());
        self.0.1.notify_all();
        r
    }

    /// The buttons down are now `mask`: reported if the mouse is spied on.
    fn buttons(&self, mask: u16) {
        self.with(|s| {
            if s.spy && s.mode == 2 {
                let mut r = vec![0x11, 1, SPY, 0, (mask >> 8) as u8, mask as u8];
                r.resize(20, 0);
                s.out.push_front((Instant::now(), r));
            }
        });
    }

    fn mouse(&self) -> Mouse {
        Mouse {
            link: Link::new(self.clone(), 1, TIMEOUT),
            name: "SIM".into(),
            product_id: 0xC547,
            spot: Spot { path: c"sim".into(), index: 1 },
        }
    }
}

impl HidIo for SimMouse {
    fn write(&self, d: &[u8]) -> Result<(), String> {
        self.with(|s| {
            if s.unplugged {
                return Err("device not connected".into());
            }
            if s.asleep {
                return Ok(());
            }
            let (feature, function, p) = (d[2], d[3] >> 4, &d[4..]);
            let mut a = [0u8; 16];
            let known = match (feature, function) {
                (0, 0) => {
                    a[0] = match u16::from_be_bytes([p[0], p[1]]) {
                        f::ONBOARD_PROFILES => ONBOARD,
                        BUTTON_SPY => SPY,
                        f::ADJUSTABLE_DPI => DPI,
                        _ => 0,
                    };
                    true
                }
                (0, 1) => {
                    a[0] = 4;
                    true
                }
                (ONBOARD, 0) => {
                    a[..9].copy_from_slice(&[1, 5, 1, 1, 1, 11, 2, 0, 255]);
                    true
                }
                (ONBOARD, 1) => {
                    s.mode = p[0];
                    true
                }
                (ONBOARD, 2) => {
                    a[0] = s.mode;
                    true
                }
                (ONBOARD, 4) => {
                    a[1] = 1;
                    true
                }
                (ONBOARD, 3 | 5) => true,
                (SPY, 1 | 2) => {
                    s.spy = function == 1;
                    true
                }
                (SPY, 4) => {
                    s.remap.copy_from_slice(&p[..16]);
                    true
                }
                (DPI, 1) => true,
                (DPI, 2) => {
                    a[1..3].copy_from_slice(&s.dpi.to_be_bytes());
                    true
                }
                (DPI, 3) => {
                    s.dpi = u16::from_be_bytes([p[1], p[2]]);
                    true
                }
                _ => false,
            };
            let mut r = if known { vec![0x11, d[1], d[2], d[3]] } else { vec![0x11, d[1], 0xFF, d[2], d[3], 7] };
            if known {
                r.extend(a);
            }
            r.resize(20, 0);
            s.answer(r);
            Ok(())
        })
    }

    fn read_timeout(&self, buf: &mut [u8], ms: i32) -> Result<usize, String> {
        let end = Instant::now() + Duration::from_millis(ms as u64);
        let mut s = self.0.0.lock().unwrap();
        loop {
            if s.unplugged {
                return Err("device not connected".into());
            }
            let now = Instant::now();
            if s.out.front().is_some_and(|(at, _)| *at <= now) {
                let (_, r) = s.out.pop_front().unwrap();
                buf[..r.len()].copy_from_slice(&r);
                return Ok(r.len());
            }
            if now >= end {
                return Ok(0);
            }
            let next = s.out.front().map_or(end, |(at, _)| end.min(*at));
            s = self.0.1.wait_timeout(s, next - now).unwrap().0;
        }
    }
}

/// Profile whose 10th button (bit 9) is `key`; bit 8 = next profile, bit 7 = DPI up.
fn profile(key: &str) -> SoftProfile {
    let mut settings = default_settings();
    settings.buttons[9] = Some(MouseAction::Key(key.into()));
    settings.buttons[8] = Some(MouseAction::Special { special: "profile_next".into() });
    settings.buttons[7] = Some(MouseAction::Special { special: "dpi_up".into() });
    settings.lighting = Lighting::Off;
    SoftProfile { name: String::new(), apps: Vec::new(), settings }
}

const KEY: u16 = 1 << 9;

fn wait_for(what: &str, limit: Duration, mut ok: impl FnMut() -> bool) -> Duration {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < limit, "{what}: not within {limit:?}");
        thread::sleep(Duration::from_millis(1));
    }
    t.elapsed()
}

struct Rig {
    sim: SimMouse,
    inj: Arc<RecordingInjector>,
    commands: Sender<MouseCommand>,
    status: Arc<Mutex<Vec<MouseStatus>>>,
    shutdown: Arc<AtomicBool>,
    thread: JoinHandle<End>,
}

impl Rig {
    /// The real session loop on its own thread, once real time is on.
    fn start(profiles: Vec<SoftProfile>) -> Self {
        let sim = SimMouse::new();
        let inj = Arc::new(RecordingInjector::new());
        let (commands, rx) = channel();
        let status: Arc<Mutex<Vec<MouseStatus>>> = Arc::default();
        let shutdown: Arc<AtomicBool> = Arc::default();
        let out = status.clone();
        let mut w = MouseWorker {
            commands: rx,
            publish: Box::new(move |st| out.lock().unwrap().push(st)),
            shutdown: shutdown.clone(),
            ghub: GhubWatch { seen: Arc::default() },
            injector: inj.clone(),
            focus: Arc::default(),
            cfg: HostFile { host: true, profiles, default: 0 },
            pinned: None,
            dir: None,
            cursor: || None,
        };
        let m = sim.mouse();
        let thread = thread::spawn(move || w.session(m));
        let rig = Self { sim, inj, commands, status, shutdown, thread };
        wait_for("real time", Duration::from_secs(5), || rig.last(|s| s.soft_active == Some(0)));
        rig
    }

    fn last(&self, f: impl FnOnce(&MouseStatus) -> bool) -> bool {
        self.status.lock().unwrap().last().is_some_and(f)
    }

    /// Time until `key` is pressed (or released) in the system.
    fn injected(&self, key: KeyCode, down: bool, limit: Duration) -> Duration {
        let mut seen = Vec::new();
        wait_for(&format!("{key:?} {down}"), limit, || {
            seen.extend(self.inj.take());
            seen.contains(&Injected::Key(key, down))
        })
    }

    fn stop(self) -> End {
        self.shutdown.store(true, Ordering::Relaxed);
        self.thread.join().unwrap()
    }
}

fn session(sim: &SimMouse, inj: &Arc<RecordingInjector>, profiles: &[SoftProfile]) -> Session {
    let mut s = Session::open(sim.mouse(), None).unwrap();
    s.enter_host(profiles, None, inj.clone(), (0, None)).unwrap();
    s
}

/// The mute button must not wait for a request the mouse is slow to answer.
#[test]
fn a_press_is_carried_out_while_an_answer_is_awaited() {
    let (sim, inj) = (SimMouse::new(), Arc::new(RecordingInjector::new()));
    let mut s = session(&sim, &inj, &[profile("F13")]);
    sim.with(|m| m.asleep = true);
    let (sim2, inj2) = (sim.clone(), inj.clone());
    let press = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        sim2.buttons(KEY);
        thread::sleep(Duration::from_millis(100));
        inj2.take()
    });
    let t = Instant::now();
    assert!(s.battery().is_none() && s.current_profile().is_none());
    assert!(t.elapsed() >= Duration::from_millis(390), "the request did wait for its answer");
    assert_eq!(press.join().unwrap(), [Injected::Key(KeyCode::F13, true)], "pressed meanwhile");
}

/// The mouse sleeps, a press wakes it: carried out at once, by the session still open.
#[test]
fn the_press_that_wakes_the_mouse_is_carried_out_at_once() {
    let rig = Rig::start(vec![profile("F13")]);
    rig.sim.with(|m| m.asleep = true);
    wait_for("asleep", Duration::from_secs(12), || rig.last(|s| s.asleep));
    assert!(rig.last(|s| s.connected && s.soft_active == Some(0) && s.soft_profiles.len() == 1));

    rig.sim.with(|m| m.asleep = false);
    rig.sim.buttons(KEY);
    let t = rig.injected(KeyCode::F13, true, Duration::from_secs(1));
    assert!(t < Duration::from_millis(100), "{t:?}");
    rig.sim.buttons(0);
    rig.injected(KeyCode::F13, false, Duration::from_secs(1));
    wait_for("awake", Duration::from_secs(1), || rig.last(|s| !s.asleep));
    let sim = rig.sim.clone();
    assert_eq!(rig.stop(), End::Gone);
    sim.with(|m| assert_eq!((m.mode, m.spy, m.remap), (1, false, host::IDENTITY), "given back when G Nexus stops"));
}

/// On battery, a mouse left still answers everything, but late (measured): it does not
/// sleep, a button held meanwhile stays held, and it still gets what it is sent.
#[test]
fn a_mouse_that_answers_late_is_not_asleep() {
    let rig = Rig::start(vec![profile("F13"), profile("F14")]);
    rig.sim.buttons(KEY);
    rig.injected(KeyCode::F13, true, Duration::from_secs(1));
    rig.sim.with(|m| m.late = Duration::from_millis(1200));
    let from = rig.status.lock().unwrap().len();
    // more than three questions in a row
    thread::sleep(Duration::from_secs(9));
    assert_eq!(rig.inj.take(), [], "still held");
    assert!(!rig.status.lock().unwrap()[from..].iter().any(|s| s.asleep));

    rig.commands.send(MouseCommand::PinSoft(Some(1))).unwrap();
    let table = host::remap_table(&profile("F14").settings);
    wait_for("profile 2", Duration::from_secs(4), || rig.sim.with(|m| m.remap == table));
    rig.injected(KeyCode::F13, false, Duration::from_secs(1));
    // at rest again when G Nexus stops
    thread::sleep(Duration::from_millis(300));
    let sim = rig.sim.clone();
    assert!(!rig.last(|s| s.asleep));
    assert_eq!(rig.stop(), End::Gone);
    sim.with(|m| assert_eq!((m.mode, m.spy, m.remap), (1, false, host::IDENTITY), "given back"));
}

/// The mouse was reset (switched off and on): real time is put back without a new session.
#[test]
fn real_time_is_set_again_after_a_reset() {
    let rig = Rig::start(vec![profile("F13")]);
    let reset = |m: &mut Sim| (m.mode, m.spy, m.remap) = (1, false, host::IDENTITY);
    // too fast to be missed by any request: seen at the next check
    rig.sim.with(reset);
    let table = host::remap_table(&profile("F13").settings);
    wait_for("real time again", Duration::from_secs(4), || rig.sim.with(|m| m.spy && m.mode == 2 && m.remap == table));

    // asleep, then awake without a word: the next question finds it
    rig.sim.with(|m| m.asleep = true);
    wait_for("asleep", Duration::from_secs(12), || rig.last(|s| s.asleep));
    rig.sim.with(|m| {
        reset(m);
        m.asleep = false;
    });
    wait_for("real time again", Duration::from_secs(5), || rig.sim.with(|m| m.spy && m.mode == 2 && m.remap == table));
    rig.sim.buttons(KEY);
    rig.injected(KeyCode::F13, true, Duration::from_millis(500));
    rig.stop();
}

/// Receiver unplugged (or re-created after standby) while a button is held.
#[test]
fn unplugged_with_a_button_held() {
    let rig = Rig::start(vec![profile("F13")]);
    rig.sim.buttons(KEY);
    rig.injected(KeyCode::F13, true, Duration::from_secs(1));
    rig.sim.with(|m| m.unplugged = true);
    rig.injected(KeyCode::F13, false, Duration::from_secs(2));
    wait_for("end of the session", Duration::from_secs(2), || rig.thread.is_finished());
    assert_eq!(rig.thread.join().unwrap(), End::Gone);
}

/// The profile in use is deleted while one of its buttons is held: its key is let go.
#[test]
fn deleting_the_profile_in_use_releases_its_keys() {
    let rig = Rig::start(vec![profile("F13"), profile("F14")]);
    rig.commands.send(MouseCommand::PinSoft(Some(1))).unwrap();
    wait_for("profile 2", Duration::from_secs(2), || rig.last(|s| s.soft_active == Some(1)));
    rig.sim.buttons(KEY);
    rig.injected(KeyCode::F14, true, Duration::from_secs(1));
    rig.commands.send(MouseCommand::DeleteSoft(1)).unwrap();
    rig.injected(KeyCode::F14, false, Duration::from_secs(1));
    wait_for("profile 1", Duration::from_secs(2), || rig.last(|s| s.soft_active == Some(0) && s.soft_profiles.len() == 1));
    rig.stop();
}

/// A held "next profile" button switches once, and a DPI step reaches the sensor.
#[test]
fn profile_and_dpi_buttons() {
    let rig = Rig::start(vec![profile("F13"), profile("F14"), profile("F15")]);
    rig.sim.buttons(1 << 8);
    wait_for("profile 2", Duration::from_secs(2), || rig.last(|s| s.soft_active == Some(1)));
    rig.sim.buttons((1 << 8) | KEY);
    rig.injected(KeyCode::F14, true, Duration::from_secs(1));
    rig.sim.buttons(0);
    rig.injected(KeyCode::F14, false, Duration::from_secs(1));
    assert!(rig.last(|s| s.soft_active == Some(1)), "switched once");
    rig.sim.buttons(1 << 7);
    wait_for("DPI", Duration::from_secs(1), || rig.sim.with(|m| m.dpi == 3200));
    rig.stop();
}

/// While the mouse sleeps, its profiles can be edited; what needs the mouse is refused.
#[test]
fn commands_while_asleep() {
    let rig = Rig::start(vec![profile("F13")]);
    rig.sim.with(|m| m.asleep = true);
    wait_for("asleep", Duration::from_secs(12), || rig.last(|s| s.asleep));
    rig.commands.send(MouseCommand::SetHost(false)).unwrap();
    wait_for("refused", Duration::from_secs(2), || rig.last(|s| s.error && s.message.as_deref() == Some(ASLEEP)));
    rig.commands.send(MouseCommand::SaveSoft { index: Some(0), profile: profile("F16") }).unwrap();
    wait_for("saved", Duration::from_secs(2), || rig.last(|s| !s.error && s.message.is_some()));
    rig.sim.with(|m| m.asleep = false);
    rig.sim.buttons(KEY);
    rig.injected(KeyCode::F16, true, Duration::from_millis(500));
    rig.stop();
}

/// The questions to a sleeping mouse follow the cursor, less and less often.
#[test]
fn cursor_hints_slow_down() {
    let (sim, inj) = (SimMouse::new(), Arc::new(RecordingInjector::new()));
    let s = session(&sim, &inj, &[profile("F13")]);
    let mut n = Nap::new(&s, Some((0, 0)));
    assert!(!n.ask(Some((0, 0))));
    assert!(!n.ask(Some((1, 0))), "just asked");
    n.asked -= HINT_FIRST;
    assert!(n.ask(Some((2, 0))));
    n.asked -= HINT_FIRST;
    assert!(!n.ask(Some((3, 0))), "it did not answer: later");
    n.asked -= HINT_FIRST;
    assert!(n.ask(Some((4, 0))));
    n.ask_at = Instant::now();
    assert!(n.ask(Some((4, 0))), "asked now and then anyway");
}
