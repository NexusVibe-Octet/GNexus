use std::sync::Arc;
use std::sync::mpsc::{Receiver, channel};
use std::thread;
use std::time::Duration;

use g13_core::{G13Key as K, RgbColor};

use super::action::{Action, Cycle, Macro, MacroMode, MacroStep, TapDance};
use super::backlight::{Effect, LightConfig};
use super::bindings::{BankBindings, Input, MBank, Profile, StickDir, StickMode};
use super::{Engine, UiEvent};
use crate::device::{DeviceCommand, DeviceEvent};
use crate::keycode::{KeyCode as C, MouseButton};
use super::pad::PadButton;
use crate::platform::GamepadState;
use crate::platform::mock::{Injected, RecordingInjector};

struct Rig {
    engine: Engine,
    inj: Arc<RecordingInjector>,
    dev: Receiver<DeviceCommand>,
    ui: Receiver<UiEvent>,
}

fn rig(profile: Profile) -> Rig {
    let inj = Arc::new(RecordingInjector::new());
    let (tx, dev) = channel();
    let mut engine = Engine::new(inj.clone(), tx, profile);
    let ui = engine.subscribe();
    Rig { engine, inj, dev, ui }
}

fn press(e: &mut Engine, key: K) {
    e.handle(DeviceEvent::Key { key, pressed: true });
}
fn release(e: &mut Engine, key: K) {
    e.handle(DeviceEvent::Key { key, pressed: false });
}

fn two_bank_profile() -> Profile {
    let m1 = BankBindings::colored(RgbColor::RED)
        .with(K::G1, Action::key("Ctrl+Shift+Esc"))
        .with(K::G2, Action::MouseButton(MouseButton::Right))
        .with(K::G3, Action::Wheel { delta: -2, horizontal: false });
    let m2 = BankBindings::colored(RgbColor::BLUE)
        .with(K::G1, Action::key("F5"));
    Profile { name: "t".into(), banks: [m1, m2, BankBindings::default()], ..Profile::default() }
}

#[test]
fn chord_pressed_and_released_in_reverse() {
    let mut r = rig(two_bank_profile());
    press(&mut r.engine, K::G1);
    release(&mut r.engine, K::G1);
    assert_eq!(
        r.inj.take(),
        vec![
            Injected::Key(C::LeftCtrl, true),
            Injected::Key(C::LeftShift, true),
            Injected::Key(C::Escape, true),
            Injected::Key(C::Escape, false),
            Injected::Key(C::LeftShift, false),
            Injected::Key(C::LeftCtrl, false),
        ]
    );
}

#[test]
fn mouse_and_wheel() {
    let mut r = rig(two_bank_profile());
    press(&mut r.engine, K::G2);
    press(&mut r.engine, K::G3);
    release(&mut r.engine, K::G3);
    release(&mut r.engine, K::G2);
    assert_eq!(
        r.inj.take(),
        vec![
            Injected::Button(MouseButton::Right, true),
            Injected::Wheel(-2, false),
            Injected::Button(MouseButton::Right, false),
        ]
    );
}

#[test]
fn unbound_and_special_keys_inject_nothing() {
    let mut r = rig(two_bank_profile());
    for k in [K::G10, K::L1, K::Light, K::MR] {
        press(&mut r.engine, k);
        release(&mut r.engine, k);
    }
    assert!(r.inj.take().is_empty());
}

#[test]
fn bank_switch_updates_leds_color_and_bindings() {
    let mut r = rig(two_bank_profile());
    press(&mut r.engine, K::M2);
    release(&mut r.engine, K::M2);
    assert_eq!(r.engine.active_bank(), MBank::M2);
    let cmds: Vec<_> = r.dev.try_iter().collect();
    assert_eq!(
        cmds,
        vec![
            DeviceCommand::SetBacklight(RgbColor::BLUE),
            DeviceCommand::SetMKeyLeds(MBank::M2.leds(false)),
        ]
    );
    assert_eq!(
        r.ui.try_iter().collect::<Vec<_>>(),
        vec![
            UiEvent::Key { key: K::M2, pressed: true },
            UiEvent::BankChanged(MBank::M2),
            UiEvent::Key { key: K::M2, pressed: false },
        ]
    );

    press(&mut r.engine, K::G1);
    release(&mut r.engine, K::G1);
    assert_eq!(r.inj.take(), vec![Injected::Key(C::F5, true), Injected::Key(C::F5, false)]);
}

