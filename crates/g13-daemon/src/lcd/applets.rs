//! The built-in applets, in their default BD cycle order: Profil, Profils,
//! Média, Horloge, Chrono, Minuteur, Système (the user may hide or reorder them), then
//! those shown on request only: MSI Afterburner ([`super::afterburner`], Windows).

use std::time::{Duration, Instant};

use chrono::{Datelike, Timelike};
use g13_core::{G13LcdBuffer, LCD_HEIGHT, LCD_WIDTH};

use super::i18n::{self, tr};
use super::afterburner::Afterburner;
use super::{Applet, LcdAction, LcdContext};
use crate::platform::{self, MediaCommand, PlaybackStatus};

pub fn all() -> Vec<Box<dyn Applet>> {
    let mut all: Vec<Box<dyn Applet>> = vec![
        Box::new(Status),
        Box::new(Profiles::default()),
        Box::new(Media),
        Box::new(Clock),
        Box::new(Stopwatch::default()),
        Box::new(Timer::default()),
        Box::new(SystemMon),
    ];
    if platform::AFTERBURNER {
        all.push(Box::new(Afterburner::default()));
    }
    all
}

/// Index of the profile list in [`all`].
pub const PROFILES: usize = 1;

const W: usize = LCD_WIDTH;
/// Top of the soft-key bar (L1–L4 labels).
const KEYS_Y: usize = 35;

/// Inverted 9-px header bar with `left` and `right` labels.
pub(super) fn header(lcd: &mut G13LcdBuffer, left: &str, right: &str) {
    lcd.draw_text(3, 1, left);
    let rw = G13LcdBuffer::text_width(right, 1);
    lcd.draw_text(W.saturating_sub(rw + 3), 1, right);
    lcd.invert_rect(0, 0, W, 9);
}

pub(super) fn centered(lcd: &mut G13LcdBuffer, y: usize, text: &str, scale: usize) {
    let w = G13LcdBuffer::text_width(text, scale).min(W);
    lcd.draw_text_scaled((W - w) / 2, y, text, scale);
}

/// Labels of L1–L4 in four 40-px cells at the bottom (the buttons sit under
/// the screen in the same order). Nothing is drawn when all are empty.
pub fn softkeys(lcd: &mut G13LcdBuffer, keys: [&str; 4]) {
    if keys.iter().all(|k| k.is_empty()) {
        return;
    }
    lcd.fill_rect(0, KEYS_Y - 1, W, LCD_HEIGHT - KEYS_Y + 1, false);
    lcd.draw_hline(0, KEYS_Y - 1, W);
    for (i, k) in keys.iter().enumerate() {
        if k.is_empty() {
            continue;
        }
        let cell = W / 4;
        let w = G13LcdBuffer::text_width(k, 1).min(cell);
        lcd.draw_text(i * cell + (cell - w) / 2, KEYS_Y + 1, k);
    }
}

/// One line of text, scrolling horizontally when wider than `width`.
pub(super) fn marquee(lcd: &mut G13LcdBuffer, x: usize, y: usize, width: usize, text: &str, frame: u64) {
    let text = text.trim();
    let tw = G13LcdBuffer::text_width(text, 1);
    if tw <= width {
        lcd.draw_text(x, y, text);
    } else {
        // pause at the start, then scroll 3 px per frame, then loop
        let span = tw + 24;
        let step = (frame as usize * 3) % (span + 30);
        let offset = step.saturating_sub(30).min(span);
        let looped = format!("{text}    {text}");
        lcd.draw_text_window(x, y, width, offset, &looped);
    }
}

fn mmss(s: f64) -> String {
    let s = s.max(0.0) as u64;
    format!("{}:{:02}", s / 60, s % 60)
}

// ---- Profil (active profile) ---------------------------------------------------------

pub struct Status;

impl Applet for Status {
    fn id(&self) -> &str {
        "profile"
    }

