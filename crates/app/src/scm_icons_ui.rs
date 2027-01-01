//! Passive artwork inside persistent SCM actions. Row keys continue to
//! represent repository snapshots, never a particular previewed theme.
use super::*;
use std::path::Path;

#[derive(Clone, Copy)]
pub(super) struct ScmIcons {
    pub(super) product: ProductIcons,
    pub(super) files: Cage<file_icon_ui::Style>,
}

impl ScmIcons {
    pub(super) fn file(self, path: &Path) -> impl Widget + use<> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        file_icon_ui::file(
            self.files,
            path.to_owned(),
            crate::app::file_language(path),
            icon(&name).to_owned(),
        )
    }

    // History and multi-diff rows display rename paths as "old → new".
    // Only the displayed icon is resolved here; retain the original actions.
    pub(super) fn snapshot(self, path: &str, kind: char) -> impl Widget + use<> {
        let target = if matches!(kind, 'R' | 'C') {
            path.split_once(" → ").map_or(path, |(_, to)| to)
        } else {
            path
        };
        self.file(Path::new(target))
    }

    pub(super) fn folder(self, path: &Path, expanded: bool) -> impl Widget + use<> {
        // Built-in folders contain only the folder glyph. External themes
        // and None already own disclosure rendering, including hidden arrows.
        let icons = self.product;
        glory::ui::fragment((
            each(self.files.map(move |style| {
                matches!(&style.mode, file_icon_ui::Mode::Builtin)
                    .then_some(expanded)
                    .into_iter()
                    .collect::<Vec<_>>()
            }))
            .key(Clone::clone)
            .seed(move |open| disclosure(icons, open)),
            file_icon_ui::folder(self.files, path.to_owned(), expanded),
        ))
    }
}

pub(super) fn disclosure(icons: ProductIcons, expanded: bool) -> impl Widget {
    product::picture(
        icons,
        if expanded {
            "chevron-down"
        } else {
            "chevron-right"
        },
        12.,
        |style| style.foreground,
        move || {
            text()
                .selectable(false)
                .class("glyph scm-disclosure")
                .content(glyph(if expanded { "down" } else { "collapsed" }))
        },
    )
}

pub(super) fn stage(icons: ProductIcons, staged: bool) -> impl Widget {
    if staged {
        product::symbol(icons, "remove", "−")
    } else {
        product::symbol(icons, "add", "+")
    }
}

pub(super) fn control(
    icons: ProductIcons,
    command: &'static str,
    label: &'static str,
) -> impl Widget {
    let id = match command {
        "gitBranches" | "gitRefs" => "git-branch",
        "gitCreate" => "git-branch-create",
        "gitDelete" => "git-branch-delete",
        "gitFetch" => "git-fetch",
        "gitPull" => "repo-pull",
        "gitPush" => "repo-push",
        "gitRemotes" => "remote",
        "gitSync" => "sync",
        "gitMerge" => "git-merge",
        "gitHistory" => "history",
        "gitStashMenu" => "git-stash",
        "gitStashApplyEditor" => "git-stash-apply",
        "gitStashPopEditor" => "git-stash-pop",
        "gitResolveConflict" => "git-branch-conflicts",
        "gitHistoryCollapse" | "gitRefsCollapse" => "collapse-all",
        "gitHistoryExpand" => "expand-all",
        "gitHistoryList" => "list-flat",
        "gitHistoryTree" => "list-tree",
        "gitHistoryReveal" | "gitRefsReveal" => "target",
        "gitRefresh" => "refresh",
        "gitDiffPrev" => "chevron-left",
        "gitDiffNext" => "chevron-right",
        // Rebase, sync-with-rebase, detach and abort have different effects
        // from their neighbours. Keep their labels even in a complete theme.
        _ => "",
    };
    product::symbol(icons, id, label)
}
