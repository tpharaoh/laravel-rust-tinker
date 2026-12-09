use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use toml::{Table, Value};

const FRAMEWORK: &str = "laravel-rust";
pub const BRIDGE: &str = "laravel_tinker_bridge";

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_root: PathBuf,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
    dependencies: Vec<Dependency>,
    targets: Vec<Target>,
    features: std::collections::BTreeMap<String, Vec<String>>,
}

#[derive(Deserialize)]
struct Dependency {
    name: String,
    kind: Option<String>,
    req: String,
    path: Option<PathBuf>,
    source: Option<String>,
    registry: Option<String>,
    rename: Option<String>,
    features: Vec<String>,
}

#[derive(Deserialize)]
struct Target {
    kind: Vec<String>,
    crate_types: Vec<String>,
}

pub struct Project {
    package: Package,
    workspace: PathBuf,
}

pub struct Bridge {
    path: PathBuf,
    database: bool,
}

impl Project {
    pub fn discover(manifest: Option<&Path>, offline: bool) -> Result<Self> {
        let cwd = env::current_dir()?;
        let manifest = match manifest {
            Some(path) => path.canonicalize().with_context(|| {
                format!("could not open manifest {}", path.display())
            })?,
            None => cwd
                .ancestors()
                .map(|dir| dir.join("Cargo.toml"))
                .find(|path| path.is_file())
                .context("no Cargo.toml found. Run inside a Laravel Rust application or pass --manifest-path")?,
        };
        let manifest_dir = manifest
            .parent()
            .context("Cargo.toml must have a parent directory")?;

        let mut cargo = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
        cargo
            .current_dir(manifest_dir)
            .args([
                "metadata",
                "--no-deps",
                "--format-version",
                "1",
                "--manifest-path",
            ])
            .arg(&manifest);
        if offline {
            cargo.arg("--offline");
        }
        let output = cargo.output().context("could not run cargo metadata")?;
        if !output.status.success() {
            bail!(
                "cargo metadata failed for {}\n{}",
                manifest.display(),
                String::from_utf8_lossy(&output.stderr).trim_end()
            );
        }
        let metadata: Metadata =
            serde_json::from_slice(&output.stdout).context("could not read Cargo metadata")?;

        let mut packages = metadata.packages;
        if let Some(index) = packages.iter().position(|p| p.manifest_path == manifest) {
            let package = packages.swap_remove(index);
            Self::validate(package, metadata.workspace_root)
        } else {
            let mut candidates = packages
                .into_iter()
                .filter(|package| package.framework().is_some());
            let package = candidates.next().with_context(|| {
                format!(
                    "no workspace member in {} depends on {FRAMEWORK}",
                    manifest.display()
                )
            })?;
            if candidates.next().is_some() {
                bail!(
                    "multiple Laravel Rust applications in {}. Pass --manifest-path for the application you want",
                    manifest.display()
                );
            }
            Self::validate(package, metadata.workspace_root)
        }
    }

    fn validate(package: Package, workspace: PathBuf) -> Result<Self> {
        if package.framework().is_none() {
            bail!(
                "{} has no normal dependency on {FRAMEWORK}",
                package.manifest_path.display()
            );
        }
        if !package.targets.iter().any(|target| {
            target
                .kind
                .iter()
                .any(|kind| kind == "lib" || kind == "rlib")
                && target
                    .crate_types
                    .iter()
                    .any(|kind| kind == "lib" || kind == "rlib")
        }) {
            bail!(
                "{} needs a library target. Expose configure() and models from the application library",
                package.name
            );
        }
        Ok(Self { package, workspace })
    }

    pub fn name(&self) -> &str {
        &self.package.name
    }

    pub fn root(&self) -> &Path {
        self.package
            .manifest_path
            .parent()
            .expect("manifest has a parent")
    }

