//! Only locally rasterized PNGs cross into the native document. No URLs
//! from an extension, filesystem requests or network transport are used.
use base64::{Engine, engine::general_purpose::STANDARD};
use devet_config::theme::{
    Preset, Rgba,
    extensions::icons::{Icon, IconTheme},
};
use glory::apace::assets::{Bytes, Method, NetHandler, NetProvider, Request, ResourceLimits};
use glory::prelude::{Cage, Length, Style as Css, Widget, each, image, text};
use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{Arc, Weak},
};
#[derive(Clone, Debug, Default, Eq)]
pub(crate) enum Mode {
    #[default]
    Builtin,
    None,
    Theme(Arc<IconTheme>),
}
impl PartialEq for Mode {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Builtin, Self::Builtin) | (Self::None, Self::None) => true,
            (Self::Theme(a), Self::Theme(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Style {
    pub mode: Mode,
    pub preset: Preset,
    pub foreground: Rgba,
}

const PREFIX: &str = "data:image/png;base64,";
// Apace bounds the entire resolved response URL, including the prefix.
pub(crate) const MAX_URL: usize = 4096;
const CAPACITY: usize = 1024;

pub(crate) struct Provider;

pub(crate) fn resource_limits() -> ResourceLimits {
    ResourceLimits {
        requests: CAPACITY,
        pending_images: CAPACITY,
        image_cache_entries: CAPACITY,
        ..Default::default()
    }
}

fn png(source: &str) -> Option<Bytes> {
    if source.len() > MAX_URL {
        return None;
    }
    let bytes = STANDARD.decode(source.strip_prefix(PREFIX)?).ok()?;
    if !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return None;
    }
    let side = u32::from_be_bytes(bytes.get(16..20)?.try_into().ok()?);
    if !matches!(side, 24 | 32) || bytes.get(20..24)? != side.to_be_bytes() {
        return None;
    }
    Some(Bytes::from(bytes))
}

impl NetProvider for Provider {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        // ResourceHandler::bytes queues completion on the document. Apace
        // coalesces requests and drops retired consumers as rows disappear.
        if request.method == Method::GET
            && let Some(bytes) = png(&url)
        {
            handler.bytes(url, bytes);
        } else {
            handler.error(url, "Only local file icon PNGs are supported".into());
        }
    }
}

#[derive(Default)]
struct Cache {
    theme: Weak<IconTheme>,
    sources: HashMap<(usize, Rgba), Option<Arc<str>>>,
}

thread_local! {
    static CACHE: RefCell<Cache> = RefCell::new(Cache::default());
}

