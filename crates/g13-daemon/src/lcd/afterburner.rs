//! The "MSI Afterburner" applet: temperatures, loads and frame rates, one line per
//! thing measured, as Afterburner itself showed them with Logitech Gaming Software.
//!
//! ```text
//! GPU       60°C  97% │  FPS
//! CPU       57°C  42% │  115    (large)
//! FPS MIN          30 │
//! FPS MOY         115 │ ‾‾\/‾‾  (the last 45 seconds)
//! ```
//!
//! What is shown is chosen in Afterburner ("Show on the Logitech keyboard's LCD", for
//! each graph); when nothing is ticked there, the lines above. The time takes the place
//! of the frame rate while no game runs. Without a frame rate, or when the lines need the
//! whole screen, they are simply listed.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use chrono::Timelike;
use g13_core::lcd::drawable;
use g13_core::{G13LcdBuffer, LCD_HEIGHT, LCD_WIDTH};

use super::applets::{centered, header, marquee};
use super::i18n::{Lang, tr};
use super::{Applet, LcdAction, LcdContext};
use crate::platform::{PlatformError, PlatformResult, Reading};

/// Afterburner's numbers for what it measures.
mod source {
    pub const GPU_TEMP: u32 = 0x00;
    pub const VRAM_TEMP: u32 = 0x02;
    pub const GPU_CLOCK: u32 = 0x20;
    pub const VRAM_CLOCK: u32 = 0x22;
    pub const GPU_USAGE: u32 = 0x30;
    pub const VRAM_USAGE: u32 = 0x31;
    pub const GPU_VOLTAGE: u32 = 0x40;
    pub const FPS: u32 = 0x50;
    pub const FRAME_TIME: u32 = 0x51;
    pub const FPS_MIN: u32 = 0x52;
    pub const FPS_AVG: u32 = 0x53;
    pub const FPS_MAX: u32 = 0x54;
    pub const FPS_LOW_1: u32 = 0x55;
    pub const FPS_LOW_01: u32 = 0x56;
    pub const GPU_POWER: u32 = 0x60;
    pub const CPU_TEMP: u32 = 0x80;
    pub const CPU_USAGE: u32 = 0x90;
    pub const RAM_USAGE: u32 = 0x91;
    pub const CPU_CLOCK: u32 = 0xA0;
    pub const CPU_POWER: u32 = 0x100;
}
use source::*;

/// Shown when nothing is ticked for the LCD in Afterburner.
const DEFAULT: [u32; 7] = [GPU_TEMP, GPU_USAGE, CPU_TEMP, CPU_USAGE, FPS, FPS_MIN, FPS_AVG];

/// Lines without a header, with a header or the L1–L4 labels.
const FULL: usize = 5;
const PAGE: usize = 4;
const LINE: usize = 8;
/// Left and right margins.
const MARGIN: usize = 2;
/// Where the values of a list end: near their names, or at the edge when a line is long.
const NEAR: usize = 120;
const FAR: usize = LCD_WIDTH - MARGIN;

/// Beside the frame rate: where the values end, the line that separates them, then the
/// first and last columns of the frame rate.
const BESIDE: usize = 106;
const SEPARATOR: usize = 111;
const RIGHT: (usize, usize) = (114, 158);
/// Rows of the curve.
const CURVE: (usize, usize) = (27, 42);

/// The curve has one column per second.
const COLUMN: Duration = Duration::from_secs(1);
const COLUMNS: usize = RIGHT.1 - RIGHT.0 + 1;
/// No image for this long: the game is over (rather than loading).
const OVER: Duration = Duration::from_secs(5);

/// One line: what it is about, then its values.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Row {
    label: String,
    values: Vec<String>,
}

impl Row {
    fn text(&self) -> String {
        self.values.join(" ")
    }

    /// With one space between the label and the values.
    fn width(&self) -> usize {
        text_width(&format!("{} {}", self.label, self.text()))
    }