    pub fn write_bridge(
        &self,
        dir: &Path,
        features: &[String],
        all_features: bool,
        no_default_features: bool,
    ) -> Result<Bridge> {
        let framework = self
            .package
            .framework()
            .expect("validated framework dependency");
        let mut laravel = Table::from_iter([
            ("package".into(), Value::String(FRAMEWORK.into())),
            ("default-features".into(), Value::Boolean(false)),
        ]);
        if let Some(path) = &framework.path {
            laravel.insert("path".into(), path_value(path)?);
        } else if framework.registry.is_some()
            || framework.source.as_deref()
                != Some("registry+https://github.com/rust-lang/crates.io-index")
        {
            bail!("Tinker supports {FRAMEWORK} dependencies from crates.io or a local path");
        } else {
            laravel.insert("version".into(), Value::String(framework.req.clone()));
        }

        let features = if all_features {
            self.package
                .features
                .keys()
                .filter(|name| *name != "default")
                .cloned()
                .collect::<Vec<_>>()
        } else {
            features.to_vec()
        };
        let database = self
            .package
            .uses_database(framework, &features, no_default_features);
        let app = Table::from_iter([
            ("package".into(), Value::String(self.name().into())),
            ("path".into(), path_value(self.root())?),
            (
                "default-features".into(),
                Value::Boolean(!no_default_features),
            ),
            (
                "features".into(),
                Value::Array(features.into_iter().map(Value::String).collect()),
            ),
        ]);
        let tokio = Table::from_iter([
            ("version".into(), Value::String("1".into())),
            (
                "features".into(),
                Value::Array(vec!["rt-multi-thread".into(), "net".into(), "time".into()]),
            ),
        ]);
        let mut dependencies = Table::from_iter([
            ("application".into(), Value::Table(app)),
            ("laravel".into(), Value::Table(laravel)),
            ("tokio".into(), Value::Table(tokio)),
        ]);
        if database {
            dependencies.insert("serde_json".into(), Value::String("1".into()));
        }

        let bridge = dir.join("bridge");
        fs::create_dir_all(bridge.join("src"))?;
        // Share Tokio and Laravel's runtime state across the compiled cells.
        let manifest = format!(
            "[package]\nname = \"{BRIDGE}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[lib]\npath = \"src/lib.rs\"\ncrate-type = [\"dylib\"]\n\n[workspace]\n\n{}",
            toml::to_string(&Table::from_iter([(
                "dependencies".into(),
                Value::Table(dependencies)
            )]))?,
        );
        write_if_changed(&bridge.join("Cargo.toml"), &manifest)?;
        Ok(Bridge {
            path: bridge,
            database,
        })
    }

    pub fn lockfile(&self) -> PathBuf {
        self.workspace.join("Cargo.lock")
    }

    pub fn write_cargo_config(&self, dir: &Path) -> Result<()> {
        let workspace_manifest = self.workspace.join("Cargo.toml");
        let manifest = fs::read_to_string(&workspace_manifest)?
            .parse::<Table>()
            .with_context(|| format!("could not read {}", workspace_manifest.display()))?;
        if manifest.contains_key("replace") {
            bail!("Cargo workspace [replace] is unsupported. Use [patch] to override dependencies");
        }

        let cargo = dir.join(".cargo");
        fs::create_dir_all(&cargo)?;
        let mut includes = Vec::new();
        if let Some(mut patch) = manifest.get("patch").and_then(Value::as_table).cloned() {
            for registry in patch
                .iter_mut()
                .filter_map(|(_, value)| value.as_table_mut())
            {
                for spec in registry
                    .iter_mut()
                    .filter_map(|(_, value)| value.as_table_mut())
                {
                    if let Some(path) = spec.get("path").and_then(Value::as_str) {
                        spec.insert("path".into(), path_value(&self.workspace.join(path))?);
                    }
                }
            }
            let patches = cargo.join("workspace-patches.toml");
            write_if_changed(
                &patches,
                &toml::to_string(&Table::from_iter([("patch".into(), Value::Table(patch))]))?,
            )?;
            includes.push(path_value(&patches)?);
        }

        let mut ancestors = self
            .root()
            .ancestors()
            .take_while(|path| path.starts_with(&self.workspace))
            .collect::<Vec<_>>();
        ancestors.reverse();
        for directory in ancestors {
            let config = directory.join(".cargo");
            if let Some(file) = ["config", "config.toml"]
                .into_iter()
                .map(|name| config.join(name))
                .find(|path| path.is_file())
            {
                includes.push(path_value(&file)?);
            }
        }
        write_if_changed(
            &cargo.join("config.toml"),
            &toml::to_string(&Table::from_iter([(
                "include".into(),
                Value::Array(includes),
            )]))?,
        )
    }
}

