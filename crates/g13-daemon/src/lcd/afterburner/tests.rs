use std::sync::Arc;

use super::*;
use crate::lcd::test_context;

fn reading(source: u32, name: &str, unit: &str, value: f32) -> Reading {
    Reading {
        source: Some(source),
        gpu: None,
        name: name.into(),
        local_name: name.into(),
        unit: unit.into(),
        local_unit: unit.into(),
        decimals: 0,
        value: Some(value),
        on_lcd: false,
    }
}

fn gpu(n: u32, r: Reading) -> Reading {
    Reading { gpu: Some(n), ..r }
}

/// What Afterburner lists on a computer with two cards.
fn sample() -> Vec<Reading> {
    vec![
        gpu(0, reading(GPU_TEMP, "GPU1 temperature", "°C", 39.0)),
        gpu(0, reading(GPU_USAGE, "GPU1 usage", "%", 1.0)),
        gpu(0, reading(VRAM_USAGE, "GPU1 memory usage", "MB", 8123.0)),
        gpu(0, reading(GPU_CLOCK, "GPU1 core clock", "MHz", 2505.0)),
        gpu(0, reading(GPU_POWER, "GPU1 power", "W", 312.0)),
        gpu(1, reading(GPU_TEMP, "GPU2 temperature", "°C", 45.0)),
        gpu(1, reading(GPU_USAGE, "GPU2 usage", "%", 0.0)),
        reading(CPU_TEMP, "CPU1 temperature", "°C", 51.0),
        reading(CPU_TEMP, "CPU temperature", "°C", 38.0),
        reading(CPU_USAGE, "CPU1 usage", "%", 77.0),
        reading(CPU_USAGE, "CPU usage", "%", 2.0),
        reading(RAM_USAGE, "RAM usage", "MB", 12288.0),
        reading(FPS, "Framerate", "FPS", 144.0),
        reading(FRAME_TIME, "Frametime", "ms", 6.9),
        reading(FPS_MIN, "Framerate Min", "FPS", 97.0),
        reading(FPS_AVG, "Framerate Avg", "FPS", 131.0),
    ]
}

/// The sample with the sources at these places ticked for the LCD.
fn ticked(places: &[usize]) -> Vec<Reading> {
    let mut all = sample();
    for &i in places {
        all[i].on_lcd = true;
    }
    all
}

fn lines(all: &[Reading], lang: Lang) -> Vec<String> {
    rows(all, lang).iter().map(|r| format!("{}|{}", r.label, r.text())).collect()
}

fn draw(a: &mut Afterburner, readings: PlatformResult<Option<Vec<Reading>>>) -> G13LcdBuffer {
    let mut lcd = G13LcdBuffer::new();
    a.render(&mut lcd, &LcdContext { readings: Arc::new(readings), ..test_context() });
    lcd
}

#[test]
fn the_usual_lines_when_nothing_is_ticked() {
    assert_eq!(lines(&sample(), Lang::Fr), ["GPU| 39°C   1%", "CPU| 38°C   2%", "FPS|144", "FPS MIN|97", "FPS MOY|131"]);
    assert_eq!(lines(&sample(), Lang::En)[4], "FPS AVG|131");
    // only the cores are measured, no frame rate
    let cores: Vec<_> = sample().into_iter().filter(|r| r.name.starts_with("CPU1")).collect();
    assert_eq!(lines(&cores, Lang::Fr), ["CPU1| 51°C  77%"]);
    assert_eq!(lines(&[], Lang::Fr), [""; 0]);
}

