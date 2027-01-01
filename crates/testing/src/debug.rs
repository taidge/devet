//! Use Cargo's own workspace and artifact information. Never infer executable names.
use super::Case;
use devet_tasks::{Plan, Step};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    path::{Component, Path, PathBuf},
    time::SystemTime,
};

#[cfg(test)]
#[path = "debug_tests.rs"]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Build {
    pub plan: Plan,
    pub targets: Vec<Target>,
    requests: Vec<Request>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub label: String,
    pub cwd: PathBuf,
    pub args: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Program {
    pub target: Target,
    pub executable: PathBuf,
    directory: PathBuf,
    stamp: Stamp,
}

// Keep both names. LLDB gets the ordinary canonical path, while revalidation
// also follows the original Cargo path to detect a redirected parent.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    reported: PathBuf,
    canonical: PathBuf,
    identity: (u64, u64),
    modified: SystemTime,
    changed: i128,
    size: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Request {
    manifest: PathBuf,
    package: String,
    selector: String,
}

impl Build {
    pub fn new(run: &Plan, cases: &[Case]) -> Result<Self, String> {
        let first = cases.first().ok_or("Select a test to debug")?;
        // This also checks the manifest against the current workspace. Never
        // forward an arbitrary task's executable, environment or extra flags.
        if !crate::profiles::matches_plan(&super::plan(&first.root, cases)?, run)
            && !(cases.len() == 1
                && first.ignored
                && crate::profiles::matches_plan(&super::continuous_plan(&first.root, cases)?, run))
        {
            return Err("The selected Cargo test plan changed. Refresh tests.".into());
        }
        let mut steps = Vec::with_capacity(run.steps.len() * 2);
        let mut targets = Vec::with_capacity(run.steps.len());
        let mut requests = Vec::with_capacity(run.steps.len());
        for (step, group) in run.steps.iter().zip(super::groups(cases)) {
            let case = &cases[group.first];
            let split = step
                .args
                .iter()
                .position(|s| s == "--")
                .ok_or("Missing test filters")?;
            let cwd = ordinary(&step.cwd)?;
            let manifest = ordinary(&case.manifest)?;
            steps.push(Step {
                label: format!("Cargo metadata · {}", step.label),
                args: vec![
                    "metadata".into(),
                    "--no-deps".into(),
                    "--format-version".into(),
                    "1".into(),
                    "--manifest-path".into(),
                    case.manifest.to_str().ok_or(BAD_PATH)?.to_owned(),
                ],
                matchers: Vec::new(),
                ..step.clone()
            });
            let profile = if step.args[..split].iter().any(|arg| arg == "--release") {
                "release"
            } else {
                "test"
            };
            let mut args = vec![
                "test".into(),
                "--no-run".into(),
                "--message-format=json-render-diagnostics".into(),
                // A normal test build may deliberately omit line tables.
                // Only this reviewed build needs full source and variable info.
                "--config".into(),
                format!("profile.{profile}.debug=2"),
                "--config".into(),
                format!("profile.{profile}.strip=false"),
            ];
            args.extend_from_slice(&step.args[1..split]);
            steps.push(Step {
                label: format!("Build tests · {}", step.label),
                args,
                ..step.clone()
            });
            targets.push(Target {
                label: step.label.clone(),
                cwd,
                args: step.args[split + 1..].to_vec(),
            });
            requests.push(Request {
                manifest,
                package: case.package.clone(),
                selector: case.target.clone(),
            });
        }
        Ok(Self {
            plan: Plan {
                label: format!("Debug · {}", run.label),
                steps,
            },
            targets,
            requests,
        })
    }
}

const BAD_PATH: &str = "Expected a safe absolute Cargo path";