#[test]
fn release_after_bank_switch_undoes_original_action() {
    let mut r = rig(two_bank_profile());
    press(&mut r.engine, K::G1); // Ctrl+Shift+Esc held (M1)
    press(&mut r.engine, K::M2);
    release(&mut r.engine, K::G1); // must release Ctrl+Shift+Esc, not F5
    let ev = r.inj.take();
    assert_eq!(ev.len(), 6);
    assert_eq!(ev[3..], [
        Injected::Key(C::Escape, false),
        Injected::Key(C::LeftShift, false),
        Injected::Key(C::LeftCtrl, false),
    ]);
}

#[test]
fn disconnect_releases_held_keys() {
    let mut r = rig(two_bank_profile());
    r.engine.handle(DeviceEvent::Connected);
    press(&mut r.engine, K::G2);
    r.engine.handle(DeviceEvent::Disconnected);
    assert_eq!(
        r.inj.take(),
        vec![Injected::Button(MouseButton::Right, true), Injected::Button(MouseButton::Right, false)]
    );
    assert!(!r.engine.is_connected());
}

#[test]
fn connect_pushes_leds_and_backlight() {
    let mut r = rig(two_bank_profile());
    r.engine.handle(DeviceEvent::Connected);
    let cmds: Vec<_> = r.dev.try_iter().collect();
    assert_eq!(
        cmds,
        vec![
            DeviceCommand::SetMKeyLeds(MBank::M1.leds(false)),
            DeviceCommand::SetBacklight(RgbColor::RED),
        ]
    );
}

#[test]
fn mr_toggles_led_and_bd_goes_to_the_lcd() {
    let mut r = rig(two_bank_profile());
    press(&mut r.engine, K::MR);
    assert!(r.engine.is_recording());
    press(&mut r.engine, K::Light);
    // BD no longer touches the backlight: it is an LCD (applet) button
    let cmds: Vec<_> = r.dev.try_iter().collect();
    assert_eq!(cmds, vec![DeviceCommand::SetMKeyLeds(MBank::M1.leds(true))]);
    assert!(r.ui.try_iter().any(|e| e == UiEvent::LcdButton { key: K::Light, pressed: true }));
}

#[test]
fn lcd_buttons_are_forwarded() {
    let mut r = rig(two_bank_profile());
    press(&mut r.engine, K::L3);
    release(&mut r.engine, K::L3);
    assert_eq!(
        r.ui.try_iter().filter(|e| !matches!(e, UiEvent::Key { .. })).collect::<Vec<_>>(),
        vec![
            UiEvent::LcdButton { key: K::L3, pressed: true },
            UiEvent::LcdButton { key: K::L3, pressed: false },
        ]
    );
}

#[test]
fn overlay_key_only_toggles_the_overlay() {
    let mut r = rig(two_bank_profile());
    press(&mut r.engine, K::G1); // Ctrl+Shift+Esc held
    r.engine.set_overlay_key(Some(K::G1)); // releases what G1 held
    press(&mut r.engine, K::G1);
    release(&mut r.engine, K::G1);
    let ev = r.inj.take();
    assert_eq!(ev.len(), 6, "press + release of the chord, nothing more: {ev:?}");
    assert_eq!(r.ui.try_iter().filter(|e| *e == UiEvent::OverlayToggle).count(), 1);
    r.engine.set_overlay_key(None);
    press(&mut r.engine, K::G1);
    assert_eq!(r.inj.take().len(), 3);
}

// ---- stick (keys mode) ----------------------------------------------------------

fn stick(e: &mut Engine, x: u8, y: u8) {
    e.handle(DeviceEvent::Stick(g13_core::StickPosition { raw_x: x, raw_y: y }));
}

fn stick_profile() -> Profile {
    let m1 = BankBindings::default()
        .with_input(Input::Stick(StickDir::Up), Action::key("W"))
        .with_input(Input::Stick(StickDir::Right), Action::key("D"));
    let m2 = BankBindings::default().with_input(Input::Stick(StickDir::Up), Action::key("Up"));
    Profile { name: "s".into(), banks: [m1, m2, BankBindings::default()], ..Profile::default() }
}

