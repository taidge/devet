//! LSP file operation capabilities and URI filters. The event source supplies
//! the file kind: a deleted file or the old side of a move may no longer exist.
use super::*;
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use std::{path::Component, sync::Arc};

#[derive(Debug, Clone)]
pub enum Change {
    Create(PathBuf, bool),
    Rename(PathBuf, PathBuf, bool),
    Delete(PathBuf, bool),
}

const METHODS: [&str; 6] = [
    "workspace/willCreateFiles",
    "workspace/didCreateFiles",
    "workspace/willRenameFiles",
    "workspace/didRenameFiles",
    "workspace/willDeleteFiles",
    "workspace/didDeleteFiles",
];

fn capability_name(method: &str) -> &str {
    method
        .trim_start_matches("workspace/")
        .trim_end_matches("Files")
}

pub(super) fn client_capabilities() -> Value {
    let mut caps = json!({"dynamicRegistration":true});
    for method in METHODS {
        caps[capability_name(method)] = Value::Bool(true);
    }
    caps
}

pub(super) fn is_request(method: &str) -> bool {
    METHODS.contains(&method) && method.starts_with("workspace/will")
}

impl Change {
    fn method(&self, will: bool) -> &'static str {
        let base = match self {
            Self::Create(..) => 0,
            Self::Rename(..) => 2,
            Self::Delete(..) => 4,
        };
        METHODS[base + usize::from(!will)]
    }

    fn paths(&self) -> (&Path, Option<&Path>, bool) {
        match self {
            Self::Create(path, dir) | Self::Delete(path, dir) => (path, None, *dir),
            Self::Rename(old, new, dir) => (old, Some(new), *dir),
        }
    }
}

#[derive(Debug)]
struct Filter {
    directory: Option<bool>,
    glob: GlobSet,
}

impl Filter {
    fn parse(value: &Value) -> Option<Self> {
        if let Some(scheme) = value.get("scheme")
            && !scheme.as_str()?.eq_ignore_ascii_case("file")
        {
            return None;
        }
        let pattern = &value["pattern"];
        let directory = match pattern.get("matches") {
            None => None,
            Some(kind) => Some(match kind.as_str()? {
                "file" => false,
                "folder" => true,
                _ => return None,
            }),
        };
        let ignore_case = match pattern.get("options") {
            None => false,
            Some(options) => match options.as_object()?.get("ignoreCase") {
                None => false,
                Some(v) => v.as_bool()?,
            },
        };
        let input = pattern["glob"].as_str()?;
        if input.is_empty() || input.len() > 4096 || input.chars().any(char::is_control) {
            return None;
        }
        let glob = GlobBuilder::new(input)
            .literal_separator(true)
            .case_insensitive(ignore_case)
            .backslash_escape(true)
            .build()
            .ok()?;
        let glob = GlobSetBuilder::new().add(glob).build().ok()?;
        Some(Self { directory, glob })
    }

    fn matches(&self, path: &Path, directory: bool) -> bool {
        self.directory.is_none_or(|d| d == directory) && self.glob.is_match(path)
    }
}

#[derive(Debug, Clone, Default)]
pub struct Capabilities {
    root: PathBuf,
    flavor: UriFlavor,
    // None identifies a static registration and cannot be removed by ID.
    registrations: HashMap<(&'static str, Option<String>), Arc<[Filter]>>,
}

impl Capabilities {
    #[cfg(test)]
    pub(super) fn for_root(root: &Path) -> Self {
        Self::for_root_with_flavor(root, UriFlavor::Host)
    }

    pub(super) fn for_root_with_flavor(root: &Path, flavor: UriFlavor) -> Self {
        Self {
            root: root.to_owned(),
            flavor,
            ..Self::default()
        }
    }

    pub fn from_server(root: &Path, caps: &Value) -> Self {
        Self::from_server_with_flavor(root, UriFlavor::Host, caps)
    }

    pub fn from_server_with_flavor(root: &Path, flavor: UriFlavor, caps: &Value) -> Self {
        let mut result = Self::for_root_with_flavor(root, flavor);
        result.initialize(caps);
        result
    }

    pub(super) fn initialize(&mut self, caps: &Value) {
        let options = &caps["workspace"]["fileOperations"];
        for method in METHODS {
            let name = capability_name(method);
            if let Some(filters) = Self::filters(&options[name]) {
                self.registrations.insert((method, None), filters);
            }
        }
    }

    fn filters(options: &Value) -> Option<Arc<[Filter]>> {
        let array = options["filters"].as_array()?;
        if array.len() > 256 {
            return None;
        }
        let filters: Vec<_> = array.iter().filter_map(Filter::parse).collect();
        (!filters.is_empty()).then(|| filters.into())
    }

    pub fn is_empty(&self) -> bool {
        self.registrations.is_empty()
    }

