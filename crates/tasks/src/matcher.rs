//! Stateful per-stream problem collection. No filesystem access is needed
//! to parse compiler output. Relative paths use the task working directory.
use regex::{Captures, Regex};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    sync::LazyLock,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub path: PathBuf,
    pub line: usize,
    pub column: usize,
    /// LSP severity: error, warning, information, hint.
    pub severity: u8,
    pub message: String,
}

const RUST: u8 = 1;
const GCC: u8 = 2;
const MS: u8 = 4;
const TSC: u8 = 8;
const ESLINT: u8 = 16;
const GO: u8 = 32;

fn kind(name: &str) -> u8 {
    match name.strip_prefix('$').unwrap_or(name) {
        "rustc" | "rustc-watch" | "cargo" | "rust" | "clippy" => RUST,
        "gcc" | "gcc-absolute" | "clang" | "g++" => GCC,
        "msCompile" | "cpp" | "csc" | "vb" => MS,
        "tsc" | "tsc-watch" => TSC,
        "eslint-stylish" | "eslint-compact" | "eslint" => ESLINT,
        "go" => GO,
        _ => 0,
    }
}

pub(crate) fn supported(name: &str) -> bool {
    kind(name) != 0
}

pub struct Collector {
    cwd: PathBuf,
    kinds: u8,
    rust_header: Option<(u8, String)>,
    lint_file: Option<String>,
}

static ANSI: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07\x1b]*(?:\x07|\x1b\\))").unwrap()
});
static HEADER: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(error|warning|note|help)(?:\[([^\]]+)\])?:\s*(.+)$").unwrap());
static ARROW: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^-->\s+(.+):(\d+):(\d+)$").unwrap());
static GCC_LINE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(.+?):(\d+)(?::(\d+))?:\s*(fatal error|error|warning|note|help|info)(?:\[([^\]]+)\])?:\s*(.+)$").unwrap()
});
static BUILD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
    r"(?i)^(?:\d+>)?(.+?)\((\d+)(?:,(\d+))?(?:,\d+,\d+)?\)\s*:\s*(?:\w+\s+)?(fatal error|error|warning|info)(?:\s+(\w+\d+))?\s*:\s*(.+)$").unwrap()
});
static TS_PRETTY: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.+?):(\d+):(\d+)\s+-\s+(error|warning|info)\s+(TS\d+):\s*(.+)$").unwrap()
});
static LINT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(\d+):(\d+)\s+(error|warning|info)\s+(.+)$").unwrap());
static COMPACT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(.+):\s+line\s+(\d+),\s+col\s+(\d+),\s+(error|warning|info)\s+-\s+(.+)$")
        .unwrap()
});
static GO_LINE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(.+?\.go):(\d+)(?::(\d+))?:\s*(.+)$").unwrap());

fn level(name: &str) -> u8 {
    match name.to_ascii_lowercase().as_str() {
        "warning" | "warn" => 2,
        "note" | "info" => 3,
        "help" | "hint" => 4,
        _ => 1,
    }
}

fn message(code: Option<&str>, text: &str) -> String {
    match code {
        Some(code) => format!("{code}: {text}"),
        None => text.to_owned(),
    }
}

impl Collector {
    pub fn new(cwd: &Path, matchers: &[String]) -> Self {
        Self {
            cwd: cwd.to_owned(),
            kinds: matchers.iter().fold(0, |mask, name| mask | kind(name)),
            rust_header: None,
            lint_file: None,
        }
    }

    fn problem(
        &self,
        path: &str,
        line: usize,
        column: usize,
        severity: u8,
        message: String,
    ) -> Option<Problem> {
        let path = path.trim();
        if path.is_empty() || path.contains('\0') || path.starts_with('<') || line == 0 {
            return None;
        }
        Some(Problem {
            path: self.cwd.join(path.strip_prefix("./").unwrap_or(path)),
            line,
            column: column.max(1),
            severity,
            message,
        })
    }

