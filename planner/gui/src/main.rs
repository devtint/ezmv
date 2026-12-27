// no black console window behind the program
#![cfg_attr(windows, windows_subsystem = "windows")]

use std::sync::Arc;

use eframe::egui;
use ezmv_ui::engine::{self, Engine};
use ezmv_ui::{read_computer, read_file, App, Source};

fn main() {
    // "ezmv-ui file.json" shows a snapshot saved by ezmv-plan --save-snapshot
    // and never changes the disk
    let (source, start): (Source, Engine) = match std::env::args_os().nth(1) {
        Some(file) => (
            Arc::new(move |_, _| read_file(file.as_ref())),
            Box::new(|_| Err("This is only an example.".into())),
        ),
        None => (Arc::new(read_computer), Box::new(engine::start)),
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([760.0, 440.0])
            .with_min_inner_size([520.0, 360.0]),
        ..Default::default()
    };
    let result = eframe::run_native(
        "ezmv",
        options,
        Box::new(|cc| Ok(Box::new(App::new(&cc.egui_ctx, source, start)))),
    );
    if let Err(e) = result {
        show_error(&format!(
            "The window could not be opened: {e}\n\nYou can use ezmv.ps1 instead."
        ));
        std::process::exit(2);
    }
}

#[cfg(windows)]
fn show_error(text: &str) {
    #[link(name = "user32")]
    extern "system" {
        fn MessageBoxW(
            owner: *mut std::ffi::c_void,
            text: *const u16,
            caption: *const u16,
            kind: u32,
        ) -> i32;
    }
    const ICON_ERROR: u32 = 0x10;
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, caption) = (wide(text), wide("ezmv"));
    // SAFETY: both strings end with a zero and outlive the call.
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            caption.as_ptr(),
            ICON_ERROR,
        );
    }
}

#[cfg(not(windows))]
fn show_error(text: &str) {
    eprintln!("{text}");
}
