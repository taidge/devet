use super::{Case, Catalog};
use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Component, Path, PathBuf},
};
use syn::{Attribute, Expr, Item, Lit, Meta};
use toml::Value;

type Files = BTreeSet<PathBuf>;

// Match only files returned by the workspace walker. Neither #[path] nor a
// custom Cargo target can follow a symlink or pull in an external source.
fn local(base: &Path, relative: &Path) -> Option<PathBuf> {
    let mut path = base.to_owned();
    for component in relative.components() {
        match component {
            Component::Normal(s) => path.push(s),
            Component::CurDir => {}
            Component::ParentDir => {
                if !path.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(path)
}

fn target_name(path: &Path) -> Option<&str> {
    if path.file_name()? == "main.rs" {
        path.parent()?.file_name()?.to_str()
    } else {
        path.file_stem()?.to_str()
    }
}

fn enabled(target: &Value, auto: bool) -> bool {
    target.get("test").and_then(Value::as_bool).unwrap_or(auto)
        && target.get("harness").and_then(Value::as_bool) != Some(false)
}

fn targets(
    dir: &Path,
    manifest: &Value,
    package: &str,
    files: &Files,
) -> BTreeMap<String, PathBuf> {
    let mut result = BTreeMap::new();
    let auto = |key: &str| manifest["package"].get(key).and_then(Value::as_bool) != Some(false);
    let lib = manifest.get("lib");
    if lib.map_or_else(|| auto("autolib"), |lib| enabled(lib, true)) {
        let path = lib
            .and_then(|v| v.get("path"))
            .and_then(Value::as_str)
            .unwrap_or("src/lib.rs");
        if let Some(path) = local(dir, Path::new(path)).filter(|p| files.contains(p)) {
            result.insert("lib".into(), path);
        }
    }
    for (kind, folder, flag) in [
        ("bin", "src/bin", "autobins"),
        ("test", "tests", "autotests"),
        ("example", "examples", "autoexamples"),
        ("bench", "benches", "autobenches"),
    ] {
        let automatic = matches!(kind, "bin" | "test");
        let mut inferred = BTreeMap::new();
        if kind == "bin" && files.contains(&dir.join("src/main.rs")) {
            inferred.insert(package.to_owned(), dir.join("src/main.rs"));
        }
        let folder = dir.join(folder);
        for path in files
            .range(folder.clone()..)
            .take_while(|path| path.starts_with(&folder))
        {
            let relative = path.strip_prefix(&folder).unwrap();
            let name = match relative.components().count() {
                1 if path.extension().is_some_and(|ext| ext == "rs") => {
                    path.file_stem().and_then(|s| s.to_str())
                }
                2 if path.file_name().is_some_and(|s| s == "main.rs") => target_name(path),
                _ => None,
            };
            if let Some(name) = name.filter(|s| !s.starts_with('.')) {
                inferred.insert(name.to_owned(), path.clone());
            }
        }
        // Explicit names and paths replace their automatic counterparts,
        // even when the target disables the default test harness.
        let mut suppressed = HashSet::new();
        for target in manifest
            .get(kind)
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let explicit = target.get("path").and_then(Value::as_str);
            let name = target.get("name").and_then(Value::as_str).or_else(|| {
                if explicit == Some("src/main.rs") {
                    Some(package)
                } else {
                    explicit.and_then(|p| target_name(Path::new(p)))
                }
            });
            let Some(name) = name else {
                continue;
            };
            let path = match explicit {
                Some(path) => local(dir, Path::new(path)),
                None => inferred.get(name).cloned(),
            };
            inferred.remove(name);
            let Some(path) = path.filter(|p| files.contains(p)) else {
                continue;
            };
            suppressed.insert(path.clone());
            if enabled(target, automatic) {
                result.insert(format!("{kind}:{name}"), path);
            }
        }
        if automatic && auto(flag) {
            for (name, path) in inferred {
                if !suppressed.contains(&path) {
                    result.insert(format!("{kind}:{name}"), path);
                }
            }
        }
    }
    result
}

fn path_attr(attrs: &[Attribute]) -> Option<PathBuf> {
    attrs.iter().find_map(|attr| {
        if attr.path().is_ident("path")
            && let Meta::NameValue(nv) = &attr.meta
            && let Expr::Lit(expr) = &nv.value
            && let Lit::Str(s) = &expr.lit
        {
            Some(PathBuf::from(s.value()))
        } else {
            None
        }
    })
}

// Only eliminate branches proven unreachable under cfg(test). Build-time
// feature flags, target selection and custom cfg values remain unknown.
fn condition(meta: &Meta) -> Option<bool> {
    if meta.path().is_ident("test") {
        return Some(true);
    }
    let Meta::List(list) = meta else {
        return None;
    };
    let operands = list
        .parse_args_with(syn::punctuated::Punctuated::<Meta, syn::Token![,]>::parse_terminated)
        .ok()?;
    if list.path.is_ident("not") {
        return condition(operands.first()?).map(|v| !v);
    }
    let all = list.path.is_ident("all");
    if !all && !list.path.is_ident("any") {
        return None;
    }
    let mut value = Some(all);
    for child in &operands {
        match condition(child) {
            Some(v) if v != all => return Some(v),
            None => value = None,
            _ => {}
        }
    }
    value
}

fn included(attrs: &[Attribute]) -> bool {
    !attrs.iter().any(|attr| {
        attr.path().is_ident("cfg")
            && attr.parse_args::<Meta>().ok().as_ref().and_then(condition) == Some(false)
    })
}

struct Scan<'a> {
    root: &'a Path,
    files: &'a Files,
    active: HashSet<PathBuf>,
    result: Vec<Case>,
    targets: Vec<Case>,
    inputs: Option<BTreeMap<PathBuf, Option<u64>>>,
    error: Option<String>,
}

struct Target<'a> {
    package: &'a str,
    manifest: &'a Path,
    kind: &'a str,
}

