//! Checks on a real G13 (G Nexus may stay open: every handle gets its own copy of the reports).
//!
//! ```text
//! g13-lab light     # status bits of the input report when the backlight goes black, then back
//! g13-lab timing    # how long a backlight report takes, alone and next to LCD images
//! g13-lab effect    # the engine's breathing effect, off after a minute, menu colour on exit
//! ```

use std::time::{Duration, Instant};

use g13_core::{BacklightReport, G13_PID, G13LcdBuffer, RgbColor};
use g13_daemon::engine::backlight::{Effect, LightConfig};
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

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    let dev = open();
    let before = color(&dev).unwrap_or(RgbColor::WHITE);
    match cmd.as_str() {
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
        _ => eprintln!("g13-lab light | timing | effect"),
    }
    set(&dev, before);
}
