#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]
#[cfg(not(windows))]
extern crate self as eframe;
#[cfg(not(windows))]
pub use egui;
mod channel;
mod config;
#[cfg(windows)]
mod desktop;
mod engine;
mod flags;
mod kill;
mod monitor;
mod notices;
#[cfg(windows)]
mod popup;
#[cfg(all(test, not(windows)))]
#[path = "popup/glass.rs"]
mod popup_glass;
#[cfg(all(test, not(windows)))]
mod preview;
mod priority;
mod profiles;
#[cfg(windows)]
mod proxy_watch;
mod service;
#[cfg(windows)]
mod startup;
#[cfg(any(test, windows))]
mod sysproxy;
mod traffic;
mod ui;
#[cfg(windows)]
mod windows;
mod xray_out;
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}
#[cfg(windows)]
fn main() {
    if windows::dispatch().is_err() {
        std::process::exit(1)
    }
}
#[cfg(not(windows))]
fn main() {
    println!(concat!(
        "SimpleVPN ",
        env!("CARGO_PKG_VERSION"),
        " — Windows x64"
    ));
}
