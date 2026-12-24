use std::sync::Arc;
use std::time::Instant;

use super::*;
use crate::lcd::{LcdContext, SysStats};

fn ctx<'a>() -> LcdContext<'a> {
    use chrono::TimeZone;
    LcdContext {
        profile_name: "WARDOGS",
        profile_default: false,
        bank: "M1",
        game: Some("wardogs.exe"),
        game_matched: true,
        pinned: None,
        active_id: "wardogs",
        profiles: Vec::new(),
        now: chrono::Local.with_ymd_and_hms(2026, 12, 5, 21, 47, 5).unwrap(),
        media: None,
        sys: SysStats { cpu: 42.0, mem_used: 8 << 30, mem_total: 32 << 30 },
        mouse_battery: Some((80, false)),
        readings: Arc::new(Ok(None)),
        frame: 3,
        lang: Lang::En,
        mono: Instant::now(),
    }
}

/// A script in a fresh folder, loaded.
fn load(name: &str, source: &str) -> LuaApplet {
    let dir = std::env::temp_dir().join(format!("g13-lua-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join(format!("{name}.lua"));
    std::fs::write(&file, source).unwrap();
    LuaApplet::load(&file)
}

fn lit(lcd: &G13LcdBuffer) -> usize {
    lcd.pixels().iter().map(|b| b.count_ones() as usize).sum()
}

fn draw(a: &mut LuaApplet) -> G13LcdBuffer {
    let mut lcd = G13LcdBuffer::new();
    a.render(&mut lcd, &ctx());
    lcd
}

const COUNTER: &str = r#"
local n = 0
return {
  title = { fr = "Compteur", en = "Counter" },
  keys = function(ctx) return { "+1", n > 0 and "-1" or "", "", "" } end,
  key = function(k, ctx) if k == 1 then n = n + 1 elseif k == 2 then n = n - 1 end end,
  draw = function(lcd, ctx)
    lcd:header("COUNT", ctx.profile)
    lcd:center(14, tostring(n), 3)
  end,
}
"#;

#[test]
fn a_script_draws_reacts_to_keys_and_names_itself() {
    let mut a = load("counter", COUNTER);
    assert_eq!(a.failure(), None);
    assert_eq!(a.id(), "lua:counter");
    assert_eq!(a.label(Lang::Fr), "Compteur");
    assert_eq!(a.label(Lang::De), "Counter", "falls back to English");
    assert_eq!(a.key_labels(&ctx())[0], "+1");
    assert_eq!(a.key_labels(&ctx())[1], "");
    let zero = draw(&mut a);
    assert!(lit(&zero) > 100);
    a.on_key(0, &ctx());
    a.on_key(0, &ctx());
    assert_eq!(a.key_labels(&ctx())[1], "-1");
    assert_ne!(draw(&mut a), zero, "n changed");
}

#[test]
fn the_sandbox_has_no_way_out() {
    // nothing to read files, run programs, load code or reach other scripts
    let mut a = load(
        "probe",
        r#"
        local gone = { io = io, require = require, load = load, loadstring = loadstring,
          dofile = dofile, getfenv = getfenv, debug = debug, collectgarbage = collectgarbage,
          execute = os.execute, remove = os.remove, getenv = os.getenv }
        local found = {}
        for name, v in pairs(gone) do if v ~= nil then table.insert(found, name) end end
        assert(#found == 0, "reachable: " .. table.concat(found, ", "))
        -- globals are read-only
        local ok = pcall(function() string.upper = nil end)
        assert(not ok, "the standard library can be changed")
        return { draw = function(lcd) lcd:text(0, 0, "ok") end }
        "#,
    );
    assert_eq!(a.failure(), None);
    assert!(lit(&draw(&mut a)) > 0);
}

#[test]
fn an_endless_loop_is_cut_and_shown() {
    let mut a = load("loop", "return { draw = function() while true do end end }");
    let t = Instant::now();
    let lcd = draw(&mut a);
    assert!(t.elapsed() < CALL_BUDGET * 10, "cut in time ({:?})", t.elapsed());
    assert!(a.failure().is_some_and(|e| e.contains("trop long")), "{:?}", a.failure());
    assert!(lit(&lcd) > 50, "the error is drawn");
    // it stays stopped: the next frames do not run it again
    let t = Instant::now();
    draw(&mut a);
    assert!(t.elapsed() < CALL_BUDGET);
}

#[test]
fn loading_forever_is_cut_too() {
    let a = load("slowload", "while true do end");
    assert!(a.failure().is_some_and(|e| e.contains("trop long")), "{:?}", a.failure());
}

#[test]
fn memory_is_limited() {
    let mut a = load(
        "greedy",
        "local t = {} return { draw = function() for i = 1, 1e8 do t[i] = string.rep('x', 1000) end end }",
    );
    draw(&mut a);
    assert!(a.failure().is_some(), "stopped by the memory limit or the time budget");
}

#[test]
fn broken_scripts_say_why() {
    let a = load("syntax", "return { draw = function( end }");
    assert!(a.failure().is_some_and(|e| e.contains("syntax.lua")), "{:?}", a.failure());
    let a = load("noreturn", "local x = 1");
    assert!(a.failure().is_some_and(|e| e.contains("return")), "{:?}", a.failure());
    let mut a = load("boom", "return { draw = function() error('kaboom') end }");
    draw(&mut a);
    assert!(a.failure().is_some_and(|e| e.contains("kaboom")), "{:?}", a.failure());
}

#[test]
fn drawing_far_off_screen_is_harmless() {
    let mut a = load(
        "wild",
        r#"return { draw = function(lcd)
            lcd:rect(-5, -5, 1e9, 1e9, true)
            lcd:text(1e12, -1e12, string.rep("W", 10000), 99)
            lcd:bar(150, 40, 1e6, 1e6, 7)
            lcd:pixel(-1, 999)
            lcd:invert(0, 0, 9e18, 9e18)
          end }"#,
    );
    draw(&mut a);
    assert_eq!(a.failure(), None);
}

#[test]
fn ctx_tells_time_and_state() {
    let mut a = load(
        "ctx",
        r#"return { draw = function(lcd, ctx)
            assert(ctx.time.hour == 21 and ctx.time.min == 47 and ctx.time.year == 2026)
            assert(ctx.time.weekday == 6) -- Saturday
            assert(ctx.lang == "en" and ctx.profile == "WARDOGS" and ctx.bank == "M1")
            assert(ctx.game == "wardogs.exe" and ctx.cpu == 42 and ctx.ram == 25)
            assert(ctx.mouse_battery == 80 and ctx.mouse_charging == false)
            assert(type(ctx.ms) == "number")
            lcd:text(0, 0, "fine")
          end }"#,
    );
    draw(&mut a);
    assert_eq!(a.failure(), None);
}

#[test]
fn scripts_of_a_folder_are_found_and_sorted() {
    let dir = std::env::temp_dir().join(format!("g13-lua-dir-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["b.lua", "a.LUA", "notes.txt"] {
        std::fs::write(dir.join(f), "return {}").unwrap();
    }
    let found: Vec<String> = scripts_in(&dir).iter().map(|p| applet_id(p).unwrap()).collect();
    assert_eq!(found, ["lua:a", "lua:b"]);
    assert!(scripts_in(&dir.join("missing")).is_empty());
}

/// The examples of `docs/applets` load, draw and take keys without error.
#[test]
fn the_documented_examples_run() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/applets");
    let files = scripts_in(&dir);
    assert!(files.len() >= 3, "examples in {}", dir.display());
    for f in files {
        let mut a = LuaApplet::load(&f);
        assert_eq!(a.failure(), None, "{}", f.display());
        for k in 0..4 {
            a.on_key(k, &ctx());
            assert!(lit(&draw(&mut a)) > 20, "{} draws", f.display());
        }
        assert_eq!(a.failure(), None, "{}", f.display());
        assert!(a.label(Lang::Fr) != a.label(Lang::En), "{}: translated title", f.display());
    }
}
