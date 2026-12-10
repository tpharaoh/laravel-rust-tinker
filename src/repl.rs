use std::borrow::Cow;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread::{self, JoinHandle};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use evcxr::{Error, EvalContext, EvalOutputs};
use ra_ap_syntax::{AstNode, Edition, SourceFile, WalkEvent, ast};
use rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use rustyline::completion::Completer;
use rustyline::error::ReadlineError;
use rustyline::highlight::Highlighter;
use rustyline::hint::Hinter;
use rustyline::history::DefaultHistory;
use rustyline::validate::{ValidationContext, ValidationResult, Validator};
use rustyline::{Editor, ExternalPrinter, Helper};

use crate::build_dir::BuildDir;
use crate::project::{BRIDGE, Bridge};

// Laravel's procedural macros use absolute paths through the extern prelude.
const PRELUDE: &str = r#"
extern crate laravel_tinker_bridge as laravel;
use laravel_tinker_bridge::{TINKER as tinker, app_crate, models};
use laravel_tinker_bridge::SelectModelColumns;
use models::*;
"#;

const HELP: &str = r#":help   Show this help
:php    Show Rust equivalents for Laravel PHP Tinker expressions
:vars   List variables and their Rust types
:reset  Reboot the application and clear variables
:quit, quit, exit  Exit Tinker

Model query (replace User with one of your models)
  User::query().count().await
  User::query().select(["id", "email"]).await

SQL
  laravel::db::default_connection().unwrap().query("SELECT 1").scalar::<i32>().await

Fake queue (RecordVisit is from the notes example)
  async {
      let queue = laravel::queue::fake();
      app_crate::RecordVisit { times: 1 }.dispatch().await.unwrap();
      queue.assert_pushed_times::<app_crate::RecordVisit>(1);
  }.await;

Console command (captures output with Laravel's testing API)
  use laravel::testing::MakesConsoleRequests;
  async { println!("{}", tinker.app().command("list").await.output()); }.await;"#;

const PHP_HELP: &str = r#"Coming from php artisan tinker? Enter the Rust examples at this prompt.
Use double quotes for Rust strings and .await for async queries.

PHP                        Rust
User::get()                User::all().await
User::first()              User::query().first().await
User::count()              User::query().count().await
User::get(['email'])       User::query().pluck(User::email).await

User::get(['id', 'email'])
  User::query().select(["id", "email"]).await

For typed tuples
  User::query().select(["id", "email"]).get::<(i64, String)>().await

Writes (try them with the disposable notes app)
$user->delete()            user.delete().await
User::destroy($id)         User::destroy([id]).await
Note::create(['title' => 'Example'])
  Note::create().title("Example").await

Password hashing (use a disposable local database)
User::create([
    'name' => 'Example User',
    'email' => 'example-user@example.test',
    'password' => Hash::make('example-only-password'),
])
  async {
      let password = laravel::hash::make("example-only-password").await?;
      User::create().name("Example User").email("example-user@example.test").password(password).await
  }.await

Jobs (RecordVisit is from the notes example)
RecordVisit::dispatch(1)
  async {
      let queue = laravel::queue::fake();
      app_crate::RecordVisit { times: 1 }.dispatch().await.unwrap();
      queue.assert_pushed_times::<app_crate::RecordVisit>(1);
  }.await"#;

pub struct Settings<'a> {
    pub app_root: &'a Path,
    pub build: &'a BuildDir,
    pub bridge: Bridge,
    pub lockfile: PathBuf,
    pub allow_production: bool,
    pub verbose: bool,
}

pub struct Repl<'a> {
    context: Option<EvalContext>,
    output_threads: Option<[JoinHandle<()>; 2]>,
    settings: Settings<'a>,
}