fn source(theme: &Arc<IconTheme>, icon: &Icon, foreground: Rgba) -> Option<Arc<str>> {
    CACHE.with_borrow_mut(|cache| {
        // Definitions are immutable members of this theme. A weak owner
        // prevents address reuse without retaining fonts from old themes.
        if !Weak::ptr_eq(&cache.theme, &Arc::downgrade(theme)) {
            cache.sources.clear();
            cache.theme = Arc::downgrade(theme);
        }
        let key = (std::ptr::from_ref(icon) as usize, foreground);
        if let Some(value) = cache.sources.get(&key) {
            return value.clone();
        }
        // Keep double resolution for HiDPI. An incompressible icon can
        // exceed Apace's URL budget, so retry it at 1.5x resolution.
        let value = [32, 24].into_iter().find_map(|size| {
            let raster = devet_icon_render::raster(icon, foreground, size).ok()?;
            let data = raster.data_url().ok()?;
            (data.len() <= MAX_URL).then(|| Arc::<str>::from(data))
        });
        if cache.sources.len() >= CAPACITY {
            cache.sources.clear();
        }
        cache.sources.insert(key, value.clone());
        value
    })
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Part {
    Builtin(String),
    Arrow(bool),
    Picture(Arc<str>),
}

fn draw(part: Part) -> Box<dyn Widget> {
    match part {
        Part::Builtin(class) => Box::new(
            text()
                .class(format!("glyph i-{class}"))
                .content(crate::ui::glyph(&class)),
        ),
        Part::Arrow(open) => Box::new(
            text()
                .class("glyph file-twistie")
                .style(Css::new().width(Length::Px(11.)))
                .content(if open { "\u{e70d}" } else { "\u{e76c}" }),
        ),
        Part::Picture(url) => Box::new(
            image()
                .decorative()
                .class("file-icon")
                .source(url.to_string())
                .style(
                    Css::new()
                        .width(Length::Px(16.))
                        .height(Length::Px(16.))
                        .shrink(0.),
                ),
        ),
    }
}

fn file_parts(style: &Style, path: &Path, language: &str, builtin: &str) -> Vec<Part> {
    match &style.mode {
        Mode::Builtin => vec![Part::Builtin(builtin.to_owned())],
        Mode::None => vec![],
        Mode::Theme(theme) => theme
            .file(path, language, style.preset)
            .and_then(|icon| source(theme, icon, style.foreground))
            .map(Part::Picture)
            .into_iter()
            .collect(),
    }
}

fn folder_parts(style: &Style, path: &Path, root: bool, open: bool) -> Vec<Part> {
    match &style.mode {
        Mode::Builtin if !root => vec![Part::Builtin(
            if open { "expanded" } else { "folder" }.to_owned(),
        )],
        Mode::None | Mode::Builtin => vec![Part::Arrow(open)],
        Mode::Theme(theme) => {
            let mut parts = Vec::new();
            if !theme.hides_explorer_arrows {
                parts.push(Part::Arrow(open));
            }
            if let Some(icon) = theme.folder(path, root, open, style.preset)
                && let Some(url) = source(theme, icon, style.foreground)
            {
                parts.push(Part::Picture(url));
            }
            parts
        }
    }
}

// Keep the owning Sapid button, semantic name, focus and press handlers
// mounted across previews. Only passive children are replaced.
pub(crate) fn file(
    icons: Cage<Style>,
    path: PathBuf,
    language: String,
    builtin: String,
) -> impl Widget {
    each(icons.map(move |style| file_parts(style, &path, &language, &builtin)))
        .key(Clone::clone)
        .seed(draw)
}

pub(crate) fn folder(icons: Cage<Style>, path: PathBuf, open: bool) -> impl Widget {
    each(icons.map(move |style| folder_parts(style, &path, false, open)))
        .key(Clone::clone)
        .seed(draw)
}

pub(crate) fn root(icons: Cage<Style>, path: Cage<PathBuf>, layout: Cage<String>) -> impl Widget {
    each(icons.map(move |style| {
        let open = layout.with(|layout| !layout.contains("folded"));
        path.with(|path| folder_parts(style, path, true, open))
    }))
    .key(Clone::clone)
    .seed(draw)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn current_color_cache_is_bound_to_the_immutable_theme_and_foreground() {
        let theme = Arc::new(IconTheme::default());
        let icon = Icon {
            image: Some(Arc::from(
                &br#"<svg width="16" height="16" xmlns="http://www.w3.org/2000/svg"><rect width="16" height="16"/></svg>"#[..],
            )),
            use_current_color: true,
            ..Default::default()
        };
        let fg = [127, 24, 95, 255];
        let a = source(&theme, &icon, fg).unwrap();
        let b = source(&theme, &icon, fg).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        assert!(png(&a).is_some());
        assert_ne!(a, source(&theme, &icon, [50, 90, 74, 255]).unwrap());
        let new = Arc::new(IconTheme::default());
        assert_ne!(Mode::Theme(theme.clone()), Mode::Theme(new.clone()));
        assert!(!Arc::ptr_eq(&a, &source(&new, &icon, fg).unwrap()));
        assert!(png("https://example.invalid/icon.png").is_none());
        assert!(png("file:///icon.png").is_none());
        assert!(png("data:image/png;base64,SGVsbG8=").is_none());
        assert!(png(&format!("{PREFIX}{}", "a".repeat(MAX_URL))).is_none());
    }
}
