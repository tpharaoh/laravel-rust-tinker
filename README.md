# Laravel Tinker for Rust

Laravel Tinker is a native Rust REPL for applications built with Laravel Rust. Run Rust expressions against your application's public models, configuration, and services using Evcxr.

Rivervo's Laravel Tinker is currently the more complete general-purpose console for Laravel Rust. It integrates with Artisan and offers a Rhai shell for quick database and cache work, plus an optional native Rust mode. This project continues to focus on the standalone `cargo tinker` workflow for native Rust development. [Rivervo's repository](https://github.com/rivervo/laravel-tinker) · [Rivervo's crates.io package](https://crates.io/crates/laravel-tinker)

## Install

Install Rust 1.99 or later, the `rust-src` component, and a native linker. Use the same toolchain that builds your application. This project targets Linux and macOS.

```sh
rustup component add rust-src
cargo install --path . --locked
```

The installed binary is `cargo-tinker`, which Cargo discovers as `cargo tinker`.

### Develop without installing globally

From the Tinker checkout, point the binary at another application.

```sh
cargo run --release --locked -- --manifest-path ../my-app/Cargo.toml -e '1 + 1'
```

From the application's directory, point Cargo at the Tinker checkout.

```sh
cargo run --release --locked --manifest-path ../laravel-tinker/Cargo.toml -- -e '1 + 1'
```

To try the subcommand itself, build Tinker once and put its local binary on `PATH` for the command.

```sh
cargo build --release --locked --manifest-path ../laravel-tinker/Cargo.toml
PATH="$PWD/../laravel-tinker/target/release:$PATH" cargo tinker
```

Cargo discovers subcommands from executables on `PATH`. Your Laravel app needs no Tinker dependency.

### Include Tinker in a development scaffold

Projects can optionally ship a local launcher with Tinker as a dev-dependency. For a checkout of this repository, add it with `cargo add --dev laravel-tinker --path ../laravel-tinker`. Create `examples/tinker.rs` in the application.

```rust
fn main() -> std::process::ExitCode {
    laravel_tinker::run()
}
```

Run `cargo run --release --example tinker`. To expose the same command as `cargo tinker` in projects without a global installation, add a Cargo alias in the application's `.cargo/config.toml`.

```toml
[alias]
tinker = "run --release --example tinker --"
```

### Coding-agent skill

The first interactive `cargo tinker` session installs Tinker's command reference and PHP-to-Rust recipes at `.agents/skills/laravel-tinker/SKILL.md` in your application. Tinker keeps any existing copy. Pass `--no-install-skill` to skip this step. Scripted evaluations skip automatic installation.

To install the skill without booting the application, run:

```sh
cargo tinker --install-skill
```

If there is a different copy at that path, review or move it before running the installer again. Applications that already use `mcp-for-laravel-rust` and include Tinker can also register the bundled text with `mcp::skill("laravel-tinker", laravel_tinker::AGENT_SKILL)` for `laravel mcp:install`. [Laravel Rust MCP skill publishing](https://docs.rs/crate/mcp-for-laravel-rust/latest#skills-for-packages)

Before handing Tinker to a coding agent, warm the build cache once from your application using its local development configuration:

```sh
cargo tinker -e '1 + 1'
```

The first run compiles the application and its dependencies. Later sessions reuse those artifacts and still need to boot the app. An interactive session also warms the cache once it reaches the prompt. After setup, ask your agent to use the `laravel-tinker` skill. `cargo tinker --help` shows both setup commands.

## Use

Run `cargo tinker` from your application root or a subdirectory. To select a specific app, pass `--manifest-path path/to/Cargo.toml`. Tinker can also open a virtual Cargo workspace with one Laravel Rust member.

```text
$ cargo tinker
Booting example-app…
Laravel Tinker for example-app. Type :help for commands or :php for PHP-to-Rust examples.
tinker> tinker.app().config().app.name.clone()
"Example App"
tinker> User::query().count().await
Ok(3)
tinker> let cache_key = "recent-users";
tinker> laravel::cache::get::<u64>(cache_key).await
Ok(None)
tinker> :quit
```

- `models` is the application's public models module. Its public exports are also in scope, so a re-exported `User` is available as both `User` and `models::User`.
- `app_crate` is the application library. Use it to import custom services and other public items.
- `laravel` is the framework crate. Await model queries, `laravel::resolve::<Service>()`, and other async service calls directly at the prompt.
- `tinker.app()` returns the booted application for inspection.

The prompt supports multiline blocks and in-session history. Use `:help` for examples, `:vars` to list live bindings and their Rust types, and `:reset` to recreate the app and clear variables. Use `quit`, `exit`, `:quit`, or Ctrl-D to leave. Restart Tinker after changing the application source.

### Coming from Laravel PHP

If you normally run `php artisan tinker`, run `cargo tinker` in your Laravel Rust application and type `:php` at the `tinker>` prompt. It shows the Rust equivalents of common PHP Tinker expressions, including creating a user with a hashed password and testing job dispatch with a fake queue.

| Laravel PHP Tinker | Laravel Rust Tinker |
| --- | --- |
| `User::get()` | `User::all().await` |
| `User::first()` | `User::query().first().await` |
| `User::count()` | `User::query().count().await` |
| `User::get(['id', 'email'])` | `User::query().select(["id", "email"]).await` |

Enter the Rust expressions at the prompt. Rust strings use double quotes, and asynchronous queries use `.await`.

### Models and services

At the `tinker>` prompt, enter one expression at a time. These examples use the official skeleton's `User` model.

```rust
User::query().count().await
User::query().limit(5).get().await
User::query().pluck(User::email).await
User::query().select(["id", "email"]).await
User::query().select(["id", "email"]).get::<(i64, String)>().await
User::find(1).await
laravel::cache::get::<u64>("recent-users").await
```

Tinker evaluates each top-level await expression inside Laravel's application scope, including the code that constructs the future. A binding such as `let count = User::query().count().await;` stays available in later cells. Await an `async { ... }` block to run several operations in one scope. Existing `tinker.run(async || ...)` cells continue to work.

When the application enables a Laravel database feature, Tinker imports a model-query extension for `.select([...])`. It keeps the model's connection and any existing filters. Awaiting the selection displays JSON objects keyed by column name. Add `.get::<T>()` to decode rows into a specific Rust type.

### Database queries

Import Laravel's database module once per session.

```rust
use laravel::db as DB;
```

Read with the query builder or use a bound parameter in raw SQL.

```rust
DB::table("users").select(["name"]).filter(DB::col("id").eq(1)).first::<String>().await
```

Pass an array to `select` to project specific columns. Decode multiple columns as a tuple in the same order.

```rust
DB::table("users").select(["email"]).get::<String>().await
DB::table("users").select(["id", "email"]).get::<(i64, String)>().await
```

This PostgreSQL example binds `id` to the positional parameter.

```rust
let id = 1_i64;
async {
    DB::default_connection()?
        .query("SELECT name FROM users WHERE id = $1")
        .bind(id)
        .scalar::<String>()
        .await
}.await
```

Use the transaction handle for queries inside a transaction. The database user configured for the session determines which operations it can perform.

```rust
DB::transaction(async |tx| {
    tx.query("SELECT COUNT(*) FROM users").scalar::<i64>().await
}).await
```

The Laravel Rust database module also supports [joins, subqueries, and grouping](https://github.com/laravel/rust-framework/blob/0.x/docs/queries.md).

### Jobs

Use a public application job in a scoped cell. This example uses `RecordVisit` from the [SQLite notes app](examples/notes-app/README.md). Laravel's fake queue records the dispatch without pushing it to a backend or running the handler.

```rust
async {
    let queue = laravel::queue::fake();
    app_crate::RecordVisit { times: 1 }.dispatch().await.unwrap();
    queue.assert_pushed_times::<app_crate::RecordVisit>(1);
}.await;
```

In a separate local session with the fake removed, `.dispatch().await` uses the configured queue and `.dispatch_sync().await` runs the handler immediately. Use `:reset` to reboot the application after experimenting with the fake.

### Scripts

Run Rust files with `--file`. Each file runs as one cell, and repeated `--file` arguments share the same application and bindings. Resolve relative paths from the directory where you run Tinker. Use `--eval` for inline cells or pipe input to run it as one cell. Add `--offline` to use dependencies already cached by Cargo.

```sh
cargo tinker --file scripts/setup.rs --file scripts/inspect.rs
cargo tinker --eval 'let count = User::query().count().await.unwrap();' --eval 'count'
printf '%s\n' 'tinker.app().config().app.name.clone()' | cargo tinker
```

## Application requirements

Tinker uses the official Laravel Rust skeleton's library interface. The application must depend on `laravel-rust` and expose a public `configure() -> laravel::foundation::ApplicationBuilder` and a public `models` module from its library target. Applications with no models can expose an empty module. Model modules can be nested and accessed by their Rust paths. [Official application library](https://github.com/laravel/rust/blob/0.x/src/lib.rs) · [Official bootstrap function](https://github.com/laravel/rust/blob/0.x/src/app.rs)

Tinker invokes the application's `configure().try_create()` and `Application::boot()`, then runs async cells through `Application::scope()`. Laravel reads configuration from the application's working directory, including `.env`. Tinker uses the app's configured database, cache, and other services. An application configured for production requires `--allow-production`. Use a local test configuration and read-only database credentials when inspecting data. [Laravel Rust framework](https://github.com/laravel/rust-framework) · [Evcxr evaluation API](https://docs.rs/evcxr)

Tinker supports Laravel Rust 0.2.0, 0.3.0, and 0.5.0. It uses the application's default features unless you pass `--features feature1,feature2`, `--all-features`, or `--no-default-features`. Cargo resolves the application as a path dependency, including inherited workspace dependencies and local path dependencies. Tinker seeds the evaluator's lockfile from the application's workspace lockfile and loads project Cargo config and workspace patches. Cargo can resolve extra packages for the evaluator and requested features.

## Compilation cache

The first session compiles the application for Evcxr. Later sessions reuse compatible compiler artifacts. Cargo determines which crates need to be rebuilt after edits, feature changes, and dependency updates. Concurrent sessions share Cargo's intermediate build cache and use separate evaluator output directories.

Evcxr generates native shared libraries and uses a different compiler configuration from a normal Laravel application build. Tinker uses a separate on-disk cache that survives exiting the REPL. A fresh session boots its own application instance and starts with fresh variables.

A warm session still initializes Evcxr and analyzes the application's Rust dependencies. Each new cell compiles Rust and links a small shared library against the cached application bridge.

- Use `--verbose` to see the build location, compiler, startup time, and per-cell compilation and execution time.
- Use `--clear-cache` to remove this application's cached builds after closing its active sessions.
- Use `--no-cache` to build in a temporary directory, or set `CARGO_TINKER_CACHE_DIR` to select a different cache root.

### Measured startup

The optimized CLI was benchmarked on Apple Silicon with Rust 1.100.1 against an isolated Laravel Rust 0.2 application with PostgreSQL, Redis, and SQS features. Cargo's registry cache was already populated. The PostgreSQL session used a disposable read-only account.

| Run | Time to ready | What rebuilt |
| --- | ---: | --- |
| Cold Tinker cache | 327.8 s | Application and dependencies |
| Warm cache after exiting | 26.8–53.9 s | Evaluator cells |
| Warm cache after a source edit | 79.8 s | Application, bridge, and evaluator cells |

Seven repeated cells took 3.0–5.7 seconds each. Warm startup still spends time on Rust analysis and evaluator initialization. The cache occupied 3.3 GiB after testing. All 549 resolved registry packages matched the application's lockfile. The existing server build used a different Rust compiler fingerprint and supplied no Tinker build artifacts.

On a follow-up run with the same fixture, keeping the booted application in the bridge and compiling the bootstrap cell once reduced warm startup from 37.7–38.1 s to 28.0–28.3 s. The first read-only model count took 8.4–9.1 s after startup. Cargo reused the application and dependency artifacts on both warm runs.

## Develop

- [AI skill and command reference](.agents/skills/laravel-tinker/SKILL.md)
- [SQLite example](examples/notes-app/README.md)
- Run `cargo test --locked` to exercise the CLI against the example application and its SQLite database.
- Run `cargo package --locked` to build and verify the crates.io archive.

Distributed under the [MIT license](LICENSE).