    fn compiler(&self, caps: Captures<'_>) -> Option<Problem> {
        self.problem(
            &caps[1],
            caps[2].parse().ok()?,
            caps.get(3).map_or(Some(1), |m| m.as_str().parse().ok())?,
            level(&caps[4]),
            message(caps.get(5).map(|m| m.as_str()), &caps[6]),
        )
    }

    fn rust_json(&self, s: &str) -> Option<Problem> {
        let value: Value = serde_json::from_str(s).ok()?;
        let diagnostic = if value["reason"] == "compiler-message" {
            &value["message"]
        } else {
            &value
        };
        let spans = diagnostic["spans"].as_array()?;
        let span = spans
            .iter()
            .find(|v| v["is_primary"] == true)
            .or_else(|| spans.first())?;
        self.problem(
            span["file_name"].as_str()?,
            span["line_start"].as_u64()?.try_into().ok()?,
            span["column_start"].as_u64().unwrap_or(1).try_into().ok()?,
            level(diagnostic["level"].as_str()?),
            message(
                diagnostic["code"]["code"].as_str(),
                diagnostic["message"].as_str()?,
            ),
        )
    }

    pub fn line(&mut self, s: &str) -> Option<Problem> {
        if self.kinds == 0 {
            return None;
        }
        let clean = ANSI.replace_all(s, "");
        let s = clean.trim();
        if self.kinds & RUST != 0 {
            let previous = self.rust_header.take();
            if s.starts_with('{') {
                return self.rust_json(s);
            }
            if let Some(c) = HEADER.captures(s) {
                self.rust_header =
                    Some((level(&c[1]), message(c.get(2).map(|m| m.as_str()), &c[3])));
                return None;
            }
            if let Some((severity, message)) = previous
                && let Some(c) = ARROW.captures(s)
            {
                return self.problem(
                    &c[1],
                    c[2].parse().ok()?,
                    c[3].parse().ok()?,
                    severity,
                    message,
                );
            }
        }
        if self.kinds & (GCC | RUST) != 0
            && let Some(c) = GCC_LINE.captures(s)
        {
            return self.compiler(c);
        }
        if self.kinds & (TSC | MS) != 0
            && let Some(c) = BUILD.captures(s)
        {
            if self.kinds & MS != 0 || c.get(5).is_some_and(|m| m.as_str().starts_with("TS")) {
                return self.compiler(c);
            }
        }
        if self.kinds & TSC != 0
            && let Some(c) = TS_PRETTY.captures(s)
        {
            return self.compiler(c);
        }
        if self.kinds & GO != 0
            && let Some(c) = GO_LINE.captures(s)
        {
            return self.problem(
                &c[1],
                c[2].parse().ok()?,
                c.get(3).map_or(Some(1), |m| m.as_str().parse().ok())?,
                1,
                c[4].to_owned(),
            );
        }
        if self.kinds & ESLINT != 0 {
            if let Some(c) = COMPACT.captures(s) {
                return self.problem(
                    &c[1],
                    c[2].parse().ok()?,
                    c[3].parse().ok()?,
                    level(&c[4]),
                    c[5].to_owned(),
                );
            }
            if let Some(c) = LINT.captures(s) {
                return self.problem(
                    self.lint_file.as_ref()?,
                    c[1].parse().ok()?,
                    c[2].parse().ok()?,
                    level(&c[3]),
                    c[4].to_owned(),
                );
            }
            self.lint_file = (s.contains(['/', '\\']) || Path::new(s).extension().is_some())
                .then(|| s.to_owned());
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn collector(matchers: &[&str]) -> Collector {
        Collector::new(
            Path::new("workspace"),
            &matchers.iter().map(|m| m.to_string()).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn rustc_ansi_multiline_short_and_cargo_json() {
        let mut c = collector(&["$rustc"]);
        assert!(
            c.line("\x1b[31merror[E0001]\x1b[0m: invalid type")
                .is_none()
        );
        let issue = c.line(" \x1b[34m-->\x1b[0m src/my file.rs:17:8\r").unwrap();
        assert_eq!(issue.path, Path::new("workspace/src/my file.rs"));
        assert_eq!((issue.line, issue.column, issue.severity), (17, 8, 1));
        assert_eq!(issue.message, "E0001: invalid type");
        assert!(c.line("--> src/other.rs:10:1").is_none());
        let short = c.line("src/lib.rs:1:5: warning: unused variable").unwrap();
        assert_eq!((short.line, short.column, short.severity), (1, 5, 2));
        assert!(c.line("error: could not compile").is_none());
        assert!(c.line("Finished dev profile").is_none());
        assert!(c.line("--> src/ignored.rs:4:1").is_none());
        let mut c = collector(&["$cargo"]);
        let json = serde_json::json!({
            "reason":"compiler-message",
            "message":{"message":"bad return type", "level":"error", "code":{"code":"E0308"},
                       "spans":[{"file_name":"ignored.rs","line_start":2},
                                {"file_name":"src/main.rs","line_start":33,"column_start":4,"is_primary":true}]}
        });
        let problem = c.line(&json.to_string()).unwrap();
        assert_eq!(problem.message, "E0308: bad return type");
        assert_eq!(problem.path, Path::new("workspace/src/main.rs"));
        assert_eq!((problem.line, problem.column, problem.severity), (33, 4, 1));
        assert!(
            c.line(r#"{"reason":"build-finished","success":false}"#)
                .is_none()
        );
    }

    #[test]
    fn gcc_typescript_and_msbuild_keep_drive_letters_and_coordinates() {
        let mut c = collector(&["$gcc", "$tsc", "$msCompile"]);
        let warning = c
            .line("src/path with spaces.c:12: warning: unused")
            .unwrap();
        assert_eq!((warning.line, warning.column, warning.severity), (12, 1, 2));
        let issue = c
            .line(r"C:\My Code\file.c:5:2: fatal error: not found")
            .unwrap();
        assert_eq!(
            issue.path,
            Path::new("workspace").join(r"C:\My Code\file.c")
        );
        assert_eq!((issue.line, issue.column, issue.severity), (5, 2, 1));
        let ts = c
            .line("src/app.ts(12,8): error TS2304: Cannot find name")
            .unwrap();
        assert_eq!(ts.message, "TS2304: Cannot find name");
        assert_eq!((ts.line, ts.column), (12, 8));
        let pretty = c
            .line("src/app.ts:3:7 - error TS2322: missing type")
            .unwrap();
        assert_eq!((pretty.line, pretty.column), (3, 7));
        let ms = c.line("1>src/lib.cpp(10): warning C4000: unused").unwrap();
        assert_eq!(ms.path, Path::new("workspace/src/lib.cpp"));
        assert_eq!(ms.severity, 2);
        assert!(collector(&[]).line("file.c:12:3: error: bad").is_none());
        assert!(
            collector(&["$tsc"])
                .line("file.c:12:3: error: bad")
                .is_none()
        );
    }

    #[test]
    fn eslint_tracks_the_file_and_go_is_single_line() {
        let mut c = collector(&["$eslint-stylish", "$go"]);
        assert!(c.line("./src/app.js").is_none());
        let first = c
            .line("  3:5    error     missing semicolon  semi")
            .unwrap();
        let second = c.line("  4:15   warning   deprecated code").unwrap();
        assert_eq!(first.path, Path::new("workspace/src/app.js"));
        assert_eq!(first.path, second.path);
        assert_eq!((second.line, second.column, second.severity), (4, 15, 2));
        let go = c.line("./src/app.go:42:11: undefined: helper").unwrap();
        assert_eq!((go.line, go.column, go.severity), (42, 11, 1));
    }
}
