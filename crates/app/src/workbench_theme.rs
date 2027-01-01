//! Resolve only color variables declared by the native author sheets.
use super::*;
use devet_config::theme::Theme;

pub(super) struct Sheet {
    renderer: glory::apace::Renderer,
}

impl Sheet {
    pub(super) fn new(window: &WindowApp, theme: &Theme) -> Self {
        let mut sheet = Self {
            renderer: window.renderer().clone(),
        };
        sheet.apply(theme);
        sheet
    }
    pub(super) fn apply(&mut self, theme: &Theme) {
        self.renderer.set_css(&TEMPLATE.render(theme));
    }
}

// Compile the embedded sheets once. Settings never contribute CSS syntax,
// only parsed RGBA bytes. Fall back to the author's original dark literals.
static TEMPLATE: std::sync::LazyLock<Template> =
    std::sync::LazyLock::new(|| Template::parse(base()));
struct Template {
    source: String,
    slots: Vec<Slot>,
}
struct Slot {
    range: std::ops::Range<usize>,
    fallback: std::ops::Range<usize>,
    role: String,
}

impl Template {
    fn parse(source: String) -> Self {
        const MARK: &str = "var(--dv-";
        let mut slots = Vec::new();
        let mut offset = 0;
        while let Some(pos) = source[offset..].find(MARK) {
            let start = offset + pos;
            let name = start + MARK.len();
            let comma = name + source[name..].find(',').expect("missing color fallback");
            let role = source[name..comma].trim().replace('-', ".");
            let mut depth = 0;
            let end = comma
                + 1
                + source[comma + 1..]
                    .bytes()
                    .position(|b| {
                        match b {
                            b'(' => depth += 1,
                            b')' if depth == 0 => return true,
                            b')' => depth -= 1,
                            _ => {}
                        }
                        false
                    })
                    .expect("missing end of color variable");
            offset = end + 1;
            slots.push(Slot {
                range: start..offset,
                fallback: comma + 1..end,
                role,
            });
        }
        Self { source, slots }
    }
    fn render(&self, theme: &Theme) -> String {
        use std::fmt::Write;
        let mut css = String::with_capacity(self.source.len());
        let mut last = 0;
        for slot in &self.slots {
            css.push_str(&self.source[last..slot.range.start]);
            if let Some([r, g, b, a]) = theme.ui(&slot.role) {
                write!(css, "#{r:02x}{g:02x}{b:02x}{a:02x}").unwrap();
            } else {
                css.push_str(self.source[slot.fallback.clone()].trim());
            }
            last = slot.range.end;
        }
        css.push_str(&self.source[last..]);
        css
    }
}

fn base() -> String {
    format!(
        "{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}\n{}",
        concat!(
            include_str!("../ui/workbench.css"),
            "\n",
            include_str!("../ui/search_preview.css"),
            "\n",
            include_str!("../ui/explorer_drag.css"),
            "\n",
            include_str!("../ui/timeline.css"),
            "\n",
            include_str!("../ui/search_editor.css")
        ),
        include_str!("../ui/outline.css"),
        include_str!("../ui/problems.css"),
        include_str!("../ui/terminal.css"),
        include_str!("../ui/terminal_find.css"),
        include_str!("../ui/hierarchy.css"),
        include_str!("../ui/inlay.css"),
        concat!(
            include_str!("../ui/scm.css"),
            "\n",
            include_str!("../ui/divergence.css"),
            "\n",
            include_str!("../ui/artifacts.css"),
            "\n",
            include_str!("../ui/overview.css"),
            "\n",
            include_str!("../ui/repositories.css"),
            "\n",
            include_str!("../ui/scm_tree.css")
        ),
        include_str!("../ui/history.css"),
        concat!(
            include_str!("../ui/debug.css"),
            "\n",
            include_str!("../ui/gutter.css"),
            "\n",
            include_str!("../ui/processes.css"),
            "\n",
            include_str!("../ui/console.css")
        ),
        concat!(
            include_str!("../ui/jobs.css"),
            "\n",
            include_str!("../ui/test_results.css"),
            "\n",
            include_str!("../ui/test_peek.css"),
            "\n",
            include_str!("../ui/marker.css"),
            "\n",
            include_str!("../ui/reference.css")
        ),
        concat!(
            include_str!("../ui/merge.css"),
            "\n",
            include_str!("../ui/merge_snapshot.css")
        ),
        include_str!("../ui/minimap.css"),
        concat!(
            include_str!("../ui/hover.css"),
            "\n",
            include_str!("../ui/debug_values.css")
        ),
        viewport::CSS
    )
}