#[test]
fn stick_directions_press_and_release_with_deadzone() {
    let mut r = rig(stick_profile());
    stick(&mut r.engine, 0x7C, 0x6F); // measured rest position: inside the dead zone
    assert!(r.inj.take().is_empty());
    stick(&mut r.engine, 0x80, 0x00); // full up
    stick(&mut r.engine, 0xFF, 0x00); // up + right (diagonal)
    stick(&mut r.engine, 0xFF, 0x80); // right only
    stick(&mut r.engine, 0x80, 0x80); // back to center
    assert_eq!(
        r.inj.take(),
        vec![
            Injected::Key(C::W, true),
            Injected::Key(C::D, true),
            Injected::Key(C::W, false),
            Injected::Key(C::D, false),
        ]
    );
}

#[test]
fn clicking_the_stick_does_not_trigger_directions() {
    let mut r = rig(stick_profile());
    press(&mut r.engine, K::StickClick);
    stick(&mut r.engine, 0x80, 0x00); // the click tilts the stick up
    release(&mut r.engine, K::StickClick);
    stick(&mut r.engine, 0x80, 0x20); // still tilted right after the release
    assert!(!r.inj.take().contains(&Injected::Key(C::W, true)));
    thread::sleep(super::STICK_CLICK_GRACE + Duration::from_millis(20));
    stick(&mut r.engine, 0x80, 0x00); // a real push afterwards works
    assert!(r.inj.take().contains(&Injected::Key(C::W, true)));
}

#[test]
fn tilt_just_before_the_click_is_undone() {
    let mut r = rig(stick_profile());
    stick(&mut r.engine, 0x80, 0x00); // tilt registers first…
    press(&mut r.engine, K::StickClick); // …then the click
    assert_eq!(r.inj.take(), vec![Injected::Key(C::W, true), Injected::Key(C::W, false)]);
    stick(&mut r.engine, 0x80, 0x80);
    assert!(r.inj.take().is_empty(), "already released");
}

#[test]
fn stick_direction_held_across_bank_switch_releases_original() {
    let mut r = rig(stick_profile());
    stick(&mut r.engine, 0x80, 0x00); // W down (M1)
    press(&mut r.engine, K::M2);
    stick(&mut r.engine, 0x80, 0x80); // must release W, not Up
    assert_eq!(r.inj.take(), vec![Injected::Key(C::W, true), Injected::Key(C::W, false)]);
}

#[test]
fn stick_released_on_disconnect_and_ignored_in_gamepad_mode() {
    let mut r = rig(stick_profile());
    stick(&mut r.engine, 0x80, 0x00);
    r.engine.handle(DeviceEvent::Disconnected);
    assert_eq!(r.inj.take(), vec![Injected::Key(C::W, true), Injected::Key(C::W, false)]);

    let mut p = stick_profile();
    p.stick.mode = StickMode::Gamepad;
    let mut r = rig(p);
    stick(&mut r.engine, 0x80, 0x00);
    assert!(r.inj.take().is_empty(), "no key, and no gamepad while the G13 is not connected");
}

// ---- stick (mouse mode) ---------------------------------------------------------

fn mouse_profile() -> Profile {
    let mut p = stick_profile();
    p.stick.mode = StickMode::Mouse;
    p.stick.deadzone = 0.15;
    p
}

/// Speed asked of the pointer.
fn pointer(r: &Rig) -> (f32, f32) {
    r.engine.mouse.speed()
}

#[test]
fn stick_moves_the_pointer_in_mouse_mode() {
    let mut r = rig(mouse_profile());
    r.engine.handle(DeviceEvent::Connected);
    stick(&mut r.engine, 0x7C, 0x7A); // near the centre
    assert_eq!(pointer(&r), (0.0, 0.0));
    stick(&mut r.engine, 0xFF, 0x80); // full right
    let (x, y) = pointer(&r);
    assert!(x > 900.0 && y.abs() < 20.0, "{x} {y}");
    stick(&mut r.engine, 0x80, 0x00); // full up
    assert!(pointer(&r).1 < -900.0);
    thread::sleep(Duration::from_millis(60));
    let seen = r.inj.take();
    assert!(!seen.is_empty() && seen.iter().all(|e| matches!(e, Injected::Move(..))), "no key, no gamepad: {seen:?}");
    stick(&mut r.engine, 0x80, 0x80);
    assert_eq!(pointer(&r), (0.0, 0.0));
}