    /// The values end at column `end` (excluded); the label scrolls when it is too long.
    fn draw(&self, lcd: &mut G13LcdBuffer, y: usize, end: usize, frame: u64) {
        let values = self.text();
        let x = end.saturating_sub(text_width(&values));
        lcd.draw_text(x, y, &values);
        marquee(lcd, MARGIN, y, x.saturating_sub(MARGIN + 5), &self.label, frame);
    }
}

/// The game being played, as its frame rate tells.
#[derive(Default)]
struct Game {
    /// Frames per second, the lowest of each second, the oldest first.
    curve: VecDeque<f32>,
    /// Beginning of the last second of the curve.
    second: Option<Instant>,
    /// When there was last an image.
    seen: Option<Instant>,
}

impl Game {
    /// Is there a game, now that Afterburner counts `fps`?
    fn update(&mut self, fps: f32, now: Instant) -> bool {
        if fps > 0.0 {
            self.seen = Some(now);
        }
        if self.seen.is_none_or(|t| now.saturating_duration_since(t) >= OVER) {
            *self = Self::default();
            return false;
        }
        let begun = self.second.map(|t| (t, now.saturating_duration_since(t)));
        match (begun, self.curve.back_mut()) {
            (Some((_, d)), Some(last)) if d < COLUMN => *last = last.min(fps),
            _ => {
                // on the beat, unless seconds were missed (the computer slept)
                self.second = Some(match begun {
                    Some((t, d)) if d < 2 * COLUMN => t + COLUMN,
                    _ => now,
                });
                if self.curve.len() == COLUMNS {
                    self.curve.pop_front();
                }
                self.curve.push_back(fps);
            }
        }
        true
    }

    /// The frame rate in large, above its curve.
    fn draw(&self, lcd: &mut G13LcdBuffer, fps: f32) {
        on_the_right(lcd, 1, "FPS", 1);
        let text = format!("{fps:.0}");
        if G13LcdBuffer::text_width(&text, 2) <= COLUMNS {
            on_the_right(lcd, 10, &text, 2);
        } else {
            on_the_right(lcd, 14, &text, 1);
        }
        // from 0: a drop looks as deep as it is
        let highest = self.curve.iter().copied().fold(1.0, f32::max);
        let height = (CURVE.1 - CURVE.0) as f32;
        let row = |v: f32| CURVE.1 - (v / highest * height).round() as usize;
        let first = RIGHT.1 + 1 - self.curve.len();
        let mut before = None;
        for (i, &v) in self.curve.iter().enumerate() {
            let y = row(v);
            let from = before.replace(y).unwrap_or(y);
            for y in y.min(from)..=y.max(from) {
                lcd.set_pixel(first + i, y, true);
            }
        }
    }
}

/// `text` in the middle of the right part.
fn on_the_right(lcd: &mut G13LcdBuffer, y: usize, text: &str, scale: usize) {
    let w = G13LcdBuffer::text_width(text, scale).min(COLUMNS);
    lcd.draw_text_scaled(RIGHT.0 + (COLUMNS - w) / 2, y, text, scale);
}

#[derive(Default)]
pub struct Afterburner {
    page: usize,
    pages: usize,
    game: Game,
}

impl Applet for Afterburner {
    fn id(&self) -> &str {
        "afterburner"
    }

