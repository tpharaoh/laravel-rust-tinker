use std::fs;
use std::path::Path;
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_cargo-tinker");

#[test]
fn discovers_the_app_and_evaluates_rust_against_its_models_and_services() {
    let temp = tempfile::tempdir().unwrap();
    let app = temp.path().join("notes app");
    let nested = app.join("src/nested");
    fs::create_dir_all(&nested).unwrap();
    for (name, content) in [
        (
            "Cargo.toml",
            include_str!("../examples/notes-app/Cargo.toml.example"),
        ),
        (
            ".env",
            include_str!("../examples/notes-app/app.env.example"),
        ),
        (
            "src/lib.rs",
            include_str!("../examples/notes-app/src/lib.rs"),
        ),
        (
            "src/models.rs",
            include_str!("../examples/notes-app/src/models.rs"),
        ),
    ] {
        fs::write(app.join(name), content).unwrap();
    }

    let cache = temp.path().join("cache");
    let output = Command::new(BIN)
        .current_dir(&nested)
        .env("CARGO_TINKER_CACHE_DIR", &cache)
        .arg("tinker")
        .args([
            "--eval", "tinker.app().config().app.name.clone()",
            "--eval", "tinker.run(async || laravel::resolve::<app_crate::Visits>().await.unwrap().count())",
            "--eval", "app_crate::create_notes_table().await.unwrap();",
            "--eval", r#"tinker.run(async || laravel::db::table("notes").insert(laravel::db::values! { id: 1, title: "Hello from SQLite" }).await).unwrap();"#,
            "--eval", "let note: Note = Note::find(1).await.unwrap().unwrap();",
            "--eval", "note.title.clone()",
            "--eval", r#"laravel::db::table("notes").select(["id", "title"]).get::<(i64, String)>().await"#,
            "--eval", r#"Note::query().select(["id", "title"]).get::<(i64, String)>().await"#,
            "--eval", r#"Note::query().select(["id", "title"]).await"#,
            "--eval", r#"Note::query().filter(Note::id.eq(2)).select(["title"]).get::<String>().await"#,
            "--eval", "tinker.run(async || { let queue = laravel::queue::fake(); app_crate::RecordVisit { times: 1 }.dispatch().await.unwrap(); queue.assert_pushed_times::<app_crate::RecordVisit>(1); });",
            "--eval", "let value = 40;",
            "--eval", "value + 2",
        ])
        .output()
        .unwrap();
    assert_success(&output);
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            r#""Tinker Notes""#,
            "1",
            r#""Hello from SQLite""#,
            r#"Ok([(1, "Hello from SQLite")])"#,
            r#"Ok([(1, "Hello from SQLite")])"#,
            r#"Ok([{"id":1,"title":"Hello from SQLite"}])"#,
            "Ok([])",
            "42"
        ]
    );
    assert!(!app.join("Cargo.lock").exists());
    assert!(!app.join("target").exists());
    assert!(!app.join(".agents").exists());

    fs::write(nested.join("setup.rs"), "let offset = 1;\n").unwrap();
    fs::write(nested.join("inspect.rs"), "offset + 1\n").unwrap();
    fs::write(
        nested.join("invalid query.rs"),
        "Note::query().select(['id', 'title']).await",
    )
    .unwrap();
    let warm = Command::new(BIN)
        .current_dir(&nested)
        .env("CARGO_TINKER_CACHE_DIR", &cache)
        .args([
            "--offline",
            "--file",
            "setup.rs",
            "-f",
            "inspect.rs",
            "--file",
            "invalid query.rs",
        ])
        .output()
        .unwrap();
    assert_eq!(warm.status.code(), Some(1));
    assert_eq!(String::from_utf8_lossy(&warm.stdout).trim(), "2");
    let stderr = String::from_utf8_lossy(&warm.stderr);
    assert!(stderr.contains("could not evaluate Rust file invalid query.rs"));
    assert!(
        stderr.contains("Invalid Rust in an await expression"),
        "{stderr}"
    );
    assert!(!stderr.contains("Compiling "), "{stderr}");

    let clear = Command::new(BIN)
        .current_dir(&nested)
        .env("CARGO_TINKER_CACHE_DIR", &cache)
        .arg("--clear-cache")
        .output()
        .unwrap();
    assert_success(&clear);
    assert!(
        !fs::read_dir(cache)
            .unwrap()
            .any(|entry| entry.unwrap().path().join("compilers").exists())
    );
}

#[test]
fn installs_the_bundled_agent_skill_without_booting_the_app() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(
        dir.path().join("src/lib.rs"),
        "compile_error!(\"must not build\");",
    )
    .unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        include_str!("../examples/notes-app/Cargo.toml.example"),
    )
    .unwrap();
    let install = || {
        Command::new(BIN)
            .current_dir(dir.path().join("src"))
            .args(["tinker", "--offline", "--install-skill"])
            .output()
            .unwrap()
    };

    let first_install = install();
    assert_success(&first_install);
    assert!(String::from_utf8_lossy(&first_install.stdout).contains("cargo tinker -e '1 + 1'"));
    let skill = dir.path().join(".agents/skills/laravel-tinker/SKILL.md");
    assert_eq!(
        fs::read_to_string(&skill).unwrap(),
        laravel_tinker::AGENT_SKILL
    );
    assert_success(&install());
    fs::write(&skill, "Local instructions").unwrap();
    let conflict = install();
    assert_eq!(conflict.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("a different skill already exists"));
    assert_eq!(fs::read_to_string(&skill).unwrap(), "Local instructions");
    assert!(!dir.path().join("Cargo.lock").exists());
    assert!(!dir.path().join("target").exists());
}

#[test]
fn help_explains_agent_setup_before_discovering_an_app() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(BIN)
        .current_dir(dir.path())
        .args(["tinker", "--help"])
        .output()
        .unwrap();
    assert_success(&output);
    let help = String::from_utf8_lossy(&output.stdout);
    assert!(help.contains("cargo tinker --install-skill"));
    assert!(help.contains("cargo tinker -e '1 + 1'"));
}

#[test]
fn reports_a_missing_application() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(BIN)
        .current_dir(dir.path())
        .args(["--eval", "1 + 1"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no Cargo.toml found"));
}

#[test]
fn honors_an_explicit_manifest_and_reports_a_binary_only_app() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/main.rs"), "fn main() {}").unwrap();
    fs::write(
        dir.path().join("Cargo.toml"),
        include_str!("../examples/notes-app/Cargo.toml.example")
            .replace("[lib]\nname = \"app\"\n", ""),
    )
    .unwrap();

    let output = Command::new(BIN)
        .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")))
        .arg("--manifest-path")
        .arg(dir.path().join("Cargo.toml"))
        .args(["--eval", "1 + 1"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("needs a library target"));
}

fn assert_success(output: &Output) {
    assert!(
        output.status.success(),
        "command failed with {}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