impl Bridge {
    pub fn dependency(&self) -> Result<String> {
        Ok(format!("{{ path = {} }}", path_value(&self.path)?))
    }

    pub fn write_source(&self, lockfile: &Path) -> Result<()> {
        let mut source = include_str!("bridge.rs.txt").to_owned();
        if self.database {
            // Laravel Rust 0.3 renamed the type used by FromRow.
            let version = framework_version(&fs::read_to_string(lockfile)?)?;
            let row = if version.starts_with("0.1.") || version.starts_with("0.2.") {
                "AnyRow"
            } else {
                "Row"
            };
            source.push_str(&format!("\nuse laravel::db::{row} as DatabaseRow;\n"));
            source.push_str(include_str!("projection.rs.txt"));
        } else {
            source.push_str("\npub trait SelectModelColumns {}\n");
        }
        write_if_changed(&self.path.join("src/lib.rs"), &source)
    }
}

fn framework_version(lockfile: &str) -> Result<String> {
    #[derive(Deserialize)]
    struct Lockfile {
        package: Vec<LockedPackage>,
    }

    #[derive(Deserialize)]
    struct LockedPackage {
        name: String,
        version: String,
        #[serde(default)]
        dependencies: Vec<String>,
    }

    let lockfile: Lockfile =
        toml::from_str(lockfile).context("could not read the evaluator lockfile")?;
    let bridge = lockfile
        .package
        .iter()
        .find(|package| package.name == BRIDGE)
        .context("Tinker bridge is missing from the evaluator lockfile")?;
    let dependency = bridge
        .dependencies
        .iter()
        .find(|dependency| dependency.split_whitespace().next() == Some(FRAMEWORK))
        .context("Tinker bridge has no resolved Laravel Rust dependency")?;
    // Cargo includes the version in the dependency entry when several versions share the name.
    let version = dependency.split_whitespace().nth(1);
    lockfile
        .package
        .iter()
        .find(|package| {
            package.name == FRAMEWORK && version.is_none_or(|version| package.version == version)
        })
        .map(|package| package.version.clone())
        .context("Laravel Rust is missing from the evaluator lockfile")
}

impl Package {
    fn framework(&self) -> Option<&Dependency> {
        self.dependencies
            .iter()
            .find(|dependency| dependency.name == FRAMEWORK && dependency.kind.is_none())
    }

    fn uses_database(
        &self,
        framework: &Dependency,
        enabled: &[String],
        no_default_features: bool,
    ) -> bool {
        let is_database = |name: &str| name == "database" || name.starts_with("database-");
        if framework.features.iter().any(|name| is_database(name)) {
            return true;
        }

        let dependency = framework.rename.as_deref().unwrap_or(&framework.name);
        let mut pending = enabled.iter().map(String::as_str).collect::<Vec<_>>();
        let mut visited = BTreeSet::new();
        if !no_default_features {
            pending.push("default");
        }
        while let Some(feature) = pending.pop() {
            if let Some((name, feature)) = feature.split_once('/') {
                if name.trim_end_matches('?') == dependency && is_database(feature) {
                    return true;
                }
            } else if visited.insert(feature)
                && let Some(implied) = self.features.get(feature)
            {
                pending.extend(implied.iter().map(String::as_str));
            }
        }
        false
    }
}

pub fn write_if_changed(path: &Path, contents: &str) -> Result<()> {
    if fs::read_to_string(path).as_deref().ok() != Some(contents) {
        fs::write(path, contents).with_context(|| format!("could not write {}", path.display()))?;
    }
    Ok(())
}

fn path_value(path: &Path) -> Result<Value> {
    let path = path
        .to_str()
        .with_context(|| format!("Cargo path is not valid UTF-8: {}", path.display()))?;
    Ok(Value::String(path.into()))
}

#[cfg(test)]
mod tests {
    use super::framework_version;

    #[test]
    fn uses_the_bridges_framework_version_when_the_lockfile_contains_multiple_versions() {
        let lockfile = r#"
            [[package]]
            name = "laravel-rust"
            version = "0.2.0"

            [[package]]
            name = "laravel-rust"
            version = "0.3.0"

            [[package]]
            name = "laravel_tinker_bridge"
            version = "0.0.0"
            dependencies = ["laravel-rust 0.3.0"]
        "#;
        assert_eq!(framework_version(lockfile).unwrap(), "0.3.0");
    }
}
