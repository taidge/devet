//! Profile selection and workspace-scoped default for future terminals.
use super::*;
use crate::terminal::auto_replies::Rules;
use crate::terminal::launch::{self, Options, Split};
use crate::terminal::profiles::{self as model, Catalog, Profile};
use std::fmt::Write as _;
#[derive(Default)]
pub(super) struct State {
    pub(super) preferred: Option<String>,
    serial: u64,
    picker: Option<Picker>,
}
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Location {
    Panel,
    Editor,
    SideEditor,
    // Snapshot the resolved default at the user's original action.
    Default(bool),
}

impl Location {
    pub(super) fn configured(settings: &serde_json::Map<String, serde_json::Value>) -> Self {
        Self::Default(
            settings
                .get("terminal.integrated.defaultLocation")
                .and_then(serde_json::Value::as_str)
                == Some("editor"),
        )
    }

    pub(super) fn editor(self) -> bool {
        matches!(self, Self::Editor | Self::SideEditor | Self::Default(true))
    }

    pub(super) fn split_target(side: usize) -> Self {
        match side {
            EDITOR_SIDE => Self::SideEditor,
            SIDE_EDITOR => Self::Editor,
            _ => Self::Panel,
        }
    }

    fn validate(self, settings: &serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
        if let Self::Default(previous) = self
            && previous != Self::configured(settings).editor()
        {
            return Err("Default terminal location changed. Choose a profile again.".into());
        }
        Ok(())
    }
}

struct Picker {
    location: Location,
    mode: &'static str,
    root: PathBuf,
    owner: Option<u64>,
    focus: Focus,
    query: String,
    catalog: Catalog,
}
#[derive(Clone)]
pub(super) struct Approved {
    pub(super) profile: Profile,
    pub(super) cwd: PathBuf,
    pub(super) split_cwd: Split,
    pub(super) shell_integration: bool,
    pub(super) auto_replies: Rules,
}

pub(super) enum Origin {
    Standard,
    Restore(Box<devet_storage::terminal::Tab>),
    Resources(resources::Directories),
}

impl Launch {
    pub(in crate::app) fn restoring(&self) -> bool {
        matches!(self.origin, Origin::Restore(_))
    }
}

pub(in crate::app) struct Launch {
    pub(super) run: Option<execute::Request>,
    origin: Origin,
    location: Location,
    profile: Profile,
    options: Options,
    shell_integration: bool,
    auto_replies: Rules,
    root: PathBuf,
    owner: Option<u64>,
    split: bool,
    pub(in crate::app) focus: Focus,
}

const NEW: &str = "termProfileNew";
const PANEL: &str = "termProfilePanel";
const EDITOR: &str = "termProfileEditor";
const SPLIT: &str = "termProfileSplit";
const DEFAULT: &str = "termProfileDefault";
use super::auto_replies::SETTING as REPLIES;

// Preserve JSON's distinction between literal backslashes and control bytes.
// JSON alone leaves direction overrides, zero-width characters and Unicode
// line breaks intact. Never let those alter what the review appears to say.
fn quoted_rule(value: &str) -> String {
    let json = serde_json::Value::String(value.to_owned()).to_string();
    let mut result = String::with_capacity(json.len());
    for ch in json.chars() {
        if ch.is_control()
            || (!ch.is_ascii() && (ch.is_whitespace() || ch.escape_debug().nth(1).is_some()))
        {
            for unit in ch.encode_utf16(&mut [0; 2]) {
                write!(result, "\\u{unit:04x}").unwrap();
            }
        } else {
            result.push(ch);
        }
    }
    result
}

pub(super) fn reply_description(rules: &Rules) -> String {
    if rules.is_empty() {
        return "Auto replies are disabled.".into();
    }
    let mut description = format!(
        "Auto replies ({})\nAny terminal output can trigger a reply, including output from untrusted programs. Replies are sent as input and can run commands. Review every pair below. JSON escapes such as \\r and \\n can submit a command.",
        rules.iter().count()
    );
    for (index, (trigger, reply)) in rules.iter().enumerate() {
        write!(
            description,
            "\n\n{}. When {}\n   Send {}",
            index + 1,
            quoted_rule(trigger),
            quoted_rule(reply)
        )
        .unwrap();
    }
    description
}

fn integration_setting(settings: &serde_json::Map<String, serde_json::Value>) -> bool {
    settings
        .get("terminal.integrated.shellIntegration.enabled")
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(true)
}