fn ordinary(path: &Path) -> Result<PathBuf, String> {
    let path = dunce::simplified(path);
    if !path.is_absolute()
        || path
            .to_str()
            .is_none_or(|s| s.chars().any(char::is_control))
        || path.components().any(|c| matches!(c, Component::ParentDir))
    {
        return Err(BAD_PATH.into());
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
            || path.components().any(|c| {
                matches!(c, Component::Normal(n) if
                n.as_encoded_bytes().contains(&b':') || n.as_encoded_bytes().ends_with(b".")
                || n.as_encoded_bytes().ends_with(b" "))
            })
        {
            return Err(BAD_PATH.into());
        }
    }
    Ok(path.to_owned())
}

fn path(value: &Value) -> Result<PathBuf, String> {
    ordinary(Path::new(value.as_str().ok_or(BAD_PATH)?))
}

fn attributes(path: &Path) -> Result<fs::Metadata, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect {}: {e}", path.display()))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Refusing a redirected Cargo artifact path".into());
        }
    }
    if meta.is_symlink() {
        return Err("Refusing a symlink in a Cargo artifact path".into());
    }
    Ok(meta)
}

#[cfg(windows)]
fn identity(path: &Path, _: &fs::Metadata) -> Result<((u64, u64), i128), String> {
    use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_BASIC_INFO, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_READ_ATTRIBUTES, FileBasicInfo, GetFileInformationByHandle,
        GetFileInformationByHandleEx,
    };
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case(std::ffi::OsStr::new("exe")))
    {
        return Err("Expected a Windows test executable".into());
    }
    let handle = fs::OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
        .map_err(|e| format!("Cannot open Cargo test executable: {e}"))?;
    let mut id = BY_HANDLE_FILE_INFORMATION::default();
    let mut times = FILE_BASIC_INFO::default();
    // SAFETY: both writable buffers have their declared Win32 sizes. The
    // borrowed synchronous file handle remains alive throughout both calls.
    let ok = unsafe {
        GetFileInformationByHandle(handle.as_raw_handle(), &mut id) != 0
            && GetFileInformationByHandleEx(
                handle.as_raw_handle(),
                FileBasicInfo,
                (&mut times as *mut FILE_BASIC_INFO).cast(),
                size_of::<FILE_BASIC_INFO>() as u32,
            ) != 0
    };
    let number = (u64::from(id.nFileIndexHigh) << 32) | u64::from(id.nFileIndexLow);
    if !ok || number == 0 || id.dwFileAttributes & 0x410 != 0 {
        return Err("Cannot verify Cargo test executable identity".into());
    }
    Ok((
        (id.dwVolumeSerialNumber.into(), number),
        times.ChangeTime.into(),
    ))
}

#[cfg(unix)]
fn identity(_: &Path, meta: &fs::Metadata) -> Result<((u64, u64), i128), String> {
    use std::os::unix::fs::MetadataExt;
    if meta.mode() & 0o111 == 0 || meta.ino() == 0 {
        return Err("Cargo test artifact is not executable".into());
    }
    let changed = i128::from(meta.ctime()) * 1_000_000_000 + i128::from(meta.ctime_nsec());
    Ok(((meta.dev(), meta.ino()), changed))
}

#[cfg(not(any(windows, unix)))]
fn identity(_: &Path, _: &fs::Metadata) -> Result<((u64, u64), i128), String> {
    Err("Cannot verify Cargo test executables on this platform".into())
}

fn inspect(directory: &Path, executable: &Path) -> Result<Stamp, String> {
    let relative = executable
        .strip_prefix(directory)
        .map_err(|_| "Cargo test executable is outside the reported target directory")?;
    if relative.as_os_str().is_empty() || !attributes(directory)?.is_dir() {
        return Err("Invalid Cargo target directory".into());
    }
    let mut checked = directory.to_path_buf();
    for component in relative.components() {
        let Component::Normal(name) = component else {
            return Err(BAD_PATH.into());
        };
        checked.push(name);
        if checked != executable && !attributes(&checked)?.is_dir() {
            return Err("Invalid Cargo artifact directory".into());
        }
    }
    let meta = attributes(executable)?;
    if !meta.is_file() || meta.len() == 0 {
        return Err("Missing or empty Cargo test executable".into());
    }
    let root = dunce::canonicalize(directory).map_err(|e| e.to_string())?;
    let canonical = ordinary(&dunce::canonicalize(executable).map_err(|e| e.to_string())?)?;
    if !canonical.starts_with(&root) || canonical == root {
        return Err("Cargo test executable escaped the reported target directory".into());
    }
    let (identity, changed) = identity(executable, &meta)?;
    Ok(Stamp {
        reported: executable.to_owned(),
        canonical,
        identity,
        changed,
        modified: meta.modified().map_err(|e| e.to_string())?,
        size: meta.len(),
    })
}

