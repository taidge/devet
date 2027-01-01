//! Local position commands accepted by the editor.
use super::*;
use crate::lsp::navigation::{Range, local_path};
use serde_json::Value;
use unicode_segmentation::UnicodeSegmentation;

const INVALID: &str = "Invalid local location command arguments";
const STALE: &str = "The source position is no longer available";

pub(in crate::app) fn location_command(id: &str) -> bool {
    matches!(
        id,
        "editor.action.goToLocations"
            | "editor.action.peekLocations"
            | "editor.action.showReferences"
            | "editor.action.findReferences"
            | "rust-analyzer.showReferences"
    )
}

// UriComponents.path is already decoded. Round-trip it through a file URL
// instead of interpreting a literal '#' or '%xx' in a file name a second time.
fn resource(value: &Value) -> Option<PathBuf> {
    if let Some(uri) = value.as_str() {
        return local_path(uri);
    }
    if value["scheme"] != "file"
        || ["authority", "query", "fragment"]
            .iter()
            .any(|&k| !value[k].is_null() && value[k] != "")
    {
        return None;
    }
    let path = value["path"].as_str()?;
    if path.len() > 16_384
        || !path.starts_with('/')
        || path.starts_with("//")
        || path.ends_with('/')
        || path.contains('\\')
        || path.split('/').any(|part| matches!(part, "." | ".."))
    {
        return None;
    }
    #[cfg(windows)]
    let path = path.strip_prefix('/')?;
    let uri = Url::from_file_path(path).ok()?;
    local_path(uri.as_str())
}

fn index(value: &Value, one_based: bool) -> Option<usize> {
    let n = value.as_u64()?.checked_sub(u64::from(one_based))?;
    (n <= i32::MAX as u64).then_some(n as usize)
}

fn position(v: &Value) -> Option<(usize, usize)> {
    if v.get("lineNumber").is_some() || v.get("column").is_some() {
        if v.get("line").is_some() || v.get("character").is_some() {
            return None;
        }
        Some((index(&v["lineNumber"], true)?, index(&v["column"], true)?))
    } else {
        Some((index(&v["line"], false)?, index(&v["character"], false)?))
    }
}

fn range(value: &Value) -> Option<Range> {
    if value.get("start").is_some() || value.get("end").is_some() {
        return Range::parse(value);
    }
    let field = |key: &str| index(&value[key], true);
    let start = (field("startLineNumber")?, field("startColumn")?);
    let end = (field("endLineNumber")?, field("endColumn")?);
    (start <= end).then_some(Range { start, end })
}

fn location(value: &Value) -> Option<Value> {
    let (uri, outer) = match (value.get("uri"), value.get("targetUri")) {
        (Some(uri), None) => (uri, Some(value.get("range")?)),
        (None, Some(uri)) => (uri, value.get("targetRange")),
        _ => return None,
    };
    let uri = Url::from_file_path(resource(uri)?).ok()?;
    let target = match value.get("targetSelectionRange") {
        None | Some(Value::Null) => range(outer?)?,
        Some(raw) => {
            let selected = range(raw)?;
            if let Some(raw) = outer {
                let enclosing = range(raw)?;
                if selected.start < enclosing.start || selected.end > enclosing.end {
                    return None;
                }
            }
            selected
        }
    };
    Some(json!({"uri":uri.as_str(), "range":{
        "start":{"line":target.start.0,"character":target.start.1},
        "end":{"line":target.end.0,"character":target.end.1}
    }}))
}

struct Navigation<'a> {
    path: PathBuf,
    line: usize,
    column: usize,
    targets: Option<Value>,
    peek: bool,
    multiple: Option<&'a str>,
    empty: Option<&'a str>,
}

