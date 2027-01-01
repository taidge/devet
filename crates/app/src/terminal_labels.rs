//! Labels use a session snapshot. An OSC path is never resolved on disk.
use super::*;
use crate::terminal::Directory;
use crate::terminal_style::windows_path;
use std::borrow::Cow;

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Settings {
    pub(super) title: Option<String>,
    pub(super) description: Option<String>,
    pub(super) separator: Option<String>,
}

impl Settings {
    pub(super) fn load(values: &serde_json::Map<String, serde_json::Value>) -> Self {
        let setting = |key: &str| {
            values
                .get(key)?
                .as_str()
                .filter(|s| s.len() <= 4096)
                .map(str::to_owned)
        };
        Self {
            title: setting("terminal.integrated.tabs.title"),
            description: setting("terminal.integrated.tabs.description"),
            separator: setting("terminal.integrated.tabs.separator"),
        }
    }
}

impl Session {
    // Foreground state only affects labels. Command history and shell-specific
    // input handling still use the shell that originally launched this PTY.
    pub(super) fn process_name(&self) -> &str {
        self.foreground
            .name
            .as_deref()
            .filter(|name| !name.trim().is_empty())
            .unwrap_or(&self.title)
    }

    pub(super) fn display_title(&self) -> &str {
        self.style.display_title(
            self.dynamic_title.as_deref(),
            &self.title,
            self.process_name(),
        )
    }

    pub(super) fn label_pair(&self, settings: &Settings) -> (String, String) {
        let input = Input {
            process: self.process_name(),
            // An explicit sequence placeholder still refers to the raw OSC
            // value, even if the automatic title suppresses a launch path.
            sequence: self.dynamic_title.as_deref(),
            default_title: self.display_title(),
            renamed: self.style.name.is_some(),
            root: &self.root,
            launch_dir: &self.launch_dir,
            directory: &self.directory,
        };
        input.labels(settings)
    }
}

struct Input<'a> {
    process: &'a str,
    sequence: Option<&'a str>,
    default_title: &'a str,
    renamed: bool,
    root: &'a Path,
    launch_dir: &'a Path,
    directory: &'a Directory,
}

impl Input<'_> {
    fn labels(&self, settings: &Settings) -> (String, String) {
        let title = settings.title.as_deref().filter(|_| !self.renamed);
        let description = settings.description.as_deref();
        if title.is_none() && description.is_none() {
            return (self.default_title.to_owned(), name(self.root));
        }
        let root = self.root.to_string_lossy();
        let local;
        let cwd = match self.directory {
            Directory::Launch => {
                local = self.launch_dir.to_string_lossy();
                local.as_ref()
            }
            Directory::Local(path) => {
                local = path.to_string_lossy();
                local.as_ref()
            }
            Directory::Unavailable => "",
        };
        let home = if !cfg!(windows)
            && [title, description]
                .into_iter()
                .flatten()
                .any(|s| s.contains("${cwd"))
        {
            static HOME: std::sync::OnceLock<String> = std::sync::OnceLock::new();
            HOME.get_or_init(|| std::env::var("HOME").unwrap_or_default())
                .as_str()
        } else {
            ""
        };
        let display = tildify(cwd, home);
        let workspace = folder(&root);
        let cwd_folder = if !cwd.is_empty() && !same_folder(&root, cwd) {
            folder(&display)
        } else {
            ""
        };
        let shell = shell_type(self.process);
        let value = |key: &str| match key {
            "process" => self.process,
            "sequence" => self.sequence.unwrap_or_default(),
            "shellType" => shell,
            "workspaceFolder" | "workspaceFolderName" => workspace,
            "cwd" => display.as_ref(),
            "cwdFolder" => cwd_folder,
            // Local, single-root shells have no task or remote host label.
            _ => "",
        };
        let separator = settings.separator.as_deref().unwrap_or(" - ");
        let render = |raw: &str| expand(raw, separator, value);
        let title = match title {
            Some(raw) => render(raw).unwrap_or_else(|| self.process.to_owned()),
            None => self.default_title.to_owned(),
        };
        let detail = match description {
            Some(raw) => render(raw).unwrap_or_default(),
            None => name(self.root),
        };
        (title, detail)
    }
}

pub(super) fn shell_type(process: &str) -> &'static str {
    let executable = process
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim_start_matches('-');
    let stem = executable
        .rsplit_once('.')
        .filter(|(_, ext)| ext.eq_ignore_ascii_case("exe"))
        .map_or(executable, |(stem, _)| stem);
    if stem.eq_ignore_ascii_case("powershell") || stem.eq_ignore_ascii_case("pwsh-preview") {
        return "pwsh";
    }
    [
        "bash", "csh", "fish", "ksh", "sh", "zsh", "pwsh", "cmd", "python", "julia", "nu", "node",
        "xonsh",
    ]
    .into_iter()
    .find(|shell| shell.eq_ignore_ascii_case(stem))
    .unwrap_or_default()
}