impl Program {
    pub fn validate(&self) -> Result<(), String> {
        if self.executable != self.stamp.canonical
            || inspect(&self.directory, &self.stamp.reported)? != self.stamp
        {
            return Err("The Cargo test executable changed. Rebuild before debugging.".into());
        }
        Ok(())
    }
}

fn field<'a>(object: &'a Value, key: &str) -> Result<&'a str, String> {
    object[key]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 32_768 && !s.chars().any(char::is_control))
        .ok_or_else(|| format!("Invalid Cargo {key}"))
}

fn same_file(a: &Path, b: &Path) -> bool {
    a == b || matches!((dunce::canonicalize(a), dunce::canonicalize(b)), (Ok(x), Ok(y)) if x == y)
}

fn matches_target(selector: &str, target: &Value) -> bool {
    let Some(kinds) = target["kind"]
        .as_array()
        .filter(|v| !v.is_empty() && v.len() <= 16)
    else {
        return false;
    };
    if selector == "lib" {
        // Cargo may derive or override the library name. Only the package's
        // own unique library target supplies its actual crate name.
        kinds.iter().all(|kind| {
            matches!(
                kind.as_str(),
                Some("lib" | "rlib" | "dylib" | "staticlib" | "cdylib" | "proc-macro")
            )
        })
    } else {
        selector.split_once(':').is_some_and(|(kind, name)| {
            kinds.len() == 1 && kinds[0] == kind && target["name"] == name
        })
    }
}

struct Slot {
    request: Request,
    package_id: String,
    name: String,
    kind: Value,
    source: Option<PathBuf>,
    directory: PathBuf,
    program: Option<Program>,
    done: bool,
}

impl Slot {
    fn metadata(request: &Request, data: &Value) -> Result<Self, String> {
        let directory = path(&data["target_directory"])?;
        if directory.parent().is_none() {
            return Err("Cargo returned a filesystem root as its target directory".into());
        }
        let packages = data["packages"]
            .as_array()
            .ok_or("Missing Cargo package metadata")?;
        let mut matching = packages.iter().filter(|p| {
            p["name"] == request.package
                && path(&p["manifest_path"])
                    .is_ok_and(|manifest| same_file(&manifest, &request.manifest))
        });
        let package = matching
            .next()
            .ok_or("Cargo did not report the requested package")?;
        let id = field(package, "id")?;
        if matching.next().is_some() || packages.iter().filter(|p| p["id"] == id).count() != 1 {
            return Err("Ambiguous Cargo package metadata".into());
        }
        let mut targets = package["targets"]
            .as_array()
            .ok_or("Missing Cargo targets")?
            .iter()
            .filter(|t| matches_target(&request.selector, t));
        let target = targets
            .next()
            .ok_or("Missing requested Cargo test target")?;
        if targets.next().is_some() {
            return Err("Ambiguous Cargo test target".into());
        }
        Ok(Self {
            request: request.clone(),
            package_id: id.to_owned(),
            name: field(target, "name")?.to_owned(),
            kind: target["kind"].clone(),
            source: target.get("src_path").map(path).transpose()?,
            directory,
            program: None,
            done: false,
        })
    }

