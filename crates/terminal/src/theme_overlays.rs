//! Colors painted over the terminal keep their alpha up to the final draw.
use super::{Colors, Kind, Overlays, Rgba, opaque, over};

fn fraction(mut color: Rgba, percent: u16) -> Rgba {
    color[3] = ((u16::from(color[3]) * percent + 50) / 100) as u8;
    color
}

pub(super) fn resolve(kind: Kind, colors: &Colors<'_>) -> Overlays {
    use Kind::*;
    let base = Overlays::default();
    let get = |name: &str| colors.get(name).copied();
    let hc = matches!(kind, HighDark | HighLight);
    // As for the ANSI palette, variants are dark, light, HC dark, HC light.
    let pick = |name: &str, devet: Rgba, variants: [u32; 4]| {
        get(name).unwrap_or_else(|| match kind {
            Devet => devet,
            _ => variants[kind as usize].to_be_bytes(),
        })
    };
    let fg = pick(
        "foreground",
        base.widget_fg,
        [0xccccccff, 0x616161ff, 0xffffffff, 0x292929ff],
    );
    let widget_fg = get("editorWidget.foreground").unwrap_or(fg);
    let contrast = get("contrastBorder").unwrap_or_else(|| match kind {
        HighLight => 0x0f4a85ffu32.to_be_bytes(),
        _ => 0x6fc3dfffu32.to_be_bytes(),
    });
    let focus = pick(
        "focusBorder",
        base.focus,
        [0x007fd4ff, 0x0090f1ff, 0xf38518ff, 0x006bbdff],
    );
    let active = get("contrastActiveBorder").unwrap_or(focus);
    let input_bg = pick(
        "input.background",
        base.input_bg,
        [0x3c3c3cff, 0xffffffff, 0x000000ff, 0xffffffff],
    );
    // Key caps in the initial hint use its currentColor. Keep Devet's own
    // separate key color until the hint has an explicit override.
    let initial_hint = get("terminal.initialHintForeground").unwrap_or_else(|| match kind {
        Devet => base.initial_hint,
        Dark => [255, 255, 255, 0x56],
        Light => [0, 0, 0, 0x77],
        HighDark | HighLight => fg,
    });
    let pending = pick(
        "terminalCommandDecoration.defaultBackground",
        base.pending,
        [0xffffff40, 0x00000040, 0xffffff80, 0x00000040],
    );
    let find = |terminal: &str, editor: &str| get(terminal).or_else(|| get(editor));
    let match_bg = find("terminal.findMatchBackground", "editor.findMatchBackground")
        .unwrap_or_else(|| match kind {
            Devet => base.match_bg,
            Dark => 0x515c6affu32.to_be_bytes(),
            Light => 0xa8ac94ffu32.to_be_bytes(),
            HighDark => {
                // The editor's HC current match uses an opaque fill over the editor background.
                let bg = get("editor.background").map_or([0; 3], |v| over(v, [0; 3]));
                opaque(over(fraction(active, 60), bg))
            }
            HighLight => 0x0f4a85ffu32.to_be_bytes(),
        });
    Overlays {
        initial_hint,
        hint_key: if kind == Devet && get("terminal.initialHintForeground").is_none() {
            base.hint_key
        } else {
            initial_hint
        },
        hint_link: pick(
            "textLink.foreground",
            base.hint_link,
            [0x3794ffff, 0x006ab1ff, 0x21a6ffff, 0x0f4a85ff],
        ),
        widget_bg: pick(
            "editorWidget.background",
            base.widget_bg,
            [0x252526ff, 0xf3f3f3ff, 0x0c141fff, 0xffffffff],
        ),
        widget_fg,
        widget_border: get("editorWidget.border").unwrap_or_else(|| match kind {
            HighDark | HighLight => contrast,
            Devet if get("foreground").is_none() && get("editorWidget.foreground").is_none() => {
                base.widget_border
            }
            _ => fraction(widget_fg, 20),
        }),
        input_bg,
        input_fg: get("input.foreground").unwrap_or_else(|| match kind {
            Devet if get("foreground").is_none() => base.input_fg,
            _ => fg,
        }),
        input_border: get("input.border").unwrap_or_else(|| match kind {
            HighDark | HighLight => contrast,
            Devet if get("input.background").is_none() => base.input_border,
            _ => input_bg,
        }),
        option_bg: get("inputOption.activeBackground").unwrap_or_else(|| match kind {
            Devet if get("focusBorder").is_none() => base.option_bg,
            Dark | Devet => fraction(focus, 40),
            Light => fraction(focus, 20),
            HighDark | HighLight => [0; 4],
        }),
        option_fg: get("inputOption.activeForeground").unwrap_or_else(|| match kind {
            Devet => base.option_fg,
            Dark => [255; 4],
            Light => [0, 0, 0, 255],
            HighDark | HighLight => fg,
        }),
        option_border: get("inputOption.activeBorder").unwrap_or(match kind {
            Devet => base.option_border,
            Dark | Light => [0, 122, 204, 255],
            HighDark | HighLight => contrast,
        }),
        focus,
        error: pick(
            "errorForeground",
            base.error,
            [0xf48771ff, 0xa1260dff, 0xf48771ff, 0xb5200dff],
        ),
        match_bg,
        match_border: find("terminal.findMatchBorder", "editor.findMatchBorder").unwrap_or(
            match kind {
                Devet => base.match_border,
                Dark | Light => [0; 4],
                HighDark | HighLight => active,
            },
        ),
        other_bg: find(
            "terminal.findMatchHighlightBackground",
            "editor.findMatchHighlightBackground",
        )
        .unwrap_or(match kind {
            Devet => base.other_bg,
            Dark | Light => 0xea5c0055u32.to_be_bytes(),
            HighDark => fraction(active, 35),
            HighLight => [0; 4],
        }),
        other_border: find(
            "terminal.findMatchHighlightBorder",
            "editor.findMatchHighlightBorder",
        )
        .unwrap_or(if hc { active } else { base.other_border }),
        guide: get("terminalCommandGuide.foreground").unwrap_or_else(|| {
            if hc {
                get("panel.border").unwrap_or(contrast)
            } else {
                get("list.inactiveSelectionBackground").unwrap_or(match kind {
                    Dark => 0x37373dffu32.to_be_bytes(),
                    Light => 0xe4e6f1ffu32.to_be_bytes(),
                    _ => base.guide,
                })
            }
        }),
        pending,
        running: if kind == Devet && get("terminalCommandDecoration.defaultBackground").is_none() {
            base.running
        } else {
            pending
        },
        passed: pick(
            "terminalCommandDecoration.successBackground",
            base.passed,
            [0x1b81a8ff, 0x2090d3ff, 0x1b81a8ff, 0x007100ff],
        ),
        failed: pick(
            "terminalCommandDecoration.errorBackground",
            base.failed,
            [0xf14c4cff, 0xe51400ff, 0xf14c4cff, 0xb5200dff],
        ),
        ruler_border: get("terminalOverviewRuler.border")
            .or_else(|| get("editorOverviewRuler.border"))
            .unwrap_or(match kind {
                Devet => base.ruler_border,
                HighLight => 0x666666ffu32.to_be_bytes(),
                _ => 0x7f7f7f4du32.to_be_bytes(),
            }),
        ruler_cursor: pick(
            "terminalOverviewRuler.cursorForeground",
            base.ruler_cursor,
            [0xa0a0a0cc; 4],
        ),
        hover: pick(
            "toolbar.hoverBackground",
            base.hover,
            [0x5a5d5e50, 0xb8b8b850, 0, 0],
        ),
        bulb: pick(
            "editorLightBulb.foreground",
            base.bulb,
            [0xffcc00ff, 0xddb100ff, 0xffcc00ff, 0x007accff],
        ),
    }
}