impl<'a> Repl<'a> {
    pub fn new(settings: Settings<'a>, terminal: Option<&mut LineEditor>) -> Result<Self> {
        let start = Instant::now();
        let exe = env::current_exe()?;
        // Evcxr reads its configuration from this directory. The runtime child opens the
        // actual application's working directory for .env, storage, and relative paths.
        env::set_current_dir(&settings.build.path)
            .context("could not enter the Tinker build directory")?;
        let mut runtime = Command::new(exe);
        runtime.current_dir(settings.app_root);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        configure_runtime_library_path(&mut runtime, settings.build)?;
        let (context, outputs) =
            EvalContext::with_subprocess_command(runtime).context("could not initialize Evcxr")?;
        if settings.verbose {
            eprintln!(
                "Evaluator initialized in {:.3}s",
                start.elapsed().as_secs_f64()
            );
        }
        let (stdout_printer, stderr_printer) = match terminal {
            Some(editor) => (
                editor.create_external_printer().ok(),
                editor.create_external_printer().ok(),
            ),
            None => (None, None),
        };
        let output_threads = [
            forward_output(outputs.stdout, stdout_printer, io::stdout()),
            forward_output(outputs.stderr, stderr_printer, io::stderr()),
        ];
        let mut repl = Self {
            context: Some(context),
            output_threads: Some(output_threads),
            settings,
        };
        repl.bootstrap()?;
        Ok(repl)
    }

    fn bootstrap(&mut self) -> Result<()> {
        let settings = &self.settings;
        // Initialization evaluates a tiny program with an empty dependency graph, so seed the
        // app lockfile after initialization and before Evcxr writes the bridge dependency.
        if settings.lockfile.is_file() {
            fs::copy(&settings.lockfile, settings.build.evaluation_lockfile()).context(
                "could not seed the evaluation workspace with the application's Cargo.lock",
            )?;
        }
        let context = self.context.as_mut().expect("active Evcxr context");
        let mut state = context.state();
        // Cargo launchers export their own package metadata. Native build scripts such
        // as ring's track these names, so keep the evaluator's outer Cargo environment
        // stable across direct invocations, cargo run, and application examples.
        for key in [
            "CARGO_MANIFEST_DIR",
            "CARGO_MANIFEST_PATH",
            "CARGO_MANIFEST_LINKS",
            "CARGO_PKG_NAME",
            "CARGO_PKG_VERSION_MAJOR",
            "CARGO_PKG_VERSION_MINOR",
            "CARGO_PKG_VERSION_PATCH",
            "CARGO_PKG_VERSION_PRE",
            "OUT_DIR",
        ] {
            state.set_build_env(key, "");
        }
        if let Some(shared_build) = &settings.build.shared_build {
            state.set_build_env(
                "CARGO_BUILD_BUILD_DIR",
                shared_build
                    .to_str()
                    .context("Tinker build path is not valid UTF-8")?,
            );
        }
        let resolve_start = Instant::now();
        eprintln!("Resolving Laravel application dependencies…");
        state
            .add_dep(BRIDGE, &settings.bridge.dependency()?)
            .context("could not resolve Laravel application dependencies")?;
        // Evcxr runs Cargo metadata when adding the dependency, which writes the resolved lockfile.
        settings
            .bridge
            .write_source(&settings.build.evaluation_lockfile())
            .context("could not write the Tinker bridge")?;
        if settings.verbose {
            eprintln!(
                "Dependencies resolved in {:.3}s",
                resolve_start.elapsed().as_secs_f64()
            );
        }
        eprintln!("Starting the Laravel evaluation session…");
        // Emit the known status in Evcxr's text output format in one compile pass.
        let prelude = format!(
            r#"{PRELUDE}
std::println!("EVCXR_BEGIN_CONTENT text/plain\n{{:?}}\nEVCXR_END_CONTENT", tinker.start({}));
"#,
            settings.allow_production
        );
        let output = context
            .eval_with_state(&prelude, state)
            .map_err(evaluation_error)
            .context("could not compile or boot the Laravel application")?;
        if settings.verbose
            && let Some((execution, preparation)) = output.phases.split_last()
        {
            let preparation_time: std::time::Duration =
                preparation.iter().map(|phase| phase.duration).sum();
            eprintln!(
                "Bootstrap analysis and compilation took {:.3}s\nLaravel loaded and booted in {:.3}s",
                preparation_time.as_secs_f64(),
                execution.duration.as_secs_f64()
            );
        }
        if output.get("text/plain") != Some("Ok(())") {
            bail!(
                "Laravel application bootstrap failed: {}",
                output
                    .get("text/plain")
                    .unwrap_or("evaluation stopped before returning a result")
            );
        }
        Ok(())
    }