    fn title(&self) -> &'static str {
        "Profil"
    }

    fn keys(&self) -> [&'static str; 4] {
        ["", "", "PROFILS", ""]
    }

    fn on_key(&mut self, index: usize, _ctx: &LcdContext<'_>) -> LcdAction {
        if index == 2 { LcdAction::Goto(PROFILES) } else { LcdAction::None }
    }

    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>) {
        let left = tr(ctx.lang, if ctx.pinned.is_some() { "PROFIL - FIXE" } else { "PROFIL" });
        header(lcd, left, &format!("MENU {}", ctx.bank));
        let name = ctx.profile_name;
        if G13LcdBuffer::text_width(name, 2) <= W - 4 {
            centered(lcd, 12, name, 2);
        } else {
            marquee(lcd, 2, 15, W - 4, name, ctx.frame);
        }
        // the game only when it is what selected this profile
        let foot = match ctx.game {
            _ if ctx.pinned.is_some() => tr(ctx.lang, "Actif partout").to_string(),
            Some(g) if ctx.game_matched && !g.is_empty() => g.to_string(),
            _ if ctx.profile_default => tr(ctx.lang, "Profil par défaut").to_string(),
            _ => String::new(),
        };
        marquee(lcd, 2, 26, W - 4, &foot, ctx.frame);
    }
}

// ---- Profils (pick a profile, like LGS) ---------------------------------------------

/// "Auto" (automatic switching) followed by every profile; L1/L2 move,
/// L3 confirms. Choosing a profile pins it everywhere until "Auto".
#[derive(Default)]
pub struct Profiles {
    cursor: usize,
}

impl Profiles {
    /// Rows: `None` = Auto, then the profile ids.
    fn rows(ctx: &LcdContext<'_>) -> Vec<Option<String>> {
        std::iter::once(None).chain(ctx.profiles.iter().map(|p| Some(p.id.clone()))).collect()
    }
}

impl Applet for Profiles {
    fn id(&self) -> &str {
        "profiles"
    }

    fn title(&self) -> &'static str {
        "Profils"
    }

    fn keys(&self) -> [&'static str; 4] {
        ["HAUT", "BAS", "OK", ""]
    }

    fn on_show(&mut self, ctx: &LcdContext<'_>) {
        let rows = Self::rows(ctx);
        let want = ctx.pinned.map(str::to_string);
        self.cursor = rows.iter().position(|r| *r == want).unwrap_or(0);
    }

    fn on_key(&mut self, index: usize, ctx: &LcdContext<'_>) -> LcdAction {
        let rows = Self::rows(ctx);
        match index {
            0 => {
                self.cursor = self.cursor.checked_sub(1).unwrap_or(rows.len() - 1);
                LcdAction::None
            }
            1 => {
                self.cursor = (self.cursor + 1) % rows.len();
                LcdAction::None
            }
            2 => LcdAction::Pin(rows.get(self.cursor).cloned().flatten()),
            _ => LcdAction::None,
        }
    }

    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>) {
        header(lcd, tr(ctx.lang, "PROFILS"), tr(ctx.lang, if ctx.pinned.is_some() { "FIXE" } else { "AUTO" }));
        let rows = Self::rows(ctx);
        self.cursor = self.cursor.min(rows.len().saturating_sub(1));
        // 3 visible rows, scrolled so the cursor stays visible
        let first = self.cursor.saturating_sub(1).min(rows.len().saturating_sub(3));
        for (line, (i, row)) in rows.iter().enumerate().skip(first).take(3).enumerate() {
            let y = 11 + line * 8;
            let chosen = match row {
                None => ctx.pinned.is_none(),
                Some(id) => ctx.pinned == Some(id.as_str()),
            };
            let label = match row {
                None => tr(ctx.lang, "Auto (selon le jeu)").to_string(),
                Some(id) => {
                    let n = ctx.profiles.iter().position(|p| &p.id == id).map_or(0, |n| n + 1);
                    let name = ctx.profiles.iter().find(|p| &p.id == id).map_or(id.as_str(), |p| p.name.as_str());
                    let active = if id == ctx.active_id { " <" } else { "" };
                    format!("{n}. {name}{active}")
                }
            };
            lcd.draw_text(3, y, if chosen { "*" } else { " " });
            lcd.draw_text(11, y, &label);
            if i == self.cursor {
                lcd.invert_rect(0, y - 1, W, 9);
            }
        }
    }
}

// ---- Média ---------------------------------------------------------------------------

pub struct Media;

impl Applet for Media {
    fn id(&self) -> &str {
        "media"
    }

