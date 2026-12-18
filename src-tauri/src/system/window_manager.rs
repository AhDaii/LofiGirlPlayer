use crate::config::{AppConfig, WindowPosition};
use tauri::window::Color;
use tauri::{
    AppHandle, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

/// Transparent outer margin around the floating card so subtle shadows never clip.
pub const WINDOW_PAD: f64 = 6.0;
pub const CARD_WIDTH: f64 = 308.0;
pub const CARD_HEIGHT: f64 = 68.0;
pub const CAPSULE_WIDTH: f64 = 224.0;
pub const CAPSULE_HEIGHT: f64 = 40.0;

pub fn collapsed_size(mini_mode: bool) -> (f64, f64) {
    if mini_mode {
        (CAPSULE_WIDTH + WINDOW_PAD * 2.0, CAPSULE_HEIGHT + WINDOW_PAD * 2.0)
    } else {
        (CARD_WIDTH + WINDOW_PAD * 2.0, CARD_HEIGHT + WINDOW_PAD * 2.0)
    }
}

pub fn create_or_show_main_window(app: &AppHandle, config: &AppConfig) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("main") {
        let _ = win.set_always_on_top(config.always_on_top);
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return Ok(());
    }

    let (w, h) = collapsed_size(config.mini_mode);
    let mut builder = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Lofi Girl Player")
        .inner_size(w, h)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .shadow(false)
        .always_on_top(config.always_on_top)
        .skip_taskbar(true)
        .visible(false);

    if let Some(pos) = &config.window_position {
        builder = builder.position(pos.x as f64, pos.y as f64);
    }

    let win = builder
        .build()
        .map_err(|e| format!("创建悬浮窗失败: {e}"))?;

    // If no saved position, place elegantly near bottom-right of primary work area
    if config.window_position.is_none() {
        place_default_bottom_right(&win);
    } else {
        clamp_window_inside_screen(&win);
    }

    let _ = win.show();
    let _ = win.set_focus();
    Ok(())
}

/// Hide the floating player window, optionally destroying its WebView to free ~80-150MB RAM.
/// Returns the collapsed player's anchor position (compensating if an upward drawer is open).
pub fn hide_main_window(
    app: &AppHandle,
    destroy_webview: bool,
    mini_mode: bool,
) -> Option<WindowPosition> {
    let win = app.get_webview_window("main")?;
    let saved_pos = read_collapsed_logical_position(&win, mini_mode);

    if destroy_webview {
        let _ = win.destroy();
    } else {
        let _ = win.hide();
    }

    saved_pos
}

pub fn is_main_window_visible(app: &AppHandle) -> bool {
    app.get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false)
}

/// Determine whether expanding a drawer of `extra_logical_height` should open upward
/// (when the player sits near the bottom taskbar and has more room above than below).
pub fn should_open_drawer_upward(app: &AppHandle, extra_logical_height: f64) -> bool {
    let Some(win) = app.get_webview_window("main") else {
        return false;
    };
    let (Ok(pos), Ok(size), Ok(Some(monitor))) =
        (win.outer_position(), win.outer_size(), win.current_monitor())
    else {
        return false;
    };
    let scale = win.scale_factor().unwrap_or(1.0);
    let area = monitor.work_area();
    let area_top = area.position.y;
    let area_bottom = area_top + area.size.height as i32;
    let extra_px = (extra_logical_height * scale).round() as i32;

    let space_below = area_bottom - (pos.y + size.height as i32);
    let space_above = pos.y - area_top;

    space_below < extra_px && space_above > space_below
}

