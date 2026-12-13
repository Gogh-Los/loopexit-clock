#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]

#[cfg(windows)]
mod alert;
#[cfg(windows)]
mod app;
#[cfg(windows)]
mod flip;
#[cfg(windows)]
mod glass;
#[cfg(any(windows, test))]
mod reminder;
#[cfg(windows)]
mod settings;
#[cfg(windows)]
mod settings_panel;
#[cfg(any(windows, test))]
mod stats;
#[cfg(windows)]
mod stats_panel;

#[cfg(windows)]
fn main() {
    if let Err(error) = app::run() {
        app::show_error(&error.to_string());
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("LoopExit 需要 Windows 10 或 Windows 11。");
}