impl Scan<'_> {
    fn read(&mut self, path: &Path) -> Result<String, String> {
        let text = devet_files::read(path);
        if let Some(inputs) = &mut self.inputs {
            let version = text.as_deref().ok().map(super::decorations::fingerprint);
            inputs.insert(path.to_owned(), version);
        }
        text
    }

    fn file(
        &mut self,
        target: &Target<'_>,
        path: &Path,
        module_dir: &Path,
        prefix: &str,
    ) -> Option<u64> {
        if !self.files.contains(path) || !self.active.insert(path.to_owned()) {
            return None;
        }
        let mut root_key = None;
        let source = self.read(path).and_then(|s| {
            let text = super::decorations::normalized(&s);
            let key = super::decorations::fingerprint(&text);
            root_key = Some(key);
            syn::parse_file(&text)
                .map(|file| (file, key))
                .map_err(|e| format!("{}: {e}", path.display()))
        });
        match source {
            Ok((file, key)) if included(&file.attrs) => self.items(
                target,
                (path, key),
                &file.items,
                module_dir,
                path.parent().unwrap(),
                prefix,
            ),
            Err(error) => {
                self.error.get_or_insert(error);
            }
            _ => {}
        }
        self.active.remove(path);
        root_key
    }

    fn items(
        &mut self,
        target: &Target<'_>,
        source: (&Path, u64),
        items: &[Item],
        module_dir: &Path,
        attr_dir: &Path,
        prefix: &str,
    ) {
        let (path, source_key) = source;
        for item in items {
            match item {
                Item::Fn(f)
                    if included(&f.attrs)
                        && f.attrs.iter().any(|a| {
                            a.path()
                                .segments
                                .last()
                                .is_some_and(|segment| segment.ident == "test")
                        }) =>
                {
                    self.result.push(Case {
                        root: self.root.to_owned(),
                        package: target.package.to_owned(),
                        target: target.kind.to_owned(),
                        manifest: target.manifest.to_owned(),
                        path: path.to_owned(),
                        source_key,
                        line: f.sig.ident.span().start().line.max(1),
                        name: format!("{prefix}{}", f.sig.ident),
                        ignored: f.attrs.iter().any(|a| a.path().is_ident("ignore")),
                    });
                }
                Item::Mod(m) if included(&m.attrs) => {
                    let name = m.ident.to_string();
                    let prefix = format!("{prefix}{name}::");
                    let stem = name.strip_prefix("r#").unwrap_or(&name);
                    let explicit = path_attr(&m.attrs);
                    if let Some((_, nested)) = &m.content {
                        let next = match explicit {
                            Some(relative) => local(attr_dir, &relative),
                            None => Some(module_dir.join(stem)),
                        };
                        if let Some(dir) = next {
                            self.items(target, source, nested, &dir, &dir, &prefix);
                        }
                    } else if let Some(relative) = explicit {
                        if let Some(child) = local(attr_dir, &relative)
                            && let Some(parent) = child.parent()
                        {
                            let _ = self.file(target, &child, parent, &prefix);
                        }
                    } else {
                        let next = module_dir.join(stem);
                        let flat = next.with_extension("rs");
                        let child = if self.files.contains(&flat) {
                            flat
                        } else {
                            next.join("mod.rs")
                        };
                        let _ = self.file(target, &child, &next, &prefix);
                    }
                }
                _ => {}
            }
        }
    }

    fn manifest(&mut self, path: &Path) -> Result<(), String> {
        let text = self.read(path)?;
        let manifest: Value = toml::from_str(text.trim_start_matches('\u{feff}'))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let Some(package) = manifest
            .get("package")
            .and_then(|p| p.get("name"))
            .and_then(Value::as_str)
        else {
            return Ok(());
        }; // virtual workspace
        let dir = path.parent().unwrap();
        for (kind, source) in targets(dir, &manifest, package, self.files) {
            if self.inputs.is_some()
                && let Err(error) = super::target_args(&kind)
            {
                self.error.get_or_insert(error);
                continue;
            }
            let target = Target {
                package,
                manifest: path,
                kind: &kind,
            };
            let key = self.file(&target, &source, source.parent().unwrap(), "");
            if let Some(source_key) = key
                && self.inputs.is_some()
            {
                self.targets.push(Case {
                    root: self.root.to_owned(),
                    package: package.to_owned(),
                    target: kind,
                    manifest: path.to_owned(),
                    path: source,
                    source_key,
                    line: 0,
                    name: "__devet_list_tests".into(),
                    ignored: false,
                });
            }
        }
        Ok(())
    }
}

