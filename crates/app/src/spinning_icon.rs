//! Passive animated product icon for running workbench operations.
use crate::product_icon_ui::Icons;
use devet_config::theme::Rgba;
use devet_icon_render::Raster;
use glory::prelude::*;
use std::{
    cell::{OnceCell, RefCell},
    rc::{Rc, Weak},
    time::{Duration, Instant},
};

const STEPS: usize = 30;
const INTERVAL: Duration = Duration::from_millis(50);

// Windows on one UI thread share deadlines, never reactive values. The only
// strong owner of a subscription is the widget scope in the originating app.
struct Clock {
    next: Instant,
    phase: usize,
    listeners: Vec<Weak<Cage<usize>>>,
}

thread_local! {
    static CLOCK: RefCell<Option<Clock>> = const { RefCell::new(None) };
}

fn prune(clock: &mut Option<Clock>) {
    if let Some(active) = clock {
        active.listeners.retain(|weak| weak.strong_count() > 0);
        if active.listeners.is_empty() {
            *clock = None;
        }
    }
}

pub(crate) fn deadline() -> Option<Instant> {
    CLOCK.with_borrow_mut(|clock| {
        prune(clock);
        clock.as_ref().map(|active| active.next)
    })
}

pub(crate) fn tick(now: Instant) -> bool {
    let due = CLOCK.with_borrow_mut(|clock| {
        prune(clock);
        let active = clock.as_mut()?;
        let late = now.checked_duration_since(active.next)?;
        // Skip missed steps without accumulating drift or scheduling a burst.
        let steps = late.as_nanos() / INTERVAL.as_nanos() + 1;
        let remainder = Duration::from_nanos((late.as_nanos() % INTERVAL.as_nanos()) as u64);
        active.next = now + (INTERVAL - remainder);
        let advance = (steps % STEPS as u128) as usize;
        if advance == 0 {
            return None;
        }
        active.phase = (active.phase + advance) % STEPS;
        Some((active.phase, active.listeners.clone()))
    });
    let Some((phase, listeners)) = due else {
        return false;
    };
    // A reactive write can wake the host. Do not hold a clock borrow then.
    let mut changed = false;
    for listener in listeners.into_iter().filter_map(|weak| weak.upgrade()) {
        changed |= listener.try_revise(|slot| *slot = phase).is_ok();
    }
    changed
}

fn subscribe(scope: &Scope) -> glory::ui::Result<Cage<usize>> {
    let listener = CLOCK.with_borrow_mut(|clock| {
        prune(clock);
        let active = clock.get_or_insert_with(|| Clock {
            next: Instant::now() + INTERVAL,
            phase: 0,
            listeners: Vec::new(),
        });
        let listener = Rc::new(scope.cage(active.phase));
        active.listeners.push(Rc::downgrade(&listener));
        listener
    });
    let phase = *listener;
    scope.on_cleanup(move || drop(listener))?;
    Ok(phase)
}

// The native image provider accepts 24 or 32px PNGs and caps URLs at 4096
// bytes. Sample a single high-resolution coverage mask at each angle, so even
// the last step has no blur from previous rotations. Cache only frames used.
const SIDE: usize = 24;
const SCALE: usize = 3;
const MASK: usize = SIDE * SCALE;

struct Frames {
    alpha: Vec<u8>,
    ink: Rgba,
    urls: [OnceCell<String>; STEPS],
}

fn loading_arc() -> Vec<u8> {
    let mut pixels = vec![0; MASK * MASK];
    for (i, pixel) in pixels.iter_mut().enumerate() {
        let x = (i % MASK) as f64 + 0.5 - MASK as f64 / 2.;
        let y = (i / MASK) as f64 + 0.5 - MASK as f64 / 2.;
        // Three quarters of a circle, with round caps in the upper-right gap.
        let distance = if x > 0. && y < 0. {
            (x - 28.).hypot(y).min(x.hypot(y + 28.))
        } else {
            (x.hypot(y) - 28.).abs()
        };
        if distance <= 4. {
            *pixel = 255;
        }
    }
    pixels
}

