use super::*;
use glory::apace::shell::WindowApp;
use glory::render::{Query, QueryValue};

#[test]
fn sequence_preview_keeps_the_send_button_and_live_input_visible() {
    let win = WindowApp::new();
    win.renderer().set_viewport(360, 390, 1.).unwrap();
    win.renderer().set_css(concat!(
        include_str!("../ui/workbench.css"),
        "\n",
        include_str!("../ui/terminal.css")
    ));
    let app = win.app();
    let ui = Ui::new(app.scope());
    set(ui.palette, "termSendSequence".into());
    set(ui.filter, r"a\x20b".repeat(150));
    set(
        ui.review,
        format!(
            "Terminal 1\nNo newline added.\nPreview   “{}”",
            "a b".repeat(150)
        ),
    );
    set(
        ui.choices,
        vec![Item {
            label: "Send Sequence".into(),
            action: Action::TerminalSend(7),
            detail: "450 bytes".into(),
            icon: "terminal".into(),
            depth: 0,
            active: true,
        }],
    );
    win.mount(
        view()
            .class("workbench")
            .fill(palette(ui, &Bus::for_ui_tests())),
    )
    .unwrap();
    app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
    let bounds = |node: Node| {
        let (tx, rx) = std::sync::mpsc::channel();
        app.scope()
            .request(Query::Bounds(node.get_untracked().unwrap()), move |reply| {
                if let Ok(QueryValue::Bounds(r)) = reply {
                    tx.send(r).unwrap();
                }
            })
            .unwrap();
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        rx.try_recv().unwrap()
    };
    let field = bounds(ui.picker_node);
    let preview = bounds(ui.review_node);
    let send = bounds(ui.choices_node);
    for r in [field, preview, send] {
        assert!(
            r.width > 80. && r.height > 10. && r.x >= 0. && r.x + r.width <= 361.,
            "{r:?}"
        );
    }
    assert!(preview.y >= field.y + field.height && send.y >= preview.y + preview.height - 1.);
    assert!(send.height >= 31. && send.y + send.height <= 391.);
    if let Some(dir) = std::env::var_os("DEVET_TEST_TERMINAL_RASTER") {
        use std::io::Write;
        set(ui.filter, r"echo Hello\x20Glory\r".into());
        set(
            ui.review,
            r#"Terminal 1 · pwsh
Includes Return. Commands may run.
Preview   “echo Hello Glory\r”"#
                .into(),
        );
        let mut choices = ui.choices.get_untracked();
        choices[0].detail = "17 bytes".into();
        set(ui.choices, choices);
        app.settle(glory::App::DEFAULT_SETTLE_PASSES).unwrap();
        let mut raster = glory::apace::Raster::new();
        raster.draw(win.renderer()).unwrap();
        std::fs::File::create_new(std::path::PathBuf::from(dir).join("sequence.rgba"))
            .unwrap()
            .write_all(raster.pixels())
            .unwrap();
    }
}