fn parse<'a>(id: &str, args: &'a [Value]) -> Option<Navigation<'a>> {
    if !location_command(id) {
        return None;
    }
    let path = resource(args.first()?)?;
    let (line, column) = position(args.get(1)?)?;
    let mut action = Navigation {
        path,
        line: line + 1,
        column: column + 1,
        targets: None,
        peek: id != "editor.action.goToLocations",
        multiple: None,
        empty: None,
    };
    if id == "editor.action.findReferences" {
        return (args.len() == 2).then_some(action);
    }
    let rows = args.get(2)?.as_array()?;
    if args.len() > 6 || rows.len() > 8192 {
        return None;
    }
    if let Some(value) = args.get(3).filter(|v| !v.is_null()) {
        // The host maps unrecognized string modes to Peek, as in RSCode.
        action.multiple = Some(value.as_str()?);
    }
    if let Some(value) = args.get(4).filter(|v| !v.is_null()) {
        let message = value.as_str()?;
        if message.len() > 4096 || message.chars().any(char::is_control) {
            return None;
        }
        if !message.trim().is_empty() && !action.peek {
            action.empty = Some(message);
        }
    }
    if let Some(value) = args.get(5).filter(|v| !v.is_null()) {
        action.peek |= value.as_bool()?;
    }
    // A provider can legitimately mix local references with virtual ones.
    // Ignore unusable targets without discarding the other local results.
    action.targets = Some(Value::Array(rows.iter().filter_map(location).collect()));
    Some(action)
}

// Editor::jump advances by graphemes measured in UTF-16 units. Reject
// positions it would round down (including the middle of a surrogate pair).
fn valid_origin(text: &str, (line, column): (usize, usize)) -> bool {
    let Some(line) = reference_model::lines(text).nth(line - 1) else {
        return false;
    };
    let mut units = column - 1;
    for cluster in line.graphemes(true) {
        if units == 0 {
            return true;
        }
        let Some(rest) = units.checked_sub(cluster.encode_utf16().count()) else {
            return false;
        };
        units = rest;
    }
    units == 0
}

impl App {
    pub(in crate::app) fn run_location_command(
        &mut self,
        id: &str,
        args: &[Value],
    ) -> Result<(), String> {
        let action = parse(id, args).ok_or(INVALID)?;
        if self.main_bus.is_some() {
            return Err("Open a source document in the main window".into());
        }
        // Validate against the live buffer (including unsaved edits). jump()
        // alone would silently clamp a stale position to the end of the file.
        let source = (action.line, action.column);
        let valid = if let Some(doc) = self
            .tabs
            .find_path(&action.path)
            .and_then(|id| self.tabs.docs.iter().find(|d| d.id == id))
        {
            valid_origin(&doc.text, source)
        } else {
            valid_origin(&workspace::read(&action.path)?, source)
        };
        if !valid {
            return Err(STALE.into());
        }
        self.close_reference();
        self.cancel_symbols();
        self.open(action.path, Some(source))?;
        if self.location().map(|p| (p.line, p.column)) != Some(source) {
            return Err(STALE.into());
        }
        let Some(targets) = action.targets else {
            return self.run_reference_command("editor.action.referenceSearch.trigger");
        };
        if targets.as_array().is_some_and(Vec::is_empty) {
            if let Some(message) = action.empty {
                self.status(message);
            }
            return Ok(());
        }
        self.show_locations(&targets, action.peek, action.multiple)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GO: &str = "editor.action.goToLocations";
    const FIND: &str = "editor.action.findReferences";

    fn dto(path: &Path) -> Value {
        let mut path = path.to_str().unwrap().replace('\\', "/");
        if cfg!(windows) {
            path.insert(0, '/');
        }
        json!({"$mid":1,"scheme":"file","path":path,"authority":"","query":"","fragment":""})
    }

    fn point(n: usize) -> Value {
        json!({"line":0,"character":n})
    }

    #[test]
    fn source_grapheme_boundaries_match_editor_jump() {
        let text = "\u{feff}first\r\ne\u{301}🚀";
        assert!(!valid_origin(text, (2, 2)));
        assert!(valid_origin(text, (2, 3)));
        assert!(!valid_origin(text, (2, 4)));
        assert!(valid_origin(text, (2, 5)));
        assert!(!valid_origin(text, (3, 1)));
    }

    #[test]
    fn monaco_locations_skip_unusable_targets_and_preserve_utf16_origin_on_back() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let source = root.join("from # %20.rs");
        let target = root.join("to.rs");
        std::fs::write(&source, "\u{feff}head\r\n😀from\r\n").unwrap();
        std::fs::write(&target, "fn destination() {}").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        let span = json!({"startLineNumber":1,"startColumn":1,"endLineNumber":1,"endColumn":20});
        let selection =
            json!({"startLineNumber":1,"startColumn":4,"endLineNumber":1,"endColumn":15});
        let args = [
            dto(&source),
            json!({"lineNumber":2,"column":3}),
            json!([
                {"uri":"https://example.invalid/a","range":span},
                {"uri":dto(&source),"range":selection,"targetSelectionRange":span},
                {"uri":dto(&source),"range":{"start":point(2),"end":point(1)}},
                {"uri":dto(&target),"range":span,"targetSelectionRange":selection}
            ]),
        ];
        app.run_location_command(GO, &args).unwrap();
        assert_eq!(
            app.location(),
            Some(Location {
                path: target,
                line: 1,
                column: 4
            })
        );
        app.back();
        assert_eq!(
            app.location(),
            Some(Location {
                path: source,
                line: 2,
                column: 3
            })
        );
    }