#[test]
fn pointer_speed_follows_the_profile() {
    let mut p = mouse_profile();
    p.stick.speed = 0.5;
    let mut r = rig(p);
    r.engine.handle(DeviceEvent::Connected);
    stick(&mut r.engine, 0xFF, 0x80);
    assert!((450.0..=500.0).contains(&pointer(&r).0), "{:?}", pointer(&r));
}

#[test]
fn pointer_stops_on_disconnect_profile_change_and_shutdown() {
    let mut r = rig(mouse_profile());
    r.engine.handle(DeviceEvent::Connected);
    stick(&mut r.engine, 0xFF, 0x80);
    r.engine.handle(DeviceEvent::Disconnected);
    assert_eq!(pointer(&r), (0.0, 0.0));

    r.engine.handle(DeviceEvent::Connected);
    stick(&mut r.engine, 0xFF, 0x80);
    r.engine.set_profile(stick_profile());
    assert_eq!(pointer(&r), (0.0, 0.0));

    // taken over while pushed (it held a key): waits for the centre
    r.engine.set_profile(mouse_profile());
    assert_eq!(pointer(&r), (0.0, 0.0));
    r.engine.tick();
    stick(&mut r.engine, 0xF0, 0x80);
    assert_eq!(pointer(&r), (0.0, 0.0));
    stick(&mut r.engine, 0x80, 0x80);
    stick(&mut r.engine, 0xF0, 0x80);
    assert!(pointer(&r).0 > 0.0);

    // the same mode again (profile edited): goes on
    r.engine.set_profile(mouse_profile());
    assert!(pointer(&r).0 > 0.0);
    r.engine.shutdown();
    assert_eq!(pointer(&r), (0.0, 0.0));
}

#[test]
fn clicking_the_stick_holds_the_pointer_still_then_lets_it_drag() {
    let mut r = rig(mouse_profile());
    r.engine.handle(DeviceEvent::Connected);
    stick(&mut r.engine, 0x80, 0x80);
    press(&mut r.engine, K::StickClick);
    stick(&mut r.engine, 0x80, 0x00); // the tilt of the click
    assert_eq!(pointer(&r), (0.0, 0.0));
    thread::sleep(super::STICK_CLICK_GRACE + Duration::from_millis(20));
    r.engine.tick(); // still pushed: a drag
    assert!(pointer(&r).1 < 0.0);
    release(&mut r.engine, K::StickClick);
    assert_eq!(pointer(&r), (0.0, 0.0));
}

// ---- virtual gamepad ----------------------------------------------------------

#[test]
fn gamepad_stick_drives_the_virtual_controller() {
    let mut p = stick_profile();
    p.stick.mode = StickMode::Gamepad;
    p.stick.deadzone = 0.1;
    let mut r = rig(p);
    r.engine.handle(DeviceEvent::Connected);
    stick(&mut r.engine, 0x80, 0x00); // full up
    stick(&mut r.engine, 0x80, 0x80); // back to rest
    r.engine.handle(DeviceEvent::Disconnected);
    let up = GamepadState { left_y: 32767, ..GamepadState::default() };
    assert_eq!(
        r.inj.take(),
        vec![
            Injected::Gamepad(GamepadState::default()), // plugged in on connect
            Injected::Gamepad(up),                      // no STICK_UP key in gamepad mode
            Injected::Gamepad(GamepadState::default()),
            Injected::GamepadUnplugged,
        ]
    );
}

