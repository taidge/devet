//! Explicit activation. Resolve one provider target at a time. Delay opening
//! anything until the whole batch has been checked and any review accepted.
use super::*;
const MAX_BATCH: usize = 32;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Origin {
    doc: u64,
    revision: u64,
    path: Option<PathBuf>,
    right: bool,
    cursors: Vec<(usize, usize)>,
}
impl Origin {
    fn capture(app: &App) -> Option<Self> {
        let doc = app.tabs.current()?;
        let ed = app.editors.get(&doc.id)?;
        Some(Self {
            doc: doc.id,
            revision: doc.revision,
            path: doc.path.clone(),
            right: app.panes.right,
            cursors: std::iter::once((ed.head, ed.anchor))
                .chain(ed.secondary().iter().map(|c| (c.head, c.anchor)))
                .collect(),
        })
    }
    fn current(&self, app: &App) -> bool {
        !app.links_hidden
            && !app.diff_open()
            && app.focus == Focus::Code
            && app.ui.palette.with_untracked(String::is_empty)
            && Self::capture(app).as_ref() == Some(self)
    }
}

pub(super) struct Pending {
    pub(super) session: u64,
    pub(super) token: u64,
    origin: Origin,
    links: Vec<Link>,
    next: usize,
}
pub(in crate::app) struct LinkReview {
    origin: Origin,
    targets: Vec<Destination>,
    root: PathBuf,
}

impl App {
    pub(in crate::app) fn cancel_link(&mut self) -> bool {
        if self.services.links.pending.is_none() {
            return false;
        }
        self.cancel_link_request();
        self.status("Link resolution cancelled");
        true
    }
    pub(in crate::app) fn validate_link_request(&mut self) {
        if self
            .services
            .links
            .pending
            .as_ref()
            .is_some_and(|p| !p.origin.current(self))
        {
            self.cancel_link_request()
        }
    }
    pub(in crate::app) fn cancel_link_request(&mut self) {
        if let Some(p) = self.services.links.pending.take()
            && let Some(s) = self
                .services
                .session(p.origin.doc)
                .filter(|s| s.id == p.session)
        {
            s.client.cancel(p.token)
        }
    }

    pub(in crate::app) fn open_selected_links(&mut self) -> Result<(), String> {
        let c = self.link_cache()?;
        let ed = &self.editors[&self.tabs.active.unwrap()];
        let mut picks = vec![];
        for end in std::iter::once(ed.head.max(ed.anchor))
            .chain(ed.secondary().iter().map(|s| s.range().end))
        {
            if let Some(i) = links::at(&c.displayed, end, true)
                && !picks.contains(&i)
            {
                picks.push(i);
                if picks.len() > MAX_BATCH {
                    return Err(format!("Select at most {MAX_BATCH} links at once"));
                }
            }
        }
        if picks.is_empty() {
            return Err(if c.scan.is_some() || c.listing.is_some() {
                "Document links still loading"
            } else {
                "No link at the cursor"
            }
            .into());
        }
        picks.sort_unstable();
        let selected = picks.into_iter().map(|i| c.displayed[i].clone()).collect();
        self.begin_links(selected)
    }

    pub(in crate::app) fn open_link(&mut self, serial: u64, index: usize) -> Result<(), String> {
        let c = self.link_cache()?;
        let link = c
            .displayed
            .get(index)
            .filter(|_| c.generation == serial)
            .ok_or("The document links have changed")?
            .clone();
        self.begin_links(vec![link])
    }

    fn begin_links(&mut self, links: Vec<Link>) -> Result<(), String> {
        self.cancel_link_request();
        self.dismiss_hover();
        let origin = Origin::capture(self).ok_or("No active document")?;
        let session = self.link_cache()?.session.unwrap_or_default();
        self.continue_links(Pending {
            origin,
            session,
            links,
            next: 0,
            token: 0,
        })
    }

    fn continue_links(&mut self, mut p: Pending) -> Result<(), String> {
        if !p.origin.current(self) {
            return Err("The link selection changed".into());
        }
        while let Some(link) = p.links.get(p.next) {
            if link.target.is_none() {
                let index = link.provider.ok_or("Missing link destination")?;
                let raw = self
                    .link_cache()?
                    .raw
                    .get(index)
                    .ok_or("Document link expired")?;
                let session = self
                    .services
                    .session(p.origin.doc)
                    .filter(|s| s.id == p.session && s.can_resolve_link && s.state == "Ready")
                    .ok_or("Cannot resolve this link")?;
                p.token = background_token();
                session
                    .client
                    .request(p.token, "documentLink/resolve", raw.clone());
                self.services.links.pending = Some(p);
                self.status("Resolving document link…");
                return Ok(());
            }
            p.next += 1;
        }
        let mut targets = vec![];
        let mut review = false;
        let mut body = String::new();
        for link in &p.links {
            let dest = target::resolve(
                p.origin.path.as_deref(),
                link.target.as_deref().ok_or("Unresolved link")?,
            )?;
            if targets.contains(&dest) {
                continue;
            }
            match &dest {
                Destination::Web(url) => {
                    review = true;
                    body.push_str(&format!("Open in default browser\n{}\n\n", url.as_str()));
                }
                Destination::File(file, fragment) => {
                    let outside = !file.starts_with(&self.root);
                    review |= outside;
                    let suffix = if fragment.is_empty() {
                        String::new()
                    } else {
                        format!("#{fragment}")
                    };
                    body.push_str(&format!(
                        "Open {}in editor\n{}{suffix}\n\n",
                        if outside {
                            "outside the workspace "
                        } else {
                            ""
                        },
                        file.display()
                    ));
                }
            }
            targets.push(dest)
        }
        let plan = LinkReview {
            origin: p.origin,
            targets,
            root: self.root.clone(),
        };
        if review {
            self.review(Review::Links(plan), "Open links", body);
            Ok(())
        } else {
            self.follow_reviewed_links(plan)
        }
    }

