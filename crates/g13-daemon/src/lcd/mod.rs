//! LCD applets: what the G13's 160×43 screen shows.
//!
//! ```text
//!  engine thread ── LcdManager::tick (every engine tick, renders at ≤ 4 Hz)
//!                     ├─ BD (round button): next applet
//!                     │    Profil → Profils → Média → Horloge → Système
//!                     ├─ L1–L4: keys of the current applet (labels at the bottom)
//!                     ├─ banner (1.5 s) on applet / profile / menu change
//!                     └─ Engine::draw_lcd ─▶ DeviceCommand::DrawLcd + UiEvent::LcdFrame
//!  thread "g13-media" ── MediaProvider: now playing (1×/s while the media
//!                        applet is shown) + transport commands from L1–L3
//! ```
//!
//! Like Logitech Gaming Software. Frames are only sent when they change.

pub mod afterburner;
pub mod applets;
pub mod i18n;
pub mod lua;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use chrono::{DateTime, Local};
use g13_core::{G13Key, G13LcdBuffer, LCD_WIDTH};
use sysinfo::{MemoryRefreshKind, System};

use crate::engine::{Engine, UiEvent};
use crate::platform::{self, MediaCommand, MediaInfo, PlatformResult, PlaybackStatus, Reading};
use crate::profiles::ProfileManager;

/// Render period (clock seconds, scrolling titles).
pub const FRAME: Duration = Duration::from_millis(250);
/// How long the "profile / menu changed" banner stays.
pub const BANNER: Duration = Duration::from_millis(1500);

/// How often MSI Afterburner's measurements are read (it renews them every second by default).
const READINGS: Duration = Duration::from_millis(500);

/// One entry of the profile list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileItem {
    pub id: String,
    pub name: String,
}

/// Everything an applet may show.
pub struct LcdContext<'a> {
    pub profile_name: &'a str,
    pub profile_default: bool,
    pub bank: &'static str,
    /// Executable in the foreground (the game), if known.
    pub game: Option<&'a str>,
    /// `game` is associated with the active profile (it selected it).
    pub game_matched: bool,
    /// Profile pinned everywhere (LCD choice or "Tester partout"), if any.
    pub pinned: Option<&'a str>,
    pub active_id: &'a str,
    /// All profiles, in display order.
    pub profiles: Vec<ProfileItem>,
    pub now: DateTime<Local>,
    /// Now playing, with the position extrapolated while playing.
    pub media: Option<MediaInfo>,
    pub sys: SysStats,
    /// Mouse battery (percent, charging) while a mouse is connected.
    pub mouse_battery: Option<(u8, bool)>,
    /// What MSI Afterburner measures (`None`: not running), read for its applet only.
    pub readings: Readings,
    /// Increases at every rendered frame (scrolling).
    pub frame: u64,
    /// Language of the texts (that of the GUI).
    pub lang: i18n::Lang,
    /// Monotonic "now" (stopwatch, timer).
    pub mono: Instant,
}

/// See [`platform::afterburner_readings`]; shared, not copied at every frame.
pub type Readings = Arc<PlatformResult<Option<Vec<Reading>>>>;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SysStats {
    /// 0–100.
    pub cpu: f32,
    pub mem_used: u64,
    pub mem_total: u64,
}

/// What an applet asks the manager to do after a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LcdAction {
    None,
    /// Pin this profile everywhere, or `None` = automatic switching.
    Pin(Option<String>),
    Media(MediaCommand),
    /// Show another applet (index in the cycle).
    Goto(usize),
}