    pub(super) fn supports(&self, method: &str) -> bool {
        self.registrations.keys().any(|(m, _)| *m == method)
    }

    pub(super) fn supports_notice(&self, method: &str) -> bool {
        method.starts_with("workspace/did") && self.supports(method)
    }

    fn inside(&self, path: &Path) -> bool {
        let valid_root = match self.flavor {
            UriFlavor::Host => self.root.is_absolute(),
            UriFlavor::Posix => self.root.to_str().is_some_and(|s| s.starts_with('/')),
        };
        valid_root
            && path.strip_prefix(&self.root).is_ok_and(|relative| {
                !relative.as_os_str().is_empty()
                    && relative
                        .components()
                        .all(|c| matches!(c, Component::Normal(_)))
            })
    }

    fn item(&self, method: &str, change: &Change) -> Option<Value> {
        let (first, second, dir) = change.paths();
        if !self.inside(first) || second.is_some_and(|p| !self.inside(p)) {
            return None;
        }
        if !self.registrations.iter().any(|((name, _), filters)| {
            *name == method
                && filters
                    .iter()
                    .any(|f| f.matches(first, dir) || second.is_some_and(|p| f.matches(p, dir)))
        }) {
            return None;
        }
        let uri = self.flavor.encode_path(first).ok()?;
        Some(if let Some(new) = second {
            json!({"oldUri":uri,"newUri":self.flavor.encode_path(new).ok()?})
        } else {
            json!({"uri":uri})
        })
    }

    /// Keep operation boundaries and input order. Multiple matching filters
    /// (including registrations from the same server) produce one item.
    pub fn packets(&self, changes: &[Change], will: bool) -> Vec<(&'static str, Value)> {
        let mut result = Vec::new();
        for batch in changes.chunk_by(|a, b| a.method(will) == b.method(will)) {
            let method = batch[0].method(will);
            let files: Vec<_> = batch.iter().filter_map(|c| self.item(method, c)).collect();
            if !files.is_empty() {
                result.push((method, json!({"files":files})));
            }
        }
        result
    }

