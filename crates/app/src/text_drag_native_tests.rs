use super::*;
use wingy::event::{ButtonSource, PointerSource};

const TEXT: &str = "abc def\nabc def\nabc def";

fn editor(text: &str, test: impl FnOnce(&mut WindowHost)) {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let window = WindowApp::new();
    let mut host = WindowHost::new(create(&window, &root));
    host.app.bounds = Rect {
        x: 20.,
        y: 45.,
        width: 500.,
        height: 320.,
    };
    host.app.tabs.open(root.join("drag.txt"), text.into());
    host.app.show(None);
    let (_, ed) = host.app.active().unwrap();
    ed.set_head(0, false);
    ed.set_head(3, true);
    host.app.render(true);
    test(&mut host);
}

fn cell(col: usize, row: usize) -> (f64, f64) {
    (
        20. + viewport::x(col) + 1.,
        45. + viewport::TOP + (row as f64 + 0.5) * viewport::LINE,
    )
}

fn button(state: ElementState, (x, y): (f64, f64)) -> WindowEvent {
    WindowEvent::PointerButton {
        device_id: None,
        primary: true,
        state,
        position: (2. * x, 2. * y).into(),
        button: ButtonSource::Mouse(MouseButton::Left),
        is_macos_activation_click: false,
    }
}

fn motion((x, y): (f64, f64)) -> WindowEvent {
    WindowEvent::PointerMoved {
        device_id: None,
        primary: true,
        source: PointerSource::Mouse,
        position: (2. * x, 2. * y).into(),
    }
}

fn key(code: KeyCode, key: K) -> KeyEvent {
    let logical = Key::Named(key);
    KeyEvent {
        physical_key: PhysicalKey::Code(code),
        key_without_modifiers: logical.clone(),
        logical_key: logical,
        text: None,
        text_with_all_modifiers: None,
        location: wingy::keyboard::KeyLocation::Standard,
        state: ElementState::Pressed,
        repeat: false,
    }
}

fn press(host: &mut WindowHost) {
    assert!(host.intercept(&button(ElementState::Pressed, cell(1, 0)), 2.));
    assert!(host.text_drag.is_some());
    assert!(!host.drag);
    let (doc, ed) = host.app.active().unwrap();
    assert_eq!(ed.selected(doc), "abc");
}

#[test]
fn pending_click_collapses_on_release_and_next_click_selects_word() {
    editor(TEXT, |h| {
        press(h);
        let (x, y) = cell(1, 0);
        assert!(h.intercept(&motion((x + 2., y)), 2.));
        assert!(!h.text_drag.as_ref().unwrap().moving);
        assert!(h.intercept(&button(ElementState::Released, (x, y)), 2.));
        let (doc, ed) = h.app.active().unwrap();
        assert_eq!(ed.selected(doc), "");
        assert_eq!(ed.head, 1);
        assert!(h.intercept(&button(ElementState::Pressed, (x, y)), 2.));
        assert!(h.text_drag.is_none());
        assert!(h.intercept(&button(ElementState::Released, (x, y)), 2.));
        let (doc, ed) = h.app.active().unwrap();
        assert_eq!(ed.selected(doc), "abc");
    });
}

#[test]
fn move_or_copy_to_blank_space_and_undo() {
    for mods in [
        ModifiersState::empty(),
        ModifiersState::ALT,
        ModifiersState::CONTROL,
    ] {
        editor(TEXT, |h| {
            press(h);
            let at = cell(20, 0);
            assert!(h.intercept(&motion(at), 2.));
            assert!(h.text_drag.as_ref().unwrap().moving);
            h.mods = mods;
            assert!(h.intercept(&button(ElementState::Released, at), 2.));
            let (doc, ed) = h.app.active().unwrap();
            let copy = mods.alt_key() || (mods.control_key() && !cfg!(target_os = "macos"));
            assert_eq!(
                doc.text,
                if copy {
                    "abc defabc\nabc def\nabc def"
                } else {
                    " defabc\nabc def\nabc def"
                }
            );
            assert_eq!(ed.selected(doc), "abc");
            ed.undo(doc);
            assert_eq!(doc.text, TEXT);
            assert!(!h.poll_text_drag());
        });
    }
}

