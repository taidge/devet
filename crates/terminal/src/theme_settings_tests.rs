use super::*;
use serde_json::json;

fn settings(value: Value) -> Themes {
    Themes::from_settings(value.as_object().unwrap())
}

fn customized(colors: Value) -> Themes {
    settings(json!({"workbench.colorCustomizations": colors}))
}

fn overlays(name: &str, colors: Value) -> Overlays {
    let themes = settings(json!({
        "workbench.colorTheme": name,
        "workbench.colorCustomizations": colors
    }));
    assert_eq!(themes.panel.overlays, themes.editor.overlays);
    themes.editor.overlays
}

#[test]
fn overlay_hints_widgets_and_controls_keep_alpha_and_scoped_resets() {
    let colors = json!({
        "terminal.initialHintForeground":"#1234",
        "textLink.foreground":"#11223344",
        "foreground":"#11223380",
        "editorWidget.background":"#0000",
        "editorWidget.foreground":"#eeeeee80",
        "input.background":"#2345",
        "input.border":"#888",
        "inputOption.activeForeground":"#def",
        "inputOption.activeBorder":"#11002233",
        "focusBorder":"#ffffff80",
        "errorForeground":"#910a",
        "toolbar.hoverBackground":"#1111117F",
        "editorLightBulb.foreground":"#abcdef00",
        "[Devet][*Modern]":{
            "input.border":"default",
            "editorWidget.foreground":"default",
            "terminal.initialHintForeground":"#abc9"
        }
    });
    let o = overlays("Devet", colors.clone());
    assert_eq!(o.hint_key, [170, 187, 204, 153]);
    assert_eq!(o.initial_hint, o.hint_key);
    assert_eq!(o.hint_link, [17, 34, 51, 68]);
    assert_eq!(o.widget_fg, [17, 34, 51, 128]);
    assert_eq!(o.widget_bg, [0; 4]);
    assert_eq!(o.widget_border, [17, 34, 51, 26]);
    assert_eq!(o.input_fg, o.widget_fg);
    assert_eq!(o.input_bg, [34, 51, 68, 85]);
    assert_eq!(o.input_border, o.input_bg);
    assert_eq!(o.option_fg, [221, 238, 255, 255]);
    assert_eq!(o.option_border, [17, 0, 34, 51]);
    assert_eq!(o.focus, [255, 255, 255, 128]);
    assert_eq!(o.option_bg, [255, 255, 255, 51]);
    assert_eq!(o.error, [153, 17, 0, 170]);
    assert_eq!(o.hover, [17, 17, 17, 127]);
    assert_eq!(o.bulb, [171, 205, 239, 0]);
    let light = overlays("Light Modern", colors);
    assert_eq!(light.option_bg, [255, 255, 255, 26]);
    assert_eq!(light.initial_hint, o.initial_hint);
    let overrides = overlays(
        "Default High Contrast",
        json!({
            "editorWidget.border": "#1234",
            "input.foreground": "#5678",
            "input.border": "#9abc",
            "inputOption.activeBackground": "#def0"
        }),
    );
    assert_eq!(overrides.widget_border, [17, 34, 51, 68]);
    assert_eq!(overrides.input_fg, [85, 102, 119, 136]);
    assert_eq!(overrides.input_border, [153, 170, 187, 204]);
    assert_eq!(overrides.option_bg, [221, 238, 255, 0]);
}

#[test]
fn any_terminal_match_component_can_override_its_editor_fallback() {
    let colors = json!({
        "editor.findMatchBackground": "#1234",
        "editor.findMatchBorder": "#2345",
        "editor.findMatchHighlightBackground": "#3456",
        "editor.findMatchHighlightBorder": "#4567",
        "terminal.findMatchBackground": "#9876",
        "terminal.findMatchBorder": "#8765",
        "terminal.findMatchHighlightBackground": "#7654",
        "terminal.findMatchHighlightBorder": "#6543",
        "[Dark*]": {
            "terminal.findMatchBackground": "default",
            "terminal.findMatchBorder": "default",
            "terminal.findMatchHighlightBackground": "default",
            "terminal.findMatchHighlightBorder": "default"
        }
    });
    let dark = overlays("Dark+", colors.clone());
    assert_eq!(dark.match_bg, [17, 34, 51, 68]);
    assert_eq!(dark.match_border, [34, 51, 68, 85]);
    assert_eq!(dark.other_bg, [51, 68, 85, 102]);
    assert_eq!(dark.other_border, [68, 85, 102, 119]);
    let light = overlays("Light+", colors);
    assert_eq!(light.match_bg, [153, 136, 119, 102]);
    assert_eq!(light.match_border, [136, 119, 102, 85]);
    assert_eq!(light.other_bg, [119, 102, 85, 68]);
    assert_eq!(light.other_border, [102, 85, 68, 51]);
}