    fn title(&self) -> &'static str {
        "Média"
    }

    fn keys(&self) -> [&'static str; 4] {
        ["|<<", ">||", ">>|", ""]
    }

    fn wants_media(&self) -> bool {
        true
    }

    fn on_key(&mut self, index: usize, _ctx: &LcdContext<'_>) -> LcdAction {
        match index {
            0 => LcdAction::Media(MediaCommand::Previous),
            1 => LcdAction::Media(MediaCommand::PlayPause),
            2 => LcdAction::Media(MediaCommand::Next),
            _ => LcdAction::None,
        }
    }

    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>) {
        let Some(m) = &ctx.media else {
            header(lcd, tr(ctx.lang, "MEDIA"), "");
            centered(lcd, 18, tr(ctx.lang, "Aucun média en cours"), 1);
            return;
        };
        let state = tr(ctx.lang, match m.status {
            PlaybackStatus::Playing => "> LECTURE",
            PlaybackStatus::Paused => "|| PAUSE",
            PlaybackStatus::Stopped => "[] ARRET",
        });
        let source = m.source.as_deref().map(short_source).unwrap_or_default();
        header(lcd, state, &source);
        marquee(lcd, 2, 11, W - 4, &m.title, ctx.frame);
        if let (Some(p), Some(d)) = (m.position_s, m.duration_s)
            && d > 0.0
        {
            // artist + times on one line, bar under it
            marquee(lcd, 2, 19, W - 56, &m.artist, ctx.frame);
            let t = format!("{}/{}", mmss(p), mmss(d));
            let tw = G13LcdBuffer::text_width(&t, 1);
            lcd.draw_text(W - tw - 1, 19, &t);
            lcd.draw_bar(2, 27, W - 4, 6, (p / d) as f32);
        } else {
            marquee(lcd, 2, 21, W - 4, &m.artist, ctx.frame);
        }
    }
}

/// "Spotify.exe" / "Chrome" / AUMID "SpotifyAB.SpotifyMusic_…!Spotify" → short name.
fn short_source(s: &str) -> String {
    let s = s.rsplit(['!', '\\', '/']).next().unwrap_or(s);
    let s = s.strip_suffix(".exe").unwrap_or(s);
    let s = s.split('_').next().unwrap_or(s);
    let s = s.rsplit('.').next().unwrap_or(s);
    s.chars().take(10).collect::<String>().to_uppercase()
}

// ---- Horloge -------------------------------------------------------------------------

pub struct Clock;

impl Applet for Clock {
    fn id(&self) -> &str {
        "clock"
    }

    fn title(&self) -> &'static str {
        "Horloge"
    }

    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>) {
        let t = ctx.now;
        let hm = format!("{:02}:{:02}", t.hour(), t.minute());
        let w = G13LcdBuffer::text_width(&hm, 4);
        let x = (W - w - 16) / 2;
        lcd.draw_text_scaled(x, 3, &hm, 4); // 28 px high
        lcd.draw_text(x + w + 4, 24, &format!("{:02}", t.second()));
        let date = |with_year| {
            i18n::date(ctx.lang, t.weekday().num_days_from_monday() as usize, t.day(), t.month0() as usize, t.year(), with_year)
        };
        // "Donnerstag 30. September 2026" is wider than the screen: drop the year then
        let full = date(true);
        let date = if G13LcdBuffer::text_width(&full, 1) <= W { full } else { date(false) };
        centered(lcd, LCD_HEIGHT - 8, &date, 1);
    }
}

/// Big time under the header (21 px high, clear of the soft keys).
fn big_time(lcd: &mut G13LcdBuffer, text: &str) {
    centered(lcd, 11, text, 3);
}

/// `M:SS.d` under an hour, `H:MM:SS` above.
fn stopwatch_text(d: Duration) -> String {
    let t = d.as_millis() / 100; // tenths
    let (h, m, s, tenth) = (t / 36_000, t / 600 % 60, t / 10 % 60, t % 10);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m:02}:{s:02}.{tenth}") }
}

// ---- Chrono (stopwatch) --------------------------------------------------------------

/// L1 start / pause, L2 lap while running, L3 reset while paused. Keeps
/// running while another applet is shown.
#[derive(Default)]
pub struct Stopwatch {
    /// Time counted before the current run.
    banked: Duration,
    /// Start of the current run.
    since: Option<Instant>,
    /// Total time at each lap.
    laps: Vec<Duration>,
}