    fn eval(&mut self, input: &str) -> Result<EvalOutputs, Error> {
        let start = Instant::now();
        let input = scoped_awaits(input)?;
        let result = self
            .context
            .as_mut()
            .expect("active Evcxr context")
            .eval(&input);
        if self.settings.verbose {
            eprintln!("Evaluated in {:.3}s", start.elapsed().as_secs_f64());
        }
        result
    }

    pub fn evaluate(&mut self, input: &str) -> Result<()> {
        print_result(self.eval(input).map_err(evaluation_error)?);
        Ok(())
    }

    fn print_variables(&self) {
        let context = self.context.as_ref().expect("active Evcxr context");
        let mut variables: Vec<_> = context.variables_and_types().collect();
        variables.sort_unstable();
        if variables.is_empty() {
            println!("No variables in this session.");
        }
        for (name, rust_type) in variables {
            println!("{name}: {rust_type}");
        }
    }

    fn reset(&mut self) -> Result<()> {
        self.context
            .as_mut()
            .expect("active Evcxr context")
            .clear()?;
        self.bootstrap()
    }
}

fn scoped_awaits(input: &str) -> Result<Cow<'_, str>, Error> {
    if !contains_await(input) {
        return Ok(Cow::Borrowed(input));
    }

    // Rust Analyzer parses a cell as the body of a temporary function. Keep declarations
    // and statements in Evcxr's outer scope, wrapping only complete await expressions.
    const PREFIX: &str = "fn tinker_cell() {\n";
    let parsed = SourceFile::parse(&format!("{PREFIX}{input}\n}}"), Edition::Edition2024);
    if let Some(error) = parsed.errors().first() {
        // Evcxr's fallback for a bare await adds Tokio and re-resolves Cargo dependencies.
        // Reject malformed async input before it can enter that fallback.
        return Err(Error::Message(format!(
            "Invalid Rust in an await expression: {error}"
        )));
    }
    let Some(body) = parsed
        .syntax_node()
        .children()
        .find_map(ast::Fn::cast)
        .and_then(|function| function.body())
    else {
        return Ok(Cow::Borrowed(input));
    };
    let mut scoped = String::new();
    let mut offset = 0;
    let mut nodes = body.syntax().preorder();
    while let Some(event) = nodes.next() {
        let WalkEvent::Enter(node) = event else {
            continue;
        };
        if ast::AwaitExpr::can_cast(node.kind()) {
            if changes_control_flow(&node) {
                return Err(Error::Message(
                    "Move control flow outside the await expression, or put it in an async block and await the block.".into()
                ));
            }
            let range = node.text_range();
            let start = usize::from(range.start()) - PREFIX.len();
            let end = usize::from(range.end()) - PREFIX.len();
            if end <= input.len() {
                scoped.push_str(&input[offset..start]);
                scoped.push_str("tinker.run(async || { ");
                scoped.push_str(&input[start..end]);
                scoped.push_str(" })");
                offset = end;
            }
            nodes.skip_subtree();
        } else if ast::MacroExpr::can_cast(node.kind()) && contains_await(&node.text().to_string())
        {
            return Err(Error::Message(
                "Put this macro invocation in an async block, then await the block.".into(),
            ));
        } else if owns_scope(&node) {
            // These constructs already supply their own context for nested awaits.
            nodes.skip_subtree();
        }
    }
    if offset == 0 {
        Ok(Cow::Borrowed(input))
    } else {
        scoped.push_str(&input[offset..]);
        Ok(Cow::Owned(scoped))
    }
}

fn contains_await(input: &str) -> bool {
    if !input.contains("await") {
        return false;
    }
    let mut offset = 0;
    let mut follows_dot = false;
    for token in tokenize(input, FrontmatterAllowed::No) {
        let start = offset;
        offset += token.len as usize;
        match token.kind {
            TokenKind::Ident if follows_dot && &input[start..offset] == "await" => return true,
            TokenKind::Whitespace
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. } => {}
            kind => follows_dot = kind == TokenKind::Dot,
        }
    }
    false
}