    fn update(&mut self, register: bool, params: &Value) -> Result<(), &'static str> {
        let items = if register {
            params.get("registrations")
        } else {
            // LSP 3.17 specifies this misspelling. Accept the corrected form too.
            params
                .get("unregisterations")
                .or_else(|| params.get("unregistrations"))
        }
        .and_then(Value::as_array)
        .ok_or("Missing registrations")?;
        if items.len() > 128 {
            return Err("Too many registrations");
        }
        for item in items {
            let method = METHODS
                .into_iter()
                .find(|&m| item["method"] == m)
                .ok_or("Unsupported registration method")?;
            let id = item["id"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or("Invalid registration ID")?;
            let key = (method, Some(id.to_owned()));
            if register {
                let filters =
                    Self::filters(&item["registerOptions"]).ok_or("Invalid file filters")?;
                self.registrations.insert(key, filters);
                if self.registrations.len() > 134
                    || self.registrations.values().map(|v| v.len()).sum::<usize>() > 2048
                {
                    return Err("Too many file filters");
                }
            } else {
                self.registrations.remove(&key);
            }
        }
        Ok(())
    }
}

impl Session<'_> {
    pub(super) fn register_file_operations(
        &mut self,
        id: &Value,
        method: &str,
        params: &Value,
    ) -> Result<(), String> {
        let mut next = self.file_operations.clone();
        if let Err(reason) = next.update(method == "client/registerCapability", params) {
            return self
                .send(json!({"jsonrpc":"2.0","id":id,"error":{"code":-32602,"message":reason}}));
        }
        self.send(json!({"jsonrpc":"2.0","id":id,"result":null}))?;
        self.file_operations = next;
        (self.notify)(Event::FileOperations(self.file_operations.clone()));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn root() -> PathBuf {
        PathBuf::from(if cfg!(windows) {
            "C:/devet file tests"
        } else {
            "/devet file tests"
        })
    }

    #[test]
    fn filters_match_both_sides_preserve_order_and_limit_scope() {
        let root = root();
        let files = json!({"filters":[
            {"scheme":"file","pattern":{"matches":"file","glob":"**/*.{rs,toml}","options":{"ignoreCase":true}}},
            {"pattern":{"matches":"file","glob":"**/*.rs"}},
            {"scheme":"untitled","pattern":{"glob":"**/*"}},
            {"pattern":{"glob":"["}}
        ]});
        let caps = Capabilities::from_server(
            &root,
            &json!({"workspace":{"fileOperations":{
                "willRename":files, "willCreate":files,
                "willDelete":{"filters":[{"pattern":{"matches":"folder","glob":"**/src"}}]}
            }}}),
        );
        let old = root.join("main #.RS");
        let new = root.join("a.txt");
        let src = root.join("src");
        let rs = src.join("b.rs");
        let changes = [
            Change::Rename(old.clone(), new.clone(), false),
            Change::Rename(new.clone(), rs.clone(), false),
            Change::Create(rs.clone(), false),
            Change::Create(old.clone(), true),
            Change::Create(new.clone(), false),
            Change::Delete(src.clone(), false),
            Change::Delete(src.clone(), true),
            Change::Create(old.clone(), false),
            Change::Create(root.join("../outside.rs"), false),
            Change::Rename(old.clone(), root.with_file_name("elsewhere.rs"), false),
        ];
        assert!(caps.packets(&changes, false).is_empty());
        let packets = caps.packets(&changes, true);
        assert_eq!(
            packets.iter().map(|p| p.0).collect::<Vec<_>>(),
            [METHODS[2], METHODS[0], METHODS[4], METHODS[0]]
        );
        assert_eq!(
            packets[0].1,
            json!({"files":[
                {"oldUri":file_uri(&old).unwrap(),"newUri":file_uri(&new).unwrap()},
                {"oldUri":file_uri(&new).unwrap(),"newUri":file_uri(&rs).unwrap()}
            ]})
        );
        for (packet, path) in packets[1..].iter().zip([rs, src, old]) {
            assert_eq!(
                packet.1,
                json!({"files":[{"uri":file_uri(&path).unwrap()}]})
            );
        }
    }

    #[test]
    fn negotiate_register_cancel_and_order_notifications() {
        let (tx, rx) = mpsc::sync_channel(32);
        let events = RefCell::new(Vec::new());
        let notify = |event| events.borrow_mut().push(event);
        let mut session = Session::new(tx, &notify, json!({"uri":file_uri(&root()).unwrap()}));
        session.file_operations = Capabilities::for_root(&root());
        session.initialize(false).unwrap();
        assert_eq!(
            rx.try_recv().unwrap()["params"]["capabilities"]["workspace"]["fileOperations"],
            json!({"dynamicRegistration":true,"willRename":true,"didRename":true,
                "willDelete":true,"didDelete":true,"willCreate":true,"didCreate":true})
        );
        let filters = json!({"filters":[{"pattern":{"glob":"**/*.rs"}}]});
        let request = |token| Op::Request(token, METHODS[2].into(), json!({"files":[]}));
        session.work(request(1)).unwrap();
        session.work(Op::Cancel(1)).unwrap();
        session
            .receive(json!({"id":INIT,"result":{"capabilities":{
                "textDocumentSync":1,"workspace":{"fileOperations":{"willRename":filters}}
            }}}))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "initialized");
        assert!(rx.try_recv().is_err());
        assert!(
            matches!(events.borrow().first(),Some(Event::FileOperations(c)) if c.supports(METHODS[2]))
        );
        session.work(request(2)).unwrap();
        let id = rx.try_recv().unwrap()["id"].clone();
        session.work(Op::Cancel(2)).unwrap();
        assert_eq!(rx.try_recv().unwrap()["params"]["id"], id);
        session.receive(json!({"id":id,"result":null})).unwrap();
        assert!(
            !events
                .borrow()
                .iter()
                .any(|e| matches!(e, Event::Reply { .. }))
        );
        session.work(request(3)).unwrap();
        let id = rx.try_recv().unwrap()["id"].clone();
        session
            .receive(json!({"id":id,"result":{"changes":{}}}))
            .unwrap();
        assert!(
            matches!(events.borrow().last(), Some(Event::Reply{token:3,result:Ok(v)}) if v["changes"].is_object())
        );
        let registration = json!({"method":METHODS[3],"id":"move","registerOptions":filters});
        session
            .receive(
                json!({"id":55,"method":"client/registerCapability","params":{
                    "registrations":[registration,{"method":METHODS[1]}]
                }}),
            )
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["error"]["code"], -32602);
        assert!(!session.file_operations.supports(METHODS[3]));
        session
            .receive(
                json!({"id":56,"method":"client/registerCapability","params":{
                    "registrations":[registration]
                }}),
            )
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["id"], 56);
        let path = root().join("x.rs");
        let changes = [Change::Rename(path.clone(), root().join("y.rs"), false)];
        let (method, params) = session
            .file_operations
            .packets(&changes, false)
            .pop()
            .unwrap();
        session.work(Op::Change(path, 2, "x".into())).unwrap();
        session
            .work(Op::FileNotice(method, params.clone()))
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["method"], "textDocument/didChange");
        assert_eq!(rx.try_recv().unwrap()["method"], "workspace/didRenameFiles");
        session
            .receive(
                json!({"id":57,"method":"client/unregisterCapability","params":{
                    "unregisterations":[{"method":method,"id":"move"}]
                }}),
            )
            .unwrap();
        assert_eq!(rx.try_recv().unwrap()["id"], 57);
        session.work(Op::FileNotice(method, params)).unwrap();
        assert!(rx.try_recv().is_err());
        assert!(session.file_operations.supports(METHODS[2]));
    }
}