#[test]
fn what_is_ticked_in_afterburner() {
    // in its order, each part on its line
    assert_eq!(lines(&ticked(&[12, 7, 8, 9]), Lang::Fr), ["CPU1| 51°C  77%", "CPU| 38°C", "FPS|144"]);
    // two cards: numbered
    assert_eq!(lines(&ticked(&[0, 1, 2, 5, 6]), Lang::Fr), ["GPU1| 39°C   1%", "VRAM1|8123MB", "GPU2| 45°C   0%"]);
    // all of one card fits on a line; one more value starts another
    assert_eq!(lines(&ticked(&[0, 1, 3, 4]), Lang::Fr), ["GPU| 39°C   1% 2505MHz", "GPU|312W"]);
    let mut all = ticked(&[0, 1, 3]);
    all.push(Reading { on_lcd: true, decimals: 3, ..gpu(0, reading(GPU_VOLTAGE, "GPU1 voltage", "V", 1.025)) });
    all.push(Reading { on_lcd: true, ..gpu(0, reading(GPU_POWER, "GPU1 power", "W", 300.0)) });
    assert_eq!(lines(&all, Lang::Fr)[1], "GPU|1.025V 300W", "goes on with the last line of that part");
    assert_eq!(lines(&ticked(&[11, 13]), Lang::Fr), ["RAM|12288MB", "FPS|7ms"]);
}

#[test]
fn other_sources_keep_their_name() {
    let mut r = Reading { on_lcd: true, ..reading(0x10, "Fan speed", "%", 42.0) };
    r.local_name = "Vitesse ventilateur".into();
    let mut plugin = Reading { source: None, ..r.clone() };
    plugin.name = "Water".into();
    plugin.local_name = "Вода".into();
    plugin.local_unit = "об/мин".into();
    plugin.unit = "RPM".into();
    assert_eq!(lines(&[r.clone(), plugin], Lang::Fr), ["Vitesse ventilateur| 42%", "Water|42RPM"]);
    // two of the same name are not mixed up
    assert_eq!(lines(&[r.clone(), r], Lang::Fr).len(), 2);
}

#[test]
fn values() {
    let r = |v: f32, decimals| value(&Reading { decimals, ..reading(0x10, "x", "V", v) });
    assert_eq!([r(1.0254, 3), r(-0.2, 0), r(-1.6, 0), r(0.0, 1)], ["1.025V", "0V", "-2V", "0.0V"]);
    // no game: no frame rate
    let idle = Reading { value: None, ..reading(FPS, "Framerate", "FPS", 0.0) };
    assert_eq!(value(&idle), "-");
    assert_eq!(value(&Reading { value: None, ..reading(GPU_USAGE, "GPU usage", "%", 0.0) }), "   -");
}

#[test]
fn pages_when_there_are_many_lines() {
    let mut a = Afterburner::default();
    draw(&mut a, Ok(Some(sample())));
    assert_eq!(a.keys(), [""; 4], "five lines fit without keys");
    let all = ticked(&(0..16).collect::<Vec<_>>());
    let n = rows(&all, Lang::Fr).len();
    assert!(n > 2 * PAGE, "{n}");
    let first = draw(&mut a, Ok(Some(all.clone())));
    assert_eq!(a.keys(), ["HAUT", "BAS", "", ""]);
    let ctx = test_context();
    a.on_key(1, &ctx);
    let second = draw(&mut a, Ok(Some(all.clone())));
    assert_ne!(first, second);
    a.on_key(0, &ctx);
    a.on_key(0, &ctx); // up from the first page: the last one
    assert_eq!(a.page, n.div_ceil(PAGE) - 1);
    draw(&mut a, Ok(Some(all)));
    // fewer lines meanwhile: back on a page that exists
    assert_eq!(draw(&mut a, Ok(Some(sample()))), draw(&mut Afterburner::default(), Ok(Some(sample()))));
    a.on_key(0, &ctx);
    a.on_key(1, &ctx);
    assert_eq!(a.page, 0);
}

#[test]
fn says_why_there_is_nothing() {
    let mut a = Afterburner::default();
    let none = draw(&mut a, Ok(None));
    let empty = draw(&mut a, Ok(Some(Vec::new())));
    let failed = draw(&mut a, Err(PlatformError::Os("accès refusé".into())));
    assert!(none != empty && empty != failed && none != failed);
    for lang in ["fr", "en", "de", "it", "es"].map(|c| Lang::from_code(c).unwrap()) {
        for r in [Ok(None), Ok(Some(Vec::new())), Err(PlatformError::Os("x".into())), Err(PlatformError::Unsupported("x"))] {
            let text = tr(lang, why_nothing(&r));
            assert!(text_width(text) <= LCD_WIDTH, "« {text} » is too long");
        }
    }
}