    #[test]
    fn lsp_links_toggle_forced_peek_respect_selection_and_clear_previous_results() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("sample.txt");
        std::fs::write(&path, "first second").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        app.bounds.width = 860.;
        app.bounds.height = 504.;
        let uri = json!(Url::from_file_path(&path).unwrap().as_str());
        let links = json!([{
            "targetUri":uri, "targetRange":{"start":point(0),"end":point(12)},
            "targetSelectionRange":{"start":point(6),"end":point(12)}
        }]);
        let mut args = [
            uri,
            point(2),
            links,
            json!("goto"),
            json!("None here"),
            json!(true),
        ];
        app.run_location_command(GO, &args).unwrap();
        assert!(app.reference_visible());
        assert_eq!(app.location().unwrap().column, 3);
        app.run_reference_command("openReference").unwrap();
        assert_eq!(app.location().unwrap().column, 7);
        args[5] = json!(false);
        app.run_location_command("editor.action.peekLocations", &args)
            .unwrap();
        assert!(app.reference_visible());
        args[2] = json!([]);
        app.run_location_command(GO, &args).unwrap();
        assert!(!app.reference_visible());
        assert_eq!(app.ui.status.get_untracked(), "None here");
        app.run_location_command(GO, &args[..3]).unwrap();
        assert_eq!(app.ui.status.get_untracked(), "Ready");
    }

    #[test]
    fn bad_sources_and_options_never_retarget_or_start_other_commands() {
        let temp = tempfile::tempdir().unwrap();
        let root = dunce::canonicalize(temp.path()).unwrap();
        let path = root.join("utf16.txt");
        std::fs::write(&path, "😀").unwrap();
        let win = WindowApp::new();
        let mut app = create(&win, &root);
        let origin = dto(&path);
        let mut remote = origin.clone();
        remote["authority"] = json!("server");
        for uri in [
            remote,
            json!("file://server/share/x"),
            json!("command:quit"),
            json!("file:relative"),
            json!({"scheme":"file","path":"//server/share/x"}),
        ] {
            assert!(app.run_location_command(FIND, &[uri, point(0)]).is_err());
        }
        for pos in [
            point(1),
            point(3),
            json!({"line":-1,"character":0}),
            json!({"lineNumber":0,"column":1}),
            json!({"line":0,"column":1}),
        ] {
            assert!(
                app.run_location_command(FIND, &[origin.clone(), pos])
                    .is_err()
            );
        }
        let mut args = [
            origin,
            point(2),
            json!([]),
            json!(null),
            json!(null),
            json!(false),
        ];
        assert!(parse(FIND, &args[..2]).is_some());
        assert!(app.run_location_command("exit", &args).is_err());
        for (i, bad) in [
            (2, json!({})),
            (3, json!(1)),
            (4, json!({})),
            (5, json!("true")),
        ] {
            let mut invalid = args.clone();
            invalid[i] = bad;
            assert!(app.run_location_command(GO, &invalid).is_err());
        }
        assert!(app.tabs.docs.is_empty());
        app.open(path, None).unwrap();
        let (d, e) = app.active().unwrap();
        e.insert(d, "xyz");
        args[1] = point(5);
        app.run_location_command(GO, &args).unwrap();
        assert_eq!(app.location().unwrap().column, 6);
        args[1] = point(2);
        let err = app.run_location_command(FIND, &args[..2]).unwrap_err();
        assert!(err.contains("No language server configured"));
        assert_eq!(app.location().unwrap().column, 3);
    }
}