fn folder(path: &str) -> &str {
    if windows_path(path) {
        let path = path.trim_end_matches(['/', '\\']);
        path.rsplit_once(['/', '\\']).map_or("", |(_, name)| name)
    } else {
        path.trim_end_matches('/')
            .rsplit('/')
            .next()
            .unwrap_or_default()
    }
}

fn same_folder(root: &str, cwd: &str) -> bool {
    if root == cwd {
        return true;
    }
    if windows_path(root) && windows_path(cwd) {
        let normalize = |c: char| {
            if c == '\\' {
                '/'
            } else {
                c.to_ascii_lowercase()
            }
        };
        root.trim_start_matches(r"\\?\")
            .trim_end_matches(['/', '\\'])
            .chars()
            .map(normalize)
            .eq(cwd
                .trim_start_matches(r"\\?\")
                .trim_end_matches(['/', '\\'])
                .chars()
                .map(normalize))
    } else if cfg!(target_os = "macos") {
        root.trim_end_matches('/')
            .eq_ignore_ascii_case(cwd.trim_end_matches('/'))
    } else {
        root.trim_end_matches('/') == cwd.trim_end_matches('/')
    }
}

fn tildify<'a>(cwd: &'a str, home: &str) -> Cow<'a, str> {
    let home = home.trim_end_matches('/');
    if !windows_path(cwd)
        && !home.is_empty()
        && let Some(suffix) = cwd.strip_prefix(home)
        && (suffix.is_empty() || suffix.starts_with('/'))
    {
        return Cow::Owned(format!("~{suffix}"));
    }
    Cow::Borrowed(cwd)
}