pub(super) fn shell_integration(root: &Path) -> bool {
    integration_setting(&devet_config::settings::load(root).unwrap_or_default())
}

impl Session {
    pub(super) fn split_directory(&self, mode: Split) -> PathBuf {
        match mode {
            Split::WorkspaceRoot => self.root.clone(),
            Split::Initial => self.launch_dir.clone(),
            Split::Inherited => {
                // Do not allow untrusted OSC directory reports to change
                // the next process's cwd outside the original workspace.
                if let crate::terminal::Directory::Local(dir) = self.term.directory()
                    && let Some(path) = links::workspace_directory(&self.root, &dir)
                {
                    return path;
                }
                self.launch_dir.clone()
            }
        }
    }
}

impl App {
    fn terminal_launch_options(
        &self,
        root: &Path,
        settings: &serde_json::Map<String, serde_json::Value>,
        split: bool,
    ) -> Options {
        let mut options = launch::resolve(root, settings);
        if split && let Some(tab) = self.bottom.current() {
            options.cwd = tab.split_directory(options.split);
        }
        options
    }
    pub(in crate::app) fn preferred_terminal_profile(&self) -> Option<String> {
        self.bottom.profiles.preferred.clone()
    }

    pub(in crate::app) fn restore_terminal_profile(&mut self, name: Option<String>) {
        self.bottom.profiles.preferred =
            name.filter(|s| !s.is_empty() && s.len() <= 256 && !s.contains(char::is_control));
    }

    fn profile_root(&self, split: bool) -> &Path {
        if split && let Some(tab) = self.bottom.current() {
            return &tab.root;
        }
        &self.root
    }

    pub(super) fn default_terminal_profile(&self) -> Result<Option<Profile>, String> {
        let settings = devet_config::settings::load(&self.root).unwrap_or_default();
        let local = self.bottom.profiles.preferred.as_deref();
        let replies = !Rules::from_setting(settings.get(REPLIES))?.is_empty();
        if local.is_none()
            && !replies
            && !settings.keys().any(|k| {
                k.starts_with("terminal.integrated.profiles.")
                    || k.starts_with("terminal.integrated.defaultProfile.")
                    || k.starts_with("terminal.integrated.env.")
                    || matches!(
                        k.as_str(),
                        "terminal.integrated.cwd" | "terminal.integrated.splitCwd"
                    )
            })
        {
            return Ok(None);
        }
        let catalog = model::detect(&settings);
        let index = local
            .and_then(|name| catalog.profiles.iter().position(|p| p.name == name))
            .or(catalog.default);
        let selected = index.and_then(|i| catalog.profiles.into_iter().nth(i));
        if selected.is_none() && replies {
            return Err("No terminal profile available to review auto replies.".into());
        }
        Ok(selected)
    }

    pub(in crate::app) fn terminal_profiles_open(&self) -> bool {
        self.bottom
            .profiles
            .picker
            .as_ref()
            .is_some_and(|p| self.ui.palette.with_untracked(|mode| mode == p.mode))
    }

    pub(in crate::app) fn show_terminal_profiles(&mut self, cmd: &str) -> Result<(), String> {
        if self.review.is_some() || self.process_open() {
            return Err("Close the current dialog first".into());
        }
        let mode = match cmd {
            NEW => NEW,
            PANEL => PANEL,
            EDITOR => EDITOR,
            DEFAULT => DEFAULT,
            SPLIT if self.bottom.current().is_none() => return Err("Open a terminal first".into()),
            SPLIT if self.bottom.split() => {
                return Err("Unsplit the current pair before splitting it again".into());
            }
            SPLIT => SPLIT,
            _ => return Err("Unknown terminal profile command".into()),
        };
        let root = self.profile_root(mode == SPLIT).to_owned();
        let settings = devet_config::settings::load(&root)?;
        let catalog = model::detect(&settings);
        self.close_terminal_menu();
        self.dismiss_terminal_history();
        self.dismiss_terminal_appearance();
        self.hide_term_suggest();
        self.hide_suggestions();
        self.hover_terminal_link(None);
        let focus = if self.focus == Focus::Palette {
            Focus::Code
        } else {
            self.focus
        };
        self.bottom.profiles.serial += 1;
        self.bottom.profiles.picker = Some(Picker {
            location: match mode {
                EDITOR => Location::Editor,
                SPLIT => Location::split_target(self.bottom.side()),
                NEW => Location::configured(&settings),
                _ => Location::Panel,
            },
            mode,
            root,
            owner: self.bottom.current().map(|t| t.id),
            focus,
            query: String::new(),
            catalog,
        });
        self.choice = 0;
        set(self.ui.palette, mode.to_owned());
        set(self.ui.filter, String::new());
        self.focus(Focus::Palette);
        self.choices();
        Ok(())
    }

