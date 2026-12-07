use std::env;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use tempfile::TempDir;
use toml::{Table, Value};

use crate::project::{Project, write_if_changed};

pub struct BuildDir {
    pub path: PathBuf,
    pub rustc: String,
    pub shared_build: Option<PathBuf>,
    _lock: Option<File>,
    _project_lock: Option<File>,
    _temporary: Option<TempDir>,
}

impl BuildDir {
    pub fn open(project: &Project, no_cache: bool, offline: bool) -> Result<Self> {
        let rustc = Command::new("rustc")
            .arg("-vV")
            .current_dir(project.root())
            .output()
            .context("could not run rustc")?;
        if !rustc.status.success() {
            bail!(
                "rustc failed in the application directory\n{}",
                String::from_utf8_lossy(&rustc.stderr).trim_end()
            );
        }
        let rustc = String::from_utf8(rustc.stdout)?;
        let mut build = if no_cache {
            let temp = tempfile::Builder::new().prefix("cargo-tinker-").tempdir()?;
            Self {
                path: temp.path().canonicalize()?,
                rustc,
                shared_build: None,
                _lock: None,
                _project_lock: None,
                _temporary: Some(temp),
            }
        } else {
            Self::cached(project.root(), rustc)?
        };
        build.prepare(project, offline)?;
        Ok(build)
    }

    fn cached(app: &Path, rustc: String) -> Result<Self> {
        let project = cache_root(app)?;
        let project_lock = open_lock(&project.join("project.lock"))?;
        project_lock
            .lock_shared()
            .context("could not lock the Tinker project cache")?;
        let compiler = project.join("compilers").join(project_key(app, &rustc));
        let shared_build = compiler.join("build");
        private_dir(&shared_build)?;
        let shared_build = shared_build.canonicalize()?;
        for slot in 0.. {
            let path = compiler.join(slot.to_string());
            private_dir(&path)?;
            let lock = open_lock(&path.join("session.lock"))?;
            match lock.try_lock() {
                Ok(()) => {
                    return Ok(Self {
                        path: path.canonicalize()?,
                        rustc,
                        shared_build: Some(shared_build),
                        _lock: Some(lock),
                        _project_lock: Some(project_lock),
                        _temporary: None,
                    });
                }
                Err(TryLockError::WouldBlock) => continue,
                Err(TryLockError::Error(error)) => {
                    return Err(error).context("could not lock the Tinker build cache");
                }
            }
        }
        unreachable!("cache slot numbers exhausted")
    }

    fn prepare(&mut self, project: &Project, offline: bool) -> Result<()> {
        // Evcxr sends the compiled dylib path over a whitespace-delimited protocol.
        if self.path.to_string_lossy().contains(char::is_whitespace) {
            bail!(
                "the Evcxr build directory contains whitespace. Set CARGO_TINKER_CACHE_DIR or TMPDIR to a path without whitespace"
            );
        }
        fs::create_dir_all(self.path.join("eval"))?;
        write_if_changed(
            &self.path.join("evcxr.toml"),
            &format!("[evcxr]\ntmpdir = \"eval\"\nopt_level = \"0\"\noffline_mode = {offline}\n"),
        )?;
        let toolchain = Command::new("rustup")
            .args(["show", "active-toolchain"])
            .current_dir(project.root())
            .output()
            .ok()
            .filter(|output| output.status.success())
            .and_then(|output| String::from_utf8(output.stdout).ok())
            .and_then(|output| output.split_whitespace().next().map(str::to_owned));
        let path = self.path.join("rust-toolchain.toml");
        if let Some(toolchain) = toolchain {
            let spec = Table::from_iter([("channel".into(), Value::String(toolchain))]);
            write_if_changed(
                &path,
                &toml::to_string(&Table::from_iter([(
                    "toolchain".into(),
                    Value::Table(spec),
                )]))?,
            )?;
        } else {
            remove_file(&path)?;
        }
        project.write_cargo_config(&self.path)
    }

    pub fn evaluation_lockfile(&self) -> PathBuf {
        self.path.join("eval/Cargo.lock")
    }

    pub fn clear(project: &Project) -> Result<()> {
        let root = cache_root(project.root())?;
        let gate = open_lock(&root.join("project.lock"))?;
        match gate.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                bail!("close active Tinker sessions before clearing this project's cache")
            }
            Err(TryLockError::Error(error)) => {
                return Err(error).context("could not lock the Tinker project cache");
            }
        }
        match fs::remove_dir_all(root.join("compilers")) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error).context("could not clear the Tinker build cache"),
        }
    }
}

impl Drop for BuildDir {
    fn drop(&mut self) {
        if self._lock.is_none() {
            return;
        }
        // Keep dependency artifacts, but discard Evcxr's last input and session dylibs.
        let eval = self.path.join("eval");
        let _ = remove_file(&eval.join("src/lib.rs"));
        let Ok(targets) = fs::read_dir(eval.join("target")) else {
            return;
        };
        for target in targets.flatten() {
            let debug = target.path().join("debug");
            for dir in [debug.clone(), debug.join("deps")] {
                let Ok(files) = fs::read_dir(dir) else {
                    continue;
                };
                for file in files.flatten() {
                    if file.file_name().to_str().is_some_and(is_cell_artifact) {
                        let _ = remove_file(&file.path());
                    }
                }
            }
            if let Ok(files) = fs::read_dir(debug.join("incremental")) {
                for file in files.flatten() {
                    if file.file_name().to_string_lossy().starts_with("ctx-") {
                        let _ = fs::remove_dir_all(file.path());
                    }
                }
            }
        }
    }
}

fn is_cell_artifact(name: &str) -> bool {
    let name = name.strip_prefix("lib").unwrap_or(name);
    let numbered = name
        .strip_prefix("code_")
        .and_then(|name| name.split_once('.'))
        .is_some_and(|(number, ext)| {
            matches!(ext, "dylib" | "so" | "dll")
                && !number.is_empty()
                && number.bytes().all(|byte| byte.is_ascii_digit())
        });
    name.starts_with("ctx.") || name.starts_with("ctx-") || numbered
}

fn cache_root(app: &Path) -> Result<PathBuf> {
    let base = env::var_os("CARGO_TINKER_CACHE_DIR")
        .map(PathBuf::from)
        .or_else(|| dirs::cache_dir().map(|directory| directory.join("cargo-tinker")))
        .context(
            "could not find a cache directory. Use --no-cache or set CARGO_TINKER_CACHE_DIR",
        )?;
    let root = base.join(project_key(app, ""));
    private_dir(&root)?;
    Ok(root)
}

fn open_lock(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(path)
}

fn project_key(app: &Path, extra: &str) -> String {
    let mut hasher = DefaultHasher::new();
    app.hash(&mut hasher);
    extra.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

fn private_dir(path: &Path) -> io::Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn remove_file(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}