#[test]
fn gamepad_buttons_released_on_profile_switch_and_unplugged() {
    let mut p = Profile::default();
    p.bank_mut(MBank::M1).set(K::G1, Action::Pad(PadButton::A));
    p.bank_mut(MBank::M1).set(K::G2, Action::Pad(PadButton::LT));
    let mut r = rig(p);
    r.engine.handle(DeviceEvent::Connected);
    press(&mut r.engine, K::G1);
    press(&mut r.engine, K::G2);
    r.engine.set_profile(Profile::default()); // no gamepad binding
    assert_eq!(
        r.inj.take(),
        vec![
            Injected::Gamepad(GamepadState::default()),
            Injected::Gamepad(GamepadState { buttons: 0x1000, ..GamepadState::default() }),
            Injected::Gamepad(GamepadState { buttons: 0x1000, left_trigger: 255, ..GamepadState::default() }),
            Injected::Gamepad(GamepadState { left_trigger: 255, ..GamepadState::default() }),
            Injected::Gamepad(GamepadState::default()),
            Injected::GamepadUnplugged,
        ]
    );
    // a profile without gamepad never plugs one in
    r.engine.handle(DeviceEvent::Disconnected);
    r.engine.handle(DeviceEvent::Connected);
    assert!(r.inj.take().is_empty());
}

// ---- macros -----------------------------------------------------------------

fn macro_profile(mode: MacroMode, steps: Vec<MacroStep>) -> Profile {
    let m = Arc::new(Macro { name: "m".into(), mode, steps });
    let mut p = Profile::default();
    p.bank_mut(MBank::M1).set(K::G5, Action::Macro(m));
    p
}

fn wait_quiet(inj: &RecordingInjector) -> Vec<Injected> {
    // collect until nothing new arrives for 60 ms
    let mut all = Vec::new();
    loop {
        thread::sleep(Duration::from_millis(60));
        let new = inj.take();
        if new.is_empty() {
            return all;
        }
        all.extend(new);
    }
}

#[test]
fn macro_once_plays_steps_with_delay() {
    let steps = vec![
        MacroStep::KeyDown(C::A),
        MacroStep::Delay(Duration::from_millis(30)),
        MacroStep::KeyUp(C::A),
    ];
    let mut r = rig(macro_profile(MacroMode::Once, steps));
    let t0 = std::time::Instant::now();
    press(&mut r.engine, K::G5);
    release(&mut r.engine, K::G5);
    // released immediately, but a Once macro keeps playing
    let ev = wait_quiet(&r.inj);
    assert_eq!(ev, vec![Injected::Key(C::A, true), Injected::Key(C::A, false)]);
    assert!(t0.elapsed() >= Duration::from_millis(30));
}

#[test]
fn macro_repeat_while_held_stops_and_releases_on_key_up() {
    let steps = vec![
        MacroStep::KeyDown(C::LeftShift),
        MacroStep::Delay(Duration::from_millis(15)),
        MacroStep::KeyUp(C::LeftShift),
        MacroStep::Delay(Duration::from_millis(15)),
    ];
    let mut r = rig(macro_profile(MacroMode::RepeatWhileHeld, steps));
    press(&mut r.engine, K::G5);
    thread::sleep(Duration::from_millis(100));
    release(&mut r.engine, K::G5);
    let ev = wait_quiet(&r.inj);
    let downs = ev.iter().filter(|e| **e == Injected::Key(C::LeftShift, true)).count();
    let ups = ev.iter().filter(|e| **e == Injected::Key(C::LeftShift, false)).count();
    assert!(downs >= 2, "should have looped, got {ev:?}");
    assert_eq!(downs, ups, "every press must be released: {ev:?}");
    assert_eq!(ev.last(), Some(&Injected::Key(C::LeftShift, false)));
}

#[test]
fn macro_toggle_starts_and_stops() {
    let steps = vec![MacroStep::Wheel(1), MacroStep::Delay(Duration::from_millis(10))];
    let mut r = rig(macro_profile(MacroMode::Toggle, steps));
    press(&mut r.engine, K::G5);
    release(&mut r.engine, K::G5);
    thread::sleep(Duration::from_millis(80));
    assert!(!r.inj.take().is_empty(), "toggle should keep running after release");
    press(&mut r.engine, K::G5);
    release(&mut r.engine, K::G5);
    wait_quiet(&r.inj);
    thread::sleep(Duration::from_millis(50));
    assert!(r.inj.take().is_empty(), "toggle should have stopped");
}

