//! Checks on a real G13 (G Nexus may stay open: every handle gets its own copy of the reports).
//!
//! ```text
//! g13-lab reports   # every report the G13 declares, and what its feature reports hold (reads only)
//! g13-lab light     # status bits of the input report when the backlight goes black, then back
//! g13-lab timing    # how long a backlight report takes, alone and next to LCD images
//! g13-lab effect    # the engine's breathing effect, off after a minute, menu colour on exit
//! g13-lab pointer   # how regular the moves of the stick's mouse mode are (the real pointer stays put)
//! g13-lab afterburner         # what MSI Afterburner measures, as its LCD applet gets it
//! g13-lab afterburner fake 60 # stand in for it with moving values, for 60 s (no G13 needed)
//! ```

use std::time::{Duration, Instant};

use g13_core::{BacklightReport, G13_PID, G13LcdBuffer, RgbColor};
use g13_daemon::engine::backlight::{Effect, LightConfig};
use g13_daemon::engine::stick_mouse::StickMouse;
use g13_daemon::keycode::{KeyCode, MouseButton};
use g13_daemon::platform::{self, InputInjector, PlatformResult};
#[cfg(windows)]
use g13_daemon::platform::Reading;
use g13_daemon::runtime::{Runtime, RuntimeOptions};
use g13_daemon::usb;
use hidapi::HidDevice;

fn open() -> HidDevice {
    let list = usb::logitech_devices().expect("hidapi");
    let info = list.iter().find(|d| d.product_id() == G13_PID).expect("G13 non branché");
    usb::open(info.path()).expect("ouverture du G13")
}

fn color(dev: &HidDevice) -> Option<RgbColor> {
    let mut b = [0u8; 5];
    b[0] = BacklightReport::REPORT_ID;
    let n = dev.get_feature_report(&mut b).ok()?;
    println!("  feature 0x07 ({n}) : {b:02X?}");
    (n >= 4).then(|| RgbColor::new(b[1], b[2], b[3]))
}

fn bits(dev: &HidDevice, what: &str) {
    let mut b = [0u8; 8];
    b[0] = 1;
    match dev.get_input_report(&mut b) {
        Ok(n) => println!("  {what:<22} ({n}) {b:02X?}"),
        Err(e) => println!("  {what:<22} {e}"),
    }
}

fn set(dev: &HidDevice, c: RgbColor) -> Duration {
    let t = Instant::now();
    dev.send_feature_report(BacklightReport::new(c).as_bytes()).expect("couleur");
    t.elapsed()
}

fn stats(what: &str, mut v: Vec<Duration>) {
    v.sort();
    let at = |p: usize| v[(v.len() - 1) * p / 100].as_secs_f64() * 1000.0;
    println!("  {what:<34} médiane {:.2} ms, 95 % {:.2} ms, max {:.2} ms", at(50), at(95), at(100));
}

/// Notes when the pointer would have moved.
#[derive(Default)]
struct Moves(std::sync::Mutex<Vec<(Instant, i32)>>);

impl InputInjector for Moves {
    fn key(&self, _: KeyCode, _: bool) -> PlatformResult {
        Ok(())
    }
    fn mouse_button(&self, _: MouseButton, _: bool) -> PlatformResult {
        Ok(())
    }
    fn mouse_wheel(&self, _: i32, _: bool) -> PlatformResult {
        Ok(())
    }
    fn mouse_move(&self, dx: i32, _: i32) -> PlatformResult {
        self.0.lock().unwrap().push((Instant::now(), dx));
        Ok(())
    }
}

