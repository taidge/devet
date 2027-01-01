//! One observer for the desktop. Include-file writes and atomic package
//! replacements publish a fresh snapshot through the existing event bus.
use super::*;
use notify::{EventKind, RecursiveMode, Watcher};
use std::{
    collections::BTreeMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::Duration,
};

pub(in crate::app) struct Monitor {
    stop: Arc<AtomicBool>,
    signal: mpsc::SyncSender<()>,
}
impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.signal.try_send(());
    }
}

impl Monitor {
    pub(in crate::app) fn start(mut library: Library, bus: Bus) -> Option<Self> {
        if library.0.roots.is_empty() && library.0.home.is_none() {
            return None;
        }
        let (tx, rx) = mpsc::sync_channel(1);
        let monitor = Self {
            stop: Arc::default(),
            signal: tx.clone(),
        };
        let stop = monitor.stop.clone();
        std::thread::Builder::new()
            .name("extension-themes".into())
            .spawn(move || {
                let watcher = subscribe(&library, tx.clone());
                let mut watched = watcher;
                let mut roots = available(&library);
                let mut initial = true;
                while !stop.load(Ordering::Acquire) {
                    if !initial {
                        match rx.recv_timeout(Duration::from_secs(3)) {
                            Ok(()) => {
                                std::thread::sleep(Duration::from_millis(140));
                                let _ = rx.try_recv();
                            }
                            Err(mpsc::RecvTimeoutError::Disconnected) => break,
                            Err(mpsc::RecvTimeoutError::Timeout)
                                if watched.is_some() && roots == available(&library) =>
                            {
                                continue;
                            }
                            Err(_) => {}
                        }
                    }
                    initial = false;
                    if stop.load(Ordering::Acquire) {
                        break;
                    }
                    let updated = library.refresh();
                    if let Some(next) = updated {
                        roots = available(&next);
                        // Subscribe before retiring old handles. A change racing
                        // this refresh queues another pass in the bounded channel.
                        watched = subscribe(&next, tx.clone());
                        let previous = std::mem::replace(&mut library, next);
                        bus.post(Message::ThemeLibrary(previous, library.clone()));
                    } else if roots != available(&library) || watched.is_none() {
                        roots = available(&library);
                        watched = subscribe(&library, tx.clone());
                    }
                }
            })
            .map_err(|e| eprintln!("Cannot monitor installed themes: {e}"))
            .ok()?;
        Some(monitor)
    }
}

fn available(library: &Library) -> Vec<PathBuf> {
    let mut roots = Catalog::available_roots(&library.0.roots);
    if let Some(home) = library.home() {
        roots.extend(Catalog::available_roots(&[home]));
    }
    roots
}

fn subscribe(library: &Library, tx: mpsc::SyncSender<()>) -> Option<notify::RecommendedWatcher> {
    let mut watcher = notify::RecommendedWatcher::new(
        move |result: notify::Result<notify::Event>| {
            // A refresh itself opens files. Ignore those read notifications.
            if !matches!(result,Ok(ref e) if matches!(e.kind,EventKind::Access(_))) {
                let _ = tx.try_send(());
            }
        },
        notify::Config::default().with_follow_symlinks(false),
    )
    .ok()?;
    let mut dirs = BTreeMap::new();
    for root in available(library) {
        dirs.insert(root, RecursiveMode::NonRecursive);
    }
    for file in &library.0.catalog.files {
        if file.file_name().is_some_and(|name| name == "package.json")
            && let Some(dir) = file.parent()
        {
            dirs.insert(dir.to_owned(), RecursiveMode::NonRecursive);
        }
    }
    for item in &library.0.catalog.contributions {
        dirs.insert(item.root.clone(), RecursiveMode::Recursive);
    }
    for entry in library
        .product_entries()
        .iter()
        .chain(library.icon_entries())
    {
        dirs.insert(entry.root.clone(), RecursiveMode::Recursive);
    }
    for language in &library.0.catalog.language_icons {
        dirs.insert(language.root.clone(), RecursiveMode::Recursive);
    }
    for entry in library.entries() {
        dirs.insert(entry.root.clone(), RecursiveMode::Recursive);
    }
    for (dir, mode) in dirs {
        // If the platform cannot watch all roots, fall back to rescan.
        watcher.watch(&dir, mode).ok()?;
    }
    Some(watcher)
}