#[test]
fn shutdown_stops_toggled_macros_and_releases_keys() {
    let steps = vec![MacroStep::KeyDown(C::B), MacroStep::Delay(Duration::from_secs(10))];
    let mut r = rig(macro_profile(MacroMode::Toggle, steps));
    press(&mut r.engine, K::G5);
    thread::sleep(Duration::from_millis(30));
    r.engine.shutdown();
    let ev = wait_quiet(&r.inj);
    assert_eq!(ev, vec![Injected::Key(C::B, true), Injected::Key(C::B, false)]);
}

#[test]
fn demo_profile_is_consistent() {
    let p = super::demo::demo_profile();
    assert!(matches!(p.bank(MBank::M1).get(K::G10), Action::Key(c) if c.keys() == [C::W]));
    // non-bindable keys can't be bound
    let mut b = BankBindings::default();
    assert!(!b.set(K::M1, Action::key("A")));
    assert!(b.set(K::StickClick, Action::key("A")));
}

// ---- tap dance ----------------------------------------------------------------------

fn dance_profile() -> Profile {
    let td = super::action::TapDance {
        tap: Action::key("A"),
        hold: Action::key("B"),
        double_tap: Action::key("C"),
        tap_hold: Action::key("D"),
    };
    let m1 = BankBindings::default()
        .with(K::G1, Action::TapDance(Arc::new(td)))
        .with(K::G2, Action::TapDance(Arc::new(super::action::TapDance { tap: Action::key("E"), hold: Action::key("F"), ..Default::default() })));
    Profile { name: "td".into(), banks: [m1, BankBindings::default(), BankBindings::default()], ..Profile::default() }
}

/// Let the tap term run out, ticking like the engine loop.
fn wait_term(e: &mut Engine) {
    thread::sleep(super::action::TAP_TERM + Duration::from_millis(40));
    e.tick();
}

fn tapped(k: C) -> Vec<Injected> {
    vec![Injected::Key(k, true), Injected::Key(k, false)]
}

#[test]
fn tap_dance_tap_waits_for_a_second_press() {
    let mut r = rig(dance_profile());
    press(&mut r.engine, K::G1);
    release(&mut r.engine, K::G1);
    assert_eq!(r.inj.take(), vec![], "a double tap may still come");
    wait_term(&mut r.engine);
    assert_eq!(r.inj.take(), tapped(C::A));
}

#[test]
fn tap_dance_hold_is_held_until_release() {
    let mut r = rig(dance_profile());
    press(&mut r.engine, K::G1);
    wait_term(&mut r.engine);
    assert_eq!(r.inj.take(), vec![Injected::Key(C::B, true)]);
    release(&mut r.engine, K::G1);
    assert_eq!(r.inj.take(), vec![Injected::Key(C::B, false)]);
}

#[test]
fn tap_dance_double_tap_and_tap_hold() {
    let mut r = rig(dance_profile());
    for _ in 0..2 {
        press(&mut r.engine, K::G1);
        release(&mut r.engine, K::G1);
    }
    assert_eq!(r.inj.take(), tapped(C::C));
    wait_term(&mut r.engine);
    assert_eq!(r.inj.take(), vec![], "nothing more after a double tap");

    press(&mut r.engine, K::G1);
    release(&mut r.engine, K::G1);
    press(&mut r.engine, K::G1);
    wait_term(&mut r.engine);
    assert_eq!(r.inj.take(), vec![Injected::Key(C::D, true)]);
    release(&mut r.engine, K::G1);
    assert_eq!(r.inj.take(), vec![Injected::Key(C::D, false)]);
}

#[test]
fn tap_dance_without_second_press_taps_on_release() {
    let mut r = rig(dance_profile());
    // G2: tap + hold only, nothing to wait for after a short press
    press(&mut r.engine, K::G2);
    release(&mut r.engine, K::G2);
    assert_eq!(r.inj.take(), tapped(C::E));
    // a profile change in the middle of a hold lets go of it
    press(&mut r.engine, K::G2);
    wait_term(&mut r.engine);
    assert_eq!(r.inj.take(), vec![Injected::Key(C::F, true)]);
    r.engine.set_profile(dance_profile());
    assert_eq!(r.inj.take(), vec![Injected::Key(C::F, false)]);
}

// ---- cycle ---------------------------------------------------------------------

