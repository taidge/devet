//! Workbench color roles outside the editor text grid. Values are straight
//! RGBA, first Light, then High Contrast. Dark keeps each control's fallback.
use super::{Rgba, palette::Preset};

pub(super) fn lookup(preset: Preset, key: &str) -> Option<Rgba> {
    preset.pair(match key {
        // Shared text, controls and validation.
        "foreground" => (0x242E3EFF, 0xFFFFFFFF),
        "descriptionForeground" => (0x46566DFF, 0xCBD6E5FF),
        "icon.foreground" => (0x40516BFF, 0xDFECFFFF),
        "disabledForeground" => (0x64728AFF, 0xAFB9C6FF),
        "errorForeground" => (0xA40E25FF, 0xFF8A96FF),
        "focusBorder" | "contrastActiveBorder" => (0x165BB5FF, 0xFFFF00FF),
        "contrastBorder" => (0x8393A9FF, 0xFFFFFFFF),
        "textLink.foreground" => (0x064FA8FF, 0x72E0FFFF),
        "textLink.activeForeground" => (0x033A82FF, 0xFFFF00FF),
        "textCodeBlock.background" | "textPreformat.background" => (0xEAF0F8FF, 0x101D2BFF),
        "textPreformat.foreground" => (0x263D60FF, 0xE1F2FFFF),
        "button.background" => (0x1553A1FF, 0x00457AFF),
        "button.foreground" => (0xFFFFFFFF, 0xFFFFFFFF),
        "button.border" | "button.separator" => (0x839ABCFF, 0x96E9FFFF),
        "button.hoverBackground" => (0x103E81FF, 0x005998FF),
        "button.secondaryBackground" => (0xDFE8F5FF, 0x1A2D45FF),
        "button.secondaryForeground" => (0x203757FF, 0xFFFFFFFF),
        "button.secondaryHoverBackground" => (0xCBDCF4FF, 0x273F60FF),
        "toolbar.hoverBackground" => (0xDEE8F6FF, 0x17334FFF),
        "toolbar.activeBackground" => (0xCCDDF5FF, 0x244669FF),
        "toolbar.hoverOutline" => (0x7696C1FF, 0xFFFF00FF),
        "input.background" | "dropdown.background" | "dropdown.listBackground" => {
            (0xFFFFFFFF, 0x000000FF)
        }
        "input.foreground" | "dropdown.foreground" => (0x18273FFF, 0xFFFFFFFF),
        "input.border" | "dropdown.border" | "checkbox.border" => (0x8594ACFF, 0xC2D8FFFF),
        "input.placeholderForeground" => (0x606F84FF, 0xBCBEC5FF),
        "inputOption.activeBackground" | "checkbox.selectBackground" => (0xC9E0FFFF, 0x173F69FF),
        "inputOption.activeForeground" | "checkbox.foreground" => (0x133D76FF, 0xFFFFFFFF),
        "inputOption.activeBorder" | "checkbox.selectBorder" => (0x4476BBFF, 0x76E0FFFF),
        "inputOption.hoverBackground" => (0xE0ECFBFF, 0x17334FFF),
        "checkbox.background" => (0xD3E5FFFF, 0x073E76FF),
        "inputValidation.errorBackground" => (0xFFE7EBFF, 0x3B101AFF),
        "inputValidation.errorForeground" => (0x971329FF, 0xFFB8BEFF),
        "inputValidation.errorBorder" => (0xBA273BFF, 0xFF7889FF),
        "inputValidation.warningBackground" => (0xFFF1CFFF, 0x352700FF),
        "inputValidation.warningForeground" => (0x7A4100FF, 0xFFDB73FF),
        "inputValidation.warningBorder" => (0x985500FF, 0xFFE660FF),
        "inputValidation.infoBackground" => (0xE1EFFFFF, 0x072847FF),
        "inputValidation.infoForeground" => (0x113E7EFF, 0xB1DBFFFF),
        "inputValidation.infoBorder" => (0x2462B1FF, 0x71CEFFFF),
        "keybindingLabel.background" => (0xE8EEF6FF, 0x0D1826FF),
        "keybindingLabel.foreground" => (0x465972FF, 0xDCEBFFFF),
        "keybindingLabel.border" | "keybindingLabel.bottomBorder" => (0xABBCD1FF, 0xADBDD3FF),

        // Lists keep their original row type colors even on a selection.
        "list.activeSelectionBackground" => (0xC6E0FFFF, 0x083D70FF),
        "list.activeSelectionForeground" | "list.activeSelectionIconForeground" => {
            (0x122B52FF, 0xFFFFFFFF)
        }
        "list.inactiveSelectionBackground" => (0xE0E8F4FF, 0x24354AFF),
        "list.inactiveSelectionForeground" | "list.inactiveSelectionIconForeground" => {
            (0x273952FF, 0xFFFFFFFF)
        }
        "list.hoverBackground" => (0xE1EBF8FF, 0x132E49FF),
        "list.hoverForeground" => (0x142E52FF, 0xFFFFFFFF),
        "list.focusBackground" => (0xBAD8FDFF, 0x104676FF),
        "list.focusForeground" => (0x0F2D55FF, 0xFFFFFFFF),
        "list.focusOutline" | "list.focusAndSelectionOutline" => (0x1961B5FF, 0xFFFF00FF),
        "list.inactiveFocusOutline" => (0x637B9BFF, 0xD4E0EFFF),
        "list.highlightForeground" => (0x0050A1FF, 0xFFDF55FF),
        "list.focusHighlightForeground" => (0x003C7FFF, 0xFFFF00FF),
        "list.dropBackground" => (0xCBE7FFFF, 0x0C3762FF),
        "list.dropBetweenBackground" => (0x047461FF, 0x58FFE5FF),
        "list.errorForeground" => (0xA2152BFF, 0xFFADB4FF),
        "list.warningForeground" => (0x774300FF, 0xFFDC75FF),
        "list.deemphasizedForeground" => (0x65748BFF, 0xBBC3CFFF),
        "badge.background" => (0xDFE9F7FF, 0x162C46FF),
        "badge.foreground" => (0x223F67FF, 0xFFFFFFFF),

        // Window frame, side rail and workbench status.
        "titleBar.activeBackground" => (0xEBF0F8FF, 0x080F18FF),
        "titleBar.activeForeground" => (0x1A2B46FF, 0xFFFFFFFF),
        "titleBar.inactiveBackground" => (0xF4F6FAFF, 0x000000FF),
        "titleBar.inactiveForeground" => (0x54647CFF, 0xCAD3E2FF),
        "titleBar.border" => (0xC9D3E2FF, 0xC7D7EDFF),
        "commandCenter.background" => (0xFBFCFFFF, 0x000000FF),
        "commandCenter.activeBackground" => (0xDCE8F7FF, 0x112E4DFF),
        "commandCenter.foreground" => (0x344761FF, 0xFFFFFFFF),
        "commandCenter.activeForeground" => (0x142F55FF, 0xFFFF00FF),
        "commandCenter.border" | "commandCenter.activeBorder" => (0xB7C5D9FF, 0xADD8FFFF),
        "activityBar.background" => (0xE9EFF8FF, 0x050C15FF),
        "activityBar.border" => (0xC7D2E2FF, 0xDCEBFFFF),
        "activityBar.foreground" => (0x09458EFF, 0xFFFFFFFF),
        "activityBar.inactiveForeground" => (0x566A85FF, 0xCBDBEEFF),
        "activityBar.activeBackground" => (0xD1E3FFFF, 0x123760FF),
        "activityBar.activeBorder" | "activityBar.activeFocusBorder" => (0x1253A4FF, 0xFFFF00FF),
        "activityBarBadge.background" => (0x1957A4FF, 0xFFE652FF),
        "activityBarBadge.foreground" => (0xFFFFFFFF, 0x000000FF),
        "sideBar.background" => (0xF6F8FCFF, 0x000000FF),
        "sideBar.foreground" => (0x24344DFF, 0xFFFFFFFF),
        "sideBar.border" => (0xC8D2E1FF, 0xAFC5DFFF),
        "sideBarTitle.foreground" => (0x192B45FF, 0xFFFFFFFF),
        "sideBarSectionHeader.background" => (0xE6EDF7FF, 0x101E30FF),
        "sideBarSectionHeader.foreground" => (0x1C304DFF, 0xFFFFFFFF),
        "sideBarSectionHeader.border" => (0xCBD6E5FF, 0x93A9C1FF),
        "statusBar.background" | "statusBar.noFolderBackground" => (0xE4EDF9FF, 0x09192BFF),
        "statusBar.foreground" | "statusBar.noFolderForeground" => (0x17375FFF, 0xFFFFFFFF),
        "statusBar.border" | "statusBar.noFolderBorder" => (0xBDCDE3FF, 0xBCD8FFFF),
        "statusBarItem.hoverForeground" => (0x0C2B52FF, 0xFFFFFFFF),
        "statusBarItem.hoverBackground" => (0xCBDFF7FF, 0x15395FFF),
        "statusBarItem.activeBackground" => (0xBED5F3FF, 0x234C75FF),

        // Tabs and editor navigation.
        "editorGroupHeader.tabsBackground" | "editorGroupHeader.noTabsBackground" => {
            (0xEBF0F7FF, 0x090F19FF)
        }
        "editorGroupHeader.tabsBorder" | "editorGroupHeader.border" => (0xD2DBE8FF, 0x91A9C8FF),
        "editorGroup.border" => (0xB6C5D9FF, 0xBAE1FFFF),
        "tab.border" => (0xCBD5E3FF, 0x91A9C8FF),
        "tab.inactiveBackground" | "tab.unfocusedInactiveBackground" => (0xEBF0F7FF, 0x090F19FF),
        "tab.inactiveForeground" | "tab.unfocusedInactiveForeground" => (0x495B74FF, 0xC9D8EBFF),
        "tab.activeBackground" | "tab.unfocusedActiveBackground" => (0xFFFFFFFF, 0x000000FF),
        "tab.activeForeground" | "tab.unfocusedActiveForeground" => (0x122540FF, 0xFFFFFFFF),
        "tab.activeBorder" | "tab.activeBorderTop" => (0x1759AFFF, 0xFFFF00FF),
        "tab.activeModifiedBorder" | "tab.inactiveModifiedBorder" => (0x0B529FFF, 0x65EDFFFF),
        "tab.hoverBackground" => (0xDDE9F9FF, 0x19344FFF),
        "tab.hoverForeground" => (0x153766FF, 0xFFFFFFFF),
        "breadcrumb.background" => (0xF8FAFDFF, 0x050E1BFF),
        "breadcrumb.foreground" => (0x53647DFF, 0xC7D9EFFF),
        "breadcrumb.activeSelectionForeground" => (0x243550FF, 0xFFFFFFFF),
        "breadcrumb.focusForeground" => (0x164A8FFF, 0x8FF4FFFF),

        // Quick input, editor widgets and hierarchical previews.
        "widget.border" | "editorWidget.border" => (0xAEBED4FF, 0xBADBFFFF),
        "widget.shadow" => (0x162B4C36, 0x00000080),
        "editorWidget.background" => (0xF3F6FCFF, 0x091728FF),
        "editorWidget.foreground" => (0x253C5CFF, 0xFFFFFFFF),
        "editorWidget.resizeBorder" => (0x2B68B0FF, 0xFFFF00FF),
        "quickInput.background" | "editorSuggestWidget.background" => (0xFCFDFFFF, 0x070D17FF),
        "quickInput.foreground" | "editorSuggestWidget.foreground" => (0x1A2B48FF, 0xFFFFFFFF),
        "quickInputList.focusBackground" | "editorSuggestWidget.selectedBackground" => {
            (0xCDE2FFFF, 0x0E3F70FF)
        }
        "quickInputList.focusForeground" | "editorSuggestWidget.selectedForeground" => {
            (0x102F59FF, 0xFFFFFFFF)
        }
        "quickInputList.focusHighlightForeground"
        | "editorSuggestWidget.focusHighlightForeground" => (0x00448DFF, 0xFFFF00FF),
        "editorSuggestWidget.highlightForeground" => (0x0354A5FF, 0x75E6FFFF),
        "editorSuggestWidget.border" => (0xA2B2C9FF, 0xB9D9FFFF),
        "pickerGroup.border" => (0xC3CFDFFF, 0x9FBAD9FF),
        "pickerGroup.foreground" => (0x405777FF, 0xDCE9FFFF),
        "peekView.border" => (0x5D86BFFF, 0x88CDFFFF),
        "peekViewTitle.background" => (0xE0EBF9FF, 0x0E213BFF),
        "peekViewTitleLabel.foreground" | "peekViewResult.fileForeground" => {
            (0x1D3456FF, 0xFFFFFFFF)
        }
        "peekViewTitleDescription.foreground" | "peekViewResult.lineForeground" => {
            (0x4C5F79FF, 0xCBDCF3FF)
        }
        "peekViewEditor.background" => (0xFBFCFFFF, 0x000000FF),
        "peekViewEditorLineNumber.foreground" => (0x65738AFF, 0xCBDBEFFF),
        "peekViewEditor.matchHighlightBackground" => (0xDFEFFFFF, 0x0A3453FF),
        "peekViewResult.background" => (0xF3F6FCFF, 0x050E1AFF),
        "peekViewResult.matchHighlightBackground" => (0xFFDF94FF, 0x553B00FF),
        "peekViewResult.selectionBackground" => (0xCFE2FFFF, 0x0A3B70FF),
        "peekViewResult.selectionForeground" => (0x123460FF, 0xFFFFFFFF),
        "editorInlayHint.typeForeground" => (0x07574AFF, 0x99F9EDFF),
        "editorInlayHint.typeBackground" => (0xD8F0EDFF, 0x0C353AFF),
        "editorInlayHint.parameterForeground" => (0x714307FF, 0xFFDA98FF),
        "editorInlayHint.parameterBackground" => (0xF7EBD7FF, 0x342711FF),
        "symbolIcon.folderForeground"
        | "symbolIcon.fileForeground"
        | "symbolIcon.variableForeground" => (0x195AA5FF, 0x97D6FFFF),
        "symbolIcon.classForeground" | "symbolIcon.structForeground" => (0x056355FF, 0x76FFE6FF),
        "symbolIcon.functionForeground"
        | "symbolIcon.methodForeground"
        | "symbolIcon.propertyForeground" => (0x6B3290FF, 0xE6B8FFFF),
        "symbolIcon.constantForeground" | "symbolIcon.namespaceForeground" => {
            (0x804700FF, 0xFFDB90FF)
        }
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::Theme;
    use serde_json::json;

    fn luminance([r, g, b, alpha]: Rgba) -> f64 {
        assert_eq!(alpha, 255);
        let channel = |byte: u8| {
            let v = f64::from(byte) / 255.;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b)
    }

    #[test]
    fn dark_falls_through_and_other_presets_keep_interactive_text_readable() {
        for (foreground, background) in [
            ("titleBar.activeForeground", "titleBar.activeBackground"),
            ("commandCenter.foreground", "commandCenter.background"),
            ("activityBar.inactiveForeground", "activityBar.background"),
            ("activityBar.foreground", "activityBar.activeBackground"),
            ("sideBar.foreground", "sideBar.background"),
            ("descriptionForeground", "sideBarSectionHeader.background"),
            (
                "sideBarSectionHeader.foreground",
                "sideBarSectionHeader.background",
            ),
            ("tab.activeForeground", "tab.activeBackground"),
            ("tab.inactiveForeground", "tab.inactiveBackground"),
            ("tab.hoverForeground", "tab.hoverBackground"),
            ("breadcrumb.foreground", "breadcrumb.background"),
            ("statusBar.foreground", "statusBar.background"),
            (
                "statusBarItem.hoverForeground",
                "statusBarItem.hoverBackground",
            ),
            ("input.foreground", "input.background"),
            (
                "inputOption.activeForeground",
                "inputOption.activeBackground",
            ),
            (
                "list.activeSelectionForeground",
                "list.activeSelectionBackground",
            ),
            (
                "list.inactiveSelectionForeground",
                "list.inactiveSelectionBackground",
            ),
            ("list.focusHighlightForeground", "list.focusBackground"),
            ("list.hoverForeground", "list.hoverBackground"),
            ("quickInput.foreground", "quickInput.background"),
            (
                "quickInputList.focusForeground",
                "quickInputList.focusBackground",
            ),
            ("button.foreground", "button.background"),
            ("button.foreground", "button.hoverBackground"),
            (
                "button.secondaryForeground",
                "button.secondaryHoverBackground",
            ),
            ("editorWidget.foreground", "editorWidget.background"),
            ("badge.foreground", "badge.background"),
            (
                "peekViewResult.selectionForeground",
                "peekViewResult.selectionBackground",
            ),
        ] {
            assert_eq!(lookup(Preset::Dark, foreground), None);
            assert_eq!(lookup(Preset::Dark, background), None);
            for preset in [Preset::Light, Preset::Contrast] {
                let a = luminance(lookup(preset, foreground).unwrap());
                let b = luminance(lookup(preset, background).unwrap());
                let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
                assert!(
                    ratio >= 4.5,
                    "{preset:?} {foreground} on {background}: {ratio}"
                );
            }
        }
    }

    #[test]
    fn customizations_do_not_mix_similar_areas_or_states() {
        let settings = json!({
            "workbench.colorTheme": "Default Light Modern",
            "workbench.colorCustomizations": {
                "sideBar.background": "#112233",
                "statusBar.background": "#ff0000",
                "[Devet Light]": {
                    "statusBar.background": "#10203080",
                    "tab.activeBorderTop": "#abcdef",
                    "quickInputList.focusForeground": "#091827"
                }
            }
        });
        let theme = Theme::read(settings.as_object().unwrap());
        assert_eq!(theme.ui("sideBar.background"), Some([17, 34, 51, 255]));
        assert_eq!(theme.ui("statusBar.background"), Some([16, 32, 48, 128]));
        assert_eq!(theme.ui("tab.activeBorderTop"), Some([171, 205, 239, 255]));
        assert_eq!(
            theme.ui("quickInputList.focusForeground"),
            Some([9, 24, 39, 255])
        );
        for key in [
            "tab.border",
            "list.focusForeground",
            "sideBarSectionHeader.background",
            "editorGroupHeader.tabsBackground",
            "toolbar.activeBackground",
            "statusBarItem.hoverBackground",
        ] {
            assert_eq!(theme.ui(key), Some(lookup(Preset::Light, key).unwrap()));
        }
        assert_eq!(lookup(Preset::Contrast, "unknown.role"), None);
    }
}