#[test]
fn command_markers_and_ruler_reset_without_changing_devet_defaults() {
    let colors = json!({
        "terminalCommandDecoration.defaultBackground":"#abc2",
        "terminalCommandDecoration.successBackground":"#0F0",
        "terminalCommandDecoration.errorBackground":"#F00",
        "terminalCommandGuide.foreground":"#fff9",
        "terminalOverviewRuler.border":"#4567",
        "terminalOverviewRuler.cursorForeground":"#6789",
        "editorOverviewRuler.border":"#abcd",
        "list.inactiveSelectionBackground":"#def8",
        "[Light*]":{
            "terminalCommandGuide.foreground":"default",
            "terminalOverviewRuler.border":"default"
        }
    });
    let o = overlays("Devet", colors.clone());
    assert_eq!(o.running, [170, 187, 204, 34]);
    assert_eq!(o.pending, o.running);
    assert_eq!(o.passed, [0, 255, 0, 255]);
    assert_eq!(o.failed, [255, 0, 0, 255]);
    assert_eq!(o.guide, [255, 255, 255, 153]);
    assert_eq!(o.ruler_border, [68, 85, 102, 119]);
    assert_eq!(o.ruler_cursor, [102, 119, 136, 153]);
    let light = overlays("Light Modern", colors);
    assert_eq!(light.ruler_border, [170, 187, 204, 221]);
    assert_eq!(light.guide, [221, 238, 255, 136]);
    let devet = overlays(
        "Devet",
        json!({
            "terminalCommandDecoration.defaultBackground":"#fff",
            "[Devet]":{"terminalCommandDecoration.defaultBackground":"default"}
        }),
    );
    assert_ne!(devet.pending, devet.running);
    assert_eq!(devet, Overlays::default());
}

#[test]
fn overlay_builtin_defaults_include_contrast_borders_and_command_roles() {
    let dark = overlays("Dark Modern", json!({}));
    let light = overlays("Light Modern", json!({}));
    assert_eq!(dark.initial_hint, [255, 255, 255, 86]);
    assert_eq!(light.initial_hint, [0, 0, 0, 119]);
    assert_eq!(dark.widget_border, [204, 204, 204, 51]);
    assert_eq!(light.widget_border, [97, 97, 97, 51]);
    assert_eq!(light.input_border, light.input_bg);
    assert_eq!(dark.option_bg, [0, 127, 212, 102]);
    assert_eq!(light.option_bg, [0, 144, 241, 51]);
    assert_eq!(dark.pending, [255, 255, 255, 64]);
    assert_eq!(light.running, [0, 0, 0, 64]);
    assert_eq!(dark.match_bg, [81, 92, 106, 255]);
    assert_eq!(light.other_bg, [234, 92, 0, 85]);
    let hc = overlays("Default High Contrast", json!({}));
    assert_eq!(hc.running, [255, 255, 255, 128]);
    assert_eq!(hc.match_border, [243, 133, 24, 255]);
    assert_eq!(hc.other_border, hc.match_border);
    assert_eq!(hc.other_bg, [243, 133, 24, 89]);
    assert_eq!(hc.input_border, [111, 195, 223, 255]);
    assert_eq!(hc.widget_border, hc.input_border);
    assert_eq!(hc.guide, hc.input_border);
    let high_light = overlays(
        "Default High Contrast Light",
        json!({
            "contrastBorder":"#678a",
            "contrastActiveBorder":"#89ab",
            "panel.border":"#abcdef",
            "list.inactiveSelectionBackground":"#fff"
        }),
    );
    assert_eq!(high_light.guide, [171, 205, 239, 255]);
    assert_eq!(high_light.option_border, [102, 119, 136, 170]);
    assert_eq!(high_light.match_bg, [15, 74, 133, 255]);
    assert_eq!(high_light.other_bg, [0; 4]);
    assert_eq!(high_light.other_border, [136, 153, 170, 187]);
    assert_eq!(high_light.ruler_border, [102, 102, 102, 255]);
    assert_eq!(high_light.passed, [0, 113, 0, 255]);
    assert_eq!(high_light.failed, [181, 32, 13, 255]);
}

