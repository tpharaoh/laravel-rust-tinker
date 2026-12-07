use laravel::model::model;

#[model(table = "notes")]
pub struct Note {
    pub id: i64,
    pub title: String,
}
