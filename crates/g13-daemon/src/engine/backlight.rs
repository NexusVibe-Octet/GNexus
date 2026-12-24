//! What the G13's backlight does besides showing the menu's colour: moving
//! colours (colour cycle, breathing) and off after a while without a key.
//!
//! The settings are the same for every profile and menu, so neither changing the
//! profile nor the menu interrupts an effect; breathing uses the colour of the
//! menu in use. The keys and the screen have the same light (the G13 has a single
//! colour), so an effect waits, lit, while the buttons of the screen are used.
//! The engine thread only works the colours out: they are written by
//! a thread of their own (`device::hid`), a key never waits for them.

use std::time::{Duration, Instant};

use g13_core::RgbColor;
use serde::{Deserialize, Serialize};

/// Time between two colours of an effect. Writing one takes 1.7 ms (measured).
pub const FRAME: Duration = Duration::from_millis(30);
/// An effect waits this long after the last press of a button of the LCD (round button,
/// L1–L4): time to read the screen and to choose.
pub const HOLD: Duration = Duration::from_secs(8);
/// Breathing never goes fully dark: at (0,0,0) the G13 also turns its M LEDs off.
const BREATH_FLOOR: f32 = 0.02;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// The colour of the menu.
    #[default]
    Fixed,
    /// Every hue in turn, red to red.
    Cycle,
    /// The colour of the menu fades out and back in.
    Breathing,
}

/// Backlight settings (`backlight` in `studio.json`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct LightConfig {
    pub effect: Effect,
    /// Colour cycle: duration of a full one.
    pub cycle_ms: u32,
    /// Colour cycle: brightness, 0..=255.
    pub cycle_brightness: u8,
    /// Breathing: duration of a full breath.
    pub breathing_ms: u32,
    /// Off after this many minutes without a key press; 0 = never.
    pub idle_minutes: u32,
}

impl Default for LightConfig {
    fn default() -> Self {
        Self { effect: Effect::Fixed, cycle_ms: 16_800, cycle_brightness: 255, breathing_ms: 4_000, idle_minutes: 0 }
    }
}

impl LightConfig {
    /// Shortest and longest effect, longest delay.
    pub const PERIOD_MS: std::ops::RangeInclusive<u32> = 1_000..=600_000;
    pub const MAX_IDLE_MINUTES: u32 = 24 * 60;

    /// The same with every value within its limits (hand-edited file).
    pub fn checked(self) -> Self {
        let period = |ms: u32| ms.clamp(*Self::PERIOD_MS.start(), *Self::PERIOD_MS.end());
        Self {
            cycle_ms: period(self.cycle_ms),
            breathing_ms: period(self.breathing_ms),
            idle_minutes: self.idle_minutes.min(Self::MAX_IDLE_MINUTES),
            ..self
        }
    }
}

pub struct Backlight {
    cfg: LightConfig,
    /// Where the effect started (kept over profile and menu changes).
    start: Instant,
    last_key: Instant,
    /// Turned off after `idle_minutes`, until a key is pressed.
    asleep: bool,
    /// `false`: turned off with the G13's own light button.
    lit: bool,
    /// The effect waits (the screen is in use): since when, until when.
    held: Option<(Instant, Instant)>,
    sent: Option<RgbColor>,
    next: Instant,
}

impl Backlight {
    pub fn new(now: Instant) -> Self {
        Self {
            cfg: LightConfig::default(),
            start: now,
            last_key: now,
            asleep: false,
            lit: true,
            held: None,
            sent: None,
            next: now,
        }
    }

    pub fn configure(&mut self, cfg: LightConfig, now: Instant) {
        self.cfg = cfg.checked();
        self.start = now;
        self.held = None;
        self.wake(now);
    }

    /// A button of the LCD was used: keep the light on for [`HOLD`], breathing at its
    /// brightest and the colour cycle where it is. `true` if the colour changes now.
    pub fn hold(&mut self, now: Instant) -> bool {
        if self.cfg.effect == Effect::Fixed {
            return false;
        }
        let since = self.held.map_or(now, |(since, _)| since);
        let first = self.held.replace((since, now + HOLD)).is_none();
        first && self.lit && self.cfg.effect == Effect::Breathing
    }