// Defer a separator until a second nonempty field arrives. Repeated
// expansions of a long directory cannot allocate their full size.
fn expand<'a>(template: &str, separator: &str, value: impl Fn(&str) -> &'a str) -> Option<String> {
    const LIMIT: usize = 4096;
    let mut result = String::new();
    let mut pending = false;
    let mut tail = template.trim();
    while !tail.is_empty() && result.len() < LIMIT {
        let text = if let Some(variable) = tail.strip_prefix("${") {
            let Some((key, rest)) = variable.split_once('}') else {
                break;
            };
            tail = rest;
            if key == "separator" {
                pending = !result.is_empty();
                continue;
            }
            value(key)
        } else {
            let (literal, rest) = tail.split_at(tail.find("${").unwrap_or(tail.len()));
            tail = rest;
            literal
        };
        if !text.is_empty() {
            if pending {
                result.push_str(separator);
                pending = false;
            }
            let budget = LIMIT.saturating_sub(result.len());
            result.push_str(&text[..text.floor_char_boundary(budget)]);
        }
    }
    crate::terminal::clean_title(&result)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(directory: &Directory) -> Input<'_> {
        Input {
            process: "pwsh",
            sequence: Some("Build 1"),
            default_title: "Build 1",
            renamed: false,
            root: Path::new("C:/repo"),
            launch_dir: Path::new("C:/repo"),
            directory,
        }
    }

    fn settings(v: serde_json::Value) -> Settings {
        Settings::load(v.as_object().unwrap())
    }

    #[test]
    fn missing_and_empty_fields_are_different_and_aliases_override_templates() {
        let mut tab = input(&Directory::Launch);
        let none = settings(serde_json::json!({
            "terminal.integrated.tabs.title": false,
            "terminal.integrated.tabs.description": "a".repeat(4097),
            "terminal.integrated.tabs.separator": 5
        }));
        assert!(none == Settings::default());
        assert_eq!(tab.labels(&none), ("Build 1".into(), "repo".into()));
        let blank = settings(serde_json::json!({
            "terminal.integrated.tabs.title": " \t ",
            "terminal.integrated.tabs.description": ""
        }));
        assert_eq!(tab.labels(&blank), ("pwsh".into(), String::new()));
        let explicit = settings(serde_json::json!({
            "terminal.integrated.tabs.title": "${cwdFolder}",
            "terminal.integrated.tabs.description": "${process}${separator}${sequence}"
        }));
        assert_eq!(
            tab.labels(&explicit),
            ("pwsh".into(), "pwsh - Build 1".into())
        );
        tab.default_title = "开发";
        tab.renamed = true;
        assert_eq!(
            tab.labels(&explicit),
            ("开发".into(), "pwsh - Build 1".into())
        );
        assert_eq!(tab.labels(&blank), ("开发".into(), String::new()));
    }

    #[test]
    fn foreground_program_and_shell_type_change_independently_of_osc_and_aliases() {
        let options = settings(serde_json::json!({
            "terminal.integrated.tabs.title": "task:${process}",
            "terminal.integrated.tabs.description": "${process}${separator}${shellType}${separator}${sequence}"
        }));
        let mut tab = input(&Directory::Launch);
        for (process, expected) in [
            ("cmd", "cmd - cmd - Build 1"),
            ("node", "node - node - Build 1"),
            ("cargo", "cargo - Build 1"),
            ("PowerShell", "PowerShell - pwsh - Build 1"),
        ] {
            tab.process = process;
            assert_eq!(tab.labels(&Settings::default()).0, "Build 1");
            assert_eq!(
                tab.labels(&options),
                (format!("task:{process}"), expected.into())
            );
            tab.renamed = true;
            tab.default_title = "User name";
            assert_eq!(tab.labels(&options), ("User name".into(), expected.into()));
            tab.renamed = false;
            tab.default_title = "Build 1";
        }
        tab.sequence = None;
        tab.process = "cmd";
        assert_eq!(tab.labels(&options).1, "cmd - cmd");
    }

    #[test]
    fn only_local_paths_contribute_a_cwd_and_only_other_folders_get_a_suffix() {
        let settings = settings(serde_json::json!({
            "terminal.integrated.tabs.title": "${workspaceFolderName}${separator}${cwdFolder}",
            "terminal.integrated.tabs.description": "${workspaceFolder}${separator}${cwd}",
            "terminal.integrated.tabs.separator": " :: "
        }));
        let labels = |directory| input(&directory).labels(&settings);
        assert_eq!(
            labels(Directory::Launch),
            ("repo".into(), "repo :: C:/repo".into())
        );
        assert_eq!(
            labels(Directory::Unavailable),
            ("repo".into(), "repo".into())
        );
        let mut nested = input(&Directory::Launch);
        nested.launch_dir = Path::new("C:/repo/project");
        assert_eq!(
            nested.labels(&settings),
            ("repo :: project".into(), "repo :: C:/repo/project".into())
        );
        let local = |s: &str| Directory::Local(PathBuf::from(s).into());
        assert_eq!(labels(local(r"c:\REPO\")).0, "repo");
        assert_eq!(labels(local(r"\\?\C:\repo")).0, "repo");
        assert_eq!(
            labels(local(r"C:\repo\子 目录\")),
            ("repo :: 子 目录".into(), r"repo :: C:\repo\子 目录\".into())
        );
        assert_eq!(folder(r"/src/a\b/"), r"a\b");
        assert_eq!(folder("C:/"), "");
    }

    #[test]
    fn missing_segments_collapse_and_process_output_is_not_a_second_template() {
        let mut tab = input(&Directory::Launch);
        tab.process = "PowerShell";
        tab.default_title = "PowerShell";
        tab.sequence = Some(r"C:\apps\PowerShell.exe");
        let mut options = settings(serde_json::json!({
            "terminal.integrated.tabs.title": "${separator}${process}${separator}${host}${separator}${task}${separator}${shellType}${separator}",
            "terminal.integrated.tabs.description": "OSC ${sequence}"
        }));
        assert_eq!(
            tab.labels(&options),
            (
                "PowerShell - pwsh".into(),
                r"OSC C:\apps\PowerShell.exe".into()
            )
        );
        options.separator = Some(String::new());
        tab.sequence = Some("${process}");
        assert_eq!(
            tab.labels(&options),
            ("PowerShellpwsh".into(), "OSC ${process}".into())
        );
        options.title = Some("${local}${separator}${unknown}".into());
        assert_eq!(tab.labels(&options).0, "PowerShell");
        assert_eq!(shell_type("/bin/-bash"), "bash");
        assert_eq!(shell_type("/usr/local/bin/-pwsh"), "pwsh");
        assert_eq!(shell_type("/opt/bin/pwsh-preview"), "pwsh");
        assert_eq!(shell_type(r"C:\tools\PWSH-PREVIEW.EXE"), "pwsh");
        assert_eq!(shell_type(r"C:\tools\PowerShell.exe"), "pwsh");
        assert_eq!(shell_type("pwsh-helper"), "");
        assert_eq!(shell_type("powershell_ise.exe"), "");
        assert_eq!(shell_type("not-a-shell"), "");
    }

    #[test]
    fn home_expansion_needs_a_unix_path_component_boundary() {
        assert_eq!(tildify("/home/me", "/home/me/"), "~");
        assert_eq!(tildify("/home/me/project", "/home/me"), "~/project");
        assert_eq!(tildify("/home/me2", "/home/me"), "/home/me2");
        assert_eq!(
            tildify(r"/home/me\project", "/home/me"),
            r"/home/me\project"
        );
        assert_eq!(tildify("C:/home/me", "C:/home/me"), "C:/home/me");
    }

    #[test]
    fn templates_are_bounded_and_cannot_inject_multiline_or_bidi_titles() {
        assert_eq!(
            expand("x\n${sequence}\t", "", |_| "a\u{202e}b").unwrap(),
            "xab"
        );
        let large = "界".repeat(16000);
        let title = expand(&"${cwd}".repeat(500), " - ", |_| &large).unwrap();
        assert_eq!(title, "界".repeat(128));
    }
}
