//! Resolve Devet color settings for the shared grid.
pub use glitty_core::theme::*;
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Themes {
    pub panel: Palette,
    pub editor: Palette,
}
impl Themes {
    pub fn at(self, in_editor: bool) -> Palette {
        if in_editor { self.editor } else { self.panel }
    }
}
#[path = "theme_settings.rs"]
mod settings;