#[cfg(test)]
mod tests {
    use super::{Sheet, TEMPLATE, Theme, WindowApp};
    use glory::prelude::*;
    use serde_json::json;

    #[test]
    fn all_embedded_roles_are_resolved_and_dark_fallbacks_keep_alpha() {
        let tmpl = &*TEMPLATE;
        let dark = tmpl.render(&Theme::default());
        assert!(dark.contains("rgba(247,189,75,0.22)"));
        assert!(!dark.contains("var(--dv-"));
        for name in [
            "Devet Light",
            "Devet High Contrast",
            "Devet High Contrast Light",
        ] {
            let data = json!({"workbench.colorTheme":name});
            let theme = Theme::read(data.as_object().unwrap());
            for slot in &tmpl.slots {
                assert!(
                    theme.ui(&slot.role).is_some(),
                    "{} missing {}",
                    name,
                    slot.role
                );
            }
            assert!(!tmpl.render(&theme).contains("var(--dv-"));
        }
        let data = json!({"workbench.colorCustomizations":{
            "sideBar.background":"#1234","panelSectionHeader.foreground":"#324567","foreground":"#abc; display:none"
        }});
        let css = tmpl.render(&Theme::read(data.as_object().unwrap()));
        assert!(css.contains("#11223344"));
        assert!(css.contains("color:#324567ff;"));
        assert!(!css.contains("#abc; display:none"));
    }

    #[test]
    fn mounted_window_switches_and_restores_native_workbench_surfaces() {
        let win = WindowApp::new();
        win.renderer().set_viewport(400, 100, 1.).unwrap();
        let mut sheet = Sheet::new(&win, &Theme::default());
        let area = |left: f64, width: f64| {
            Style::new()
                .position(Position::Absolute)
                .left(Length::Px(left))
                .top(Length::Px(0.))
                .width(Length::Px(width))
                .height(Length::Px(100.))
        };
        let mut root = view().style(area(0., 400.));
        for (i, class) in ["top", "sidebar", "status", "bottom-panel terminal"]
            .into_iter()
            .enumerate()
        {
            root = root.fill(view().class(class).style(area(i as f64 * 100., 100.)));
        }
        win.mount(root).unwrap();
        let read = || {
            win.app().settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
            let mut out = glory::apace::Raster::new();
            out.draw(win.renderer()).unwrap();
            [50usize, 150, 250, 350].map(|x| {
                let offset = (400 * 12 + x) * 4;
                <[u8; 4]>::try_from(&out.pixels()[offset..offset + 4]).unwrap()
            })
        };
        let dark = read();
        assert_eq!(
            dark,
            [
                [27, 30, 37, 255],
                [28, 31, 38, 255],
                [32, 38, 49, 255],
                [23, 26, 32, 255]
            ]
        );
        let roles = [
            "titleBar.activeBackground",
            "sideBar.background",
            "statusBar.background",
            "panel.background",
        ];
        for name in [
            "Devet Light",
            "Devet High Contrast",
            "Devet High Contrast Light",
        ] {
            let data = json!({"workbench.colorTheme":name,"workbench.colorCustomizations":{
                "[Devet Light]":{"sideBar.background":"#aabbcc"},
                "panel.background":"#010203"
            }});
            let theme = Theme::read(data.as_object().unwrap());
            sheet.apply(&theme);
            assert_eq!(read(), roles.map(|key| theme.ui(key).unwrap()), "{name}");
        }
        sheet.apply(&Theme::default());
        assert_eq!(read(), dark);
    }
}
