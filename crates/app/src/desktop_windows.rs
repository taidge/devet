//! One Glory event loop, with independent input and workbench state per native window.
use super::*;

pub(in crate::app) struct Desktop {
    shell: Shell,
    main: Box<WindowHost>,
    children: HashMap<WindowId, Box<WindowHost>>,
    // Glory creates a window on can_create_surfaces and reports its ID on
    // the first event. Admit one new view at a time to bind IDs unambiguously.
    opening: Option<Box<WindowHost>>,
}

impl WindowHost {
    fn drain(&mut self, shell: &mut Shell, ev: &dyn ActiveEventLoop, paint: bool) {
        if self.app.quit {
            return;
        }
        let changed = self.app.poll();
        self.release_obscured_terminal();
        let drag_changed = self.poll_text_drag();
        if (paint || changed || drag_changed)
            && !self.app.quit
            && let Some(id) = self.id
        {
            shell.window_event(ev, id, WindowEvent::RedrawRequested);
        }
    }

    fn empty(&self) -> bool {
        self.app.review.is_none() && self.app.window_terminal_id().is_none()
    }
}

impl Desktop {
    pub(in crate::app) fn new(shell: Shell, mut app: App) -> Self {
        app.theme_monitor =
            theme_library::Monitor::start(app.theme_library.clone(), app.bus.clone());
        Self {
            shell,
            main: Box::new(WindowHost::new(app)),
            children: Default::default(),
            opening: None,
        }
    }

    // A system appearance change may only reach the currently active
    // window. Each app resolves the preference against its own workspace.
    fn appearance(
        &mut self,
        ev: &dyn ActiveEventLoop,
        appearance: host_theme::Host,
        source: Option<WindowId>,
    ) {
        for window in std::iter::once(&mut self.main)
            .chain(self.children.values_mut())
            .chain(self.opening.iter_mut())
        {
            if window.update_appearance(appearance)
                && window.id != source
                && let Some(id) = window.id
            {
                self.shell
                    .window_event(ev, id, WindowEvent::RedrawRequested);
            }
        }
    }

    fn bind(&mut self, id: WindowId) -> bool {
        if self.main.id.is_none() {
            self.main.id = Some(id);
        } else if self.main.id != Some(id) && !self.children.contains_key(&id) {
            let Some(mut child) = self.opening.take() else {
                return false;
            };
            child.id = Some(id);
            self.children.insert(id, child);
        }
        true
    }

    fn open_window(&mut self, ev: &dyn ActiveEventLoop, source: WindowId, action: WindowAction) {
        let main_bus = self.main.app.bus.clone();
        let owner = self.children.get_mut(&source).unwrap_or(&mut self.main);
        owner.finish_terminal_gesture();
        let result = owner.app.prepare_terminal_window(action, main_bus);
        match result {
            Ok((window, app)) => {
                let attrs = WindowAttributes::default()
                    .with_title("Terminal — Devet")
                    .with_surface_size(wingy::dpi::LogicalSize::new(900., 560.))
                    .with_min_surface_size(wingy::dpi::LogicalSize::new(420., 220.));
                let mut next = Box::new(WindowHost::new(app));
                next.update_appearance(self.main.app.host_theme);
                self.opening = Some(next);
                self.shell.add_window(window, attrs);
                self.shell.can_create_surfaces(ev);
            }
            Err(error) => owner.app.status(error),
        }
        self.shell
            .window_event(ev, source, WindowEvent::RedrawRequested);
    }

    fn return_terminal(&mut self, ev: &dyn ActiveEventLoop, source: WindowId, session: u64) {
        let Some(owner) = self.children.get_mut(&source) else {
            return;
        };
        let main = &mut self.main;
        if main.app.review.is_some()
            || !main.app.ui.palette.get_untracked().is_empty()
            || main.app.process_open()
        {
            owner
                .app
                .status("Finish the current action in the main window first");
        } else {
            owner.finish_terminal_gesture();
            main.finish_terminal_gesture();
            match owner.app.transfer_terminal(&mut main.app, session, false) {
                Ok(_) => {
                    if let Some(id) = main.id {
                        self.shell
                            .window_event(ev, id, WindowEvent::RedrawRequested);
                    }
                }
                Err(error) => owner.app.status(error),
            }
        }
        self.shell
            .window_event(ev, source, WindowEvent::RedrawRequested);
    }

    fn finish_actions(&mut self, ev: &dyn ActiveEventLoop) {
        if self.main.app.quit {
            self.close_all(ev);
            return;
        }
        for child in self.children.values_mut().chain(self.opening.iter_mut()) {
            if !child.app.quit && !child.app.theme_library.same(&self.main.app.theme_library) {
                child
                    .app
                    .replace_theme_library(self.main.app.theme_library.clone());
                if let Some(id) = child.id {
                    self.shell
                        .window_event(ev, id, WindowEvent::RedrawRequested);
                }
            }
        }
        if self.opening.is_none() && self.main.id.is_some() {
            let requests = std::iter::once(&mut self.main).chain(self.children.values_mut());
            for owner in requests {
                if owner.app.quit || owner.app.window_action.is_none() {
                    continue;
                }
                let id = owner.id.unwrap();
                let action = owner.app.window_action.take().unwrap();
                match action {
                    WindowAction::Return(session) => self.return_terminal(ev, id, session),
                    WindowAction::New | WindowAction::Move(_) => self.open_window(ev, id, action),
                }
                break;
            }
        }
        self.children.retain(|&id, child| {
            if !child.app.quit && !child.empty() {
                return true;
            }
            if !child.app.quit {
                child.app.kill_term();
                child.app.services.shutdown();
            }
            self.shell.window_event(ev, id, WindowEvent::CloseRequested);
            false
        });
        self.main.app.has_terminal_windows = self.opening.is_some() || !self.children.is_empty();
    }