/// What the G13 says it can do: the reports of its HID descriptor, by kind and id.
fn reports(dev: &HidDevice) {
    let mut d = vec![0u8; hidapi::MAX_REPORT_DESCRIPTOR_SIZE];
    let n = dev.get_report_descriptor(&mut d).expect("descripteur");
    d.truncate(n);
    println!("descripteur ({n} octets) : {d:02X?}");
    // items of the HID descriptor: only the ones that give the size of the reports
    let (mut id, mut size, mut count, mut usage) = (0u32, 0u32, 0u32, Vec::new());
    let mut features = Vec::new();
    let mut i = 0;
    while i < d.len() {
        let len = [0usize, 1, 2, 4][usize::from(d[i] & 3)];
        let v = d[i + 1..(i + 1 + len).min(d.len())].iter().rev().fold(0u32, |a, &b| a << 8 | u32::from(b));
        match d[i] & 0xFC {
            0x84 => id = v,
            0x74 => size = v,
            0x94 => count = v,
            0x08 => usage.push(v),
            k @ (0x80 | 0x90 | 0xB0) => {
                let kind = if k == 0x80 { "entrée" } else if k == 0x90 { "sortie" } else { "feature" };
                println!("  {kind:<8} {id:#04x} : {count} x {size} bits, usage {usage:02X?}");
                if k == 0xB0 && !features.contains(&(id as u8)) {
                    features.push(id as u8);
                }
                usage.clear();
            }
            0xA0 | 0xC0 => usage.clear(),
            _ => {}
        }
        i += 1 + len;
    }
    for id in features {
        let mut b = [0u8; 65];
        b[0] = id;
        match dev.get_feature_report(&mut b) {
            Ok(n) => println!("  feature {id:#04x} contient {:02X?}", &b[..n]),
            Err(e) => println!("  feature {id:#04x} : {e}"),
        }
    }
}

fn afterburner() {
    let t = Instant::now();
    let read = platform::afterburner_readings();
    let took = t.elapsed();
    match read {
        Ok(Some(all)) => {
            println!("{} mesures, lues en {:.3} ms (* = cochée pour l'écran LCD)", all.len(), took.as_secs_f64() * 1000.0);
            for r in all {
                let value = r.value.map_or("-".into(), |v| format!("{v:.*}", r.decimals));
                let id = r.source.map_or("?".into(), |s| format!("{s:#04x}"));
                let gpu = r.gpu.map_or(String::new(), |g| format!(" carte {g}"));
                println!("{} {id:>5}{gpu}  {} / {} : {value} {}", if r.on_lcd { "*" } else { " " }, r.name, r.local_name, r.local_unit);
            }
        }
        Ok(None) => println!("MSI Afterburner n'est pas lancé"),
        Err(e) => println!("{e}"),
    }
}

/// The same shared memory as Afterburner's, for the running G Nexus to show.
#[cfg(windows)]
fn fake_afterburner(length: Duration) {
    use g13_daemon::platform::windows::afterburner::fake;
    let start = Instant::now();
    let values = || {
        let wave = |low: f32, high: f32, period: f32| {
            let phase = start.elapsed().as_secs_f32() / period * std::f32::consts::TAU;
            Some(low + (high - low) * (0.5 - 0.5 * phase.cos()))
        };
        // a game that stutters now and then, and is left for the last 20 s of each 80 s
        let t = start.elapsed().as_secs() % 80;
        let fps = match t {
            60.. => Some(0.0),
            _ if t % 17 >= 15 => Some(30.0),
            _ => wave(108.0, 121.0, 9.0),
        };
        let r = |source, gpu, name: &str, unit: &str, value| Reading {
            source: Some(source),
            gpu,
            name: name.into(),
            local_name: name.into(),
            unit: unit.into(),
            local_unit: unit.into(),
            decimals: 0,
            value,
            on_lcd: false,
        };
        [
            r(0x00, Some(0), "GPU temperature", "°C", wave(39.0, 74.0, 40.0)),
            r(0x30, Some(0), "GPU usage", "%", wave(1.0, 100.0, 15.0)),
            r(0x80, None, "CPU temperature", "°C", wave(38.0, 81.0, 30.0)),
            r(0x90, None, "CPU usage", "%", wave(2.0, 64.0, 11.0)),
            r(0x50, None, "Framerate", "FPS", fps),
            r(0x52, None, "Framerate Min", "FPS", Some(30.0)),
            r(0x53, None, "Framerate Avg", "FPS", Some(112.0)),
        ]
    };
    let mut shared = match fake::Shared::new(fake::bytes(&values()).len()) {
        Ok(s) => s,
        Err(e) => return println!("{e}"),
    };
    println!("fausses mesures partagées pendant {} s", length.as_secs());
    while start.elapsed() < length {
        shared.write(&fake::bytes(&values()));
        std::thread::sleep(Duration::from_millis(500));
    }
}