    /// The effect goes on after [`Self::hold`], without a jump.
    fn resume(&mut self, since: Instant, now: Instant) {
        self.held = None;
        // breathing starts at its brightest, the colour cycle where it stopped
        self.start = if self.cfg.effect == Effect::Breathing { now } else { self.start + now.duration_since(since) };
    }

    /// The G13's light button was used. While it is off, no colour is sent.
    pub fn set_lit(&mut self, lit: bool) {
        self.lit = lit;
    }

    /// A key was pressed (or the G13 plugged in…). `true` if that turns the backlight on again.
    pub fn wake(&mut self, now: Instant) -> bool {
        self.last_key = now;
        std::mem::take(&mut self.asleep)
    }

    /// Is the G13 showing something else than the menu's colour?
    pub fn altered(&self) -> bool {
        self.asleep || self.cfg.effect != Effect::Fixed
    }

    /// The colour to show now, `base` being the menu's; it counts as sent.
    pub fn show(&mut self, base: RgbColor, now: Instant) -> RgbColor {
        let c = if self.asleep { RgbColor::BLACK } else { self.color(base, now) };
        self.sent = Some(c);
        self.next = now + FRAME;
        c
    }

    /// Next colour to send, if it is time for one.
    pub fn tick(&mut self, base: RgbColor, now: Instant) -> Option<RgbColor> {
        if self.asleep {
            return None;
        }
        let idle = Duration::from_secs(u64::from(self.cfg.idle_minutes) * 60);
        if !idle.is_zero() && now.duration_since(self.last_key) >= idle {
            self.asleep = true;
            return Some(self.show(base, now));
        }
        if let Some((since, until)) = self.held {
            if now < until {
                return None;
            }
            self.resume(since, now);
        }
        if self.cfg.effect == Effect::Fixed || !self.lit || now < self.next {
            return None;
        }
        let before = self.sent;
        Some(self.show(base, now)).filter(|c| before != Some(*c))
    }

    fn color(&self, base: RgbColor, now: Instant) -> RgbColor {
        let now = match self.held {
            Some(_) if self.cfg.effect == Effect::Breathing => self.start,
            Some((since, _)) => since,
            None => now,
        };
        let phase = |ms: u32| {
            let t = now.duration_since(self.start).as_millis() % u128::from(ms.max(1));
            t as f32 / ms.max(1) as f32
        };
        match self.cfg.effect {
            Effect::Fixed => base,
            Effect::Cycle => steady_grey(hue(phase(self.cfg.cycle_ms), self.cfg.cycle_brightness)),
            Effect::Breathing => steady_grey(breath(base, phase(self.cfg.breathing_ms))),
        }
    }
}

/// Hue `phase` (0..1, red to red) at `brightness`.
fn hue(phase: f32, brightness: u8) -> RgbColor {
    let h = phase * 6.0;
    let level = |x: f32| (x.clamp(0.0, 1.0) * f32::from(brightness)).round() as u8;
    RgbColor::new(level((h - 3.0).abs() - 1.0), level(2.0 - (h - 2.0).abs()), level(2.0 - (h - 4.0).abs()))
}

/// `base` at the point `phase` (0..1) of a breath that starts at full brightness.
fn breath(base: RgbColor, phase: f32) -> RgbColor {
    let wave = (1.0 + (phase * std::f32::consts::TAU).cos()) / 2.0;
    // squared: the eye sees the low levels much brighter than they are
    let level = BREATH_FLOOR + (1.0 - BREATH_FLOOR) * wave * wave;
    let dim = |x: u8| if x == 0 { 0 } else { ((f32::from(x) * level).round() as u8).max(1) };
    RgbColor::new(dim(base.r), dim(base.g), dim(base.b))
}

