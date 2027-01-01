use super::*;
use crate::Buffer;

const PROMPT: &str = "\x1b]633;A\x07PS> \x1b]633;B\x07";

fn frame(text: &str) -> Frame {
    Buffer::from_ansi(4, 40, 8, text.as_bytes(), 100, 3).frame(usize::MAX)
}

#[test]
fn settings_control_hint_and_dimensions_independently() {
    let on = Settings {
        hint: true,
        resize: true,
    };
    assert_eq!(Settings::default(), on);
    for (key, value) in [
        (Settings::HINT, false),
        ("terminal.integrated.sendKeybindingsToShell", true),
        ("terminal.integrated.suggest.enabled", false),
        (Settings::RESIZE, false),
    ] {
        let mut map = Map::new();
        map.insert(key.into(), Value::Bool(value));
        let settings = Settings::load(&map);
        assert_eq!(settings.hint, key == Settings::RESIZE);
        assert_eq!(settings.resize, key != Settings::RESIZE);
        map.insert(key.into(), Value::Bool(!value));
        assert_eq!(Settings::load(&map), on);
        map.insert(key.into(), Value::String("false".into()));
        assert_eq!(Settings::load(&map), on);
    }
}

#[test]
fn only_a_known_empty_prompt_with_a_visible_nonzero_column_gets_a_hint() {
    let mut state = State::new(Instant::now());
    let settings = Settings::default();
    for text in [
        "",
        "PS> ",
        "\x1b]633;A\x07PS> ",
        "\x1b]633;A\x07\x1b]633;B\x07",
    ] {
        assert_eq!(state.initial(&frame(text), settings), None);
    }
    let mut prompt = frame("banner\r\n\x1b]133;A\x07folder\r\ne\u{301}界> \x1b]133;B\x07");
    assert_eq!(prompt.marks[0].command, Some(102));
    assert_eq!(state.initial(&prompt, settings), Some((2, 5)));
    prompt.wrapped[2] = true;
    assert_eq!(state.initial(&prompt, settings), None);
    for suffix in ["x", " ", "abc\x1b[3D", "\x1b[36m界\x1b[0m\x1b[2D"] {
        let input = frame(&format!("{PROMPT}{suffix}"));
        assert_eq!(state.initial(&input, settings), None, "{suffix:?}");
    }
    // Cursor and text can be transient while PSReadLine paints itself.
    assert!(!state.dismissed());
    assert_eq!(state.initial(&frame(PROMPT), settings), Some((0, 4)));
}

#[test]
fn scrolling_hidden_cursor_and_alternate_screen_are_temporary() {
    let mut state = State::new(Instant::now());
    let settings = Settings::default();
    let mut b = Buffer::from_ansi(
        4,
        40,
        8,
        format!("a\r\nb\r\nc\r\nd\r\n{PROMPT}").as_bytes(),
        100,
        3,
    );
    let live = b.frame(usize::MAX);
    assert_eq!(state.initial(&live, settings), Some((3, 4)));
    assert_eq!(state.initial(&b.frame(100), settings), None);
    assert_eq!(
        state.initial(&frame(&format!("{PROMPT}\x1b[?25l")), settings),
        None
    );
    assert_eq!(
        state.initial(&frame(&format!("{PROMPT}\x1b[?1049h")), settings),
        None
    );
    assert_eq!(
        state.initial(
            &live,
            Settings {
                hint: false,
                ..settings
            }
        ),
        None
    );
    assert!(!state.dismissed());
    assert_eq!(state.initial(&live, settings), Some((3, 4)));
    state.dismiss();
    assert_eq!(state.initial(&live, settings), None);
    assert!(state.dismissed());
}

#[test]
fn execution_dismisses_even_after_clear_but_restarting_gets_a_fresh_hint() {
    let now = Instant::now();
    let settings = Settings::default();
    for tail in [
        "",
        "\r\nout\r\n\x1b]633;D;1\x07\x1b]633;A\x07PS> \x1b]633;B\x07",
    ] {
        let f = frame(&format!("{PROMPT}test\x1b]633;C\x07{tail}"));
        let mut state = State::new(now);
        assert_eq!(state.initial(&f, settings), None);
        assert!(state.dismissed());
        assert_eq!(state.initial(&frame(PROMPT), settings), None);
        assert_eq!(
            State::new(now).initial(&frame(PROMPT), settings),
            Some((0, 4))
        );
    }
}

#[test]
fn resize_uses_the_last_actual_change_and_never_restarts_on_repaint() {
    let start = Instant::now();
    let at = |ms| start + Duration::from_millis(ms);
    let settings = Settings::default();
    let mut state = State::new(start);
    assert_eq!(state.dimensions(at(0), 80, 24, settings), None);
    assert_eq!(state.dimensions(at(999), 90, 24, settings), None);
    assert_eq!(state.dimensions(at(1000), 90, 24, settings), None);
    let first = Some(("100 x 24".to_string(), at(1500)));
    assert_eq!(state.dimensions(at(1000), 100, 24, settings), first);
    assert_eq!(state.dimensions(at(1399), 100, 24, settings), first);
    let second = Some(("100 x 26".to_string(), at(1900)));
    assert_eq!(state.dimensions(at(1400), 100, 26, settings), second);
    assert_eq!(state.dimensions(at(1500), 100, 26, settings), second);
    assert_eq!(state.dimensions(at(1899), 100, 26, settings), second);
    assert_eq!(state.dimensions(at(1900), 100, 26, settings), None);
    assert_eq!(state.dimensions(at(2500), 100, 26, settings), None);
}

#[test]
fn late_first_frame_hidden_dimensions_and_setting_changes_do_not_flash() {
    let start = Instant::now();
    let now = start + Duration::from_secs(2);
    let mut state = State::new(start);
    let on = Settings::default();
    let off = Settings {
        resize: false,
        ..on
    };
    assert_eq!(state.dimensions(now, 80, 24, on), None);
    assert!(state.dimensions(now, 84, 24, on).is_some());
    assert_eq!(state.dimensions(now, 85, 24, off), None);
    assert_eq!(state.dimensions(now, 85, 24, on), None);
    assert!(state.dimensions(now, 85, 25, on).is_some());
    assert_eq!(state.dimensions(now, 0, 25, on), None);
    assert_eq!(state.dimensions(now, 85, 0, on), None);
    assert_eq!(state.dimensions(now, 90, 24, on), None);
}