/// Dynamically resize floating player window (e.g. toggling Mini Capsule or expanding Channel Drawer).
/// When `anchor_bottom` is true, keeps the bottom edge anchored so the capsule/card stays motionless
/// directly under the user's cursor while the drawer extends upward (and restores cleanly on close).
pub fn resize_main_window(
    app: &AppHandle,
    logical_width: f64,
    logical_height: f64,
    anchor_bottom: bool,
) -> Result<(), String> {
    let Some(win) = app.get_webview_window("main") else {
        return Ok(());
    };

    let scale = win.scale_factor().unwrap_or(1.0);
    let old_pos = win.outer_position().ok();
    let old_size = win.outer_size().ok();

    let new_w_px = (logical_width * scale).round() as i32;
    let new_h_px = (logical_height * scale).round() as i32;

    // If anchoring bottom and growing upward, shift position before/with resize to minimize jump
    let target_pos = if let (Some(pos), Some(old_sz), Ok(Some(monitor))) =
        (old_pos, old_size, win.current_monitor())
    {
        let area = monitor.work_area();
        let area_left = area.position.x;
        let area_top = area.position.y;
        let area_right = area_left + area.size.width as i32;
        let area_bottom = area_top + area.size.height as i32;

        let mut nx = pos.x;
        let mut ny = if anchor_bottom {
            pos.y + (old_sz.height as i32 - new_h_px)
        } else {
            pos.y
        };

        if nx + new_w_px > area_right {
            nx = (area_right - new_w_px).max(area_left);
        }
        if ny + new_h_px > area_bottom {
            ny = (area_bottom - new_h_px).max(area_top);
        }
        if nx < area_left {
            nx = area_left;
        }
        if ny < area_top {
            ny = area_top;
        }

        Some((pos.x, pos.y, nx, ny))
    } else {
        None
    };

    if let Some((ox, oy, nx, ny)) = target_pos {
        let growing_up = ny < oy;
        if growing_up {
            let _ = win.set_position(PhysicalPosition::new(nx, ny));
            win.set_size(LogicalSize::new(logical_width, logical_height))
                .map_err(|e| format!("调整窗口尺寸失败: {e}"))?;
        } else {
            win.set_size(LogicalSize::new(logical_width, logical_height))
                .map_err(|e| format!("调整窗口尺寸失败: {e}"))?;
            if nx != ox || ny != oy {
                let _ = win.set_position(PhysicalPosition::new(nx, ny));
            }
        }
    } else {
        win.set_size(LogicalSize::new(logical_width, logical_height))
            .map_err(|e| format!("调整窗口尺寸失败: {e}"))?;
    }

    Ok(())
}

/// Magnetically snap the floating player card to nearby monitor work-area edges
/// and return the updated logical coordinates to persist.
pub fn snap_and_get_position(app: &AppHandle, enable_snap: bool) -> Option<WindowPosition> {
    let win = app.get_webview_window("main")?;
    let scale = win.scale_factor().unwrap_or(1.0);
    let pos = win.outer_position().ok()?;
    let size = win.outer_size().ok()?;

    let mut nx = pos.x;
    let mut ny = pos.y;

    if let Ok(Some(monitor)) = win.current_monitor() {
        let area = monitor.work_area();
        let pad_px = (WINDOW_PAD * scale).round() as i32;
        let snap_px = (18.0 * scale).round() as i32;

        let area_left = area.position.x;
        let area_top = area.position.y;
        let area_right = area_left + area.size.width as i32;
        let area_bottom = area_top + area.size.height as i32;

        let w = size.width as i32;
        let h = size.height as i32;

        // Visual card bounds inset by pad_px
        let card_left = nx + pad_px;
        let card_right = nx + w - pad_px;
        let card_top = ny + pad_px;
        let card_bottom = ny + h - pad_px;

        if enable_snap {
            let margin = (10.0 * scale).round() as i32;
            if (card_left - area_left).abs() <= snap_px {
                nx = area_left + margin - pad_px;
            } else if (area_right - card_right).abs() <= snap_px {
                nx = area_right - margin - w + pad_px;
            }

            if (card_top - area_top).abs() <= snap_px {
                ny = area_top + margin - pad_px;
            } else if (area_bottom - card_bottom).abs() <= snap_px {
                ny = area_bottom - margin - h + pad_px;
            }
        }

        // Clamp safely so the card can never get lost off-screen
        let min_x = area_left - pad_px;
        let max_x = (area_right - w + pad_px).max(min_x);
        let min_y = area_top - pad_px;
        let max_y = (area_bottom - h + pad_px).max(min_y);
        nx = nx.clamp(min_x, max_x);
        ny = ny.clamp(min_y, max_y);

        if nx != pos.x || ny != pos.y {
            let _ = win.set_position(PhysicalPosition::new(nx, ny));
        }
    }

    Some(WindowPosition {
        x: (nx as f64 / scale).round() as i32,
        y: (ny as f64 / scale).round() as i32,
    })
}