/// The G13's firmware is said to flash green on the exact greys 85, 170 and 255 of a moving
/// colour (issue #7): one step less red avoids them, invisibly.
fn steady_grey(c: RgbColor) -> RgbColor {
    if c.r == c.g && c.g == c.b && matches!(c.r, 85 | 170 | 255) { RgbColor { r: c.r - 1, ..c } } else { c }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: RgbColor = RgbColor::ORANGE;

    fn light(cfg: LightConfig) -> (Backlight, Instant) {
        let t0 = Instant::now();
        let mut l = Backlight::new(t0);
        l.configure(cfg, t0);
        (l, t0)
    }
    fn ms(n: u64) -> Duration {
        Duration::from_millis(n)
    }

    #[test]
    fn fixed_colour_sends_nothing_by_itself() {
        let (mut l, t0) = light(LightConfig::default());
        assert_eq!(l.show(BASE, t0), BASE);
        assert_eq!(l.tick(BASE, t0 + Duration::from_secs(86_400)), None);
        assert!(!l.altered());
    }

    #[test]
    fn cycle_goes_through_the_hues_and_back() {
        let (mut l, t0) = light(LightConfig { effect: Effect::Cycle, cycle_ms: 6_000, cycle_brightness: 200, ..Default::default() });
        let mut at = |t: u64| l.show(BASE, t0 + ms(t));
        assert_eq!(at(0), RgbColor::new(200, 0, 0));
        assert_eq!(at(1_000), RgbColor::new(200, 200, 0));
        assert_eq!(at(2_000), RgbColor::new(0, 200, 0));
        assert_eq!(at(3_000), RgbColor::new(0, 200, 200));
        assert_eq!(at(4_000), RgbColor::new(0, 0, 200));
        assert_eq!(at(5_000), RgbColor::new(200, 0, 200));
        assert_eq!(at(6_000), RgbColor::new(200, 0, 0));
    }

    #[test]
    fn breathing_follows_the_menu_colour_and_never_goes_black() {
        let (mut l, t0) = light(LightConfig { effect: Effect::Breathing, breathing_ms: 4_000, ..Default::default() });
        assert_eq!(l.show(BASE, t0), BASE);
        let low = l.show(BASE, t0 + ms(2_000));
        assert!(low.r > 0 && low.r < 10 && low.g > 0, "{low:?}");
        // another menu: same point of the breath, other colour
        let half = l.show(RgbColor::BLUE, t0 + ms(5_000));
        assert!(half.r == 0 && half.g == 0 && half.b > 40 && half.b < 90, "{half:?}");
        for t in 0..4_000 {
            assert_ne!(l.show(RgbColor::new(3, 0, 0), t0 + ms(t)), RgbColor::BLACK);
        }
        let white = l.show(RgbColor::WHITE, t0 + ms(4_000));
        assert_eq!(white, RgbColor::new(254, 255, 255), "exact greys are avoided");
    }

    #[test]
    fn colours_are_paced_and_never_repeated() {
        let (mut l, t0) = light(LightConfig { effect: Effect::Cycle, ..Default::default() });
        l.show(BASE, t0);
        assert_eq!(l.tick(BASE, t0 + ms(10)), None, "too early");
        let c = l.tick(BASE, t0 + ms(40)).expect("next colour");
        assert_eq!(l.tick(BASE, t0 + ms(60)), None);
        assert_ne!(l.tick(BASE, t0 + ms(75)), Some(c));
        // very slow: the colour does not change at each frame
        let (mut l, t0) = light(LightConfig { effect: Effect::Cycle, cycle_ms: 600_000, ..Default::default() });
        l.show(BASE, t0);
        assert_eq!(l.tick(BASE, t0 + ms(40)), None);
    }

    #[test]
    fn off_after_a_while_and_on_at_the_next_key() {
        let (mut l, t0) = light(LightConfig { idle_minutes: 5, ..Default::default() });
        l.show(BASE, t0);
        let min = |n: u64| t0 + Duration::from_secs(60 * n);
        assert_eq!(l.tick(BASE, min(4)), None);
        assert!(!l.wake(min(4)), "it was on");
        assert_eq!(l.tick(BASE, min(8)), None, "counted from the last key");
        assert_eq!(l.tick(BASE, min(9)), Some(RgbColor::BLACK));
        assert_eq!(l.tick(BASE, min(10)), None, "sent once");
        // a menu or profile change meanwhile does not light it
        assert_eq!(l.show(RgbColor::BLUE, min(10)), RgbColor::BLACK);
        assert!(l.wake(min(11)));
        assert_eq!(l.show(BASE, min(11)), BASE);
    }

    #[test]
    fn the_light_button_pauses_the_effect() {
        let (mut l, t0) = light(LightConfig { effect: Effect::Cycle, ..Default::default() });
        l.show(BASE, t0);
        l.set_lit(false);
        assert_eq!(l.tick(BASE, t0 + ms(500)), None);
        l.set_lit(true);
        assert!(l.tick(BASE, t0 + ms(510)).is_some());
    }

    #[test]
    fn breathing_waits_lit_while_the_screen_is_used() {
        let (mut l, t0) = light(LightConfig { effect: Effect::Breathing, breathing_ms: 4_000, ..Default::default() });
        let dark = t0 + ms(2_000);
        assert!(l.show(BASE, dark).r < 10);
        assert!(l.hold(dark), "the colour is to be sent at once");
        assert_eq!(l.show(BASE, dark), BASE);
        assert_eq!(l.tick(BASE, dark + ms(4_000)), None);
        // another button meanwhile: counted from there, nothing to send again
        assert!(!l.hold(dark + ms(5_000)));
        assert_eq!(l.tick(BASE, dark + HOLD + ms(4_999)), None);
        // the profile chosen on the screen has another colour: it shows in full
        assert_eq!(l.show(RgbColor::BLUE, dark + HOLD), RgbColor::BLUE);
        // then a new breath, from the brightest
        let end = dark + HOLD + ms(5_000);
        assert_eq!(l.tick(RgbColor::BLUE, end), None, "same colour as before");
        let next = l.tick(RgbColor::BLUE, end + ms(500)).expect("breathing again");
        assert!(next.b > 150 && next.b < 255, "{next:?}");
        assert!(l.hold(end + ms(2_000)), "and again later");
    }

    #[test]
    fn the_colour_cycle_waits_where_it_is() {
        let (mut l, t0) = light(LightConfig { effect: Effect::Cycle, cycle_ms: 6_000, ..Default::default() });
        let green = l.show(BASE, t0 + ms(2_000));
        assert_eq!(green, RgbColor::GREEN);
        assert!(!l.hold(t0 + ms(2_000)), "already showing");
        assert_eq!(l.show(BASE, t0 + ms(5_000)), green);
        let end = t0 + ms(2_000) + HOLD;
        assert_eq!(l.tick(BASE, end - ms(1)), None);
        assert_eq!(l.tick(BASE, end), None, "goes on from the same colour");
        assert_eq!(l.tick(BASE, end + ms(1_000)), Some(RgbColor::CYAN));
    }

    #[test]
    fn waiting_changes_nothing_else() {
        // no effect: nothing to wait for
        let (mut l, t0) = light(LightConfig { idle_minutes: 1, ..Default::default() });
        l.show(BASE, t0);
        assert!(!l.hold(t0));
        assert_eq!(l.tick(BASE, t0 + Duration::from_secs(60)), Some(RgbColor::BLACK));
        // turned off with the G13's own button: it stays off
        let (mut l, t0) = light(LightConfig { effect: Effect::Breathing, ..Default::default() });
        l.set_lit(false);
        assert!(!l.hold(t0 + ms(2_000)));
        assert_eq!(l.tick(BASE, t0 + ms(2_000) + HOLD), None);
        // another effect chosen meanwhile starts at once
        l.set_lit(true);
        l.hold(t0);
        l.configure(LightConfig { effect: Effect::Cycle, ..Default::default() }, t0);
        l.show(BASE, t0);
        assert!(l.tick(BASE, t0 + ms(500)).is_some());
    }

    #[test]
    fn odd_values_are_brought_back_within_limits() {
        let c = LightConfig { cycle_ms: 0, breathing_ms: u32::MAX, idle_minutes: u32::MAX, ..Default::default() }.checked();
        assert_eq!((c.cycle_ms, c.breathing_ms, c.idle_minutes), (1_000, 600_000, 1_440));
    }
}
