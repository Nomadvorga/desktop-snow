#![cfg_attr(windows, windows_subsystem = "windows")]
#![cfg_attr(not(windows), allow(dead_code))]

#[cfg(windows)]
mod gpu;
#[cfg(windows)]
mod measure;
mod sim;
#[cfg(windows)]
mod win;

fn main() {
    #[cfg(windows)]
    if let Err(error) = win::run() {
        eprintln!("snow: {error}");
        std::process::exit(1);
    }
    #[cfg(not(windows))]
    eprintln!("snow runs on Windows only");
}
