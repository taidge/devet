//! Panel chrome and the decorations surrounding editor/terminal content.
// The actual cell grid uses the Glitty palette, including ANSI and RGB.
use super::{Rgba, palette::Preset};
pub(super) fn lookup(preset: Preset, key: &str) -> Option<Rgba> {
    preset.pair(match key {
        "panel.background" | "terminal.background" | "terminalCursor.background" => {
            (0xffffffff, 0x000000ff)
        }
        "panel.border"
        | "panelSection.border"
        | "terminal.border"
        | "notifications.border"
        | "editorOverviewRuler.border"
        | "terminalOverviewRuler.border"
        | "editorStickyScroll.border"
        | "terminalStickyScroll.border" => (0xb3bfd1ff, 0xcad8eaff),
        "panelSectionHeader.background"
        | "terminalStickyScroll.background"
        | "notificationCenterHeader.background" => (0xeef3f9ff, 0x0e2036ff),
        "panelTitle.activeForeground"
        | "panelSectionHeader.foreground"
        | "notifications.foreground" => (0x1d3254ff, 0xffffffff),
        "panelTitle.inactiveForeground"
        | "terminal.initialHintForeground"
        | "editorCodeLens.foreground"
        | "editorGutter.foldingControlForeground" => (0x465b76ff, 0xd1e2ffff),
        "panelTitle.activeBorder"
        | "notificationsInfoIcon.foreground"
        | "tab.unfocusedActiveBorder" => (0x075ab5ff, 0x66cfffff),
        "notifications.background" => (0xf9fbffff, 0x071321ff),
        "scrollbarSlider.hoverBackground" | "minimapSlider.hoverBackground" => {
            (0x53678599, 0xffffff99)
        }
        "scrollbarSlider.activeBackground" => (0x405575c0, 0xffffffbb),

        "terminal.foreground"
        | "terminalCursor.foreground"
        | "terminalOverviewRuler.cursorForeground" => (0x333333ff, 0xffffffff),
        "terminal.selectionBackground" => (0xadd6ffff, 0xf3f518ff),
        "terminal.findMatchBackground" => (0xff9b3470, 0xffb1008a),
        "terminal.findMatchHighlightBackground" => (0xffac304b, 0xffcc0060),
        "terminal.findMatchBorder" | "editor.findMatchHighlightBorder" => (0x925000ff, 0xffcb4dff),
        "terminal.ansiYellow" | "editorLightBulb.foreground" | "debugIcon.stackframeForeground" => {
            (0x845000ff, 0xffd452ff)
        }
        "terminal.hoverHighlightBackground" | "terminal.bellBackground" => (0x245cb530, 0x85c3ff50),
        "terminalCommandDecoration.defaultBackground" | "terminalCommandGuide.foreground" => {
            (0x526682ff, 0xe5eeffff)
        }
        "terminalCommandDecoration.successBackground" => (0x106638ff, 0x80f9a8ff),
        "terminalCommandDecoration.errorBackground" => (0xac1632ff, 0xff99a8ff),
        "terminalStickyScrollHover.background"
        | "editor.snippetFinalTabstopHighlightBackground" => (0xd7e7faff, 0x19345bff),

        "editorBracketMatch.border" | "editor.wordHighlightBorder" => (0x247674ff, 0x7dffdeff),
        "editor.linkedEditingBorder" => (0x8a389eff, 0xf8b0ffff),
        "editor.wordHighlightStrongBorder" => (0x904b04ff, 0xffcb72ff),
        "editor.wordHighlightTextBorder" | "editor.snippetTabstopHighlightBorder" => {
            (0x697c92ff, 0xc8d9f2ff)
        }
        "editor.snippetFinalTabstopHighlightBorder" => (0x165abaff, 0x7bccffff),
        _ => return None,
    })
}