pub trait Applet: Send {
    /// Stable identifier, used in the settings (`"clock"`, `"timer"`, `"lua:<file>"`…).
    fn id(&self) -> &str;
    /// Name shown in the banner when the applet is selected (French, see `i18n`).
    fn title(&self) -> &'static str;
    /// The name in `lang` (built-ins: [`Self::title`] translated).
    fn label(&self, lang: i18n::Lang) -> String {
        i18n::tr(lang, self.title()).to_string()
    }
    /// The L1–L4 labels in the context's language (built-ins: [`Self::keys`] translated).
    fn key_labels(&mut self, ctx: &LcdContext<'_>) -> [String; 4] {
        self.keys().map(|k| i18n::tr(ctx.lang, k).to_string())
    }
    /// Why the applet cannot run (a Lua script with an error), if so.
    fn error(&self) -> Option<&str> {
        None
    }
    /// Called at every tick, shown or not: `true` asks to be put on screen now
    /// (the timer reaching zero).
    fn alarm(&mut self, _now: Instant) -> bool {
        false
    }
    /// Labels of L1–L4 drawn at the bottom of the screen ("" = unused).
    fn keys(&self) -> [&'static str; 4] {
        [""; 4]
    }
    /// The applet became visible.
    fn on_show(&mut self, _ctx: &LcdContext<'_>) {}
    /// L1–L4 (`index` 0–3) pressed while the applet is shown.
    fn on_key(&mut self, _index: usize, _ctx: &LcdContext<'_>) -> LcdAction {
        LcdAction::None
    }
    /// Needs "now playing" data (the media thread only works for it).
    fn wants_media(&self) -> bool {
        false
    }
    /// Needs [`LcdContext::readings`] (read only while it is shown).
    fn wants_readings(&self) -> bool {
        false
    }
    /// Only shown once the user has chosen it in the settings: of no use to those who
    /// have not got the program it goes with.
    fn on_request(&self) -> bool {
        false
    }
    fn render(&mut self, lcd: &mut G13LcdBuffer, ctx: &LcdContext<'_>);
}

/// Shared slot filled by the media thread: info + when it was read.
type MediaSlot = Arc<Mutex<Option<(MediaInfo, Instant)>>>;

pub struct LcdManager {
    applets: Vec<Box<dyn Applet>>,
    current: usize,
    events: Receiver<UiEvent>,
    last: Option<G13LcdBuffer>,
    next: Instant,
    frame: u64,
    banner: Option<(String, Instant)>,
    media: MediaSlot,
    media_wanted: Arc<AtomicBool>,
    media_cmd: Sender<MediaCommand>,
    sys: System,
    sys_stats: SysStats,
    sys_next: Instant,
    readings: Readings,
    readings_next: Instant,
    mouse_battery: Option<(u8, bool)>,
    lang: i18n::LangCell,
    /// Indices of the applets BD cycles through, in order.
    order: Vec<usize>,
    /// The ids that order came from (kept to apply it again after a reload).
    order_ids: Vec<String>,
    control: LcdApplets,
    /// Folder of the users' Lua applets (`None`: built-ins only).
    scripts_dir: Option<PathBuf>,
}

/// One applet, as the settings list it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AppletInfo {
    pub id: String,
    /// In the LCD's language.
    pub title: String,
    /// A user's Lua script (not a built-in applet).
    pub script: bool,
    /// Left out until the user chooses it ([`Applet::on_request`]).
    pub on_request: bool,
    /// Why the script does not run.
    pub error: Option<String>,
}

#[derive(Debug, Default)]
struct Shared {
    order: Option<Vec<String>>,
    reload: bool,
    list: Vec<AppletInfo>,
}

/// Talks to the LCD manager from any thread (the GUI's settings): which
/// applets BD shows and in which order (ids of [`Applet::id`]; unknown ids are
/// ignored, none at all = the default ones), reloading the Lua scripts, and the
/// list of applets. Requests are applied at the next tick.
#[derive(Debug, Clone, Default)]
pub struct LcdApplets(Arc<Mutex<Shared>>);

impl LcdApplets {
    pub fn set_order(&self, ids: Vec<String>) {
        self.0.lock().unwrap().order = Some(ids);
    }

    /// Read the scripts folder again (added, changed or removed scripts).
    pub fn reload(&self) {
        self.0.lock().unwrap().reload = true;
    }

