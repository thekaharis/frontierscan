// Release builds on Windows are GUI apps (no console window behind them).
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use frontierscan::ui::app::*;
use gpui::{
    point, px, size, App, AppContext, Application, Bounds, KeyBinding, Menu, MenuItem, TitlebarOptions, WindowBounds,
    WindowOptions,
};
use std::path::PathBuf;

/// `file:///Users/me/My%20Scans/a.jpg` → `/Users/me/My Scans/a.jpg`
fn file_url_to_path(url: &str) -> Option<PathBuf> {
    let rest = url.strip_prefix("file://")?;
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?, 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    Some(PathBuf::from(String::from_utf8(out).ok()?))
}

fn main() {
    // When launched from a terminal, files can be passed as arguments; macOS
    // passes "-psn_…" style arguments in some cases, so keep only real paths.
    let initial: Vec<PathBuf> = std::env::args().skip(1).filter(|a| !a.starts_with('-')).map(PathBuf::from).collect();
    // Files opened from Finder ("Open With", dropping on the Dock icon) arrive
    // as URLs, possibly before the window exists — queue them on a channel.
    let (open_tx, open_rx) = futures::channel::mpsc::unbounded::<Vec<PathBuf>>();
    let app = Application::new();
    app.on_open_urls(move |urls| {
        let paths: Vec<PathBuf> = urls.iter().filter_map(|u| file_url_to_path(u)).collect();
        if !paths.is_empty() {
            let _ = open_tx.unbounded_send(paths);
        }
    });
    app.run(move |cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("secondary-o", Open, None),
            KeyBinding::new("secondary-e", Export, None),
            KeyBinding::new("secondary-s", SaveCatalogue, None),
            KeyBinding::new("secondary-alt-s", SaveCatalogueAs, None),
            KeyBinding::new("secondary-shift-e", ExportAll, None),
            KeyBinding::new("secondary-z", Undo, None),
            KeyBinding::new("secondary-shift-z", Redo, None),
            #[cfg(not(target_os = "macos"))]
            KeyBinding::new("ctrl-y", Redo, None),
            KeyBinding::new("secondary-shift-c", CopySettings, None),
            KeyBinding::new("secondary-shift-v", PasteSettings, None),
            KeyBinding::new("secondary-shift-s", SyncAll, None),
            KeyBinding::new("secondary-=", ZoomIn, None),
            KeyBinding::new("secondary--", ZoomOut, None),
            KeyBinding::new("secondary-0", ZoomFit, None),
            KeyBinding::new("secondary-[", RotateLeft, None),
            KeyBinding::new("secondary-]", RotateRight, None),
            #[cfg(target_os = "macos")]
            KeyBinding::new("cmd-q", Quit, None),
        ]);
        cx.on_action(quit);
        // Windows/Linux convention: closing the window ends the app (on macOS
        // the app stays in the Dock, like other document apps).
        #[cfg(not(target_os = "macos"))]
        cx.on_window_closed(|cx| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        cx.set_menus(vec![
            Menu {
                name: "frontierscan".into(),
                items: vec![
                    MenuItem::action("Check for Updates…", CheckForUpdates),
                    MenuItem::separator(),
                    MenuItem::action("Quit frontierscan", Quit),
                ],
            },
            Menu {
                name: "File".into(),
                items: vec![
                    MenuItem::action("Open…", Open),
                    MenuItem::separator(),
                    MenuItem::action("Save Catalogue", SaveCatalogue),
                    MenuItem::action("Save Catalogue As…", SaveCatalogueAs),
                    MenuItem::separator(),
                    MenuItem::action("Export…", Export),
                    MenuItem::action("Export All…", ExportAll),
                ],
            },
            Menu {
                name: "Edit".into(),
                items: vec![
                    MenuItem::action("Undo", Undo),
                    MenuItem::action("Redo", Redo),
                    MenuItem::separator(),
                    MenuItem::action("Copy Settings", CopySettings),
                    MenuItem::action("Paste Settings", PasteSettings),
                    MenuItem::action("Sync Settings to All", SyncAll),
                ],
            },
            Menu {
                name: "View".into(),
                items: vec![
                    MenuItem::action("Before / After", ToggleBefore),
                    MenuItem::separator(),
                    MenuItem::action("Zoom In", ZoomIn),
                    MenuItem::action("Zoom Out", ZoomOut),
                    MenuItem::action("Fit", ZoomFit),
                    MenuItem::separator(),
                    MenuItem::action("Rotate Left", RotateLeft),
                    MenuItem::action("Rotate Right", RotateRight),
                ],
            },
        ]);

        let bounds = Bounds::centered(None, size(px(1440.0), px(920.0)), cx);
        let initial = initial.clone();
        cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("frontierscan".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(14.0))),
                }),
                window_min_size: Some(size(px(960.0), px(620.0))),
                ..Default::default()
            },
            move |window, cx| {
                let handle = window.window_handle();
                cx.new(|cx| {
                    let mut app = FrontierApp::new(cx);
                    app.set_window(handle);
                    app.start_pinch(cx);
                    app.listen_for_opened_files(open_rx, cx);
                    app.start_update_checks(cx);
                    if !initial.is_empty() {
                        app.open_paths(initial, cx);
                    }
                    app
                })
            },
        )
        .expect("open window");
        cx.activate(true);
    });
}