#[test]
fn absent_unknown_and_malformed_settings_keep_devet() {
    for value in [
        json!({}),
        json!({"workbench.colorTheme": "Unknown Extension"}),
        json!({"workbench.colorTheme": 42, "workbench.colorCustomizations": []}),
        json!({"workbench.colorCustomizations": {
            "terminal.background": "#é11",
            "panel.background": null,
            "editor.background": [],
            "terminal.foreground": "not-a-color",
            "terminal.ansiRed": "#+01002",
            "terminal.ansiBrightRed": "#ff11220000",
            "[Devet]": false,
            "[Light*]": {"terminal.foreground": "#fff"}
        }}),
    ] {
        assert_eq!(settings(value), Themes::default());
    }
    assert_eq!(parse("#aBc"), Some([170, 187, 204, 255]));
    assert_eq!(parse("#eF13"), Some([238, 255, 17, 51]));
    assert_eq!(parse("#0102Fe"), Some([1, 2, 254, 255]));
    assert_eq!(parse("#0102Fe00"), Some([1, 2, 254, 0]));
}

#[test]
fn builtin_families_resolve_independent_palettes() {
    let builtin = |name: &str| settings(json!({"workbench.colorTheme": name})).panel;
    let dark = builtin("Dark Modern");
    let light = builtin("Light Modern");
    assert_eq!(dark.background, [30; 3]);
    assert_eq!(dark.ansi[4], [36, 114, 200]);
    assert_eq!(light.background, [255; 3]);
    assert_eq!(light.ansi[2], [16, 124, 16]);
    assert_eq!(light.cursor, light.foreground);
    assert_eq!(light.cursor_accent, light.background);
    let high_dark = builtin("Default High Contrast");
    assert_eq!(high_dark.ansi[12], [92, 92, 255]);
    assert_eq!(high_dark.selection, [243, 245, 24, 255]);
    assert_eq!(high_dark.inactive_selection, [243, 245, 24, 179]);
    assert_eq!(high_dark.selection_foreground, Some([0; 3]));
    assert_eq!(high_dark.sticky_border, Some([111, 195, 223]));
    let high_light = builtin("Default High Contrast Light");
    assert_eq!(high_light.foreground, [41; 3]);
    assert_eq!(high_light.ansi[0], [41; 3]);
    assert_eq!(high_light.selection, [15, 74, 133, 255]);
    assert_eq!(high_light.selection_foreground, Some([255; 3]));
    assert_eq!(builtin("Dark+"), dark);
    assert_eq!(builtin("Devet"), Palette::default());
}

#[test]
fn scoped_colors_override_unscoped_and_default_restores_fallbacks() {
    let mut values = json!({
        "workbench.colorTheme": "Dark Modern",
        "workbench.colorCustomizations": {
            "[Dark Modern]": {"terminal.ansiRed": "default", "terminal.border": "default"},
            "[Other][*Modern]": {"terminal.foreground": "#123"},
            "[Dark*]": {"terminal.ansiCyan": "#456"},
            "[*ark Mo*]": {"terminal.ansiGreen": "#789"},
            "[*]": {"terminalCursor.background": "#abc"},
            "[Dark*ern]": {"terminal.ansiBlue": "#fff"},
            "[dark modern]": {"terminal.ansiBlue": "#fff"},
            "terminal.border": "#fff",
            "panel.border": "#abc",
            "terminal.ansiRed": "#000",
            "terminal.foreground": "#ddd"
        }
    });
    let dark = settings(values.clone()).panel;
    assert_eq!(dark.foreground, [17, 34, 51]);
    assert_eq!(dark.ansi[1], [205, 49, 49]);
    assert_eq!(dark.ansi[2], [119, 136, 153]);
    assert_eq!(dark.ansi[4], [36, 114, 200]);
    assert_eq!(dark.ansi[6], [68, 85, 102]);
    assert_eq!(dark.cursor_accent, [170, 187, 204]);
    assert_eq!(dark.border, Some([170, 187, 204]));
    values["workbench.colorTheme"] = json!("Other");
    let other = settings(values).panel;
    assert_eq!(other.foreground, dark.foreground);
    assert_eq!(other.ansi[1], [0; 3]);
    assert_eq!(other.ansi[2], Palette::default().ansi[2]);
    assert_eq!(other.border, Some([255; 3]));
}

#[test]
fn all_sixteen_ansi_slots_can_change_independently() {
    let mut colors = Map::new();
    for (i, (key, _)) in ANSI.iter().enumerate() {
        colors.insert((*key).into(), Value::String(format!("#{i:02x}1122FF")));
    }
    let palettes = customized(Value::Object(colors));
    assert_eq!(palettes.editor, palettes.panel);
    for (i, color) in palettes.panel.ansi.iter().enumerate() {
        assert_eq!(*color, [i as u8, 17, 34]);
    }
    assert_eq!(customized(json!({})), Themes::default());
}