#[test]
fn trigger_down_inside_selection_can_copy_drag_or_fall_back_to_an_ordinary_click() {
    editor(TEXT, |h| {
        h.mods = if cfg!(target_os = "macos") {
            ModifiersState::META | ModifiersState::ALT
        } else {
            ModifiersState::CONTROL
        };
        press(h);
        assert!(h.intercept(&motion(cell(12, 0)), 2.));
        assert!(h.intercept(&button(ElementState::Released, cell(12, 0)), 2.));
        let (doc, ed) = h.app.active().unwrap();
        assert_eq!(doc.text, "abc defabc\nabc def\nabc def");
        assert_eq!(ed.selected(doc), "abc");
    });
    editor(TEXT, |h| {
        h.mods = ModifiersState::CONTROL;
        press(h);
        assert!(h.intercept(&button(ElementState::Released, cell(1, 0)), 2.));
        let (doc, ed) = h.app.active().unwrap();
        assert_eq!(doc.text, TEXT);
        assert_eq!(ed.selected(doc), "");
        assert_eq!(ed.head, 1);
    });
}

#[test]
fn editor_capture_rejects_escape_blur_changed_selection_and_document() {
    for reason in 0..6 {
        editor(TEXT, |h| {
            press(h);
            let at = cell(6, 0);
            assert!(h.intercept(&motion(at), 2.));
            match reason {
                0 => assert!(h.key(&key(KeyCode::Escape, K::Escape))),
                1 => {
                    h.intercept(&WindowEvent::Focused(false), 2.);
                }
                2 => {
                    h.app.active().unwrap().1.set_head(2, false);
                    assert!(h.poll_text_drag());
                }
                3 => {
                    let path = h.app.root.join("second.txt");
                    h.app.tabs.open(path, TEXT.into());
                    h.app.show(None);
                    assert!(h.poll_text_drag());
                }
                4 => {
                    let (doc, ed) = h.app.active().unwrap();
                    ed.insert(doc, "abc");
                    assert!(h.poll_text_drag());
                }
                _ => {
                    assert!(h.intercept(&button(ElementState::Released, (0., 0.)), 2.));
                }
            }
            assert!(h.text_drag.is_none());
            h.intercept(&button(ElementState::Released, at), 2.);
            assert_eq!(h.app.tabs.current().unwrap().text, TEXT);
        });
    }
}

#[test]
fn stationary_edge_scroll_stops_on_return_or_cancel() {
    editor(&"abc def\n".repeat(80), |h| {
        press(h);
        let last = viewport::rows(h.app.bounds.height) - 1;
        assert!(h.intercept(&motion(cell(5, last)), 2.));
        let g = h.text_drag.as_mut().unwrap();
        assert!(g.deadline.is_some());
        g.deadline = Some(Instant::now());
        assert!(h.poll_text_drag());
        assert_eq!(h.app.active().unwrap().1.top, 1);
        h.intercept(&motion(cell(5, 4)), 2.);
        assert!(h.text_drag.as_ref().unwrap().deadline.is_none());
        h.intercept(&motion(cell(5, last)), 2.);
        assert!(h.text_drag.as_ref().unwrap().deadline.is_some());
        h.cancel_text_drag();
        assert!(!h.poll_text_drag());
        assert_eq!(h.app.active().unwrap().1.top, 1);
    });
}

#[test]
fn column_setting_uses_rectangular_mouse_and_shift_arrow_selection() {
    editor(TEXT, |h| {
        let folder = h.app.root.join(".vscode");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            folder.join("settings.json"),
            r#"{"editor.columnSelection":true}"#,
        )
        .unwrap();
        h.app.reload_editor_settings();
        assert!(!h.app.text_drag_enabled());
        assert!(h.intercept(&button(ElementState::Pressed, cell(1, 0)), 2.));
        assert!(h.text_drag.is_none());
        assert!(h.column_anchor.is_some());
        assert!(h.intercept(&motion(cell(3, 2)), 2.));
        assert!(h.intercept(&button(ElementState::Released, cell(3, 2)), 2.));
        let (_, ed) = h.app.active().unwrap();
        assert_eq!(ed.selection_count(), 3);
        ed.set_head(0, false);
        h.mods = ModifiersState::SHIFT;
        assert!(h.key(&key(KeyCode::ArrowDown, K::ArrowDown)));
        assert_eq!(h.app.active().unwrap().1.selection_count(), 2);
    });
}
