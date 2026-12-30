#[cfg(windows)]
mod app;
#[cfg(windows)]
fn main() {
    app::run()
}
#[cfg(not(windows))]
fn main() {
    eprintln!("Hue Accent requires Windows.")
}
