use std::sync::atomic::{AtomicUsize, Ordering};

use laravel::container::{Container, Registrar};
use laravel::foundation::{ApplicationBuilder, ServiceProvider};
use laravel::queue::{Queueable, job};
use laravel::{Application, db};

pub mod models;

#[derive(Default)]
pub struct Visits(AtomicUsize);

impl Visits {
    pub fn record(&self) -> usize {
        self.0.fetch_add(1, Ordering::Relaxed) + 1
    }

    pub fn count(&self) -> usize {
        self.0.load(Ordering::Relaxed)
    }
}

struct AppProvider;

impl ServiceProvider for AppProvider {
    fn register(&self, app: &mut Registrar) {
        app.instance(Visits::default());
    }

    async fn boot(&self, app: &Container) -> laravel::Result<()> {
        app.resolve::<Visits>().await?.record();
        Ok(())
    }
}

pub fn configure() -> ApplicationBuilder {
    Application::configure().with_providers(|providers| {
        providers.add(AppProvider);
    })
}

pub async fn create_notes_table() -> laravel::Result<()> {
    db::query!("CREATE TABLE notes (id INTEGER PRIMARY KEY, title TEXT NOT NULL)")
        .statement()
        .await?;
    Ok(())
}

#[derive(Queueable)]
pub struct RecordVisit {
    pub times: usize,
}

#[job]
impl RecordVisit {
    async fn handle(self) -> laravel::Result<()> {
        let visits = laravel::resolve::<Visits>().await?;
        for _ in 0..self.times {
            visits.record();
        }
        Ok(())
    }
}
