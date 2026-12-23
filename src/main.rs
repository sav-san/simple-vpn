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
mod eligibility;
mod engine;
mod flags;
mod monitor;
#[cfg(all(test, not(windows)))]
mod preview;
mod profiles;
mod service;
mod traffic;
mod ui;
#[cfg(windows)]
mod windows;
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
    println!("SimpleVPN 0.2.0 — Windows x64");
}
