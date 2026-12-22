//! Recompile quand une migration change : `sqlx::migrate!` (base de test modèle, `src/db.rs`) les embarque à la
//! compilation, sans suivre le dossier. Sans cette ligne, une migration ajoutée laisserait les tests sur l'ancien modèle.
fn main() {
    println!("cargo:rerun-if-changed=../store/migrations");
}
