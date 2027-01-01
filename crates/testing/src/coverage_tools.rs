//! Toolchain-local LLVM tools. No installation or global Cargo changes.
use super::*;
use std::collections::{BTreeMap, BTreeSet};

const MAX_LCOV: usize = 16 * 1024 * 1024;
const MAX_ALL_EXPORTS: usize = 64 * 1024 * 1024;
const MAX_RECORDS: u64 = 1_000_000;
const MAX_PROFILES: usize = 1024;
const LLVM_HINT: &str = "Coverage requires llvm-tools-preview for this Rust toolchain";

fn path_arg(path: &Path) -> Result<String, String> {
    path.to_str()
        .filter(|s| !s.chars().any(char::is_control))
        .map(str::to_owned)
        .ok_or_else(|| "Invalid LLVM path".into())
}

pub(super) fn profile_env(step: &mut Step, path: &Path) -> Result<(), String> {
    // The LLVM runtime expands percent sequences throughout the path.
    if !path.is_absolute()
        || path_arg(path.parent().ok_or("Missing profile directory")?)?.contains('%')
    {
        return Err("Invalid LLVM profile directory (must not contain %)".into());
    }
    step.env.insert("LLVM_PROFILE_FILE".into(), path_arg(path)?);
    Ok(())
}

pub(super) struct Tools {
    root: PathBuf,
    profdata: PathBuf,
    cov: PathBuf,
}

pub(super) struct RunProfiles {
    folder: PathBuf,
    step: usize,
    case: Option<usize>,
    code: Option<i32>,
}

#[derive(Default)]
struct TargetProfiles {
    raw: Vec<String>,
    // A single test may generate several profiles, e.g. from child processes.
    cases: Vec<(usize, std::ops::Range<usize>)>,
}

impl RunProfiles {
    pub(super) fn new(folder: PathBuf, invocation: &Invocation, code: Option<i32>) -> Self {
        Self {
            folder,
            step: invocation.step,
            case: invocation.case,
            code,
        }
    }

    fn files(&self, job: &Job, dir: &Path) -> Result<Vec<String>, String> {
        private_path(&self.folder, true)?;
        let mut raw = Vec::new();
        for entry in fs::read_dir(&self.folder).map_err(|e| e.to_string())? {
            job.check()?;
            let path = entry.map_err(|e| e.to_string())?.path();
            if path.extension().is_none_or(|ext| ext != "profraw") {
                continue;
            }
            if raw.len() >= MAX_PROFILES {
                return Err("Too many coverage profiles".into());
            }
            private_path(&path, false)?;
            // Short literal arguments relative to our private directory avoid
            // command-line overflow with long temp paths and many children.
            raw.push(path_arg(
                path.strip_prefix(dir)
                    .map_err(|_| "Invalid coverage profile")?,
            )?);
        }
        if raw.is_empty() {
            let error = format!(
                "No LLVM profile produced by test target {}. Check whether target.*.rustflags overrides build.rustflags and prevents coverage instrumentation.",
                self.step + 1
            );
            if self.code == Some(0) {
                return Err(error);
            }
            job.log(true, format!("{error} (test process failed)"))?;
        }
        raw.sort();
        Ok(raw)
    }
}

// Test processes may leave arbitrary entries in their own output directories.
// Only feed named regular files to LLVM, never a directory or symlink.
fn private_path(path: &Path, directory: bool) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if meta.file_attributes() & 0x400 != 0 {
            return Err("Unexpected redirected coverage file".into());
        }
    }
    if (directory && !meta.is_dir()) || (!directory && (!meta.is_file() || meta.len() == 0)) {
        return Err(format!("Invalid coverage path: {}", path.display()));
    }
    Ok(())
}

#[derive(Default)]
struct Budget {
    bytes: usize,
    records: u64,
    sources: BTreeMap<PathBuf, u64>,
}

impl Budget {
    fn verify(&mut self, job: &Job, report: &Report) -> Result<(), String> {
        self.records += report.stats.lines.total + report.stats.functions.total;
        if self.records > MAX_RECORDS {
            return Err(
                "Coverage exceeds one million line and function records. Select fewer tests."
                    .into(),
            );
        }
        for (path, file) in &report.files {
            check_source(job, path)?;
            if self
                .sources
                .insert(path.clone(), file.source_key)
                .is_some_and(|old| old != file.source_key)
            {
                return Err(format!(
                    "Source changed during coverage: {}",
                    path.display()
                ));
            }
        }
        Ok(())
    }
}

fn check_source(job: &Job, path: &Path) -> Result<(), String> {
    job.check()?;
    let modified = fs::metadata(path)
        .and_then(|meta| meta.modified())
        .map_err(|e| format!("Cannot verify coverage source {}: {e}", path.display()))?;
    if modified > job.started {
        return Err(format!(
            "Source changed during coverage: {}",
            path.display()
        ));
    }
    Ok(())
}

