//! Color product glyphs independently of the Sapid button's text style.
use devet_config::theme::{Rgba, Theme};

const ROLES: [(&str, &str, u32); 17] = [
    ("disabled", "disabledForeground", 0x828EA4FF),
    ("debug-start", "debugIcon.startForeground", 0xB8F6D4FF),
    ("debug-restart", "debugIcon.restartForeground", 0xC1D8FFFF),
    ("debug-continue", "debugIcon.continueForeground", 0xB8F6D4FF),
    ("debug-pause", "debugIcon.pauseForeground", 0xFFDC9EFF),
    ("debug-stop", "debugIcon.stopForeground", 0xFF9CA5FF),
    (
        "debug-disconnect",
        "debugIcon.disconnectForeground",
        0xFF9CA5FF,
    ),
    (
        "debug-reverse-continue",
        "debugIcon.reverseContinueForeground",
        0xB4CCFAFF,
    ),
    (
        "debug-step-into",
        "debugIcon.stepIntoForeground",
        0xB4CCFAFF,
    ),
    ("debug-step-out", "debugIcon.stepOutForeground", 0xB4CCFAFF),
    (
        "debug-step-over",
        "debugIcon.stepOverForeground",
        0xB4CCFAFF,
    ),
    (
        "debug-step-back",
        "debugIcon.stepBackForeground",
        0xB4CCFAFF,
    ),
    (
        "debug-breakpoint",
        "debugIcon.breakpointForeground",
        0xF26C76FF,
    ),
    (
        "debug-breakpoint-disabled",
        "debugIcon.breakpointDisabledForeground",
        0x9BA9BEFF,
    ),
    (
        "debug-breakpoint-unverified",
        "debugIcon.breakpointUnverifiedForeground",
        0xC6AFF3FF,
    ),
    (
        "debug-stackframe",
        "debugIcon.breakpointCurrentStackframeForeground",
        0xFFCE78FF,
    ),
    (
        "debug-stackframe-focused",
        "debugIcon.breakpointStackframeForeground",
        0x92DDBBFF,
    ),
];

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct DebugColors {
    overrides: [Option<Rgba>; ROLES.len()],
}

impl DebugColors {
    pub(crate) fn for_theme(theme: &Theme) -> Self {
        Self {
            overrides: ROLES.map(|(_, key, _)| theme.ui(key)),
        }
    }

    pub(crate) fn get(&self, id: &str, enabled: bool) -> Option<Rgba> {
        let role = match id {
            _ if !enabled => "disabled",
            "debug-restart-frame" => "debug-restart",
            "debug-breakpoint-pending" | "debug-breakpoint-unsupported" => {
                "debug-breakpoint-unverified"
            }
            s if s.starts_with("debug-breakpoint-") => {
                if s.ends_with("-disabled") {
                    "debug-breakpoint-disabled"
                } else if s.ends_with("-unverified") {
                    "debug-breakpoint-unverified"
                } else {
                    "debug-breakpoint"
                }
            }
            _ => id,
        };
        let i = ROLES.iter().position(|(name, _, _)| *name == role)?;
        Some(self.overrides[i].unwrap_or_else(|| ROLES[i].2.to_be_bytes()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn action_and_breakpoint_state_colors_follow_the_color_theme() {
        let config = serde_json::json!({"workbench.colorCustomizations": {
            "debugIcon.stepIntoForeground": "#123456",
            "debugIcon.breakpointUnverifiedForeground": "#fedcba",
            "debugIcon.breakpointDisabledForeground": "#abcdef",
            "disabledForeground": "#555"
        }});
        let colors = DebugColors::for_theme(&Theme::read(config.as_object().unwrap()));
        assert_eq!(colors.get("debug-step-into", true), Some([18, 52, 86, 255]));
        assert_eq!(
            colors.get("debug-step-into", false),
            Some([85, 85, 85, 255])
        );
        assert_eq!(
            colors.get("debug-breakpoint-data-unverified", true),
            Some([254, 220, 186, 255])
        );
        assert_eq!(
            colors.get("debug-breakpoint-log-disabled", true),
            Some([171, 205, 239, 255])
        );
        assert_eq!(
            colors.get("debug-restart-frame", true),
            colors.get("debug-restart", true)
        );
        assert_eq!(colors.get("copy", true), None);
    }
}