#[cfg(not(windows))]
fn fake_afterburner(_: Duration) {
    println!("Windows seulement");
}

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    if cmd == "afterburner" {
        return match std::env::args().nth(2).as_deref() {
            Some("fake") => {
                fake_afterburner(Duration::from_secs(std::env::args().nth(3).and_then(|s| s.parse().ok()).unwrap_or(60)))
            }
            _ => afterburner(),
        };
    }
    let dev = open();
    let before = color(&dev).unwrap_or(RgbColor::WHITE);
    match cmd.as_str() {
        "reports" => reports(&dev),
        "light" => {
            bits(&dev, "au repos");
            for (what, c) in [("noir", RgbColor::BLACK), ("couleur d'avant", before), ("1,1,1", RgbColor::new(1, 1, 1))] {
                set(&dev, c);
                std::thread::sleep(Duration::from_millis(400));
                bits(&dev, what);
                color(&dev);
            }
        }
        "timing" => {
            let run = |n: usize| -> Vec<Duration> {
                (0..n)
                    .map(|i| {
                        let v = if i % 2 == 0 { 254 } else { 255 };
                        let scale = |x: u8| (u16::from(x) * v / 255) as u8;
                        let d = set(&dev, RgbColor::new(scale(before.r), scale(before.g), scale(before.b)));
                        std::thread::sleep(Duration::from_millis(30));
                        d
                    })
                    .collect()
            };
            stats("couleur seule", run(150));
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let st = stop.clone();
            let lcd = std::thread::spawn(move || {
                let dev = open();
                let fb = G13LcdBuffer::new();
                let mut v = Vec::new();
                while !st.load(std::sync::atomic::Ordering::Relaxed) {
                    let t = Instant::now();
                    dev.write(fb.as_report()).expect("LCD");
                    v.push(t.elapsed());
                }
                v
            });
            stats("couleur pendant des images LCD", run(100));
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            stats("image LCD", lcd.join().unwrap());
        }
        "effect" => {
            let dir = std::env::temp_dir().join(format!("g13-lab-{}", std::process::id()));
            let opts = RuntimeOptions {
                dry_run: true,
                profiles_dir: Some(dir.join("profiles")),
                auto_switch: false,
                mouse: false,
                headset: false,
                backlight: LightConfig { effect: Effect::Breathing, breathing_ms: 2_000, idle_minutes: 1, ..LightConfig::default() },
                ..RuntimeOptions::default()
            };
            let (mut rt, _ui) = Runtime::start(opts).expect("moteur");
            let start = Instant::now();
            let mut last = None;
            let mut changes = 0;
            let mut lines = 0;
            while start.elapsed() < Duration::from_millis(62_500) {
                let mut b = [0u8; 5];
                b[0] = BacklightReport::REPORT_ID;
                dev.get_feature_report(&mut b).expect("lecture de la couleur");
                let c = (b[1], b[2], b[3]);
                if last != Some(c) {
                    changes += 1;
                    if start.elapsed() < Duration::from_millis(2_200) || start.elapsed() > Duration::from_secs(60) {
                        lines += 1;
                        if lines % 8 == 0 || c == (0, 0, 0) {
                            println!("  {:>6} ms  {c:?}", start.elapsed().as_millis());
                        }
                    }
                    last = Some(c);
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            println!("  {changes} couleurs différentes ; à la fin {last:?}");
            let t = Instant::now();
            rt.stop();
            println!("  arrêt en {:?}, couleur laissée :", t.elapsed());
            color(&dev);
            let _ = std::fs::remove_dir_all(dir);
        }
        "pointer" => {
            let moves = std::sync::Arc::new(Moves::default());
            let mut m = StickMouse::new(moves.clone());
            let start = Instant::now();
            m.set((1000.0, 0.0));
            std::thread::sleep(Duration::from_secs(5));
            m.set((0.0, 0.0));
            let took = start.elapsed().as_secs_f64();
            drop(m);
            let v = moves.0.lock().unwrap();
            println!("  premier mouvement après {:.1} ms", (v[0].0 - start).as_secs_f64() * 1000.0);
            stats("entre deux mouvements", v.windows(2).map(|w| w[1].0 - w[0].0).collect());
            println!("  {} px en {took:.2} s (1000 px/s demandés)", v.iter().map(|m| m.1).sum::<i32>());
        }
        _ => eprintln!("g13-lab light | timing | effect | pointer"),
    }
    set(&dev, before);
}
