# SQLite notes example

This application uses an in-memory SQLite database and a service provider that registers a visit counter. From the repository root, copy the example to a standalone Cargo project after installing Tinker.

```sh
example_dir=$(mktemp -d)
cp examples/notes-app/Cargo.toml.example "$example_dir/Cargo.toml"
cp examples/notes-app/app.env.example "$example_dir/.env"
cp -R examples/notes-app/src "$example_dir/src"
cd "$example_dir"
cargo tinker
```

Enter these cells at the prompt.

```rust
tinker.app().config().app.name.clone()
laravel::resolve::<app_crate::Visits>().await.unwrap().count()
app_crate::create_notes_table().await.unwrap();
laravel::db::table("notes")
    .insert(laravel::db::values! { id: 1, title: "Hello from SQLite" })
    .await
    .unwrap();
let note: Note = Note::find(1).await.unwrap().unwrap();
note.title.clone()
```

The first two cells return `"Tinker Notes"` and `1`. The last cell returns `"Hello from SQLite"`.
