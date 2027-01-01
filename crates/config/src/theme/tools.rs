//! Tool-specific workbench colours. Dark intentionally leaves these unset:
//! its controls keep their existing CSS fallbacks, including alpha.
use super::{Rgba, palette::Preset};

pub(super) fn lookup(preset: Preset, key: &str) -> Option<Rgba> {
    preset.pair(match key {
        // Version control and history graph. The same accents are used for
        // the edges of the graph and the corresponding reference labels.
        "gitDecoration.addedResourceForeground"
        | "gitDecoration.untrackedResourceForeground"
        | "scmGraph.historyItemHoverAdditionsForeground" => (0x176839FF, 0x9CF29BFF),
        "gitDecoration.modifiedResourceForeground" => (0x875300FF, 0xFFD166FF),
        "gitDecoration.deletedResourceForeground"
        | "gitDecoration.stageDeletedResourceForeground"
        | "scmGraph.historyItemHoverDeletionsForeground" => (0xAB2530FF, 0xFF94A3FF),
        "gitDecoration.renamedResourceForeground" => (0x026474FF, 0x83F7E8FF),
        "gitDecoration.conflictingResourceForeground" => (0xA62B00FF, 0xFFA86BFF),
        "gitDecoration.ignoredResourceForeground" => (0x637086FF, 0xC0CBDDFF),
        "gitDecoration.submoduleResourceForeground" => (0x6335A7FF, 0xD8B3FFFF),
        "gitDecoration.stageModifiedResourceForeground"
        | "scmGraph.historyItemRefColor"
        | "charts.blue" => (0x174F9DFF, 0x81D1FFFF),
        "scmGraph.historyItemRemoteRefColor" | "charts.purple" => (0x683797FF, 0xDBAEFFFF),
        "scmGraph.historyItemBaseRefColor" => (0x8B4800FF, 0xFFBD72FF),
        "scmGraph.historyItemHoverDefaultLabelForeground"
        | "scmGraph.historyItemHoverLabelForeground" => (0x183556FF, 0xFFFFFFFF),
        "scmGraph.historyItemHoverDefaultLabelBackground" => (0xDAE7FAFF, 0x123354FF),
        "scmGraph.foreground1" => (0x1158BAFF, 0x72C7FFFF),
        "scmGraph.foreground2" | "charts.green" => (0x006947FF, 0x82EDB5FF),
        "scmGraph.foreground3" => (0x7445A4FF, 0xDFB3FFFF),
        "scmGraph.foreground4" | "charts.orange" => (0x9B5200FF, 0xFFB466FF),
        "scmGraph.foreground5" | "charts.red" => (0xAD3053FF, 0xFF95ABFF),
        "charts.lines" => (0x77869AFF, 0xAFBBCDFF),
        "charts.yellow" => (0x7C5A00FF, 0xFFE36FFF),
        "charts.foreground" => (0x243046FF, 0xFFFFFFFF),

        // Keep the backgrounds light/dark enough for unchanged source text
        // and the more saturated inserted/removed foregrounds.
        "diffEditor.border" | "merge.border" => (0xB5C3D6FF, 0xBDCCDFFF),
        "diffEditor.diagonalFill" => (0xEAEFF6FF, 0x171E28FF),
        "diffEditor.insertedLineBackground" => (0xE1F6E7FF, 0x093119FF),
        "diffEditor.insertedTextBackground" => (0xAFEDBEFF, 0x10552BFF),
        "diffEditor.insertedTextBorder" => (0x288345FF, 0x91FF83FF),
        "diffEditor.removedLineBackground" => (0xFFE8EAFF, 0x3F0D1BFF),
        "diffEditor.removedTextBackground" => (0xFFBFC9FF, 0x68122DFF),
        "diffEditor.removedTextBorder" => (0xAE153BFF, 0xFF97BEFF),
        "diffEditor.unchangedCodeBackground" => (0xF3F5F9FF, 0x0D1119FF),
        "diffEditor.unchangedRegionBackground" => (0xE8EFFBFF, 0x17263BFF),
        "diffEditor.unchangedRegionForeground" => (0x284876FF, 0xCEE8FFFF),
        "diffEditor.unchangedRegionShadow" => (0x11224433, 0x000000CC),
        "merge.currentHeaderBackground" => (0xCCF1DEFF, 0x103A2DFF),
        "merge.currentContentBackground" => (0xE2F6ECFF, 0x09241BFF),
        "merge.incomingHeaderBackground" => (0xD6E7FFFF, 0x123559FF),
        "merge.incomingContentBackground" => (0xEAF2FFFF, 0x081E39FF),
        "merge.commonHeaderBackground" => (0xE6EBF4FF, 0x202632FF),
        "merge.commonContentBackground" => (0xF6EFE5FF, 0x2F2112FF),
        "mergeEditor.change.background" => (0xE2F5E6FF, 0x08341FFF),
        "mergeEditor.change.word.background" => (0xFFE1A5FF, 0x634208FF),
        "mergeEditor.conflict.unhandledUnfocused.border" => (0xA8660EFF, 0xFFC648FF),
        "mergeEditor.conflict.unhandledFocused.border" => (0x914000FF, 0xFFFF00FF),
        "mergeEditor.conflict.handledUnfocused.border" => (0x8291A6FF, 0xA9B9CFFF),
        "mergeEditor.conflict.handledFocused.border" => (0x075FBFFF, 0x52DDFFFF),

        "debugToolBar.background" => (0xF3F6FBFF, 0x101923FF),
        "debugToolBar.border" => (0xA8B5C7FF, 0xB8CBE1FF),
        "debugIcon.breakpointForeground" => (0xBB1A26FF, 0xFF7886FF),
        "debugIcon.breakpointDisabledForeground" => (0x66748BFF, 0xB0BDD0FF),
        "debugIcon.breakpointUnverifiedForeground" => (0x8A4300FF, 0xFFB261FF),
        "debugIcon.breakpointCurrentStackframeForeground" => (0x855100FF, 0xFFDC5BFF),
        "debugIcon.breakpointStackframeForeground" => (0x126549FF, 0x81FFD0FF),
        "debugIcon.startForeground" | "debugIcon.restartForeground" => (0x106134FF, 0x93F9A1FF),
        "debugIcon.disconnectForeground" | "debugIcon.stopForeground" => (0xAF1935FF, 0xFF97A5FF),
        "debugIcon.pauseForeground" => (0x805000FF, 0xFFDB61FF),
        "debugIcon.continueForeground"
        | "debugIcon.reverseContinueForeground"
        | "debugIcon.stepBackForeground"
        | "debugIcon.stepIntoForeground"
        | "debugIcon.stepOutForeground"
        | "debugIcon.stepOverForeground" => (0x094F9CFF, 0x91CDFFFF),
        "debugTokenExpression.name" => (0x115292FF, 0x93D4FFFF),
        "debugTokenExpression.value" => (0x583700FF, 0xFFE2A6FF),
        "debugTokenExpression.type" => (0x6E3093FF, 0xE6B8FFFF),
        "debugTokenExpression.string" => (0x115E34FF, 0x9EF9ADFF),
        "debugTokenExpression.number" => (0x8F3800FF, 0xFFCF8AFF),
        "debugTokenExpression.boolean" => (0x823881FF, 0xFFB7FEFF),
        "debugTokenExpression.error" | "debugConsole.errorForeground" => (0xAB1732FF, 0xFF96A5FF),
        "debugView.exceptionLabelBackground" | "debugExceptionWidget.background" => {
            (0xFFE7EAFF, 0x400A1AFF)
        }
        "debugView.exceptionLabelForeground" => (0x8D152DFF, 0xFFB0BCFF),
        "debugExceptionWidget.border" => (0xB62239FF, 0xFF778DFF),
        "debugView.stateLabelBackground" => (0xCEDFF6FF, 0x083351FF),
        "debugView.stateLabelForeground" => (0x14376BFF, 0xE5F8FFFF),
        "debugView.valueChangedHighlight" => (0xFFE9B5FF, 0x392911FF),
        "debugConsole.sourceForeground" => (0x1953A1FF, 0x8CD2FFFF),
        "debugConsole.infoForeground" => (0x355875FF, 0xCAF0FFFF),
        "debugConsole.warningForeground" => (0x835200FF, 0xFFDD77FF),
        "debugConsoleInput.foreground" => (0x143A69FF, 0xD4EEFFFF),
        "debugConsoleInputIcon.foreground" => (0x0A559AFF, 0x72CDFFFF),

        "problemsErrorIcon.foreground" | "testing.iconErrored" | "testing.iconFailed" => {
            (0xAD162BFF, 0xFF889BFF)
        }
        "problemsWarningIcon.foreground" => (0x865300FF, 0xFFDE50FF),
        "problemsInfoIcon.foreground" | "testing.iconQueued" => (0x104FA1FF, 0x81D5FFFF),
        "testing.iconPassed" | "testing.runAction" => (0x126738FF, 0x94FFA1FF),
        "testing.iconUnset" | "testing.iconSkipped" => (0x5A6980FF, 0xBBCCDDFF),

        "menu.background" | "editorHoverWidget.background" => (0xFFFFFFFF, 0x000000FF),
        "menu.foreground" | "editorHoverWidget.foreground" => (0x1D2A3CFF, 0xFFFFFFFF),
        "menu.border" | "editorHoverWidget.border" => (0x94A5BFFF, 0xD7E8FFFF),
        "menu.selectionBackground" => (0xD2E4FFFF, 0x073A64FF),
        "menu.selectionForeground" => (0x092C56FF, 0xFFFFFFFF),
        "menu.selectionBorder" => (0x1058B0FF, 0xFFFF00FF),
        "menu.separatorBackground" => (0xBAC6D7FF, 0xA1B9D6FF),
        "editorHoverWidget.statusBarBackground" => (0xEAF0F9FF, 0x162438FF),
        "editorLightBulb.foreground" => (0x8A5900FF, 0xFFE772FF),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use serde_json::json;

    #[test]
    fn signature_highlight_inherits_list_color_unless_overridden() {
        let mut s = json!({"workbench.colorCustomizations":{"list.highlightForeground":"#123456"}});
        let color = |s: &serde_json::Value| {
            Theme::read(s.as_object().unwrap()).ui("editorHoverWidget.highlightForeground")
        };
        assert_eq!(color(&s), Some([0x12, 0x34, 0x56, 0xff]));
        s["workbench.colorCustomizations"]["editorHoverWidget.highlightForeground"] =
            json!("#fedcba");
        assert_eq!(color(&s), Some([0xfe, 0xdc, 0xba, 0xff]));
    }
    #[test]
    fn tool_preferences_keep_independent_roles_and_alpha() {
        let settings = json!({
            "workbench.colorTheme": "Devet Light",
            "workbench.colorCustomizations": {
                "gitDecoration.renamedResourceForeground": "#345",
                "debugIcon.breakpointDisabledForeground": "#abc",
                "debugTokenExpression.value": "#506070",
                "problemsWarningIcon.foreground": "#936805",
                "diffEditor.insertedLineBackground": "#11aa4466",
                "[Devet Light]": {
                    "merge.incomingHeaderBackground": "#0483",
                    "debugConsole.errorForeground": "#ff1100"
                }
            }
        });
        let theme = Theme::read(settings.as_object().unwrap());
        assert_eq!(
            theme.ui("gitDecoration.renamedResourceForeground"),
            Some([51, 68, 85, 255])
        );
        assert_eq!(
            theme.ui("debugIcon.breakpointDisabledForeground"),
            Some([170, 187, 204, 255])
        );
        assert_eq!(
            theme.ui("debugTokenExpression.value"),
            Some([80, 96, 112, 255])
        );
        assert_eq!(
            theme.ui("problemsWarningIcon.foreground"),
            Some([147, 104, 5, 255])
        );
        assert_eq!(
            theme.ui("diffEditor.insertedLineBackground"),
            Some([17, 170, 68, 102])
        );
        assert_eq!(
            theme.ui("merge.incomingHeaderBackground"),
            Some([0, 68, 136, 51])
        );
        assert_eq!(
            theme.ui("debugConsole.errorForeground"),
            Some([255, 17, 0, 255])
        );
        for key in [
            "gitDecoration.addedResourceForeground",
            "debugIcon.breakpointForeground",
            "debugTokenExpression.name",
            "debugConsole.warningForeground",
            "problemsErrorIcon.foreground",
            "diffEditor.insertedTextBackground",
            "merge.currentHeaderBackground",
            "mergeEditor.change.word.background",
            "scmGraph.foreground3",
            "testing.iconFailed",
        ] {
            assert_eq!(Theme::default().ui(key), None, "{key}");
            assert_eq!(
                theme.ui(key).unwrap(),
                lookup(Preset::Light, key).unwrap(),
                "{key}"
            );
        }
        assert_eq!(lookup(Preset::Contrast, "unknown.panel"), None);
    }

    fn luminance([r, g, b, _]: Rgba) -> f64 {
        let linear = |value: u8| {
            let value = f64::from(value) / 255.;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear(r) + 0.7152 * linear(g) + 0.0722 * linear(b)
    }

    #[test]
    fn tool_text_remains_readable_on_matching_surfaces() {
        for preset in [Preset::Light, Preset::Contrast] {
            for (text, surface) in [
                (
                    "gitDecoration.addedResourceForeground",
                    "diffEditor.insertedLineBackground",
                ),
                (
                    "gitDecoration.deletedResourceForeground",
                    "diffEditor.removedLineBackground",
                ),
                (
                    "gitDecoration.addedResourceForeground",
                    "merge.currentHeaderBackground",
                ),
                (
                    "scmGraph.historyItemRefColor",
                    "merge.incomingHeaderBackground",
                ),
                (
                    "diffEditor.unchangedRegionForeground",
                    "diffEditor.unchangedRegionBackground",
                ),
                (
                    "debugView.exceptionLabelForeground",
                    "debugView.exceptionLabelBackground",
                ),
                (
                    "debugView.stateLabelForeground",
                    "debugView.stateLabelBackground",
                ),
                ("debugTokenExpression.name", "editorHoverWidget.background"),
                ("debugTokenExpression.value", "editorHoverWidget.background"),
                (
                    "debugConsole.errorForeground",
                    "debugExceptionWidget.background",
                ),
                (
                    "debugIcon.startForeground",
                    "diffEditor.insertedLineBackground",
                ),
                ("menu.foreground", "menu.background"),
                ("menu.selectionForeground", "menu.selectionBackground"),
            ] {
                let a = luminance(lookup(preset, text).unwrap());
                let b = luminance(lookup(preset, surface).unwrap());
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(ratio >= 4.5, "{preset:?} {text} on {surface}: {ratio}");
            }
        }
    }
}
