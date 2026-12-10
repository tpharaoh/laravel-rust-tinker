mod build_dir;
mod project;
mod repl;

use std::env;
use std::fs;
use std::io::{self, IsTerminal, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use clap::Parser;

use build_dir::BuildDir;
use project::Project;
use repl::{Repl, editor, interactive};

/// Instructions for coding agents working with Laravel Tinker.
pub const AGENT_SKILL: &str = include_str!("../.agents/skills/laravel-tinker/SKILL.md");

#[derive(Parser)]
#[command(
    name = "cargo tinker",
    version,
    about,
    after_help = "Before using Tinker from a coding agent, run these commands from your application:\n  cargo tinker --install-skill    Install the agent skill without booting Laravel\n  cargo tinker -e '1 + 1'          Warm the build cache with your local app configuration\n\nThen ask your agent to use the laravel-tinker skill."
)]
struct Options {
    /// Path to a Laravel Rust application's Cargo.toml
    #[arg(long, value_name = "FILE")]
    manifest_path: Option<PathBuf>,

    /// Evaluate Rust and exit. Repeat to run multiple cells in the same session.
    #[arg(short = 'e', long, value_name = "RUST")]
    eval: Vec<String>,

    /// Evaluate a Rust file and exit. Repeat to run multiple files in the same session.
    #[arg(short = 'f', long = "file", value_name = "FILE", conflicts_with_all = ["eval", "clear_cache", "install_skill"])]
    files: Vec<PathBuf>,

    /// Use cached Cargo dependencies during evaluation
    #[arg(long)]
    offline: bool,

    /// Activate application features
    #[arg(long, value_delimiter = ',')]
    features: Vec<String>,

    /// Activate all application features
    #[arg(long)]
    all_features: bool,

    /// Build without the application's default features
    #[arg(long)]
    no_default_features: bool,

    /// Use a temporary build directory for this session
    #[arg(long, conflicts_with = "clear_cache")]
    no_cache: bool,

    /// Clear cached builds for this application and exit
    #[arg(long)]
    clear_cache: bool,

    /// Install the bundled coding-agent skill in the application and exit
    #[arg(long, conflicts_with_all = ["eval", "clear_cache"])]
    install_skill: bool,

    /// Skip automatic skill installation for this interactive session
    #[arg(long, conflicts_with = "install_skill")]
    no_install_skill: bool,

    /// Allow a Laravel application configured for production to boot
    #[arg(long)]
    allow_production: bool,

    /// Print build locations and timings
    #[arg(short, long)]
    verbose: bool,
}

/// Run Tinker from a standalone binary or a Cargo example in a Laravel application.
pub fn run() -> ExitCode {
    evcxr::runtime_hook();

    let mut args = env::args_os().collect::<Vec<_>>();
    if args.get(1).is_some_and(|arg| arg == "tinker") {
        args.remove(1);
    }

    match run_session(Options::parse_from(args)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error:#}");
            ExitCode::FAILURE
        }
    }
}

fn run_session(options: Options) -> Result<()> {
    let start = Instant::now();
    let project = Project::discover(options.manifest_path.as_deref(), options.offline)?;
    if options.install_skill {
        return install_agent_skill(project.root(), false);
    }
    if options.clear_cache {
        BuildDir::clear(&project)?;
        println!("Cleared the Tinker build cache for {}.", project.name());
        return Ok(());
    }

    let files = options
        .files
        .iter()
        .map(|path| {
            let input = fs::read_to_string(path)
                .with_context(|| format!("could not read Rust file {}", path.display()))?;
            Ok((path, input))
        })
        .collect::<Result<Vec<_>>>()?;
    let is_interactive = files.is_empty() && options.eval.is_empty() && io::stdin().is_terminal();
    if is_interactive
        && !options.no_install_skill
        && let Err(error) = install_agent_skill(project.root(), true)
    {
        eprintln!("warning: could not install the Tinker skill: {error:#}");
    }

    let build = BuildDir::open(&project, options.no_cache, options.offline)?;
    let bridge = project.write_bridge(
        &build.path,
        &options.features,
        options.all_features,
        options.no_default_features,
    )?;
    if options.verbose {
        eprintln!(
            "Application: {}\nBuild directory: {}\nToolchain: {}",
            project.root().display(),
            build.path.display(),
            build.rustc.lines().next().unwrap_or("rustc")
        );
    }
    let settings = repl::Settings {
        app_root: project.root(),
        build: &build,
        bridge,
        lockfile: project.lockfile(),
        allow_production: options.allow_production,
        verbose: options.verbose,
    };

    if is_interactive {
        eprintln!("Booting {}…", project.name());
        let mut editor = editor()?;
        let mut repl = Repl::new(settings, Some(&mut editor))?;
        if options.verbose {
            eprintln!("Ready in {:.2}s", start.elapsed().as_secs_f64());
        }
        println!(
            "Laravel Tinker for {}. Type :help for commands or :php for PHP-to-Rust examples.",
            project.name()
        );
        interactive(&mut repl, &mut editor)
    } else {
        let mut repl = Repl::new(settings, None)?;
        if options.verbose {
            eprintln!("Ready in {:.2}s", start.elapsed().as_secs_f64());
        }
        if !files.is_empty() {
            for (path, input) in files {
                repl.evaluate(&input)
                    .with_context(|| format!("could not evaluate Rust file {}", path.display()))?;
            }
        } else if options.eval.is_empty() {
            let mut input = String::new();
            io::stdin()
                .read_to_string(&mut input)
                .context("could not read Rust input")?;
            repl.evaluate(&input)?;
        } else {
            for input in options.eval {
                repl.evaluate(&input)?;
            }
        }
        Ok(())
    }
}

fn install_agent_skill(root: &Path, automatic: bool) -> Result<()> {
    let directory = root.join(".agents/skills/laravel-tinker");
    let destination = directory.join("SKILL.md");
    if automatic && destination.symlink_metadata().is_ok() {
        return Ok(());
    }
    fs::create_dir_all(&directory)
        .with_context(|| format!("could not create {}", directory.display()))?;
    let mut skill = tempfile::NamedTempFile::new_in(&directory)?;
    skill.write_all(AGENT_SKILL.as_bytes())?;
    match skill.persist_noclobber(&destination) {
        Ok(_) => {
            println!("Installed the Tinker skill at {}.", destination.display());
            if !automatic {
                println!(
                    "Warm the app's build cache with cargo tinker -e '1 + 1', then ask your agent to use the laravel-tinker skill."
                );
            }
        }
        Err(error) if error.error.kind() == io::ErrorKind::AlreadyExists => {
            if automatic {
                return Ok(());
            }
            if fs::read(&destination)? != AGENT_SKILL.as_bytes() {
                bail!(
                    "a different skill already exists at {}",
                    destination.display()
                );
            }
            println!(
                "The Tinker skill is already installed at {}.",
                destination.display()
            );
        }
        Err(error) => {
            return Err(error.error)
                .with_context(|| format!("could not write {}", destination.display()));
        }
    }
    Ok(())
}