impl Tools {
    pub(super) fn find(job: &Job, driver: &impl Driver, root: &Path) -> Result<Self, String> {
        job.send(Event::Status("Locating Rust LLVM tools…".into()))?;
        let plan = single(
            Path::new("rustc"),
            root,
            vec!["--print".into(), "target-libdir".into()],
        );
        let mut libdir = None;
        driver.execute(job, plan, true, &mut |_, stderr, text| {
            if stderr {
                job.log(true, text)
            } else if !text.is_empty()
                && (text.len() > 32_768 || libdir.replace(PathBuf::from(text)).is_some())
            {
                Err("Ambiguous Rust target library directory".into())
            } else {
                Ok(())
            }
        })?;
        let libdir = libdir
            .filter(|p| p.is_absolute() && p.file_name().is_some_and(|n| n == "lib"))
            .ok_or("Expected an absolute target-libdir from rustc")?;
        let bin = libdir.with_file_name("bin");
        let tool = |name: &str| {
            let path = bin.join(format!("{name}{}", env::consts::EXE_SUFFIX));
            if path.is_file() {
                Ok(path)
            } else {
                Err(format!("{LLVM_HINT}. Missing {}", path.display()))
            }
        };
        Ok(Self {
            root: root.to_owned(),
            profdata: tool("llvm-profdata")?,
            cov: tool("llvm-cov")?,
        })
    }

    pub(super) fn export(
        &self,
        job: &Job,
        driver: &impl Driver,
        dir: &Path,
        programs: &[Program],
        runs: &[RunProfiles],
    ) -> Result<Reports, String> {
        let mut groups = BTreeMap::<usize, TargetProfiles>::new();
        let mut total = Vec::new();
        let mut budget = Budget::default();
        private_path(dir, true)?;
        for run in runs {
            job.check()?;
            if run.step >= programs.len() {
                return Err("Unknown coverage target".into());
            }
            let files = run.files(job, dir)?;
            if files.is_empty() {
                continue;
            }
            total.extend(files.iter().cloned());
            if total.len() > MAX_PROFILES {
                return Err("Too many coverage profiles".into());
            }
            let group = groups.entry(run.step).or_default();
            let start = group.raw.len();
            group.raw.extend(files);
            if let Some(index) = run.case {
                group.cases.push((index, start..group.raw.len()));
            }
        }
        if total.is_empty() {
            return Err(
                "No LLVM profiles to merge. Check test failures and target.*.rustflags overrides."
                    .into(),
            );
        }
        job.send(Event::Status(
            "Merging coverage across test targets…".into(),
        ))?;
        let objects: Vec<_> = groups.keys().map(|&step| &programs[step]).collect();
        let all = self.report(job, driver, dir, &objects, &total, &mut budget)?;
        let mut targets = Vec::with_capacity(groups.len());
        let mut individual = Vec::new();
        // Keep step identities (even when a long argument list split one
        // binary into multiple steps). Reuse reports for identical scopes:
        // only independent LLVM exports consume the shared parsing budget.
        for (step, group) in groups {
            let program = &programs[step];
            let target = if objects.len() == 1 {
                Arc::clone(&all)
            } else {
                job.send(Event::Status(format!(
                    "Exporting target coverage · {}",
                    program.target.label
                )))?;
                self.report(job, driver, dir, &[program], &group.raw, &mut budget)?
            };
            for (id, range) in group.cases {
                let report = if range.len() == group.raw.len() {
                    Arc::clone(&target)
                } else {
                    job.send(Event::Status(format!(
                        "Exporting coverage for test {}",
                        id + 1
                    )))?;
                    self.report(job, driver, dir, &[program], &group.raw[range], &mut budget)?
                };
                individual.push((id, report));
            }
            targets.push((step, target));
        }
        individual.sort_by_key(|(i, _)| *i);
        // A source from an early export may have changed during later ones.
        for path in budget.sources.keys() {
            check_source(job, path)?;
        }
        Ok(Reports {
            all,
            targets,
            individual,
        })
    }

    fn report(
        &self,
        job: &Job,
        driver: &impl Driver,
        dir: &Path,
        objects: &[&Program],
        raw: &[String],
        budget: &mut Budget,
    ) -> Result<Arc<Report>, String> {
        let profile = dir.join("merged.profdata");
        if !matches!(fs::symlink_metadata(&profile), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err("Unexpected existing LLVM output path".into());
        }
        let mut merge = vec![
            "merge".into(),
            "-sparse".into(),
            "-o".into(),
            "merged.profdata".into(),
        ];
        merge.extend_from_slice(raw);
        driver.execute(
            job,
            single(&self.profdata, dir, merge),
            true,
            &mut |_, stderr, text| job.log(stderr, text),
        )?;
        private_path(&profile, false)?;
        let mut args = vec![
            "export".into(),
            "-format=lcov".into(),
            format!("-instr-profile={}", path_arg(&profile)?),
        ];
        let mut seen = BTreeSet::new();
        for program in objects {
            job.check()?;
            program.validate()?;
            if seen.insert(&program.executable) {
                if seen.len() > 1 {
                    args.push("-object".into());
                }
                args.push(path_arg(&program.executable)?);
            }
        }
        let mut lcov = String::new();
        driver.execute(job, single(&self.cov, &self.root, args), true, &mut |_, stderr, text| {
            if stderr {
                return job.log(true, text);
            }
            let len = text.len() + 1;
            if lcov.len() + len > MAX_LCOV || budget.bytes + len > MAX_ALL_EXPORTS {
                return Err("LCOV output exceeds 16 MiB per export or 64 MiB combined. Select fewer tests.".into());
            }
            budget.bytes += len;
            lcov.push_str(&text);
            lcov.push('\n');
            Ok(())
        })?;
        fs::remove_file(&profile).map_err(|e| e.to_string())?;
        job.check()?;
        let report = Report::parse(&self.root, &self.root, &lcov)?;
        budget.verify(job, &report)?;
        Ok(Arc::new(report))
    }
}
