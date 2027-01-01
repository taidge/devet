//! User choices belong to a logical terminal tab, independently of the PTY.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct TabStyle {
    pub(crate) name: Option<String>,
    pub(crate) icon: Option<String>,
    pub(crate) color: Option<&'static str>,
}

pub(crate) fn windows_path(path: &str) -> bool {
    path.starts_with(r"\\")
        || matches!(path.as_bytes(), [drive, b':', b'/' | b'\\', ..] if drive.is_ascii_alphabetic())
}

pub(crate) fn profile_icon(name: &str) -> Option<&'static str> {
    match name {
        "terminal-git-bash" | "git-branch" => Some("git"),
        "terminal-powershell"
        | "terminal-bash"
        | "terminal-cmd"
        | "terminal-linux"
        | "terminal-ubuntu"
        | "terminal-debian" => Some("terminal"),
        _ => ICONS.iter().copied().find(|icon| *icon == name),
    }
}

// Persist an identifier, never a CSS token, font path or live extension handle.
// The upper bound also matches the terminal replay schema.
pub(crate) fn valid_icon_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}
pub(crate) fn saved_icon(id: &str) -> Option<String> {
    valid_icon_id(id).then(|| id.to_owned())
}
pub(crate) fn fallback_icon(id: &str) -> &'static str {
    profile_icon(id).unwrap_or("terminal")
}
impl TabStyle {
    pub(crate) fn from_profile(profile: &crate::terminal::profiles::Profile) -> Self {
        let mut style = Self::default();
        if profile.override_name {
            style.rename(&profile.name);
        }
        style.icon = profile.icon.as_deref().and_then(saved_icon);
        style.color = profile.color.as_deref().and_then(|name| {
            let shade = name.strip_prefix("terminal.ansi").unwrap_or(name);
            COLORS
                .iter()
                .copied()
                .find(|c| c.eq_ignore_ascii_case(shade))
        });
        style
    }
    pub(crate) fn rename(&mut self, raw: &str) {
        if let Some(name) = crate::terminal::clean_title(raw) {
            self.name = Some(name);
        }
    }

    pub(crate) fn display_title<'a>(
        &'a self,
        dynamic: Option<&'a str>,
        launch: &str,
        process: &'a str,
    ) -> &'a str {
        if let Some(name) = self.name.as_deref() {
            return name;
        }
        let Some(title) = dynamic.filter(|value| !value.trim().is_empty()) else {
            return process;
        };
        // ConPTY can leave its startup OSC title in place for the lifetime
        // of the shell. A child process must not make that path reappear.
        let path = title
            .strip_prefix('"')
            .and_then(|s| s.strip_suffix('"'))
            .unwrap_or(title);
        if windows_path(path)
            && let Some((_, file)) = path.rsplit_once(['/', '\\'])
            && let Some((stem, ext)) = file.rsplit_once('.')
            && ext.eq_ignore_ascii_case("exe")
            && (stem.eq_ignore_ascii_case(launch) || stem.eq_ignore_ascii_case(process))
        {
            return process;
        }
        title
    }
}

pub(crate) const COLORS: &[&str] = &[
    "Black", "Red", "Green", "Yellow", "Blue", "Magenta", "Cyan", "White",
];
pub(crate) const ICONS: &[&str] = &[
    "terminal",
    "folder",
    "task",
    "testing",
    "debug",
    "keyboard",
    "config",
    "lock",
    "search",
    "git",
    "rust",
    "python",
    "js",
    "ts",
    "html",
    "json",
    "markdown",
    "css",
    "files",
    "photo",
    "save",
    "command",
    "term-history",
    "split",
    "compare",
    "references",
    "symbol",
    "info",
    "warning",
    "error",
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn product_icon_ids_round_trip_without_accepting_markup_or_oversized_replay_fields() {
        assert_eq!(saved_icon("vendor-shell").as_deref(), Some("vendor-shell"));
        assert_eq!(fallback_icon("vendor-shell"), "terminal");
        assert_eq!(fallback_icon("git-branch"), "git");
        for bad in ["", "../face", "a b", "a.b", "x:color", &"x".repeat(65)] {
            assert!(saved_icon(bad).is_none());
        }
    }

    #[test]
    fn conpty_launch_paths_are_shortened_without_rewriting_user_names() {
        let mut tab = TabStyle::default();
        let path = r"C:\Program Files\PowerShell\7\pwsh.exe";
        assert_eq!(tab.display_title(Some(path), "pwsh", "pwsh"), "pwsh");
        assert_eq!(tab.display_title(Some(path), "pwsh", "node"), "node");
        assert_eq!(
            tab.display_title(Some(r#""C:/bin/PWSH.EXE""#), "pwsh", "cargo"),
            "cargo"
        );
        assert_eq!(
            tab.display_title(Some(r"C:\tools\NODE.exe"), "pwsh", "node"),
            "node"
        );
        assert_eq!(tab.display_title(Some("  "), "pwsh", "node"), "node");
        assert_eq!(tab.display_title(None, "pwsh", "node"), "node");
        assert_eq!(
            tab.display_title(Some("Build pwsh.exe"), "pwsh", "node"),
            "Build pwsh.exe"
        );
        assert_eq!(
            tab.display_title(Some("Build src/pwsh.exe"), "pwsh", "node"),
            "Build src/pwsh.exe"
        );
        assert_eq!(tab.display_title(Some("构建"), "pwsh", "node"), "构建");
        tab.rename(path);
        assert_eq!(tab.display_title(Some("Build"), "pwsh", "node"), path);
    }

    #[test]
    fn aliases_are_bounded_single_lines_and_empty_edits_do_not_reset_them() {
        let mut style = TabStyle::default();
        style.rename("  Build \r\n\u{202e}模块  ");
        assert_eq!(style.name.as_deref(), Some("Build 模块"));
        for empty in ["", " \t ", "\x1b\n\u{2066}\u{feff}"] {
            style.rename(empty);
            assert_eq!(style.name.as_deref(), Some("Build 模块"));
        }
        style.rename(&"界🙂".repeat(80));
        assert_eq!(style.name, Some("界🙂".repeat(64)));
    }

    #[test]
    fn restarting_retains_only_user_choices_and_reset_reveals_the_latest_process_title() {
        let mut tab = TabStyle {
            icon: Some("git".into()),
            color: Some("Blue"),
            ..Default::default()
        };
        assert_eq!(tab.display_title(None, "pwsh", "pwsh"), "pwsh");
        assert_eq!(tab.display_title(Some("Build"), "pwsh", "pwsh"), "Build");
        tab.rename("Work");
        assert_eq!(tab.display_title(Some("Tests"), "pwsh", "node"), "Work");
        let mut restarted = tab.clone();
        assert_eq!(restarted.display_title(None, "pwsh", "pwsh"), "Work");
        restarted.name = None;
        assert_eq!(restarted.display_title(None, "pwsh", "pwsh"), "pwsh");
        assert_eq!(restarted.display_title(Some("New"), "pwsh", "pwsh"), "New");
        assert_eq!(
            (restarted.icon.as_deref(), restarted.color),
            (Some("git"), Some("Blue"))
        );
        assert_eq!(tab.name.as_deref(), Some("Work"));
        assert_eq!(
            TabStyle::default().display_title(None, "pwsh", "pwsh"),
            "pwsh"
        );
    }
}