    pub(super) fn resolved_link(&mut self, result: &Result<Value, String>) -> Result<(), String> {
        let Some(mut p) = self.services.links.pending.take() else {
            return Ok(());
        };
        if !p.origin.current(self) {
            return Ok(());
        }
        let link = &mut p.links[p.next];
        let index = link.provider.ok_or("No link provider")?;
        let cache = self
            .services
            .links
            .files
            .get_mut(&p.origin.doc)
            .filter(|c| c.session == Some(p.session))
            .ok_or("Link provider changed")?;
        let original = cache.raw.get(index).ok_or("Link result expired")?;
        let value = protocol::resolved(original, result.as_ref().map_err(Clone::clone)?)?;
        link.target = value["target"].as_str().map(str::to_owned);
        link.tooltip = value["tooltip"].as_str().map(str::to_owned);
        if let Some(cached) = cache
            .provider
            .iter_mut()
            .find(|l| l.provider == Some(index))
        {
            *cached = link.clone();
            cache.rebuild();
        }
        p.next += 1;
        self.render(false);
        self.continue_links(p)
    }

    pub(in crate::app) fn follow_reviewed_links(&mut self, plan: LinkReview) -> Result<(), String> {
        if !plan.origin.current(self) || self.root != plan.root {
            return Err("Document changed. Open the link again".into());
        }
        let mut files = vec![];
        let mut urls = vec![];
        for destination in plan.targets {
            match destination {
                Destination::File(path, fragment) => {
                    if dunce::canonicalize(&path).ok().as_ref() != Some(&path) || !path.is_file() {
                        return Err("File link changed. Open the link again".into());
                    }
                    let disk;
                    let text = if let Some(doc) = self
                        .tabs
                        .docs
                        .iter()
                        .find(|d| d.path.as_ref() == Some(&path))
                    {
                        &doc.text
                    } else {
                        disk = workspace::read(&path)?;
                        &disk
                    };
                    let (line, column) = target::position(&fragment, text)?;
                    files.push(Location { path, line, column });
                }
                Destination::Web(url) => urls.push(url),
            }
        }
        for file in files {
            self.navigate(file)
        }
        for url in urls {
            target::open_browser(&url)?;
            self.status("Opened link in default browser")
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn delayed_resolution_requires_the_original_selection_path_and_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(tmp.path()).unwrap();
        let path = root.join("guide.md");
        std::fs::write(&path, "😀 see notes\n## Intro\n").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.open(path.clone(), Some((1, 8))).unwrap();
        let doc = app.tabs.current().unwrap();
        let id = doc.id;
        let cache = app.services.links.files.get_mut(&id).unwrap();
        cache.session = Some(42);
        let link = |a, b| json!({"range":{"start":{"line":0,"character":a},"end":{"line":0,"character":b}},"data":7});
        cache.install(doc, &app.editors[&id], vec![link(1, 2), link(7, 12)], true);
        assert_eq!(cache.displayed.len(), 1);
        assert_eq!(&doc.text[cache.displayed[0].span.clone()], "notes");
        let request = |app: &App, token: u64| Pending {
            session: 42,
            token,
            origin: Origin::capture(app).unwrap(),
            links: app.link_cache().unwrap().displayed.to_vec(),
            next: 0,
        };
        let result = Ok(json!({"target":"#intro","tooltip":"See introduction"}));
        app.services.links.pending = Some(request(&app, 20));
        assert!(!app.link_reply(41, 20, &result));
        app.active().unwrap().1.set_head(0, false);
        app.render(false);
        assert!(app.services.links.pending.is_none());
        assert!(!app.link_reply(42, 20, &result));
        app.services.links.pending = Some(request(&app, 21));
        assert!(app.cancel_link());
        assert!(!app.link_reply(42, 21, &result));
        app.services.links.pending = Some(request(&app, 22));
        assert!(app.link_reply(42, 22, &result));
        assert_eq!(app.location().unwrap().line, 2);
        assert_eq!(
            app.link_cache().unwrap().displayed[0].target.as_deref(),
            Some("#intro")
        );
        app.back();
        let (doc, ed) = app.active().unwrap();
        ed.jump(doc, 1, 8, false);
        app.cmd("openLink").unwrap();
        assert_eq!(app.location().unwrap().line, 2);
    }
}