impl Frames {
    fn new(icons: Icons, id: &str, ink: Rgba) -> Self {
        let mask = icons.with(|style| {
            let theme = style.theme.as_ref()?;
            devet_icon_render::product::raster(theme, id, [255; 4], MASK as u16)
                .ok()
                .flatten()
        });
        Self {
            alpha: mask.map_or_else(loading_arc, |r| {
                r.rgba.into_iter().skip(3).step_by(4).collect()
            }),
            ink,
            urls: Default::default(),
        }
    }

    fn render(&self, phase: usize) -> Raster {
        let (sin, cos) = (std::f64::consts::TAU * phase as f64 / STEPS as f64).sin_cos();
        let center = MASK as f64 / 2.;
        let mut sums = [0u32; SIDE * SIDE];
        for row in 0..MASK {
            for col in 0..MASK {
                let dx = col as f64 + 0.5 - center;
                let dy = row as f64 + 0.5 - center;
                // Inverse map a clockwise turn in a top-left coordinate system.
                let x = center + cos * dx + sin * dy;
                let y = center - sin * dx + cos * dy;
                let bounds = 0.0..MASK as f64;
                if bounds.contains(&x) && bounds.contains(&y) {
                    let coverage = self.alpha[y as usize * MASK + x as usize];
                    sums[row / SCALE * SIDE + col / SCALE] += u32::from(coverage);
                }
            }
        }
        let [r, g, b, a] = self.ink;
        const FULL: u32 = (SCALE * SCALE * 255) as u32;
        let rgba = sums
            .into_iter()
            .flat_map(|sum| [r, g, b, ((sum * a as u32 + FULL / 2) / FULL) as u8])
            .collect();
        Raster {
            size: SIDE as u16,
            rgba,
        }
    }

    fn source(&self, phase: usize) -> String {
        self.urls[phase]
            .get_or_init(|| {
                self.render(phase)
                    .data_url()
                    .expect("fixed size spinner PNG")
            })
            .clone()
    }
}

#[derive(Clone, Copy)]
struct Spinner {
    icons: Icons,
    id: &'static str,
    side: f64,
    ink: Rgba,
}

impl Widget for Spinner {
    fn build(&mut self, scope: &Scope) -> glory::ui::Result {
        let Self {
            icons,
            id,
            side,
            ink,
        } = *self;
        let (name, phase) = match id.strip_suffix("~spin") {
            Some(name) => (name, subscribe(scope)?),
            None => (id, scope.cage(0)),
        };
        let frames = scope.bond(move || Frames::new(icons, name, ink));
        let source = scope.bond(move || frames.with(|f| f.source(phase.get())));
        image()
            .decorative()
            .class(format!("product-icon pi-{name}"))
            .source(source)
            .style(
                Style::new()
                    .width(Length::Px(side))
                    .height(Length::Px(side))
                    .shrink(0.),
            )
            .build(scope)
    }
}