    fn title(&self) -> &'static str {
        "MSI Afterburner"
    }

    fn on_request(&self) -> bool {
        true
    }

    fn wants_readings(&self) -> bool {
        true
    }

    fn keys(&self) -> [&'static str; 4] {
        if self.pages > 1 { ["HAUT", "BAS", "", ""] } else { [""; 4] }
    }

    fn on_show(&mut self, _ctx: &LcdContext<'_>) {
        self.page = 0;
        // nothing was read while another applet was shown
        self.game = Game::default();
    }

    fn on_key(&mut self, index: usize, _ctx: &LcdContext<'_>) -> LcdAction {
        match index {
            0 => self.page = self.page.checked_sub(1).unwrap_or(self.pages.saturating_sub(1)),
            1 => self.page = (self.page + 1) % self.pages.max(1),
            _ => {}
        }
        LcdAction::None
    }

    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>) {
        let chosen = match &*ctx.readings {
            Ok(Some(all)) => chosen(all),
            _ => Vec::new(),
        };
        let fps = chosen.iter().find(|r| r.source == Some(FPS)).map(|r| r.value.unwrap_or(0.0).max(0.0).round());
        // followed even when the lines leave it no room for now
        let playing = self.game.update(fps.unwrap_or(0.0), ctx.mono);
        if let Some(fps) = fps
            && let Some(rows) = beside(&chosen, ctx.lang)
        {
            (self.page, self.pages) = (0, 1);
            let step = if rows.len() == FULL { LINE } else { LINE + 2 };
            let top = (LCD_HEIGHT - (rows.len() * step - (step - 7))) / 2;
            for (i, row) in rows.iter().enumerate() {
                row.draw(lcd, top + i * step, BESIDE, ctx.frame);
            }
            lcd.fill_rect(SEPARATOR, 0, 1, LCD_HEIGHT, true);
            if playing {
                self.game.draw(lcd, fps);
            } else {
                on_the_right(lcd, 5, &format!("{:02}", ctx.now.hour()), 2);
                on_the_right(lcd, 24, &format!("{:02}", ctx.now.minute()), 2);
            }
            return;
        }
        let rows = rows(&chosen, FAR - MARGIN, ctx.lang);
        self.pages = if rows.len() > FULL { rows.len().div_ceil(PAGE) } else { 1 };
        self.page = self.page.min(self.pages - 1);
        if rows.is_empty() {
            header(lcd, "MSI AFTERBURNER", "");
            centered(lcd, 22, tr(ctx.lang, why_nothing(&ctx.readings)), 1);
            return;
        }
        let (shown, top) = match rows.len() {
            n if n > FULL => (rows.chunks(PAGE).nth(self.page).unwrap_or_default(), 1),
            FULL => (&rows[..], 2),
            _ => {
                header(lcd, "MSI AFTERBURNER", "");
                (&rows[..], 11)
            }
        };
        // the same on every page
        let end = if rows.iter().all(|r| r.width() <= NEAR - MARGIN) { NEAR } else { FAR };
        for (i, row) in shown.iter().enumerate() {
            row.draw(lcd, top + i * LINE, end, ctx.frame);
        }
    }
}

/// Why there is no line to show (one line of the screen).
fn why_nothing(readings: &PlatformResult<Option<Vec<Reading>>>) -> &'static str {
    match readings {
        Ok(Some(_)) => "Aucune mesure active",
        Ok(None) => "Afterburner non lancé",
        Err(PlatformError::Unsupported(_)) => "Windows seulement",
        Err(_) => "Mesures illisibles",
    }
}

fn text_width(text: &str) -> usize {
    G13LcdBuffer::text_width(text, 1)
}

/// The readings to show: those ticked in Afterburner, in its order.
fn chosen(all: &[Reading]) -> Vec<&Reading> {
    let ticked: Vec<&Reading> = all.iter().filter(|r| r.on_lcd).collect();
    if ticked.is_empty() { DEFAULT.iter().filter_map(|&s| first(all, s)).collect() } else { ticked }
}

/// The lines beside the frame rate, `None` when there is no room for it.
fn beside(chosen: &[&Reading], lang: Lang) -> Option<Vec<Row>> {
    let others: Vec<&Reading> = chosen.iter().copied().filter(|r| r.source != Some(FPS)).collect();
    let rows = rows(&others, BESIDE - MARGIN, lang);
    let fits = (1..=FULL).contains(&rows.len()) && rows.iter().all(|r| r.width() <= BESIDE - MARGIN);
    fits.then_some(rows)
}