    pub(in crate::app) fn terminal_profile_choices(&mut self) -> bool {
        if !self.terminal_profiles_open() {
            return false;
        }
        let state = &mut self.bottom.profiles;
        let picker = state.picker.as_mut().unwrap();
        let query = self.ui.filter.get_untracked();
        if query != picker.query {
            state.serial += 1;
            picker.query = query;
            self.choice = 0;
        }
        let mut rows = ui::terminal_profile_rows(
            &picker.catalog,
            state.preferred.as_deref(),
            picker.mode,
            &picker.query,
            state.serial,
        );
        self.choice = self.choice.min(rows.len().saturating_sub(1));
        if let Some(row) = rows.get_mut(self.choice) {
            row.active = true;
        }
        set(self.ui.choices, rows);
        self.reveal_choice();
        true
    }

    pub(in crate::app) fn dismiss_terminal_profiles(&mut self) {
        if self.terminal_profiles_open() {
            set(self.ui.palette, String::new());
            set(self.ui.filter, String::new());
            set(self.ui.choices, vec![]);
            self.choice = 0;
        }
        self.bottom.profiles.picker = None;
    }

    pub(in crate::app) fn cancel_terminal_profiles(&mut self) -> bool {
        if !self.terminal_profiles_open() {
            return false;
        }
        let focus = self.bottom.profiles.picker.as_ref().unwrap().focus;
        self.dismiss_terminal_profiles();
        self.focus(focus);
        true
    }

    pub(in crate::app) fn choose_terminal_profile(
        &mut self,
        token: u64,
        index: usize,
    ) -> Result<(), String> {
        let state = &self.bottom.profiles;
        let Some(p) = &state.picker else {
            return Ok(());
        };
        let split = p.mode == SPLIT;
        let location = p.location;
        if token != state.serial
            || !self.terminal_profiles_open()
            || p.root != self.profile_root(split)
            || p.owner != self.bottom.current().map(|t| t.id)
            || p.query != self.ui.filter.get_untracked()
            || !self.ui.choices.with_untracked(|rows| {
                rows.iter()
                    .any(|row| row.action == Action::TerminalProfile(token, index))
            })
        {
            return Ok(());
        }
        let profile = p.catalog.profiles.get(index).cloned();
        if p.mode == DEFAULT {
            self.bottom.profiles.preferred = profile.map(|p| p.name);
            self.cancel_terminal_profiles();
            return Ok(());
        }
        self.cancel_terminal_profiles();
        if let Some(profile) = profile {
            self.request_profile_at(profile, split, location)?;
        }
        Ok(())
    }

    pub(super) fn request_profile_launch(
        &mut self,
        profile: Profile,
        split: bool,
    ) -> Result<(), String> {
        self.request_profile_at(profile, split, Location::Panel)
    }

    pub(super) fn request_profile_at(
        &mut self,
        profile: Profile,
        split: bool,
        location: Location,
    ) -> Result<(), String> {
        self.request_profile_for(profile, split, location, Origin::Standard)
    }

