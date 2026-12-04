//! Recompile quand une migration change : `sqlx::migrate!` les embarque à la compilation, sans suivre le dossier.
fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