/// These readings as lines: those of a same part share one while they fit in `width`.
fn rows(chosen: &[&Reading], width: usize, lang: Lang) -> Vec<Row> {
    let mut cards: Vec<u32> = chosen.iter().filter_map(|r| r.gpu).collect();
    cards.sort_unstable();
    cards.dedup();
    let mut rows: Vec<Row> = Vec::new();
    for r in chosen {
        let (label, value) = (label(r, cards.len() > 1, lang), value(r));
        // the last line of that part (it may already have overflowed into a second one)
        if let Some(row) = rows.iter_mut().rev().find(|row| row.label == label && shared(r)) {
            let wide = format!("{label} {} {value}", row.text());
            if text_width(&wide) <= width {
                row.values.push(value);
                continue;
            }
        }
        rows.push(Row { label, values: vec![value] });
    }
    rows
}

/// The first reading of that kind; for the processor, rather the whole than one core.
fn first(all: &[Reading], source: u32) -> Option<&Reading> {
    let of = || all.iter().filter(move |r| r.source == Some(source));
    of().find(|r| core(r).is_none()).or_else(|| of().next())
}

/// Number of the core for "CPU3 usage", `None` for "CPU usage".
fn core(r: &Reading) -> Option<&str> {
    let n = r.name.strip_prefix("CPU")?.split(' ').next()?;
    (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some(n)
}

/// Its unit tells what it is, next to others on the same line.
fn shared(r: &Reading) -> bool {
    part(r).is_some()
}

/// The part it belongs to, for what goes on a common line.
fn part(r: &Reading) -> Option<&'static str> {
    Some(match r.source? {
        GPU_TEMP | GPU_USAGE | GPU_CLOCK | GPU_VOLTAGE | GPU_POWER => "GPU",
        VRAM_TEMP | VRAM_USAGE | VRAM_CLOCK => "VRAM",
        CPU_TEMP | CPU_USAGE | CPU_CLOCK | CPU_POWER => "CPU",
        FPS | FRAME_TIME => "FPS",
        _ => return None,
    })
}

fn label(r: &Reading, several_cards: bool, lang: Lang) -> String {
    match part(r) {
        Some(p @ ("GPU" | "VRAM")) => match r.gpu {
            Some(n) if several_cards => format!("{p}{}", n.saturating_add(1)),
            _ => p.into(),
        },
        Some("CPU") => format!("CPU{}", core(r).unwrap_or_default()),
        Some(p) => p.into(),
        None => match r.source {
            Some(FPS_MIN) => tr(lang, "FPS MIN").into(),
            Some(FPS_AVG) => tr(lang, "FPS MOY").into(),
            Some(FPS_MAX) => tr(lang, "FPS MAX").into(),
            Some(FPS_LOW_1) => "FPS 1%".into(),
            Some(FPS_LOW_01) => "FPS 0.1%".into(),
            Some(RAM_USAGE) => "RAM".into(),
            _ => readable(&r.local_name, &r.name).into(),
        },
    }
}

/// `text`, or `english` when the LCD font has not got its letters (Cyrillic…).
fn readable<'a>(text: &'a str, english: &'a str) -> &'a str {
    if !text.is_empty() && text.chars().all(drawable) { text } else { english }
}

fn value(r: &Reading) -> String {
    let unit = match r.source {
        // said by the label
        Some(FPS | FPS_MIN | FPS_AVG | FPS_MAX | FPS_LOW_1 | FPS_LOW_01) => "",
        _ => readable(&r.local_unit, &r.unit),
    };
    let text = match r.value {
        Some(v) => {
            let n = format!("{v:.*}", r.decimals);
            // no "-0"
            let n = if n.bytes().any(|b| (b'1'..=b'9').contains(&b)) { n.as_str() } else { n.trim_start_matches('-') };
            format!("{n}{unit}")
        }
        None => "-".into(),
    };
    // the same column on every line
    match unit {
        "%" => format!("{text:>4}"),
        "°C" | "°F" => format!("{text:>5}"),
        _ => text,
    }
}

#[cfg(test)]
#[path = "afterburner/tests.rs"]
mod tests;
