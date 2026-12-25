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
    texts(&rows(&chosen(all), FAR - MARGIN, lang))
}

fn texts(rows: &[Row]) -> Vec<String> {
    rows.iter().map(|r| format!("{}|{}", r.label, r.text())).collect()
}

fn draw(a: &mut Afterburner, readings: PlatformResult<Option<Vec<Reading>>>) -> G13LcdBuffer {
    draw_at(a, readings, Instant::now())
}

fn draw_at(a: &mut Afterburner, readings: PlatformResult<Option<Vec<Reading>>>, mono: Instant) -> G13LcdBuffer {
    let mut lcd = G13LcdBuffer::new();
    a.render(&mut lcd, &LcdContext { readings: Arc::new(readings), mono, ..test_context() });
    lcd
}

/// The sample while the game shows `fps` images per second.
fn playing(fps: Option<f32>) -> PlatformResult<Option<Vec<Reading>>> {
    let mut all = sample();
    all.iter_mut().filter(|r| r.source == Some(FPS)).for_each(|r| r.value = fps);
    Ok(Some(all))
}

/// Lit pixels between these columns and rows (included).
fn lit(lcd: &G13LcdBuffer, x: (usize, usize), y: (usize, usize)) -> usize {
    (y.0..=y.1).map(|y| (x.0..=x.1).filter(|&x| lcd.get_pixel(x, y)).count()).sum()
}

fn separated(lcd: &G13LcdBuffer) -> bool {
    lit(lcd, (SEPARATOR, SEPARATOR), (0, LCD_HEIGHT - 1)) == LCD_HEIGHT && lit(lcd, (BESIDE, SEPARATOR - 1), (0, LCD_HEIGHT - 1)) == 0
}

