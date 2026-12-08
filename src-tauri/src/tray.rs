use crate::AppState;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
#[cfg(not(target_os = "macos"))]
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
#[cfg(target_os = "macos")]
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, Runtime};

pub const TRAY_ID: &str = "airmic-tray";

pub fn setup_tray<R: Runtime>(app: &AppHandle<R>) -> tauri::Result<()> {
    let status_item = MenuItem::with_id(app, "tray_status", "AirMic · Ready", false, None::<&str>)?;
    let sep1 = PredefinedMenuItem::separator(app)?;
    let show_item = MenuItem::with_id(app, "tray_show", "Show AirMic", true, None::<&str>)?;
    let mute_item = MenuItem::with_id(app, "tray_mute", "Mute / Unmute Mic", true, None::<&str>)?;
    let server_item = MenuItem::with_id(
        app,
        "tray_toggle_server",
        "Start / Stop Server",
        true,
        None::<&str>,
    )?;
    let copy_item = MenuItem::with_id(
        app,
        "tray_copy_link",
        "Copy Magic Link",
        true,
        None::<&str>,
    )?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "tray_quit", "Quit AirMic", true, None::<&str>)?;

    let menu = Menu::with_items(
        app,
        &[
            &status_item,
            &sep1,
            &show_item,
            &mute_item,
            &server_item,
            &copy_item,
            &sep2,
            &quit_item,
        ],
    )?;

    #[cfg(target_os = "macos")]
    let builder = {
        let tray_icon = tauri::include_image!("./icons/tray-template.png");
        TrayIconBuilder::with_id(TRAY_ID)
            .icon_templated(tray_icon)
            .autosave_name("com.airmic.sink.tray")
    };

    #[cfg(not(target_os = "macos"))]
    let builder = {
        let icon = app
            .default_window_icon()
            .cloned()
            .ok_or_else(|| tauri::Error::AssetNotFound("default window icon".to_string()))?;
        TrayIconBuilder::with_id(TRAY_ID).icon(icon)
    };

    let builder = builder
        .menu(&menu)
        .show_menu_on_left_click(cfg!(target_os = "macos"))
        .tooltip("AirMic-Sink")
        .on_menu_event(|app, event| match event.id.as_ref() {
            "tray_show" => show_main_window(app),
            "tray_mute" => {
                let state = app.state::<AppState>();
                let next = !state.controls.is_mute_incoming();
                state.controls.set_mute_incoming(next);
                let _ = app.emit("airmic://mute-changed", next);
            }
            "tray_toggle_server" => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let state = handle.state::<AppState>();
                    let running = state.is_server_running();
                    if running {
                        state.stop_server().await;
                    } else {
                        let _ = state.start_server().await;
                    }
                    let _ = handle.emit("airmic://state-dirty", ());
                });
            }
            "tray_copy_link" => {
                let state = app.state::<AppState>();
                let link = state.snapshot().magic_link;
                if let Err(err) = crate::copy_text_to_clipboard(&link) {
                    tracing::warn!("Native tray clipboard copy failed ({err}); falling back to webview.");
                    let _ = app.emit("airmic://copy-magic-link", ());
                    show_main_window(app);
                }
            }
            "tray_quit" => {
                let handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    let state = handle.state::<AppState>();
                    state.stop_server().await;
                    state.tunnel.stop().await;
                    state.stop_440hz_test();
                    handle.exit(0);
                });
            }
            _ => {}
        });

    #[cfg(not(target_os = "macos"))]
    let builder = builder.on_tray_icon_event(|tray, event| {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Up,
            ..
        } = event
        {
            show_main_window(tray.app_handle());
        }
    });

    builder.build(app)?;

    Ok(())
}

pub fn show_main_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.show();
        let _ = win.unminimize();
        let _ = win.set_focus();
    }
}
