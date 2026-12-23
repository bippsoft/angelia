//! Rebuilds the crate when a migration changes, since `sqlx::migrate!` embeds
//! the migration files at compile time and Cargo does not track them.

fn main() {
    println!("cargo:rerun-if-changed=migrations");
}