    /// Every applet: the built-ins, then the scripts (with their errors).
    pub fn list(&self) -> Vec<AppletInfo> {
        self.0.lock().unwrap().list.clone()
    }
}

/// Every built-in applet, in the default order, titles in `lang`.
pub fn built_in(lang: i18n::Lang) -> Vec<AppletInfo> {
    applets::all().iter().map(|a| info(a.as_ref(), lang)).collect()
}

fn info(a: &dyn Applet, lang: i18n::Lang) -> AppletInfo {
    AppletInfo {
        id: a.id().to_string(),
        title: a.label(lang),
        script: a.id().starts_with("lua:"),
        on_request: a.on_request(),
        error: a.error().map(str::to_string),
    }
}

/// The built-in applets, then one per script of `dir`.
fn load_applets(dir: Option<&Path>) -> Vec<Box<dyn Applet>> {
    let mut all = applets::all();
    all.extend(scripts(dir));
    all
}

fn scripts(dir: Option<&Path>) -> Vec<Box<dyn Applet>> {
    let files = dir.map(lua::scripts_in).unwrap_or_default();
    files.iter().map(|f| Box::new(lua::LuaApplet::load(f)) as Box<dyn Applet>).collect()
}

/// `ids` as indices into `applets` (unknown and repeated ids dropped; when none is left,
/// all but those shown on request).
fn resolve_order(applets: &[Box<dyn Applet>], ids: &[String]) -> Vec<usize> {
    let mut order: Vec<usize> = Vec::new();
    for id in ids {
        if let Some(i) = applets.iter().position(|a| a.id() == id)
            && !order.contains(&i)
        {
            order.push(i);
        }
    }
    if order.is_empty() { (0..applets.len()).filter(|&i| !applets[i].on_request()).collect() } else { order }
}

impl LcdManager {
    /// `events` must be a fresh [`Engine::subscribe`] receiver; `scripts_dir`
    /// holds the users' Lua applets (`<config>/applets`).
    pub fn new(events: Receiver<UiEvent>, scripts_dir: Option<PathBuf>) -> Self {
        let media: MediaSlot = Arc::new(Mutex::new(None));
        let media_wanted = Arc::new(AtomicBool::new(false));
        let (media_cmd, cmd_rx) = channel();
        spawn_media_thread(media.clone(), media_wanted.clone(), cmd_rx);
        let now = Instant::now();
        let applets = load_applets(scripts_dir.as_deref());
        let order = resolve_order(&applets, &[]);
        let me = Self {
            applets,
            order,
            order_ids: Vec::new(),
            control: LcdApplets::default(),
            scripts_dir,
            current: 0,
            events,
            last: None,
            next: now,
            frame: 0,
            banner: None,
            media,
            media_wanted,
            media_cmd,
            sys: System::new(),
            sys_stats: SysStats::default(),
            sys_next: now,
            readings: Arc::new(Ok(None)),
            readings_next: now,
            mouse_battery: None,
            lang: i18n::LangCell::default(),
        };
        me.publish_list();
        me
    }

    /// Update the list the settings show.
    fn publish_list(&self) {
        let lang = self.lang.get();
        let list = self.applets.iter().map(|a| info(a.as_ref(), lang)).collect();
        self.control.0.lock().unwrap().list = list;
    }

    /// Language of the LCD texts; set from any thread, used from the next frame.
    pub fn language(&self) -> i18n::LangCell {
        self.lang.clone()
    }

    /// Which applets BD shows and in which order, reloading the scripts, the list.
    pub fn applets_control(&self) -> LcdApplets {
        self.control.clone()
    }

    /// The applet after the current one in the user's order (the first one when
    /// the current applet is not in it, e.g. the profile list reached by L3).
    fn next_applet(&self) -> usize {
        match self.order.iter().position(|&i| i == self.current) {
            Some(p) => self.order[(p + 1) % self.order.len()],
            None => self.order[0],
        }
    }

    pub fn current_applet(&self) -> usize {
        self.current
    }