fn cycle(keys: &[&str]) -> Action {
    Action::Cycle(Arc::new(Cycle::new(keys.iter().map(|k| Action::key(k)).collect())))
}

fn key_tap(code: C) -> Vec<Injected> {
    vec![Injected::Key(code, true), Injected::Key(code, false)]
}

#[test]
fn cycle_sends_one_key_per_press_in_turn() {
    let p = Profile {
        banks: [
            BankBindings::default().with(K::G1, cycle(&["E", "R", "F"])).with(K::G2, cycle(&["X", "Y"])),
            BankBindings::default(),
            BankBindings::default(),
        ],
        ..Profile::default()
    };
    let mut r = rig(p.clone());
    for code in [C::E, C::R, C::F, C::E] {
        press(&mut r.engine, K::G1);
        // held as long as the G-key, nothing repeated meanwhile
        for _ in 0..5 {
            r.engine.tick();
        }
        assert_eq!(r.inj.take(), vec![Injected::Key(code, true)]);
        release(&mut r.engine, K::G1);
        assert_eq!(r.inj.take(), vec![Injected::Key(code, false)]);
    }
    // each key has its own place in its own list, kept over menus and profiles
    press(&mut r.engine, K::G2);
    release(&mut r.engine, K::G2);
    assert_eq!(r.inj.take(), key_tap(C::X));
    press(&mut r.engine, K::M2);
    press(&mut r.engine, K::M1);
    r.engine.set_profile(two_bank_profile());
    r.engine.set_profile(p);
    press(&mut r.engine, K::G1);
    release(&mut r.engine, K::G1);
    assert_eq!(r.inj.take(), key_tap(C::R));
}

#[test]
fn cycle_key_held_over_a_profile_change_is_released() {
    let mut r = rig(Profile {
        banks: [BankBindings::default().with(K::G1, cycle(&["E", "R"])), BankBindings::default(), BankBindings::default()],
        ..Profile::default()
    });
    press(&mut r.engine, K::G1);
    r.engine.set_profile(two_bank_profile());
    assert_eq!(r.inj.take(), key_tap(C::E), "never left down");
    release(&mut r.engine, K::G1);
    assert!(r.inj.take().is_empty());
}

#[test]
fn cycle_as_the_tap_of_a_multi_action_key() {
    let td = TapDance { tap: cycle(&["E", "R"]), hold: Action::key("LeftCtrl"), ..TapDance::default() };
    let mut r = rig(Profile {
        banks: [
            BankBindings::default().with(K::G1, Action::TapDance(Arc::new(td))),
            BankBindings::default(),
            BankBindings::default(),
        ],
        ..Profile::default()
    });
    for code in [C::E, C::R, C::E] {
        press(&mut r.engine, K::G1);
        release(&mut r.engine, K::G1);
        assert_eq!(r.inj.take(), key_tap(code));
    }
}

#[test]
fn cycle_waits_for_a_macro_of_its_own_still_playing() {
    let mac = |name: &str, key: C, ms: u64| {
        Action::Macro(Arc::new(Macro {
            name: name.into(),
            mode: MacroMode::Once,
            steps: vec![MacroStep::KeyDown(key), MacroStep::Delay(Duration::from_millis(ms)), MacroStep::KeyUp(key)],
        }))
    };
    let steps = vec![mac("one", C::A, 80), mac("two", C::B, 1)];
    let mut r = rig(Profile {
        banks: [
            BankBindings::default().with(K::G1, Action::Cycle(Arc::new(Cycle::new(steps)))),
            BankBindings::default(),
            BankBindings::default(),
        ],
        ..Profile::default()
    });
    for _ in 0..2 {
        press(&mut r.engine, K::G1);
        release(&mut r.engine, K::G1);
    }
    thread::sleep(Duration::from_millis(200));
    assert_eq!(r.inj.take(), key_tap(C::A), "the second press came too early: ignored");
    r.engine.tick();
    press(&mut r.engine, K::G1);
    thread::sleep(Duration::from_millis(100));
    assert_eq!(r.inj.take(), key_tap(C::B), "and nothing was skipped");
}

#[test]
fn cycle_with_a_gamepad_button_needs_the_gamepad() {
    let c = Action::Cycle(Arc::new(Cycle::new(vec![Action::key("A"), Action::Pad(PadButton::A)])));
    let p = Profile { banks: [BankBindings::default().with(K::G1, c), BankBindings::default(), BankBindings::default()], ..Profile::default() };
    assert!(p.uses_pad());
}

