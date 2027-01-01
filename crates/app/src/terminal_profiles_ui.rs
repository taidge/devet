//! Terminal profile choices always refer to the original discovery snapshot.
use super::*;
use crate::terminal::profiles::Catalog;

pub(crate) fn terminal_profile_rows(
    catalog: &Catalog,
    preferred: Option<&str>,
    mode: &str,
    filter: &str,
    serial: u64,
) -> Vec<Item> {
    let local = preferred.and_then(|name| catalog.profiles.iter().position(|p| p.name == name));
    let default = local.or(catalog.default);
    let missing = if local.is_some() {
        None
    } else {
        preferred.or(catalog.missing_default.as_deref())
    };
    let mut rows = Vec::new();
    let query = filter.to_lowercase().replace('\\', "/");
    let matches = |name: &str, detail: &str| {
        if query.trim().is_empty() {
            return true;
        }
        let full = format!("{name} {detail}").to_lowercase().replace('\\', "/");
        query.split_whitespace().all(|term| full.contains(term))
    };
    for (index, profile) in catalog.profiles.iter().enumerate() {
        let current = Some(index) == default;
        let mut tag = if current {
            "Default · ".to_string()
        } else {
            String::new()
        };
        tag.push_str(if profile.configured {
            "Workspace"
        } else {
            "Detected"
        });
        // The picker and its search deliberately omit arguments and environment
        // values. The launch review is responsible for inspecting configuration.
        let mut detail = format!("{tag}\n{}", profile.path.display());
        if !matches(&profile.name, &detail) {
            continue;
        }
        if current && let Some(name) = missing {
            detail.push_str(&format!(
                "\nUsing fallback because “{name}” is unavailable."
            ));
        }
        let row = Item {
            label: profile.name.clone(),
            detail,
            icon: profile
                .icon
                .as_deref()
                .and_then(crate::terminal_style::profile_icon)
                .unwrap_or("terminal")
                .to_owned(),
            action: Action::TerminalProfile(serial, index),
            depth: 0,
            active: false,
        };
        if current {
            rows.insert(0, row);
        } else {
            rows.push(row);
        }
    }
    if mode == "termProfileDefault"
        && let Some(name) = preferred
    {
        let label = "Reset to Configured Default";
        let next = catalog
            .default
            .and_then(|i| catalog.profiles.get(i))
            .map_or("Automatic", |p| p.name.as_str());
        let detail = format!("Reset\nRemove local preference “{name}” · Use {next}");
        if matches(label, "Reset") {
            rows.push(Item {
                label: label.into(),
                detail,
                icon: "back".into(),
                action: Action::TerminalProfile(serial, usize::MAX),
                depth: 0,
                active: false,
            });
        }
    }
    rows
}

pub(super) fn button(row: Item, bus: Bus) -> sapid::Button {
    let mut lines = row.detail.lines();
    let tag = lines.next().unwrap_or_default();
    let path = lines.next().unwrap_or_default();
    let tag_class = if tag.starts_with("Default") {
        "profile-tag default"
    } else if tag == "Workspace" {
        "profile-tag workspace"
    } else {
        "profile-tag"
    };
    sapid::button()
        .unstyled()
        .class(if row.active {
            "item profile-choice current"
        } else {
            "item profile-choice"
        })
        .name(row.label.clone())
        .fill((
            text()
                .class(format!("glyph i-{}", row.icon))
                .content(glyph(&row.icon)),
            text().class("label").content(row.label),
            text().class(tag_class).content(tag.to_owned()),
            text().class("detail").content(path.to_owned()),
        ))
        .on_press(move || bus.send(row.action.clone()))
}

pub(super) fn controls(ui: Ui, bus: &Bus) -> impl Widget {
    let bus = bus.clone();
    each(ui.palette.map(move |mode| {
        if matches!(mode.as_str(), "termProfileNew" | "termProfilePanel") {
            vec![
                ui.tools.title_tab.with(Option::is_some)
                    && (ui.tools.focus_side.get() >= 2 || ui.tools.split_focus.get().is_none()),
            ]
        } else {
            Vec::new()
        }
    }))
    .key(|split| *split)
    .seed(move |split| {
        let action = |label: &'static str, command: &'static str| {
            let bus = bus.clone();
            sapid::button()
                .unstyled()
                .class("profile-action")
                .name(label)
                .label(label)
                .on_press(move || bus.send(Action::Cmd(command.into())))
        };
        let mut strip = view()
            .class("profile-actions")
            .fill(action("Set Default…", "termProfileDefault"));
        if split {
            strip = strip.fill(action("Split…", "termProfileSplit"));
        }
        strip
    })
}