    pub(super) fn request_profile_for(
        &mut self,
        profile: Profile,
        split: bool,
        location: Location,
        origin: Origin,
    ) -> Result<(), String> {
        let root = self.profile_root(split).to_owned();
        let settings = devet_config::settings::load(&root)?;
        location.validate(&settings)?;
        let editor = location.editor();
        let options = self.terminal_launch_options(&root, &settings, split);
        let plan = Launch {
            location,
            run: None,
            origin,
            profile,
            options,
            shell_integration: integration_setting(&settings),
            auto_replies: Rules::from_setting(settings.get(REPLIES))?,
            root,
            owner: self.bottom.current().map(|t| t.id),
            split,
            focus: if self.focus == Focus::Palette {
                Focus::Code
            } else {
                self.focus
            },
        };
        if !plan.profile.configured
            && plan.options.env.is_empty()
            && plan.options.cwd == plan.root
            && plan.auto_replies.is_empty()
        {
            return self.launch_terminal_profile(plan);
        }
        let p = &plan.profile;
        let mut effective = p.env.clone();
        plan.options.merge_env(&mut effective);
        let vars = effective
            .iter()
            .map(|(key, value)| format!("{} {key}", if value.is_some() { "Set" } else { "Remove" }))
            .collect::<Vec<_>>();
        let (count, folder) = match &plan.origin {
            Origin::Resources(targets) => {
                let folders = targets
                    .paths
                    .iter()
                    .map(|path| resources::folder_label(path))
                    .collect::<Vec<_>>()
                    .join("\n        ");
                let count = match targets.paths.len() {
                    1 => "a terminal".to_string(),
                    n => format!("{n} terminals"),
                };
                (count, folders)
            }
            Origin::Restore(tab) => ("a terminal".into(), resources::folder_label(&tab.cwd)),
            Origin::Standard => {
                let count = if split && plan.owner.is_none() {
                    "two terminals"
                } else {
                    "a terminal"
                };
                (count.into(), resources::folder_label(&plan.options.cwd))
            }
        };
        let mut body = format!(
            "Launch {count} using workspace profile “{}”?\nProgram: {}\nFolder: {}\nArguments: {}\nEnvironment: {}\nShell integration: {}\nOnly approve workspace settings you trust. Restart and Split reuse the approved profile and read the current shell integration setting.",
            p.name,
            p.path.display(),
            folder,
            serde_json::json!(p.args),
            if vars.is_empty() {
                "Inherited".into()
            } else {
                vars.join(", ")
            },
            if plan.shell_integration {
                "Allowed"
            } else {
                "Disabled"
            }
        );
        body.push_str(if matches!(location, Location::SideEditor) {
            "\nLocation: Side Editor"
        } else if editor {
            "\nLocation: Editor"
        } else {
            "\nLocation: Panel"
        });
        if plan.restoring() {
            body.push_str("\nRestoring saved terminal history. No commands will be replayed.");
        }
        if !plan.auto_replies.is_empty() {
            body = format!("{}\n\n{body}", reply_description(&plan.auto_replies));
        }
        self.review(
            Review::TerminalProfile(Box::new(plan)),
            if editor {
                "Launch Terminal in Editor"
            } else {
                "Launch Terminal"
            },
            body,
        );
        Ok(())
    }

    pub(in crate::app) fn launch_terminal_profile(&mut self, plan: Launch) -> Result<(), String> {
        if plan.root != self.profile_root(plan.split)
            || plan.owner != self.bottom.current().map(|t| t.id)
            || (plan.split
                && (self.bottom.split()
                    || plan.location != Location::split_target(self.bottom.side())))
        {
            return Err("Terminal changed. Choose a profile again.".into());
        }
        // Never substitute a new command or modified environment after review.
        let settings = devet_config::settings::load(&plan.root)?;
        plan.location.validate(&settings)?;
        if Rules::from_setting(settings.get(REPLIES))? != plan.auto_replies {
            return Err(
                "Terminal auto replies changed. Review the new settings before launching.".into(),
            );
        }
        if integration_setting(&settings) != plan.shell_integration
            || self.terminal_launch_options(&plan.root, &settings, plan.split) != plan.options
            || !model::detect(&settings).profiles.contains(&plan.profile)
        {
            return Err("Terminal profile changed. Choose it again.".into());
        }
        if let Some(run) = &plan.run {
            run.validate(self)?;
        }
        let mut profile = plan.profile;
        plan.options.merge_env(&mut profile.env);
        let mut launch = Approved {
            profile,
            cwd: plan.options.cwd,
            split_cwd: plan.options.split,
            shell_integration: plan.shell_integration,
            auto_replies: plan.auto_replies,
        };
        match plan.origin {
            Origin::Restore(tab) => {
                launch.cwd = tab.cwd.clone();
                return self.start_revived_terminal(*tab, Some(launch));
            }
            Origin::Resources(targets) => {
                return self.launch_directory_terminals(targets, Some(launch));
            }
            Origin::Standard => {}
        }
        if plan.split && plan.owner.is_none() {
            // Both halves of this pair share a single approval.
            self.spawn_term(false, false, Some(launch.clone()))?;
            launch.cwd = self
                .bottom
                .current()
                .unwrap()
                .split_directory(launch.split_cwd);
        }
        self.spawn_term_at(false, plan.split, Some(launch), plan.location)?;
        self.panel_command("revealTerm")?;
        if let Some(run) = plan.run {
            self.send_editor_run(run)?;
        }
        Ok(())
    }
}