// ---- backlight -----------------------------------------------------------------

fn colors(dev: &Receiver<DeviceCommand>) -> Vec<RgbColor> {
    dev.try_iter().filter_map(|c| if let DeviceCommand::SetBacklight(c) = c { Some(c) } else { None }).collect()
}

/// Tick like the engine loop does, for `ms` milliseconds.
fn run_for(e: &mut Engine, ms: u64) {
    let end = std::time::Instant::now() + Duration::from_millis(ms);
    while std::time::Instant::now() < end {
        e.tick();
        thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_fixed_backlight_is_sent_only_when_it_changes() {
    let mut r = rig(two_bank_profile());
    r.engine.handle(DeviceEvent::Connected);
    assert_eq!(colors(&r.dev), vec![RgbColor::RED]);
    run_for(&mut r.engine, 60);
    press(&mut r.engine, K::G1);
    release(&mut r.engine, K::G1);
    assert!(colors(&r.dev).is_empty());
    press(&mut r.engine, K::M2);
    assert_eq!(colors(&r.dev), vec![RgbColor::BLUE]);
    r.engine.shutdown();
    assert!(colors(&r.dev).is_empty(), "already the menu's colour");
}

#[test]
fn an_effect_goes_on_over_menus_and_profiles_and_ends_on_the_menu_colour() {
    let mut r = rig(two_bank_profile());
    r.engine.handle(DeviceEvent::Connected);
    r.engine.set_backlight(LightConfig { effect: Effect::Cycle, cycle_ms: 1_000, ..LightConfig::default() });
    colors(&r.dev);
    run_for(&mut r.engine, 200);
    let seen = colors(&r.dev);
    assert!((3..=8).contains(&seen.len()), "one colour every 30 ms or a little more: {seen:?}");
    press(&mut r.engine, K::M2);
    r.engine.set_profile(two_bank_profile());
    run_for(&mut r.engine, 100);
    let seen = colors(&r.dev);
    assert!(seen.len() > 2 && !seen.contains(&RgbColor::BLUE), "the menu's colour never shows through: {seen:?}");
    // the G13's light button: nothing is sent while it is off
    r.engine.handle(DeviceEvent::LightButton { on: false });
    run_for(&mut r.engine, 80);
    assert!(colors(&r.dev).is_empty());
    r.engine.handle(DeviceEvent::LightButton { on: true });
    r.engine.shutdown();
    assert_eq!(colors(&r.dev), vec![RgbColor::BLUE]);
}

#[test]
fn breathing_waits_while_the_lcd_buttons_are_used() {
    let mut r = rig(two_bank_profile());
    r.engine.handle(DeviceEvent::Connected);
    r.engine.set_backlight(LightConfig { effect: Effect::Breathing, breathing_ms: 1_000, ..LightConfig::default() });
    run_for(&mut r.engine, 300);
    assert_ne!(colors(&r.dev).last(), Some(&RgbColor::RED), "on its way down");
    press(&mut r.engine, K::Light);
    release(&mut r.engine, K::Light);
    assert_eq!(colors(&r.dev), vec![RgbColor::RED], "lit at once");
    run_for(&mut r.engine, 200);
    press(&mut r.engine, K::L1);
    release(&mut r.engine, K::L1);
    run_for(&mut r.engine, 200);
    assert!(colors(&r.dev).is_empty(), "and stays so");
    // the menu chosen meanwhile shows in full
    press(&mut r.engine, K::M2);
    assert_eq!(colors(&r.dev), vec![RgbColor::BLUE]);
}

#[test]
fn nothing_is_sent_to_an_unplugged_g13() {
    let mut r = rig(two_bank_profile());
    r.engine.set_backlight(LightConfig { effect: Effect::Breathing, breathing_ms: 1_000, ..LightConfig::default() });
    r.engine.handle(DeviceEvent::Connected);
    r.engine.handle(DeviceEvent::Disconnected);
    colors(&r.dev);
    run_for(&mut r.engine, 80);
    assert!(colors(&r.dev).is_empty());
}