/// Last lit column.
fn end(lcd: &G13LcdBuffer) -> usize {
    (0..LCD_WIDTH).rev().find(|&x| lit(lcd, (x, x), (10, LCD_HEIGHT - 1)) > 0).unwrap()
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
    let n = lines(&all, Lang::Fr).len();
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

#[test]
fn the_frame_rate_has_its_own_place() {
    let all = sample();
    let at_its_side = |all: &[Reading], lang| beside(&chosen(all), lang).map(|r| texts(&r));
    assert_eq!(at_its_side(&all, Lang::Fr).unwrap(), ["GPU| 39°C   1%", "CPU| 38°C   2%", "FPS MIN|97", "FPS MOY|131"]);
    for lang in ["fr", "en", "de", "it", "es"].map(|c| Lang::from_code(c).unwrap()) {
        assert_eq!(at_its_side(&all, lang).unwrap().len(), 4);
    }
    let lcd = draw(&mut Afterburner::default(), playing(Some(144.0)));
    assert!(separated(&lcd));
    // hundreds in large, thousands (a menu without a limit) in small: both fit
    for fps in [7.0, 60.0, 999.0, 1000.0, 9999.0] {
        let lcd = draw(&mut Afterburner::default(), playing(Some(fps)));
        assert!(separated(&lcd), "{fps}");
        assert_eq!(lit(&lcd, (SEPARATOR + 1, RIGHT.0 - 1), (0, LCD_HEIGHT - 1)), 0, "{fps}");
        assert_eq!(lit(&lcd, (RIGHT.1 + 1, LCD_WIDTH - 1), (0, LCD_HEIGHT - 1)), 0, "{fps}");
        assert_eq!(lit(&lcd, RIGHT, (CURVE.0 - 3, CURVE.0 - 1)), 0, "{fps}: clear of the curve");
    }
}

#[test]
fn a_list_when_the_lines_need_the_room() {
    // the clock speed makes the line too long: on its own line, but then there are six
    let mut all = ticked(&[0, 1, 3, 8, 10, 12, 14, 15]);
    all.push(Reading { on_lcd: true, ..reading(CPU_CLOCK, "CPU clock", "MHz", 4500.0) });
    assert!(beside(&chosen(&all), Lang::Fr).is_none());
    let lcd = draw(&mut Afterburner::default(), Ok(Some(all)));
    assert!(!separated(&lcd));
    assert_eq!(end(&lcd), FAR - 1, "a long line: up to the edge");
    // five short ones have the room
    let five = ticked(&[0, 1, 2, 8, 10, 12, 14, 15]);
    assert_eq!(beside(&chosen(&five), Lang::Fr).unwrap().len(), 5);
    assert!(separated(&draw(&mut Afterburner::default(), Ok(Some(five)))));
    // no frame rate ticked, or nothing else: the values are near their names
    for places in [&[0, 1, 8, 10][..], &[12]] {
        let lcd = draw(&mut Afterburner::default(), Ok(Some(ticked(places))));
        assert!(!separated(&lcd));
        assert_eq!(end(&lcd), NEAR - 1, "{places:?}");
    }
}

#[test]
fn the_curve_keeps_the_lowest_of_each_second() {
    let mut g = Game::default();
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    for (ms, fps) in [(0, 120.0), (250, 90.0), (500, 110.0), (1100, 115.0), (1900, 116.0), (2050, 60.0), (3000, 118.0)] {
        assert!(g.update(fps, at(ms)));
    }
    assert_eq!(g.curve, [90.0, 115.0, 60.0, 118.0], "on the beat, whatever the drawing times");
    // the computer slept: no burst of columns to catch up
    for ms in [60_000, 60_250, 60_999] {
        g.update(100.0, at(ms));
    }
    assert_eq!(g.curve, [90.0, 115.0, 60.0, 118.0, 100.0]);
    for s in 61..200 {
        g.update(s as f32, at(s * 1000));
    }
    assert_eq!((g.curve.len(), g.curve[0], g.curve[COLUMNS - 1]), (COLUMNS, 155.0, 199.0));
}

#[test]
fn the_curve_is_drawn_from_the_right() {
    let mut a = Afterburner::default();
    let start = Instant::now();
    let curve = |a: &mut Afterburner, fps, s| draw_at(a, playing(Some(fps)), start + Duration::from_secs(s));
    let lcd = curve(&mut a, 120.0, 0);
    assert_eq!(lit(&lcd, RIGHT, CURVE), 1);
    assert!(lcd.get_pixel(RIGHT.1, CURVE.0), "the highest value at the top");
    curve(&mut a, 60.0, 1);
    let lcd = curve(&mut a, 120.0, 2);
    let middle = CURVE.0 + (CURVE.1 - CURVE.0).div_ceil(2);
    assert!(lcd.get_pixel(RIGHT.1 - 1, middle - 1) || lcd.get_pixel(RIGHT.1 - 1, middle), "half of it halfway");
    assert_eq!(lit(&lcd, RIGHT, (middle + 1, CURVE.1)), 0);
    for s in 3..100 {
        curve(&mut a, 120.0, s);
    }
    let lcd = curve(&mut a, 120.0, 100);
    assert_eq!(lit(&lcd, RIGHT, CURVE), COLUMNS, "a steady game: one line, all the width");
    // another applet was shown meanwhile
    a.on_show(&test_context());
    assert_eq!(lit(&curve(&mut a, 120.0, 101), RIGHT, CURVE), 1);
}

#[test]
fn the_time_when_no_game_runs() {
    let start = Instant::now();
    let at = |s| start + Duration::from_secs(s);
    let right = |lcd: &G13LcdBuffer| lit(lcd, RIGHT, (0, 4));
    let mut a = Afterburner::default();
    // Afterburner says 0, or nothing at all
    let idle = draw_at(&mut a, playing(Some(0.0)), at(0));
    assert!(separated(&idle));
    assert_eq!(right(&idle), 0, "no \"FPS\" above the time");
    assert_eq!(idle, draw_at(&mut a, playing(None), at(1)));
    let game = draw_at(&mut a, playing(Some(90.0)), at(2));
    assert!(right(&game) > 0);
    // loading: still the game, its curve falls to 0
    let loading = draw_at(&mut a, playing(Some(0.0)), at(4));
    assert!(right(&loading) > 0 && loading.get_pixel(RIGHT.1, CURVE.1));
    assert!(right(&draw_at(&mut a, playing(Some(80.0)), at(6))) > 0);
    assert!(right(&draw_at(&mut a, playing(None), at(10))) > 0);
    // over
    assert_eq!(draw_at(&mut a, playing(Some(0.0)), at(11)), idle);
    // the next game starts a new curve
    draw_at(&mut a, playing(Some(75.0)), at(12));
    assert_eq!(a.game.curve, [75.0]);
    // Afterburner closed
    draw_at(&mut a, Ok(None), at(30));
    assert!(a.game.curve.is_empty());
}