pub(super) fn preview(ui: Ui) -> impl Widget {
    each(ui.palette.map(move |mode| {
        if matches!(
            mode.as_str(),
            "termProfileNew"
                | "termProfilePanel"
                | "termProfileEditor"
                | "termProfileSplit"
                | "termProfileDefault"
        ) {
            ui.choices.with(|rows| {
                rows.iter()
                    .find(|r| r.active && matches!(r.action, Action::TerminalProfile(..)))
                    .map(|r| format!("{}  ·  {}", r.label, r.detail))
                    .into_iter()
                    .collect::<Vec<_>>()
            })
        } else {
            Vec::new()
        }
    }))
    .key(Clone::clone)
    .seed(|content| {
        view()
            .class("profile-preview scroll")
            .name("Selected terminal profile")
            .fill(
                view()
                    .class("review-text")
                    .fill(text().class("profile-path").content(content)),
            )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::profiles::Profile;
    use glory::apace::shell::WindowApp;
    use glory::render::{Event, Query, QueryValue, Rect};

    fn catalog() -> Catalog {
        let shell = |name: &str, path: &str, configured, icon: &str| Profile {
            name: name.into(),
            path: path.into(),
            args: vec!["private-argument".into()],
            env: [("API_KEY".into(), Some("private-value".into()))].into(),
            configured,
            icon: Some(icon.into()),
            override_name: false,
            color: None,
        };
        Catalog {
            profiles: vec![
                shell(
                    "PowerShell",
                    r"C:\Program Files\PowerShell\pwsh.exe",
                    false,
                    "terminal-powershell",
                ),
                shell("本地 Shell", r"D:\开发\Bin\bash.exe", true, "terminal-bash"),
                shell("Custom", "/opt/custom/demo", true, "not-a-real-icon"),
            ],
            default: Some(1),
            missing_default: None,
        }
    }

    #[test]
    fn search_preserves_catalog_ids_and_never_exposes_launch_arguments_or_values() {
        let catalog = catalog();
        let rows = |mode, q| terminal_profile_rows(&catalog, None, mode, q, 41);
        let all = rows("termProfileNew", "");
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].label, "本地 Shell");
        assert!(all[0].detail.starts_with("Default · Workspace"));
        assert!(all[1].detail.starts_with("Detected"));
        assert_eq!(all[2].icon, "terminal");
        assert!(
            all.iter()
                .all(|r| !r.active && !r.detail.contains("private-"))
        );
        assert!(rows("termProfileDefault", "private").is_empty());
        for (query, index) in [
            ("pwSH Files", 0),
            ("开发/bin SHELL", 1),
            ("workspace DEMO", 2),
        ] {
            let visible = rows("termProfileSplit", query);
            assert_eq!(visible.len(), 1);
            assert!(matches!(visible[0].action, Action::TerminalProfile(41, i) if i == index));
        }
    }

    #[test]
    fn local_default_precedes_the_catalog_and_can_be_reset_when_missing() {
        let mut catalog = catalog();
        let rows = terminal_profile_rows(&catalog, Some("Custom"), "termProfileDefault", "", 58);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].label, "Custom");
        assert!(matches!(rows[0].action, Action::TerminalProfile(58, 2)));
        assert!(rows[0].detail.starts_with("Default"));
        assert!(!rows[2].detail.contains("Default"));
        assert!(matches!(
            rows[3].action,
            Action::TerminalProfile(58, usize::MAX)
        ));
        let rows = terminal_profile_rows(&catalog, Some("gone"), "termProfileNew", "", 59);
        assert_eq!(rows.len(), 3);
        assert!(rows[0].detail.contains("gone"));
        assert_eq!(rows[0].label, "本地 Shell");
        catalog.profiles.clear();
        catalog.default = None;
        let reset =
            terminal_profile_rows(&catalog, Some("gone"), "termProfileDefault", "reset", 60);
        assert_eq!(reset.len(), 1);
        assert!(matches!(
            reset[0].action,
            Action::TerminalProfile(60, usize::MAX)
        ));
    }

    fn named(app: &glory::App, name: &str) -> Option<NodeId> {
        let tree = app.tree();
        let mut pending = tree.roots().to_vec();
        while let Some(id) = pending.pop() {
            let node = tree.node(id).unwrap();
            if node.descriptor.view().name.as_deref() == Some(name) {
                return Some(id);
            }
            pending.extend_from_slice(&node.children);
        }
        None
    }

    fn bounds(app: &glory::App, name: &str) -> Rect {
        let id = named(app, name).unwrap_or_else(|| panic!("missing {name}"));
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(id), move |r| {
                if let Ok(QueryValue::Bounds(rect)) = r {
                    tx.send(rect).unwrap();
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    }

    #[test]
    fn narrow_toolbar_and_profile_picker_fit_with_a_long_executable_path() {
        let win = WindowApp::new();
        win.renderer().set_viewport(390, 520, 1.).unwrap();
        win.renderer().set_css(concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/terminal.css"),
            "\n",
            include_str!("../ui/terminal_find.css"),
            "\n",
            include_str!("../ui/problems.css"),
            "\n",
            include_str!("../ui/jobs.css"),
            include_str!("../ui/test_results.css"),
            "\n",
            include_str!("../ui/console.css")
        ));
        let app = win.app();
        let ui = Ui::new(app.scope());
        let bus = Bus::for_ui_tests();
        set(ui.tools.panel_kind, "terminal".into());
        set(ui.tools.title_tab, Some((5, Default::default())));
        win.mount(
            view()
                .class("workbench")
                .fill((ui.tools.panel(&bus, ui.debug), palette(ui, &bus))),
        )
        .unwrap();
        let settle = || app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        settle();
        let new = bounds(app, "New Terminal");
        let picker = bounds(app, "New Terminal With Profile…");
        let find = bounds(app, "Find in Terminal (Ctrl+F)");
        assert!(picker.x >= new.x + new.width - 1. && picker.width >= 19.);
        assert!(find.x >= picker.x + picker.width - 1. && find.x + find.width <= 391.);
        let mut catalog = catalog();
        catalog.profiles[1].path = format!("/work/{}/shell", "long-directory/".repeat(60)).into();
        for mode in [
            "termProfilePanel",
            "termProfileNew",
            "termProfileEditor",
            "termProfileDefault",
            "termProfileSplit",
        ] {
            let mut rows = terminal_profile_rows(&catalog, Some("本地 Shell"), mode, "", 7);
            rows[0].active = true;
            set(ui.palette, mode.into());
            set(ui.choices, rows);
            settle();
            assert!(bounds(app, "Filter profiles by name or path…").width > 100.);
            let row = bounds(app, "本地 Shell");
            let preview = bounds(app, "Selected terminal profile");
            assert!(
                (row.height - 32.).abs() <= 1. && row.x + row.width <= 391.,
                "{row:?}"
            );
            assert!(
                preview.height > 16.
                    && preview.y >= row.y + row.height
                    && preview.y + preview.height <= 521.,
                "{preview:?}"
            );
            assert_eq!(
                named(app, "Set Default…").is_some(),
                matches!(mode, "termProfileNew" | "termProfilePanel")
            );
            assert_eq!(
                named(app, "Split…").is_some(),
                matches!(mode, "termProfileNew" | "termProfilePanel")
            );
            if mode == "termProfileNew" {
                if let Some(dir) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
                    use std::io::Write;
                    let mut raster = glory::apace::Raster::new();
                    raster.draw(win.renderer()).unwrap();
                    std::fs::File::create_new(std::path::PathBuf::from(dir).join("profiles.rgba"))
                        .unwrap()
                        .write_all(raster.pixels())
                        .unwrap();
                }
                app.dispatch(named(app, "本地 Shell").unwrap(), Event::Activate)
                    .unwrap();
                set(ui.tools.split_focus, Some(1));
                settle();
                assert!(named(app, "Split…").is_none());
            }
        }
    }
}
