---
name: laravel-tinker
description: Inspect a Laravel Rust application's models, database, and services with cargo tinker. Use for Tinker REPL commands, translating PHP Tinker expressions, and running Rust snippets against a local Laravel Rust application.
---

# Laravel Tinker for Rust

Run `cargo tinker` from the Laravel Rust application directory. Select a different application with `--manifest-path path/to/Cargo.toml`. Use `cargo tinker -e 'EXPRESSION'` for scripts. Repeating `-e` runs successive cells in one session, so Rust bindings persist until reset or exit.

Use a local or testing configuration for inspection. Check application boot hooks and the configured services before opening an unfamiliar app. For read-only work, use a read-only database role and stick to read queries. A queue fake can inspect a dispatch without sending anything to the application's configured queue.

| Command | Purpose |
| --- | --- |
| `:help` | See Tinker commands and examples |
| `:php` | Look up PHP-to-Rust Tinker expressions |
| `:reset` | Reboot the application and clear variables |
| `quit`, `exit`, `:quit` | Leave the session |
| `cargo tinker --offline` | Resolve from cached Cargo dependencies |
| `cargo tinker --verbose` | See startup stages and timings |
| `cargo tinker --clear-cache` | Remove the application's Tinker build cache after sessions exit |

## Model and database queries

Model names exported by the application's public `models` module are available directly. Use `.await` at the prompt. Adapt column names and Rust row types to the application's schema.

```rust
User::all().await
User::query().first().await
User::query().count().await
User::query().pluck(User::email).await
User::query().select(["id", "email"]).await
User::query().select(["id", "email"]).get::<(i64, String)>().await
laravel::db::table("users").select(["id", "email"]).get::<(i64, String)>().await
```

A model projection displays JSON objects keyed by column name. Add `get::<T>()` to decode rows into a specific Rust type. Await an `async { ... }` block to perform several operations in one Laravel scope. `app_crate` is the application's public library, and `tinker.app()` returns the booted application.

## Jobs and commands

Use the application's public job type. This example uses the job shipped with the disposable notes app.

```rust
async {
    let queue = laravel::queue::fake();
    app_crate::RecordVisit { times: 1 }.dispatch().await.unwrap();
    queue.assert_pushed_times::<app_crate::RecordVisit>(1);
}.await;
```

Use the framework's console command from the shell when you want ordinary terminal behavior. `laravel route:list` lists registered routes. To inspect command output inside Tinker, import `laravel::testing::MakesConsoleRequests` and evaluate `async { println!("{}", tinker.app().command("list").await.output()); }.await;`.