pub(crate) fn spin(icons: Icons, id: &'static str, side: f64, ink: Rgba) -> impl Widget {
    Spinner {
        icons,
        id,
        side,
        ink,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glory::render::{NodeId, Props};

    fn source(app: &glory::App, node: NodeId) -> (String, u64) {
        app.flush().unwrap();
        let tree = app.tree();
        let Props::Image(image) = tree.node(node).unwrap().descriptor.view().props else {
            panic!("expected a single mounted spinner image");
        };
        assert!(image.alternative.is_none());
        assert!(image.source.starts_with("data:image/png;base64,"));
        assert!(image.source.len() <= crate::file_icon_ui::MAX_URL);
        (image.source.clone(), image.revision)
    }

    fn badge(app: &glory::App, id: &'static str) -> impl Widget + use<> {
        let icons = app.scope().cage(crate::product_icon_ui::Style::default());
        spin(icons, id, 13., [74, 148, 232, 200])
    }

    #[test]
    fn updates_one_image_every_fifty_ms_and_releases_the_clock() {
        let app = glory::App::memory();
        let widget = badge(&app, "loading~spin");
        assert_eq!(deadline(), None);
        let mounted = widget.mount(app.scope()).unwrap();
        let node = mounted.roots()[0];
        let first = source(&app, node);
        let due = deadline().unwrap();
        // Windows Instant is coarser than a nanosecond.
        assert!(!tick(due - Duration::from_millis(1)));
        assert_eq!(source(&app, node), first);
        let mut seen = std::collections::HashSet::from([first.0.clone()]);
        for i in 0..29 {
            assert!(tick(due + INTERVAL * i));
            let (url, revision) = source(&app, node);
            assert!(revision > first.1);
            assert!(seen.insert(url));
        }
        assert_eq!(seen.len(), 30);
        assert!(tick(due + Duration::from_millis(1450)));
        assert_eq!(source(&app, node).0, first.0);
        drop(mounted);
        assert_eq!(deadline(), None);
        assert!(!tick(due + Duration::from_secs(5)));
    }

    #[test]
    fn windows_have_isolated_subscriptions_and_no_catch_up_bursts() {
        let left = glory::App::memory();
        let right = glory::App::memory();
        let a = badge(&left, "loading~spin").mount(left.scope()).unwrap();
        let b = badge(&right, "loading~spin").mount(right.scope()).unwrap();
        let fixed = badge(&right, "loading").mount(right.scope()).unwrap();
        let initial = source(&right, fixed.roots()[0]);
        let due = deadline().unwrap();
        let late = due + Duration::from_millis(1523);
        assert!(tick(late));
        assert_eq!(deadline(), Some(due + Duration::from_millis(1550)));
        assert!(!tick(late));
        let moved = source(&left, a.roots()[0]);
        assert_ne!(initial.0, moved.0);
        assert_eq!(source(&right, b.roots()[0]).0, moved.0);
        drop(a);
        drop(left);
        assert!(tick(deadline().unwrap()));
        assert_ne!(source(&right, b.roots()[0]).0, moved.0);
        drop(b);
        assert_eq!(deadline(), None);
        assert_eq!(source(&right, fixed.roots()[0]), initial);
    }

    #[test]
    fn asymmetric_glyph_rotates_clockwise_without_changing_tint() {
        let mut frames = Frames {
            alpha: vec![0; MASK * MASK],
            ink: [41, 99, 201, 160],
            urls: Default::default(),
        };
        // A square to the right of center should land below center at 84°.
        for y in 30..42 {
            frames.alpha[y * MASK + 54..y * MASK + 66].fill(255);
        }
        let before = frames.render(0);
        assert_eq!(&before.rgba[4 * (SIDE * 12 + 20)..][..4], &frames.ink);
        let after = frames.render(7);
        assert_eq!(&after.rgba[4 * (SIDE * 20 + 12)..][..4], &frames.ink);
        assert_eq!(after.rgba[4 * (SIDE * 12 + 20) + 3], 0);
        assert_eq!(frames.render(STEPS), before);
    }

    #[test]
    #[ignore = "Optional external codicon.woff2 fixture"]
    fn product_font_changes_replace_the_mask_while_preserving_the_phase() {
        use devet_config::theme::extensions::product::{Glyph, ProductTheme};
        use std::sync::Arc;

        let Some(path) = std::env::var_os("DEVET_TEST_ICON_WOFF2") else {
            return;
        };
        let mut theme = ProductTheme::default();
        theme.fonts.push(vec![std::fs::read(path).unwrap().into()]);
        theme.definitions.insert(
            "loading".into(),
            Glyph {
                font: 0,
                character: '\u{eb05}',
            },
        );
        let app = glory::App::memory();
        let icons = app.scope().cage(crate::product_icon_ui::Style::default());
        let mounted = spin(icons, "loading~spin", 13., [255; 4])
            .mount(app.scope())
            .unwrap();
        let node = mounted.roots()[0];
        let fallback = source(&app, node);
        let due = deadline().unwrap();
        icons.revise(|style| style.theme = Some(Arc::new(theme)));
        let themed = source(&app, node);
        assert_ne!(themed.0, fallback.0);
        assert!(tick(due));
        assert_ne!(source(&app, node).0, themed.0);
        icons.revise(|style| style.theme = None);
        assert_eq!(
            source(&app, node).0,
            Frames::new(icons, "loading", [255; 4]).source(1)
        );
        assert_eq!(deadline(), Some(due + INTERVAL));
    }
}