#[test]
fn layered_colors_are_composited_for_each_surface() {
    let colors = customized(json!({
        "editor.background": "#000",
        "panel.background": "#fff",
        "terminal.background": "#0000",
        "terminal.foreground": "#00f8",
        "terminal.ansiRed": "#ff000080"
    }));
    assert_eq!(colors.editor.background, [0; 3]);
    assert_eq!(colors.panel.background, [255; 3]);
    assert_eq!(colors.editor.foreground, [0, 0, 136]);
    assert_eq!(colors.panel.foreground, [119, 119, 255]);
    assert_eq!(colors.editor.ansi[1], [128, 0, 0]);
    assert_eq!(colors.panel.ansi[1], [255, 127, 127]);
    for palette in [colors.editor, colors.panel] {
        assert_eq!(palette.cursor, palette.foreground);
        assert_eq!(palette.cursor_accent, palette.background);
        assert_eq!(palette.sticky, palette.background);
    }
    let layered = customized(json!({
        "editor.background": "#000", "panel.background": "#fff", "terminal.background": "#ff000080"
    }));
    assert_eq!(layered.panel.background, [255, 127, 127]);
    assert_eq!(layered.editor.background, [128, 0, 0]);
    let fallback = customized(json!({"editor.background":"#123"}));
    assert_eq!(fallback.editor, fallback.panel);
    assert_eq!(fallback.panel.background, [17, 34, 51]);
}

#[test]
fn selection_alpha_and_cursor_sticky_and_split_borders_are_independent() {
    let selection = customized(json!({"editor.selectionBackground": "#1235"})).panel;
    assert_eq!(selection.selection, [17, 34, 51, 85]);
    assert_eq!(selection.inactive_selection, [17, 34, 51, 43]);
    let p = customized(json!({
        "[Devet]": {
            "terminal.selectionBackground": "#12345678",
            "terminal.inactiveSelectionBackground": "#1234",
            "terminal.selectionForeground": "#fed",
            "terminalCursor.foreground": "#000",
            "terminalCursor.background": "#fff8",
            "terminalStickyScroll.background": "#123",
            "terminalStickyScrollHover.background": "#fff8",
            "terminalStickyScroll.border": "#456",
            "terminal.border": "#789"
        },
        "panel.border": "#abc",
        "editor.selectionBackground": "#00f"
    }))
    .panel;
    assert_eq!(p.selection, [18, 52, 86, 120]);
    assert_eq!(p.inactive_selection, [17, 34, 51, 68]);
    assert_eq!(p.selection_foreground, Some([255, 238, 221]));
    assert_eq!(p.cursor, [0; 3]);
    assert_eq!(p.cursor_accent, [136; 3]);
    assert_eq!(p.sticky, [17, 34, 51]);
    assert_eq!(p.sticky_hover, [144, 152, 160]);
    assert_eq!(p.sticky_border, Some([68, 85, 102]));
    assert_eq!(p.border, Some([119, 136, 153]));
}

#[test]
fn devet_aliases_and_scoped_colors_follow_workbench_precedence() {
    for (devet, alias) in [
        ("Devet Light", "Default Light"),
        ("Devet High Contrast", "High Contrast Dark"),
        ("Devet High Contrast Light", "Default High Contrast Light"),
    ] {
        let palette = |name: &str| settings(json!({"workbench.colorTheme":name}));
        assert_eq!(palette(devet), palette(alias));
        assert_ne!(palette(devet), Themes::default());
    }
    let value = json!({"workbench.colorTheme":"Light+","workbench.colorCustomizations":{
        "[Devet Light]":{"terminal.foreground":"#456","terminal.ansiBlue":"default"},
        "[*Light*]":{"terminal.foreground":"#123","terminal.ansiBlue":"#fed"}
    }});
    let result = settings(value.clone()).panel;
    let workbench = devet_config::theme::Theme::read(value.as_object().unwrap());
    assert_eq!(result.foreground, [0x44, 0x55, 0x66]);
    assert_eq!(
        workbench.ui("terminal.foreground"),
        Some([0x44, 0x55, 0x66, 255])
    );
    assert_eq!(
        result.ansi[4],
        settings(json!({"workbench.colorTheme":"Light+"}))
            .panel
            .ansi[4]
    );
}