    fn artifact(&mut self, target: &Target, data: &Value) -> Result<(), String> {
        if self.done {
            return Err("Unexpected Cargo output after the end of a build".into());
        }
        match field(data, "reason")? {
            "compiler-artifact" => {}
            "build-finished" if data["success"] == true => {
                self.done = true;
                return Ok(());
            }
            "build-finished" => return Err("Cargo could not build the selected tests".into()),
            _ => return Ok(()),
        }
        // Dependencies, build scripts and non-test targets can all report
        // executables. Ignore them before inspecting their filesystem paths.
        if data["package_id"] != self.package_id
            || data["profile"]["test"] != true
            || data["target"]["name"] != self.name
            || data["target"]["kind"] != self.kind
            || data["executable"].is_null()
        {
            return Ok(());
        }
        if !same_file(&path(&data["manifest_path"])?, &self.request.manifest) {
            return Err("Cargo test artifact came from a different manifest".into());
        }
        if let Some(source) = &self.source
            && !same_file(source, &path(&data["target"]["src_path"])?)
        {
            return Err("Cargo test artifact came from a different source".into());
        }
        let executable = path(&data["executable"])?;
        if let Some(files) = data.get("filenames")
            && !files.as_array().is_some_and(|files| {
                files
                    .iter()
                    .any(|file| path(file).is_ok_and(|file| file == executable))
            })
        {
            return Err("Cargo test executable does not match the reported output files".into());
        }
        let stamp = inspect(&self.directory, &executable)?;
        let program = Program {
            target: target.clone(),
            executable: stamp.canonical.clone(),
            directory: self.directory.clone(),
            stamp,
        };
        if self.program.as_ref().is_some_and(|old| *old != program) {
            return Err("Cargo reported more than one executable for a test target".into());
        }
        self.program = Some(program);
        Ok(())
    }
}

#[derive(Default)]
pub struct Artifacts {
    slots: HashMap<usize, Slot>,
    error: Option<String>,
}

impl Artifacts {
    pub fn line(&mut self, build: &Build, step: usize, text: &str) -> Result<(), String> {
        if let Some(error) = &self.error {
            return Err(error.clone());
        }
        let result = self.receive(build, step, text);
        if let Err(error) = &result {
            self.error = Some(error.clone());
        }
        result
    }

    fn receive(&mut self, build: &Build, step: usize, text: &str) -> Result<(), String> {
        let index = step / 2;
        let request = build
            .requests
            .get(index)
            .ok_or("Unknown Cargo build step")?;
        let target = build
            .targets
            .get(index)
            .ok_or("Missing Cargo test target")?;
        if text.len() > 16 * 1024 * 1024 {
            return Err("Cargo JSON exceeds 16 MiB".into());
        }
        if text.trim().is_empty() {
            return Ok(());
        }
        let data: Value = serde_json::from_str(text)
            .map_err(|e| format!("Invalid Cargo JSON for {}: {e}", target.label))?;
        if step % 2 == 0 {
            if self.slots.contains_key(&index) {
                return Err("Duplicate Cargo metadata for one test target".into());
            }
            self.slots.insert(index, Slot::metadata(request, &data)?);
            return Ok(());
        }
        let slot = self
            .slots
            .get_mut(&index)
            .filter(|s| s.request == *request)
            .ok_or("Missing matching Cargo metadata before test build")?;
        slot.artifact(target, &data)
    }

    pub fn finish(mut self, build: &Build) -> Result<Vec<Program>, String> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if build.requests.len() != build.targets.len() || self.slots.len() != build.targets.len() {
            return Err("Incomplete Cargo test build metadata".into());
        }
        let mut programs = Vec::with_capacity(build.targets.len());
        let mut owners = HashMap::new();
        for (index, target) in build.targets.iter().enumerate() {
            let slot = self.slots.remove(&index).ok_or("Missing Cargo metadata")?;
            let program = slot
                .program
                .ok_or_else(|| format!("No test executable for {}", target.label))?;
            if slot.request != build.requests[index] || program.target != *target {
                return Err("The selected test targets changed during build".into());
            }
            // A target split for Cargo argument length may reuse its own binary.
            if let Some(previous) = owners.insert(program.stamp.identity, &build.requests[index])
                && previous != &build.requests[index]
            {
                return Err("Different test targets reported the same executable".into());
            }
            program.validate()?;
            programs.push(program);
        }
        Ok(programs)
    }
}
