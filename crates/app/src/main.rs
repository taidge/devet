mod app;
mod console;
mod debug_icon_colors;
mod extension_cli;
mod file_icon_ui;
mod language;
mod problems;
mod product_icon_ui;
mod spinning_icon;
mod terminal_font;
mod terminal_font_measure;
mod terminal_metrics;
mod terminal_scrollbar;
mod terminal_style;
mod ui;
mod viewport;

use devet_editor::{kernel, model, syntax};
use devet_files as workspace;
use devet_git as git;
use devet_protocol::{dap, lsp};
use devet_terminal as terminal;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    #[cfg(windows)]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--devet-dap-probe")) {
        probe_echo();
        return Ok(());
    }
    let request = extension_cli::Request::parse(std::env::args_os().skip(1))?;
    if request.execute(&mut std::io::stdout().lock())? {
        return Ok(());
    }
    app::run(request.paths, request.home)
}

#[cfg(windows)]
fn probe_echo() {
    use std::io::{BufRead, Write};
    for line in std::io::stdin().lock().lines() {
        if line.as_deref().ok() != Some("ping")
            || writeln!(std::io::stdout(), "devet-alive").is_err()
        {
            break;
        }
    }
}

#[cfg(all(windows, test))]
#[test]
fn dap_probe_child() {
    if std::env::var_os("DEVET_DAP_PROBE_CHILD").is_some() {
        probe_echo()
    }
}