/// Open the independent lightweight Settings window (destroys its WebView upon close to free memory).
pub fn open_settings_window(app: &AppHandle) -> Result<(), String> {
    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return Ok(());
    }

    // Create hidden and let SettingsApp show() once first paint is ready (zero white flash on Windows!)
    let _win = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("Lofi Girl Player — 设置")
        .inner_size(470.0, 576.0)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .shadow(false)
        .visible(false)
        .center()
        .build()
        .map_err(|e| format!("打开设置窗口失败: {e}"))?;

    Ok(())
}

pub fn close_settings_window(app: &AppHandle) {
    if let Some(win) = app.get_webview_window("settings") {
        // Explicitly destroy WebView to release memory immediately
        let _ = win.destroy();
    }
}

fn read_collapsed_logical_position(win: &WebviewWindow, mini_mode: bool) -> Option<WindowPosition> {
    let scale = win.scale_factor().unwrap_or(1.0);
    let pos = win.outer_position().ok()?;
    let size = win.outer_size().ok()?;
    let (_, collapsed_h) = collapsed_size(mini_mode);
    let collapsed_h_px = (collapsed_h * scale).round() as i32;

    let mut y = pos.y;
    // If the window is currently expanded and docked near the bottom half of the monitor,
    // recover the collapsed player's true anchor Y instead of saving the expanded top edge!
    if size.height as i32 > collapsed_h_px + 4 {
        if let Ok(Some(monitor)) = win.current_monitor() {
            let area = monitor.work_area();
            let area_mid_y = area.position.y + (area.size.height as i32 / 2);
            let win_bottom = pos.y + size.height as i32;
            if win_bottom > area_mid_y {
                y = win_bottom - collapsed_h_px;
            }
        }
    }

    Some(WindowPosition {
        x: (pos.x as f64 / scale).round() as i32,
        y: (y as f64 / scale).round() as i32,
    })
}

fn place_default_bottom_right(win: &WebviewWindow) {
    if let Ok(Some(monitor)) = win.primary_monitor().or_else(|_| win.current_monitor()) {
        let scale = monitor.scale_factor();
        let area = monitor.work_area();
        if let Ok(size) = win.outer_size() {
            let margin = (18.0 * scale).round() as i32;
            let x = area.position.x + area.size.width as i32 - size.width as i32 - margin;
            let y = area.position.y + area.size.height as i32 - size.height as i32 - margin;
            let _ = win.set_position(PhysicalPosition::new(
                x.max(area.position.x),
                y.max(area.position.y),
            ));
        }
    }
}

fn clamp_window_inside_screen(win: &WebviewWindow) {
    if let (Ok(pos), Ok(size), Ok(Some(monitor))) =
        (win.outer_position(), win.outer_size(), win.current_monitor())
    {
        let area = monitor.work_area();
        let min_x = area.position.x;
        let min_y = area.position.y;
        let max_x = (area.position.x + area.size.width as i32 - size.width as i32).max(min_x);
        let max_y = (area.position.y + area.size.height as i32 - size.height as i32).max(min_y);
        let nx = pos.x.clamp(min_x, max_x);
        let ny = pos.y.clamp(min_y, max_y);
        if nx != pos.x || ny != pos.y {
            let _ = win.set_position(PhysicalPosition::new(nx, ny));
        }
    }
}
