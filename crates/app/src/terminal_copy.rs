//! Native terminal clipboard delivery. The plain fallback and styled fragment
//! always come from the same terminal snapshot.
use super::*;

impl App {
    /// A physical left-button release is distinct from a lost capture,
    /// keyboard command or hidden panel. Each release consumes one owner.
    pub(in crate::app) fn release_term_selection(&mut self) {
        let Some(owner) = self.bottom.selection_owner.take() else {
            return;
        };
        if self.bottom.current().map(|tab| tab.id) != Some(owner) {
            return;
        }
        self.finish_term_selection();
        if !self.bottom.has_selection()
            || self.focus != Focus::Terminal
            || !self.active_terminal_visible()
            || !self.ui.palette.get_untracked().is_empty()
            || !devet_config::settings::load(&self.root).is_ok_and(|settings| {
                settings
                    .get("terminal.integrated.copyOnSelection")
                    .and_then(serde_json::Value::as_bool)
                    == Some(true)
            })
        {
            return;
        }
        if let Err(error) =
            self.copy_term_selection(false, |panel, text| panel.write_clipboard(text, None))
        {
            self.status(format!("Could not copy selection: {error}"));
        }
    }
}

impl Panel {
    pub(super) fn write_clipboard(
        &mut self,
        text: String,
        html: Option<String>,
    ) -> Result<(), String> {
        #[cfg(test)]
        if let Some(sink) = self.clipboard_sink.as_mut() {
            return sink(text, html);
        }
        let clipboard = self.clipboard()?;
        match html {
            Some(html) => clipboard.set_html(clipboard_html(&html), Some(text.as_str())),
            None => clipboard.set_text(text),
        }
        .map_err(|error| error.to_string())
    }
}

// arboard on Windows wraps the supplied fragment in a CF_HTML document
// with byte offsets and fragment markers. Avoid nesting a second document.
fn clipboard_html(html: &str) -> &str {
    if cfg!(windows)
        && let Some((_, fragment)) = html.split_once("<!--StartFragment-->")
        && let Some((fragment, _)) = fragment.split_once("<!--EndFragment-->")
    {
        return fragment;
    }
    html
}

#[test]
fn native_html_format_has_only_one_document_and_one_fragment() {
    let fragment = "<pre>terminal 界 &amp; text</pre>";
    let document =
        format!("<html><body><!--StartFragment-->{fragment}<!--EndFragment--></body></html>");
    assert_eq!(
        clipboard_html(&document),
        if cfg!(windows) { fragment } else { &document }
    );
    assert_eq!(clipboard_html(fragment), fragment);
}
