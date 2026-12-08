//! Makes cargo rebuild when a migration file is added or removed.

#[allow(clippy::print_stdout)]
fn main() {
    println!("cargo::rerun-if-changed=database/migrations");
}