    fn context<'a>(&self, engine: &Engine, profiles: &'a ProfileManager) -> LcdContext<'a> {
        let active = profiles.active_id();
        let store = profiles.store();
        let entry = store.get(active);
        let game = profiles.foreground_exe();
        let game_matched = match (entry, game) {
            (Some(e), Some(g)) => {
                let app = platform::ForegroundApp { process_name: g.to_string(), ..Default::default() };
                e.doc.rules.iter().any(|r| r.matches(&app))
            }
            _ => false,
        };
        LcdContext {
            profile_name: entry.map_or(active, |e| e.doc.profile.name.as_str()),
            profile_default: entry.is_some_and(|e| e.doc.is_default),
            bank: engine.active_bank_name(),
            game,
            game_matched,
            pinned: profiles.pinned(),
            active_id: active,
            profiles: store
                .ordered()
                .into_iter()
                .map(|e| ProfileItem { id: e.id.clone(), name: e.doc.profile.name.clone() })
                .collect(),
            now: Local::now(),
            media: current_media(&self.media),
            sys: self.sys_stats,
            mouse_battery: self.mouse_battery,
            readings: self.readings.clone(),
            frame: self.frame,
            lang: self.lang.get(),
            mono: Instant::now(),
        }
    }

    fn show(&mut self, index: usize, ctx: &LcdContext<'_>) {
        self.current = index % self.applets.len();
        self.applets[self.current].on_show(ctx);
        let title = self.applets[self.current].label(ctx.lang);
        self.banner = Some((title.to_uppercase(), Instant::now()));
    }

    /// Call on the engine thread at every tick.
    pub fn tick(&mut self, engine: &mut Engine, profiles: &mut ProfileManager) {
        let mut redraw = false;
        // requests from the settings: scripts to read again, new choice of applets
        let (ids, reload) = {
            let mut c = self.control.0.lock().unwrap();
            (c.order.take(), std::mem::take(&mut c.reload))
        };
        if reload {
            // the built-ins keep their state (a running stopwatch…), the scripts start over
            let on_script = self.current >= applets::all().len();
            self.applets.truncate(applets::all().len());
            self.applets.extend(scripts(self.scripts_dir.as_deref()));
            if on_script {
                self.current = usize::MAX; // shown again below, from the new order
            }
        }
        if ids.is_some() || reload {
            if let Some(ids) = ids {
                self.order_ids = ids;
            }
            self.order = resolve_order(&self.applets, &self.order_ids);
            if !self.order.contains(&self.current) {
                let ctx = self.context(engine, profiles);
                self.show(self.order[0], &ctx);
            }
            self.publish_list();
            redraw = true;
        }
        // a timer reaching zero comes on screen, even when hidden from the cycle
        let now = Instant::now();
        if let Some(i) = (0..self.applets.len()).find(|&i| self.applets[i].alarm(now)) {
            let ctx = self.context(engine, profiles);
            self.show(i, &ctx);
            redraw = true;
        }
        let mut actions = Vec::new();
        let events: Vec<UiEvent> = self.events.try_iter().collect();
        if !events.is_empty() {
            let ctx = self.context(engine, profiles);
            for ev in events {
                match ev {
                    UiEvent::LcdButton { key: G13Key::Light, pressed: true } => {
                        self.show(self.next_applet(), &ctx);
                        redraw = true;
                    }
                    UiEvent::LcdButton { key, pressed: true } => {
                        let i = match key {
                            G13Key::L1 => 0,
                            G13Key::L2 => 1,
                            G13Key::L3 => 2,
                            _ => 3,
                        };
                        actions.push(self.applets[self.current].on_key(i, &ctx));
                        redraw = true;
                    }
                    UiEvent::BankChanged(b) => {
                        self.banner = Some((format!("MENU {b:?}"), Instant::now()));
                        redraw = true;
                    }
                    UiEvent::ActiveProfile(id) => {
                        let name = profiles.store().profile(&id).map_or(id.clone(), |p| p.name.clone());
                        self.banner = Some((name.to_uppercase(), Instant::now()));
                        redraw = true;
                    }
                    UiEvent::Mouse(st) => {
                        let b = st.connected.then_some(st.battery).flatten().map(|p| (p, st.charging));
                        redraw |= b != self.mouse_battery;
                        self.mouse_battery = b;
                    }
                    // re-send the image after a (re)connection
                    UiEvent::Connected(true) => {
                        self.last = None;
                        redraw = true;
                    }
                    _ => {}
                }
            }
        }
        for action in actions {
            match action {
                LcdAction::None => {}
                LcdAction::Pin(id) => {
                    if id.is_none() {
                        self.banner = Some(("AUTO".into(), Instant::now()));
                    }
                    profiles.set_pinned(id.clone());
                    engine.emit(UiEvent::Pinned(id));
                }
                LcdAction::Media(cmd) => {
                    let _ = self.media_cmd.send(cmd);
                }
                LcdAction::Goto(i) => {
                    let ctx = self.context(engine, profiles);
                    self.show(i, &ctx);
                }
            }
        }
        // the media thread only works while its applet is on screen
        self.media_wanted.store(self.applets[self.current].wants_media(), Ordering::Relaxed);

        let now = Instant::now();
        if !redraw && now < self.next {
            return;
        }
        self.next = now + FRAME;
        self.frame += 1;
        // measured for the System applet and for the scripts (`ctx.cpu`, `ctx.ram`)
        let id = self.applets[self.current].id();
        if (id == "system" || id.starts_with("lua:")) && now >= self.sys_next {
            self.sys_next = now + Duration::from_secs(1);
            self.sys.refresh_cpu_usage();
            self.sys.refresh_memory_specifics(MemoryRefreshKind::nothing().with_ram());
            self.sys_stats = SysStats {
                cpu: self.sys.global_cpu_usage(),
                mem_used: self.sys.used_memory(),
                mem_total: self.sys.total_memory(),
            };
        }
        if self.applets[self.current].wants_readings() && now >= self.readings_next {
            self.readings_next = now + READINGS;
            let read = platform::afterburner_readings();
            if let Err(e) = &read
                && *self.readings != read
            {
                log::warn!("MSI Afterburner: {e}");
            }
            self.readings = Arc::new(read);
        }

        let ctx = self.context(engine, profiles);
        let mut lcd = G13LcdBuffer::new();
        let applet = &mut self.applets[self.current];
        applet.render(&mut lcd, &ctx);
        let keys = applet.key_labels(&ctx);
        applets::softkeys(&mut lcd, keys.each_ref().map(String::as_str));
        if let Some((text, since)) = &self.banner {
            if since.elapsed() < BANNER {
                draw_banner(&mut lcd, text);
            } else {
                self.banner = None;
            }
        }
        if self.last.as_ref() != Some(&lcd) {
            engine.draw_lcd(&lcd);
            self.last = Some(lcd);
        }
    }
}