fn owns_scope(node: &ra_ap_syntax::SyntaxNode) -> bool {
    ast::Item::can_cast(node.kind())
        || ast::ClosureExpr::can_cast(node.kind())
        || ast::BlockExpr::cast(node.clone()).is_some_and(|block| block.async_token().is_some())
}

fn changes_control_flow(await_expr: &ra_ap_syntax::SyntaxNode) -> bool {
    use ra_ap_syntax::SyntaxKind;
    let mut nodes = await_expr.preorder();
    while let Some(event) = nodes.next() {
        let WalkEvent::Enter(node) = event else {
            continue;
        };
        if owns_scope(&node) {
            nodes.skip_subtree();
        } else if matches!(
            node.kind(),
            SyntaxKind::RETURN_EXPR
                | SyntaxKind::BREAK_EXPR
                | SyntaxKind::CONTINUE_EXPR
                | SyntaxKind::YIELD_EXPR
                | SyntaxKind::TRY_EXPR
        ) {
            return true;
        }
    }
    false
}

impl Drop for Repl<'_> {
    fn drop(&mut self) {
        // Closing the context disconnects the channels once the child exits.
        drop(self.context.take());
        for thread in self.output_threads.take().into_iter().flatten() {
            let _ = thread.join();
        }
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn configure_runtime_library_path(runtime: &mut Command, build: &BuildDir) -> Result<()> {
    let variable = if cfg!(target_os = "macos") {
        "DYLD_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    };
    let host = build
        .rustc
        .lines()
        .find_map(|line| line.strip_prefix("host: "))
        .context("rustc did not report its host target")?;
    let output = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .current_dir(&build.path)
        .output()
        .context("could not locate the Rust standard library")?;
    if !output.status.success() {
        bail!(
            "rustc could not locate the Rust standard library\n{}",
            String::from_utf8_lossy(&output.stderr).trim_end()
        );
    }
    let standard_library = std::str::from_utf8(&output.stdout)?.trim_end();
    let artifacts = build.path.join("eval/target").join(host).join("debug");
    let dependencies = artifacts.join("deps");
    // The Linux loader caches missing search directories before Cargo creates them.
    fs::create_dir_all(&dependencies)
        .context("could not create the evaluator library directory")?;
    // Cargo sets rpaths from its intermediate output directories. Evcxr loads the
    // copied cells from the final artifact directory, where those paths can be wrong.
    let mut paths = vec![PathBuf::from(standard_library), dependencies, artifacts];
    if let Some(inherited) = env::var_os(variable) {
        paths.extend(env::split_paths(&inherited));
    }
    let search_path =
        env::join_paths(paths).context("could not form the evaluator library path")?;
    runtime.env(variable, search_path);
    Ok(())
}

fn forward_output(
    lines: impl IntoIterator<Item = String> + Send + 'static,
    mut printer: Option<impl ExternalPrinter + Send + 'static>,
    mut stream: impl Write + Send + 'static,
) -> JoinHandle<()> {
    thread::spawn(move || {
        for line in lines {
            let written = match printer.as_mut() {
                Some(printer) => printer.print(format!("{line}\n")).is_ok(),
                None => writeln!(stream, "{line}").is_ok(),
            };
            if !written {
                break;
            }
        }
    })
}

fn print_result(output: EvalOutputs) {
    if let Some(text) = output.get("text/plain") {
        println!("{text}");
    }
}

fn evaluation_error(error: Error) -> anyhow::Error {
    match error {
        Error::CompilationErrors(errors) => {
            let mut messages = errors
                .iter()
                .map(|error| {
                    let rendered = error.rendered();
                    if rendered.is_empty() {
                        error.message()
                    } else {
                        rendered
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            if errors.iter().any(|error| {
                let message = error.message();
                error.code() == Some("E0277")
                    && message.contains("::db::Builder")
                    && message.contains("is not a future")
            }) {
                messages.push_str("\nhelp: Execute the query with .get::<Row>().await, .first::<Row>().await, or .count().await.");
            }
            anyhow::Error::msg(messages)
        }
        other => other.into(),
    }
}

pub type LineEditor = Editor<RustInput, DefaultHistory>;

pub struct RustInput;

impl Helper for RustInput {}
impl Completer for RustInput {
    type Candidate = String;
}
impl Hinter for RustInput {
    type Hint = String;
}
impl Highlighter for RustInput {}
impl Validator for RustInput {
    fn validate(&self, context: &mut ValidationContext<'_>) -> rustyline::Result<ValidationResult> {
        if needs_continuation(context.input()) && !context.input().ends_with("\n\n") {
            Ok(ValidationResult::Incomplete)
        } else {
            Ok(ValidationResult::Valid(None))
        }
    }
}

fn needs_continuation(input: &str) -> bool {
    use TokenKind::*;

    let mut delimiters = Vec::new();
    for token in tokenize(input, FrontmatterAllowed::No) {
        match token.kind {
            OpenParen => delimiters.push(CloseParen),
            OpenBrace => delimiters.push(CloseBrace),
            OpenBracket => delimiters.push(CloseBracket),
            kind @ (CloseParen | CloseBrace | CloseBracket) => {
                if delimiters.pop() != Some(kind) {
                    // Let rustc report the invalid delimiter.
                    return false;
                }
            }
            BlockComment {
                terminated: false, ..
            } => return true,
            _ => {}
        }
    }
    !delimiters.is_empty()
}

pub fn editor() -> Result<LineEditor> {
    let mut editor = LineEditor::new()?;
    editor.set_helper(Some(RustInput));
    Ok(editor)
}

pub fn interactive(repl: &mut Repl<'_>, editor: &mut LineEditor) -> Result<()> {
    loop {
        match editor.readline("tinker> ") {
            Ok(input) => {
                let _ = editor.add_history_entry(input.as_str());
                match input.trim() {
                    "" => continue,
                    "quit" | "exit" | ":q" | ":quit" | ":exit" => return Ok(()),
                    ":help" => println!("{HELP}"),
                    ":php" => println!("{PHP_HELP}"),
                    ":vars" => repl.print_variables(),
                    ":reset" => {
                        repl.reset()?;
                        println!("Application rebooted.");
                    }
                    code => match repl.eval(code) {
                        Ok(output) => print_result(output),
                        Err(error @ Error::SubprocessTerminated(_)) => {
                            eprintln!("error: {error}");
                            repl.reset()?;
                            eprintln!("Application rebooted after the evaluator exited.");
                        }
                        Err(error) => eprintln!("error: {}", evaluation_error(error)),
                    },
                }
            }
            Err(ReadlineError::Interrupted) => continue,
            Err(ReadlineError::Eof) => return Ok(()),
            Err(error) => return Err(error.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{needs_continuation, scoped_awaits};

    #[test]
    fn multiline_input_uses_rust_tokens() {
        assert!(needs_continuation("tinker.run(async || {"));
        assert!(needs_continuation("/* still open"));
        assert!(!needs_continuation(r#"println!("{value} (");"#));
        assert!(!needs_continuation(r##"r#"["#"##));
        assert!(!needs_continuation("// {"));
        assert!(!needs_continuation("vec![1, 2)"));
    }

    #[test]
    fn scopes_direct_awaits_and_preserves_bindings() {
        assert_eq!(
            scoped_awaits("let user = User::find(1).await?; user").unwrap(),
            "let user = tinker.run(async || { User::find(1).await })?; user"
        );
        assert_eq!(
            scoped_awaits("async { DB::read().await }.await").unwrap(),
            "tinker.run(async || { async { DB::read().await }.await })"
        );
        assert_eq!(
            scoped_awaits("tinker.run(async || User::query().count().await)").unwrap(),
            "tinker.run(async || User::query().count().await)"
        );
        assert_eq!(
            scoped_awaits(r#""hello.await""#).unwrap(),
            r#""hello.await""#
        );
        assert!(scoped_awaits("read(parse()?).await").is_err());
        assert!(scoped_awaits("User::query().select(['id','email']).await").is_err());
        assert!(scoped_awaits("dbg!(read().await)").is_err());
    }
}
