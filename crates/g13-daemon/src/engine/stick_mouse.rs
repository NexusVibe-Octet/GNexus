//! Stick "mouse" mode: the further the stick is pushed, the faster the pointer goes.
//!
//! The engine only says how fast ([`StickMouse::set`]); a thread of its own moves the
//! pointer every [`STEP`], for as long as that speed is not zero. The engine's loop would
//! be too coarse for that: on Windows its wait lasts up to 16 ms, the pointer would jerk.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::platform::InputInjector;

/// Pointer speed at full deflection for a speed of 100 %, in pixels ("mickeys": the
/// system still applies its own pointer speed) per second.
const FULL_SPEED: f32 = 1000.0;
/// Time between two moves.
const STEP: Duration = Duration::from_millis(5);
/// A move never makes up for more than this: a stalled computer must not throw the pointer.
const MAX_STEP: Duration = Duration::from_millis(40);

/// Pointer speed (pixels per second, +y = down) for a stick deflection (-1..=1 after the
/// dead zone, +y = up) and the profile's speed (1.0 = 100 %). Squared: half-way gives a
/// quarter of the speed, small moves stay precise.
pub fn velocity((x, y): (f32, f32), speed: f32) -> (f32, f32) {
    let k = x.hypot(y).min(1.0) * FULL_SPEED * speed;
    (x * k, -y * k)
}

/// Turns a speed into whole pixels, keeping what is left for the next step.
#[derive(Default)]
struct Motion {
    left: (f32, f32),
}

impl Motion {
    fn step(&mut self, (vx, vy): (f32, f32), dt: Duration) -> (i32, i32) {
        let dt = dt.min(MAX_STEP).as_secs_f32();
        let axis = |left: &mut f32, v: f32| {
            // what is left of a move must not slow the opposite one down
            if v * *left < 0.0 {
                *left = 0.0;
            }
            *left += v * dt;
            let whole = left.trunc();
            *left -= whole;
            whole as i32
        };
        (axis(&mut self.left.0, vx), axis(&mut self.left.1, vy))
    }
}

#[derive(Default)]
struct State {
    speed: (f32, f32),
    stop: bool,
}

#[derive(Default)]
struct Shared {
    state: Mutex<State>,
    changed: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Moves the pointer at the speed it was last given.
pub struct StickMouse {
    injector: Arc<dyn InputInjector>,
    shared: Arc<Shared>,
    /// Started by the first move: profiles that do not use this mode have no such thread.
    thread: Option<JoinHandle<()>>,
}

impl StickMouse {
    pub fn new(injector: Arc<dyn InputInjector>) -> Self {
        Self { injector, shared: Arc::default(), thread: None }
    }

    /// Pixels per second; (0, 0) stops the pointer.
    pub fn set(&mut self, speed: (f32, f32)) {
        {
            let mut st = self.shared.lock();
            if st.speed == speed {
                return;
            }
            st.speed = speed;
        }
        if self.thread.is_none() {
            let (injector, shared) = (self.injector.clone(), self.shared.clone());
            match thread::Builder::new().name("g13-stick-mouse".into()).spawn(move || run(&*injector, &shared)) {
                Ok(t) => self.thread = Some(t),
                Err(e) => log::warn!("no g13-stick-mouse thread ({e})"),
            }
        }
        self.shared.changed.notify_one();
    }

    #[cfg(test)]
    pub fn speed(&self) -> (f32, f32) {
        self.shared.lock().speed
    }
}

impl Drop for StickMouse {
    fn drop(&mut self) {
        self.shared.lock().stop = true;
        self.shared.changed.notify_one();
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(injector: &dyn InputInjector, shared: &Shared) {
    loop {
        {
            let still = |s: &mut State| s.speed == (0.0, 0.0) && !s.stop;
            let st = shared.changed.wait_while(shared.lock(), still).unwrap_or_else(PoisonError::into_inner);
            if st.stop {
                return;
            }
        }
        let mut motion = Motion::default();
        let mut last = Instant::now();
        let mut failed = false;
        loop {
            thread::sleep(STEP);
            // not held during the move: a slow mouse hook of another program must not keep
            // the engine waiting
            let speed = {
                let st = shared.lock();
                if st.stop || st.speed == (0.0, 0.0) {
                    break;
                }
                st.speed
            };
            let now = Instant::now();
            let (dx, dy) = motion.step(speed, now - last);
            last = now;
            if (dx, dy) != (0, 0)
                && let Err(e) = injector.mouse_move(dx, dy)
                && !std::mem::replace(&mut failed, true)
            {
                log::warn!("stick mouse: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::mock::{Injected, RecordingInjector};

    #[test]
    fn speed_grows_with_the_deflection_and_up_is_up() {
        assert_eq!(velocity((0.0, 0.0), 1.0), (0.0, 0.0));
        assert_eq!(velocity((1.0, 0.0), 1.0), (FULL_SPEED, 0.0));
        assert_eq!(velocity((0.0, 1.0), 2.0).1, -2.0 * FULL_SPEED);
        assert_eq!(velocity((-0.5, 0.0), 1.0).0, -0.25 * FULL_SPEED);
        // a corner is not faster than an edge
        let d = std::f32::consts::FRAC_1_SQRT_2;
        let (x, y) = velocity((d, d), 1.0);
        assert!((x.hypot(y) - FULL_SPEED).abs() < 0.1);
    }

    #[test]
    fn distance_depends_on_time_not_on_the_number_of_steps() {
        for ms in [1, 5, 16] {
            let mut m = Motion::default();
            let n = 960 / ms;
            let sum = (0..n).fold((0, 0), |(x, y), _| {
                let (dx, dy) = m.step((100.0, -37.5), Duration::from_millis(ms));
                (x + dx, y + dy)
            });
            assert!((sum.0 - 96).abs() <= 1 && (sum.1 + 36).abs() <= 1, "{ms} ms: {sum:?}");
        }
    }

    #[test]
    fn a_stall_does_not_throw_the_pointer_and_turning_back_is_immediate() {
        let mut m = Motion::default();
        assert_eq!(m.step((1000.0, 0.0), Duration::from_secs(3)), (40, 0));
        let mut m = Motion::default();
        assert_eq!(m.step((180.0, 0.0), Duration::from_millis(5)), (0, 0)); // 0.9 left
        assert_eq!(m.step((-200.0, 0.0), Duration::from_millis(5)), (-1, 0));
    }

    #[test]
    fn moves_until_told_to_stop() {
        let rec = Arc::new(RecordingInjector::new());
        let mut m = StickMouse::new(rec.clone());
        assert!(m.thread.is_none());
        m.set((2000.0, 0.0));
        let end = Instant::now() + Duration::from_secs(5);
        let mut seen = Vec::new();
        while seen.len() < 5 && Instant::now() < end {
            thread::sleep(Duration::from_millis(5));
            seen.extend(rec.take());
        }
        assert!(seen.len() >= 5 && seen.iter().all(|e| matches!(e, Injected::Move(dx, 0) if *dx > 0)), "{seen:?}");
        m.set((0.0, 0.0));
        thread::sleep(Duration::from_millis(40)); // at most the move under way
        rec.take();
        thread::sleep(Duration::from_millis(40));
        assert_eq!(rec.take(), []);
        m.set((0.0, 2000.0)); // and starts again
        drop(m); // the thread ends with it
    }
}