impl Stopwatch {
    fn elapsed(&self, now: Instant) -> Duration {
        self.banked + self.since.map_or(Duration::ZERO, |s| now.saturating_duration_since(s))
    }
}

impl Applet for Stopwatch {
    fn id(&self) -> &str {
        "stopwatch"
    }

    fn title(&self) -> &'static str {
        "Chrono"
    }

    fn keys(&self) -> [&'static str; 4] {
        match self.since {
            Some(_) => ["PAUSE", "TOUR", "", ""],
            None if self.banked > Duration::ZERO => ["START", "", "RAZ", ""],
            None => ["START", "", "", ""],
        }
    }

    fn on_key(&mut self, index: usize, ctx: &LcdContext<'_>) -> LcdAction {
        let now = ctx.mono;
        match (index, self.since) {
            (0, Some(s)) => {
                self.banked += now.saturating_duration_since(s);
                self.since = None;
            }
            (0, None) => self.since = Some(now),
            (1, Some(_)) => self.laps.push(self.elapsed(now)),
            (2, None) => *self = Self::default(),
            _ => {}
        }
        LcdAction::None
    }

    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>) {
        // the last lap: its number and its own duration
        let lap = match self.laps.as_slice() {
            [.., before, last] => Some((self.laps.len(), *last - *before)),
            [only] => Some((1, *only)),
            [] => None,
        };
        let right = lap.map_or(String::new(), |(n, d)| format!("{} {n}  {}", tr(ctx.lang, "TOUR"), stopwatch_text(d)));
        header(lcd, tr(ctx.lang, "CHRONO"), &right);
        big_time(lcd, &stopwatch_text(self.elapsed(ctx.mono)));
    }
}

// ---- Minuteur (countdown) ------------------------------------------------------------

const TIMER_STEP: Duration = Duration::from_secs(60);
const TIMER_MAX: Duration = Duration::from_secs(99 * 60);

/// L1 / L2 −/+ 1 min, L3 start / pause, L4 reset. When it reaches zero the
/// manager brings it on screen ([`Applet::alarm`]) and it blinks until a key.
pub struct Timer {
    /// Duration chosen with −/+.
    preset: Duration,
    /// Time left while not running.
    left: Duration,
    /// End of the current run.
    until: Option<Instant>,
    /// Reached zero, not acknowledged yet.
    ringing: bool,
}

impl Default for Timer {
    fn default() -> Self {
        let five = Duration::from_secs(5 * 60);
        Self { preset: five, left: five, until: None, ringing: false }
    }
}

impl Timer {
    fn remaining(&self, now: Instant) -> Duration {
        self.until.map_or(self.left, |u| u.saturating_duration_since(now))
    }
}

impl Applet for Timer {
    fn id(&self) -> &str {
        "timer"
    }

    fn title(&self) -> &'static str {
        "Minuteur"
    }

    fn keys(&self) -> [&'static str; 4] {
        if self.ringing {
            ["OK", "OK", "OK", "OK"]
        } else if self.until.is_some() {
            ["", "+1 MIN", "PAUSE", "RAZ"]
        } else {
            ["-1 MIN", "+1 MIN", "START", "RAZ"]
        }
    }

    fn on_key(&mut self, index: usize, ctx: &LcdContext<'_>) -> LcdAction {
        let now = ctx.mono;
        if self.ringing {
            // any key stops the alarm and gets the timer ready again
            self.ringing = false;
            self.left = self.preset;
            return LcdAction::None;
        }
        let paused = self.until.is_none() && self.left != self.preset;
        match (index, self.until) {
            // −/+ change the preset while it is set, the time left once started
            (0, None) => {
                let base = if paused { self.left } else { self.preset };
                let v = base.saturating_sub(TIMER_STEP).max(TIMER_STEP);
                if paused { self.left = v } else { (self.preset, self.left) = (v, v) }
            }
            (1, None) => {
                let base = if paused { self.left } else { self.preset };
                let v = (base + TIMER_STEP).min(TIMER_MAX);
                if paused { self.left = v } else { (self.preset, self.left) = (v, v) }
            }
            (1, Some(u)) => self.until = Some((u + TIMER_STEP).min(now + TIMER_MAX)),
            (2, None) => self.until = Some(now + self.left),
            (2, Some(u)) => {
                self.left = u.saturating_duration_since(now);
                self.until = None;
            }
            (3, _) => {
                self.until = None;
                self.left = self.preset;
            }
            _ => {}
        }
        LcdAction::None
    }

    fn alarm(&mut self, now: Instant) -> bool {
        match self.until {
            Some(u) if now >= u => {
                self.until = None;
                self.left = Duration::ZERO;
                self.ringing = true;
                true
            }
            _ => false,
        }
    }

    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>) {
        let left = self.remaining(ctx.mono);
        // shown rounded up: "0:01" until the very end, like a kitchen timer
        let s = left.as_millis().div_ceil(1000) as u64;
        let text = if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{:02}:{:02}", s / 60, s % 60) };
        let right = if self.ringing { tr(ctx.lang, "TERMINÉ") } else { "" };
        header(lcd, tr(ctx.lang, "MINUTEUR"), right);
        big_time(lcd, &text);
        // blink twice a second while ringing
        if self.ringing && ctx.frame.is_multiple_of(2) {
            lcd.invert_rect(0, 0, W, KEYS_Y - 1);
        }
    }
}

