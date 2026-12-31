#![cfg_attr(not(test), windows_subsystem = "windows")]

mod agents;
mod app;
mod diff;
mod engine;
mod fade;
mod git;
mod help;
mod history;
mod loader;
mod notes;
mod pairs;
mod placement;
mod review;
mod risk;
mod session;
mod settings;
mod shell;
mod store;
mod syntax;
mod theme;
mod view;
mod widgets;
mod windows;

use eframe::egui;
use std::path::PathBuf;

fn main() -> eframe::Result {
    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::create_dir_all(settings::dir());
        let _ = std::fs::write(settings::dir().join("crash.log"), format!("Watch {}\n{info}\n", env!("CARGO_PKG_VERSION")));
    }));

    let arg = std::env::args().nth(1);
    match arg.as_deref() {
        Some("--register") => std::process::exit(shell::set_menu(true).is_err() as i32),
        Some("--unregister") => std::process::exit(shell::set_menu(false).is_err() as i32),
        _ => {}
    }
    // Explorer passes a drive root as `D:\"`, because the backslash escapes the quote.
    let start = arg.map(|a| PathBuf::from(a.trim_end_matches('"'))).map(|p| std::path::absolute(&p).unwrap_or(p));
    // Explorer starts us inside the project; staying there would stop the folder
    // from being renamed or deleted.
    let _ = std::env::set_current_dir(std::env::temp_dir());

    // One window per project: a second launch brings the first one forward.
    let lock = windows::Lock::startup();
    let start = start.map(|p| (git::open(&p), p));
    if let Some((Ok(repo), _)) = &start
        && let Some(w) = windows::find(&windows::key(&repo.root))
    {
        windows::focus(w);
        return Ok(());
    }

    let st = settings::Settings::load();
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Watch")
        .with_min_inner_size([640.0, 400.0])
        .with_drag_and_drop(true);
    if let Ok(icon) = eframe::icon_data::from_png_bytes(include_bytes!("../assets/watch.png")) {
        viewport = viewport.with_icon(icon);
    }
    let options = eframe::NativeOptions { viewport, renderer: eframe::Renderer::Glow, ..Default::default() };
    eframe::run_native("Watch", options, Box::new(move |cc| {
        let app = app::App::new(cc, st, start);
        drop(lock);
        Ok(Box::new(app))
    }))
}