    fn close_all(&mut self, ev: &dyn ActiveEventLoop) {
        let Some(main_id) = self.main.id.take() else {
            return;
        };
        if self.main.app.has_terminal_windows {
            let windows = self
                .children
                .values()
                .chain(self.opening.iter())
                .filter(|c| !c.app.quit)
                .map(|c| &c.app);
            if let Err(error) = self.main.app.persist_terminal_windows(windows) {
                eprintln!("Could not save terminal history: {error}");
            }
            self.main.app.kill_term();
        }
        for (id, mut child) in self.children.drain() {
            child.app.kill_term();
            child.app.services.shutdown();
            self.shell.window_event(ev, id, WindowEvent::CloseRequested);
        }
        if let Some(mut child) = self.opening.take() {
            child.app.kill_term();
            child.app.services.shutdown();
        }
        self.shell
            .window_event(ev, main_id, WindowEvent::CloseRequested);
        ev.exit();
    }
}

impl ApplicationHandler for Desktop {
    fn can_create_surfaces(&mut self, ev: &dyn ActiveEventLoop) {
        let appearance = self.main.app.host_theme.detect(ev.system_theme());
        self.appearance(ev, appearance, None);
        self.shell.can_create_surfaces(ev);
    }

    fn destroy_surfaces(&mut self, ev: &dyn ActiveEventLoop) {
        self.main.finish_terminal_gesture();
        for child in self.children.values_mut() {
            child.finish_terminal_gesture();
        }
        self.shell.destroy_surfaces(ev);
    }

    fn about_to_wait(&mut self, ev: &dyn ActiveEventLoop) {
        use wingy::event_loop::ControlFlow;
        // Only the main workbench mounts the activity bar. A frame changes
        // passive images, so it does not need to poll tasks or rebuild pickers.
        let tests_changed = self.main.app.drive_continuous();
        if (crate::spinning_icon::tick(Instant::now()) || tests_changed)
            && !self.main.app.quit
            && let Some(id) = self.main.id
        {
            self.shell
                .window_event(ev, id, WindowEvent::RedrawRequested);
        }
        ev.set_control_flow(
            crate::spinning_icon::deadline()
                .into_iter()
                .chain(self.main.app.continuous_deadline())
                .min()
                .map_or(ControlFlow::Wait, ControlFlow::WaitUntil),
        );
    }

    fn proxy_wake_up(&mut self, ev: &dyn ActiveEventLoop) {
        self.shell.proxy_wake_up(ev);
        self.main.drain(&mut self.shell, ev, false);
        for child in self.children.values_mut() {
            child.drain(&mut self.shell, ev, false);
        }
        self.finish_actions(ev);
    }

    fn window_event(&mut self, ev: &dyn ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // Ignore late native input for a retired window. In particular it
        // must not become the first event of the next auxiliary document.
        let Some(scale) = self.shell.window_stats(id).map(|stats| stats.scale_factor) else {
            return;
        };
        if self.main.app.quit || !self.bind(id) {
            return;
        }
        let appearance = self.main.app.host_theme.event(&event, || ev.system_theme());
        if let Some(next) = appearance {
            self.appearance(ev, next, Some(id));
        }
        let host = self.children.get_mut(&id).unwrap_or(&mut self.main);
        host.app.terminal_display_scale(scale);
        let handled = host.intercept(&event, scale);
        let repaint = appearance.is_some() && !matches!(event, WindowEvent::RedrawRequested);
        // Only drop the shell's document after its app has finished saving.
        if !handled && !matches!(event, WindowEvent::CloseRequested) {
            self.shell.window_event(ev, id, event);
        }
        host.drain(&mut self.shell, ev, handled || repaint);
        self.finish_actions(ev);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_notifications_resolve_per_window_and_never_rewrite_preferences() {
        let light = host_theme::Host {
            dark: false,
            high_contrast: false,
        };
        let dark = host_theme::Host {
            dark: true,
            high_contrast: false,
        };
        for (auxiliary, expected) in [(false, "Devet Light"), (true, "Devet High Contrast")] {
            let temp = tempfile::tempdir().unwrap();
            let directory = temp.path().join(".vscode");
            std::fs::create_dir(&directory).unwrap();
            let path = directory.join("settings.json");
            let json = serde_json::json!({
                "window.autoDetectColorScheme": true,
                "workbench.preferredLightColorTheme": expected,
                "workbench.colorTheme": "Devet Dark"
            })
            .to_string();
            std::fs::write(&path, &json).unwrap();
            let window = WindowApp::new();
            let mut host = WindowHost::new(create(&window, temp.path()));
            host.app.auxiliary = auxiliary;
            assert!(host.update_appearance(light));
            assert_eq!(host.app.editor_options.theme.name(), expected);
            assert!(!host.update_appearance(light));
            assert!(host.update_appearance(dark));
            assert_eq!(host.app.editor_options.theme.name(), "Devet Dark");
            assert_eq!(std::fs::read_to_string(path).unwrap(), json);
            host.app.quit = true;
            assert!(!host.update_appearance(light));
        }
    }
}