// ---- Système -------------------------------------------------------------------------

pub struct SystemMon;

impl Applet for SystemMon {
    fn id(&self) -> &str {
        "system"
    }

    fn title(&self) -> &'static str {
        "Système"
    }

    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>) {
        let s = ctx.sys;
        let gb = |b: u64| b as f64 / 1_073_741_824.0;
        // the mouse battery when there is one, else the memory in GB
        let right = match ctx.mouse_battery {
            Some((pct, charging)) => format!("{} {pct}%{}", tr(ctx.lang, "SOURIS"), if charging { "+" } else { "" }),
            None if s.mem_total > 0 => format!("{:.1}/{:.0} {}", gb(s.mem_used), gb(s.mem_total), tr(ctx.lang, "Go")),
            None => String::new(),
        };
        header(lcd, tr(ctx.lang, "SYSTEME"), &right);
        lcd.draw_text(2, 14, "CPU");
        lcd.draw_bar(24, 13, 100, 9, s.cpu / 100.0);
        lcd.draw_text(130, 14, &format!("{:>3.0}%", s.cpu));
        let mem = if s.mem_total > 0 { s.mem_used as f32 / s.mem_total as f32 } else { 0.0 };
        lcd.draw_text(2, 29, "RAM");
        lcd.draw_bar(24, 28, 100, 9, mem);
        lcd.draw_text(130, 29, &format!("{:>3.0}%", mem * 100.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lcd::test_context;
    use crate::platform::MediaInfo;

    fn ctx<'a>(media: Option<MediaInfo>, pinned: Option<&'a str>) -> LcdContext<'a> {
        LcdContext { media, pinned, ..test_context() }
    }

    #[test]
    fn texts_follow_the_language() {
        let render = |lang| {
            let mut lcd = G13LcdBuffer::new();
            Clock.render(&mut lcd, &LcdContext { lang, ..ctx(None, None) });
            lcd
        };
        // same time, different day and month names
        assert_ne!(render(i18n::Lang::Fr), render(i18n::Lang::En));
        let mut lcd = G13LcdBuffer::new();
        let mut fr = G13LcdBuffer::new();
        SystemMon.render(&mut fr, &ctx(None, None));
        SystemMon.render(&mut lcd, &LcdContext { lang: i18n::Lang::De, ..ctx(None, None) });
        assert_ne!(fr, lcd, "SYSTEME / SOURIS translated");
    }

    fn lit(lcd: &G13LcdBuffer) -> usize {
        lcd.pixels().iter().map(|b| b.count_ones() as usize).sum()
    }

    #[test]
    fn every_applet_draws_something() {
        let media = MediaInfo {
            title: "Une chanson très longue qui doit défiler sur l'écran".into(),
            artist: "Quelqu'un".into(),
            album: None,
            status: PlaybackStatus::Playing,
            position_s: Some(83.0),
            duration_s: Some(225.0),
            source: Some("Spotify.exe".into()),
        };
        for mut a in all() {
            for m in [Some(media.clone()), None] {
                let mut lcd = G13LcdBuffer::new();
                a.render(&mut lcd, &ctx(m, None));
                softkeys(&mut lcd, a.keys());
                assert!(lit(&lcd) > 50, "{} drew almost nothing", a.title());
            }
        }
    }

    #[test]
    fn profile_list_navigation() {
        let mut p = Profiles::default();
        let c = ctx(None, None);
        p.on_show(&c);
        assert_eq!(p.cursor, 0, "starts on Auto when nothing is pinned");
        assert_eq!(p.on_key(0, &c), LcdAction::None); // up wraps to the last profile
        assert_eq!(p.on_key(2, &c), LcdAction::Pin(Some("fps".into())));
        p.on_key(1, &c); // down wraps to Auto
        assert_eq!(p.on_key(2, &c), LcdAction::Pin(None));
        // shown again while "wardogs" is pinned: cursor on it
        p.on_show(&ctx(None, Some("wardogs")));
        assert_eq!(p.on_key(2, &c), LcdAction::Pin(Some("wardogs".into())));
    }

    #[test]
    fn source_names_are_shortened() {
        assert_eq!(short_source("Spotify.exe"), "SPOTIFY");
        assert_eq!(short_source("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"), "SPOTIFY");
        assert_eq!(short_source("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic"), "ZUNEMUSIC");
    }

    /// The context `secs` seconds after `t0`.
    fn at<'a>(t0: Instant, secs: u64) -> LcdContext<'a> {
        LcdContext { mono: t0 + Duration::from_secs(secs), ..ctx(None, None) }
    }

    #[test]
    fn stopwatch_start_pause_lap_reset() {
        let t0 = Instant::now();
        let mut s = Stopwatch::default();
        assert_eq!(s.keys()[0], "START");
        s.on_key(0, &at(t0, 0)); // start
        s.on_key(1, &at(t0, 10)); // lap 1 at 10 s
        s.on_key(1, &at(t0, 25)); // lap 2: 15 s
        s.on_key(0, &at(t0, 30)); // pause at 30 s
        assert_eq!(s.elapsed(t0 + Duration::from_secs(99)), Duration::from_secs(30), "stays paused");
        assert_eq!(s.laps, [Duration::from_secs(10), Duration::from_secs(25)]);
        s.on_key(0, &at(t0, 100)); // resume
        assert_eq!(s.elapsed(t0 + Duration::from_secs(105)), Duration::from_secs(35));
        s.on_key(2, &at(t0, 106)); // reset only works while paused
        assert!(s.since.is_some());
        s.on_key(0, &at(t0, 110));
        s.on_key(2, &at(t0, 111));
        assert_eq!(s.elapsed(t0 + Duration::from_secs(200)), Duration::ZERO);
        assert!(s.laps.is_empty());
        assert_eq!(stopwatch_text(Duration::from_millis(83_450)), "01:23.4");
        assert_eq!(stopwatch_text(Duration::from_secs(3_725)), "1:02:05");
    }

    #[test]
    fn timer_counts_down_rings_and_rearms() {
        let t0 = Instant::now();
        let mut t = Timer::default();
        t.on_key(1, &at(t0, 0)); // 6 min
        t.on_key(0, &at(t0, 0));
        t.on_key(0, &at(t0, 0)); // 4 min
        assert_eq!(t.preset, Duration::from_secs(240));
        t.on_key(2, &at(t0, 0)); // start
        assert!(!t.alarm(t0 + Duration::from_secs(239)));
        t.on_key(2, &at(t0, 100)); // pause with 140 s left
        assert_eq!(t.remaining(t0 + Duration::from_secs(500)), Duration::from_secs(140));
        t.on_key(2, &at(t0, 200)); // resume: ends at 340 s
        assert!(!t.alarm(t0 + Duration::from_secs(339)));
        assert!(t.alarm(t0 + Duration::from_secs(340)), "rings once");
        assert!(!t.alarm(t0 + Duration::from_secs(341)));
        assert_eq!(t.keys(), ["OK"; 4]);
        t.on_key(3, &at(t0, 350)); // any key: back to the preset, stopped
        assert!(!t.ringing && t.until.is_none());
        assert_eq!(t.remaining(t0), Duration::from_secs(240));
        // never below one step
        for _ in 0..10 {
            t.on_key(0, &at(t0, 400));
        }
        assert_eq!(t.preset, TIMER_STEP);
    }
}