pub fn discover(root: &Path) -> Result<Vec<Case>, String> {
    Ok(scan(root, false)?.cases)
}

pub(super) fn scan(root: &Path, snapshot: bool) -> Result<Catalog, String> {
    let root = std::path::absolute(root).map_err(|e| e.to_string())?;
    if !root.is_dir() {
        return Err(format!("Not a workspace directory: {}", root.display()));
    }
    let files: Files = devet_files::files(&root, usize::MAX).into_iter().collect();
    let mut scan = Scan {
        root: &root,
        files: &files,
        active: HashSet::new(),
        result: vec![],
        targets: vec![],
        inputs: snapshot.then(BTreeMap::new),
        error: None,
    };
    for path in files
        .iter()
        .filter(|p| p.file_name().is_some_and(|name| name == "Cargo.toml"))
    {
        if let Err(error) = scan.manifest(path) {
            scan.error.get_or_insert(error);
        }
    }
    if scan.result.is_empty()
        && scan.targets.is_empty()
        && let Some(e) = scan.error
    {
        return Err(e);
    }
    let mut hasher = DefaultHasher::new();
    if snapshot {
        root.hash(&mut hasher);
        // include! and proc macros can reference sources outside the mod
        // graph. Hash those as inputs without discovering tests in them.
        // Cargo.lock and build output must not invalidate a successful build.
        for path in &files {
            if super::watch::relevant(&root, path)
                && !scan.inputs.as_ref().unwrap().contains_key(path)
            {
                let _ = scan.read(path);
            }
        }
        scan.inputs.hash(&mut hasher);
    }
    super::catalog::sort_cases(&mut scan.result);
    let mut seen = HashSet::new();
    let mut ambiguous = HashSet::new();
    scan.result.retain(|case| {
        let key = (
            case.manifest.clone(),
            case.target.clone(),
            case.name.clone(),
        );
        if seen.contains(&key) {
            if snapshot {
                // Alternative cfg branches can define the same name. Listing
                // a binary cannot tell us which declaration was compiled.
                ambiguous.insert(key);
            }
            false
        } else {
            seen.insert(key)
        }
    });
    Ok(Catalog {
        cases: scan.result,
        targets: scan.targets,
        fingerprint: hasher.finish(),
        ambiguous,
    })
}