/// Inverted box across the middle of the screen.
fn draw_banner(lcd: &mut G13LcdBuffer, text: &str) {
    let scale = if G13LcdBuffer::text_width(text, 2) <= LCD_WIDTH - 8 { 2 } else { 1 };
    let h = 7 * scale + 8;
    let y = (43 - h) / 2;
    lcd.fill_rect(0, y, LCD_WIDTH, h, false);
    let w = G13LcdBuffer::text_width(text, scale).min(LCD_WIDTH - 4);
    lcd.draw_text_scaled((LCD_WIDTH - w) / 2, y + 4, text, scale);
    lcd.invert_rect(0, y, LCD_WIDTH, h);
}

/// Latest media info, its position moved forward while playing.
fn current_media(slot: &MediaSlot) -> Option<MediaInfo> {
    let (mut info, read_at) = slot.lock().unwrap().clone()?;
    if info.status == PlaybackStatus::Playing
        && let Some(p) = info.position_s.as_mut()
    {
        *p += read_at.elapsed().as_secs_f64();
        if let Some(d) = info.duration_s {
            *p = p.min(d);
        }
    }
    Some(info)
}

fn spawn_media_thread(slot: MediaSlot, wanted: Arc<AtomicBool>, commands: Receiver<MediaCommand>) {
    let r = thread::Builder::new().name("g13-media".into()).spawn(move || {
        let mut provider = platform::default_media_provider();
        loop {
            if wanted.load(Ordering::Relaxed) {
                let info = match provider.now_playing() {
                    Ok(i) => i,
                    Err(e) => {
                        log::debug!("now playing: {e}");
                        None
                    }
                };
                *slot.lock().unwrap() = info.map(|i| (i, Instant::now()));
            }
            // wait a second, or less when L1–L3 sends a command
            match commands.recv_timeout(Duration::from_secs(1)) {
                Ok(cmd) => {
                    if let Err(e) = provider.send(cmd) {
                        log::warn!("media command: {e}");
                    }
                    thread::sleep(Duration::from_millis(250)); // let the player update
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    if let Err(e) = r {
        log::warn!("no media thread: {e}");
    }
}

/// What the applets' tests draw from.
#[cfg(test)]
fn test_context<'a>() -> LcdContext<'a> {
    use chrono::TimeZone;
    LcdContext {
        profile_name: "WARDOGS",
        profile_default: false,
        bank: "M2",
        game: Some("wardogs.exe"),
        game_matched: true,
        pinned: None,
        active_id: "wardogs",
        profiles: vec![
            ProfileItem { id: "demo".into(), name: "Default".into() },
            ProfileItem { id: "wardogs".into(), name: "WARDOGS".into() },
            ProfileItem { id: "fps".into(), name: "FPS".into() },
        ],
        now: Local.with_ymd_and_hms(2026, 10, 16, 21, 47, 5).unwrap(),
        media: None,
        sys: SysStats { cpu: 42.0, mem_used: 8 << 30, mem_total: 32 << 30 },
        mouse_battery: Some((93, true)),
        readings: Arc::new(Ok(None)),
        frame: 0,
        lang: i18n::Lang::Fr,
        mono: Instant::now(),
    }
}

#[cfg(test)]
mod order_tests {
    use super::*;

    #[test]
    fn applet_order_from_settings() {
        let all = applets::all();
        let ids = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let known: Vec<String> = built_in(i18n::Lang::Fr).into_iter().map(|a| a.id).collect();
        assert_eq!(known[..7], ["profile", "profiles", "media", "clock", "stopwatch", "timer", "system"]);
        assert_eq!(known.get(7).map(String::as_str), cfg!(windows).then_some("afterburner"));
        // chosen order, unknown and repeated ids dropped
        assert_eq!(resolve_order(&all, &ids(&["timer", "nope", "clock", "timer"])), [5, 3]);
        // nothing usable: every applet but those shown on request
        assert_eq!(resolve_order(&all, &ids(&["nope"])), (0..7).collect::<Vec<_>>());
        assert_eq!(resolve_order(&all, &[]), (0..7).collect::<Vec<_>>());
        if platform::AFTERBURNER {
            assert_eq!(resolve_order(&all, &ids(&["afterburner", "clock"])), [7, 3]);
        }
    }

    /// From another program's shared memory to the image sent to the G13.
    #[cfg(windows)]
    #[test]
    fn afterburner_reaches_the_screen_once_chosen() {
        use crate::platform::mock::RecordingInjector;
        use crate::platform::windows::afterburner::fake;
        use crate::profiles::ProfileStore;
        let gpu = |value| Reading {
            source: Some(0),
            gpu: Some(0),
            name: "GPU temperature".into(),
            local_name: "Température GPU".into(),
            unit: "°C".into(),
            local_unit: "°C".into(),
            decimals: 0,
            value: Some(value),
            on_lcd: true,
        };
        let mut profiles = ProfileManager::new(ProfileStore::builtin(), None);
        let (tx, _dev) = channel();
        let mut engine = Engine::new(Arc::new(RecordingInjector::new()), tx, Default::default());
        let mut lcd = LcdManager::new(engine.subscribe(), None);
        lcd.tick(&mut engine, &mut profiles);
        assert_eq!(lcd.applets[lcd.current].id(), "profile");
        let Ok(mut shared) = fake::Shared::new(fake::bytes(&[gpu(39.0)]).len()) else {
            return; // the real one is running here
        };
        shared.write(&fake::bytes(&[gpu(39.0)]));
        lcd.applets_control().set_order(vec!["afterburner".into()]);
        lcd.tick(&mut engine, &mut profiles);
        assert_eq!(lcd.applets[lcd.current].id(), "afterburner");
        assert_eq!(*lcd.readings, Ok(Some(vec![gpu(39.0)])));
        // the values change, then Afterburner is closed
        let mut next = |lcd: &mut LcdManager| {
            lcd.banner = None;
            (lcd.next, lcd.readings_next) = (Instant::now(), Instant::now());
            lcd.tick(&mut engine, &mut profiles);
            lcd.last.expect("an image")
        };
        let first = next(&mut lcd);
        shared.write(&fake::bytes(&[gpu(74.0)]));
        let second = next(&mut lcd);
        drop(shared);
        let closed = next(&mut lcd);
        assert_eq!(*lcd.readings, Ok(None));
        assert!(first != second && second != closed);
    }
}
