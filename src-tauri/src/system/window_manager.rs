use crate::config::{AppConfig, WindowPosition};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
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

/// Timestamp (in epoch ms) until which `WindowEvent::Moved` events should be treated as
/// programmatic (resize / snap / initial placement) rather than user drags.
static PROGRAMMATIC_MOVE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

pub fn mark_programmatic_move(duration_ms: u64) {
    let until = now_epoch_ms().saturating_add(duration_ms);
    PROGRAMMATIC_MOVE_UNTIL_MS.store(until, Ordering::Release);
}

pub fn is_programmatic_move_active() -> bool {
    now_epoch_ms() < PROGRAMMATIC_MOVE_UNTIL_MS.load(Ordering::Acquire)
}

/// On Windows, check whether the primary mouse button is currently pressed (user still dragging).
#[cfg(target_os = "windows")]
pub fn is_left_mouse_button_down() -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
    unsafe { (GetAsyncKeyState(VK_LBUTTON as i32) as u16 & 0x8000) != 0 }
}

#[cfg(not(target_os = "windows"))]
pub fn is_left_mouse_button_down() -> bool {
    false
}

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

    mark_programmatic_move(600);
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

/// Atomically set physical bounds (x, y, width, height) in ONE OS transaction on Windows
/// via `SetWindowPos`, eliminating the 1-frame jump/flicker caused by separate move + resize calls.
#[cfg(target_os = "windows")]
fn set_window_bounds_atomic(
    win: &WebviewWindow,
    x: i32,
    y: i32,
    w_px: i32,
    h_px: i32,
    moved: bool,
) -> Result<(), String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, SWP_NOACTIVATE, SWP_NOCOPYBITS, SWP_NOMOVE, SWP_NOOWNERZORDER, SWP_NOZORDER,
    };

    let hwnd = win.hwnd().map_err(|e| format!("获取窗口句柄失败: {e}"))?;
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOOWNERZORDER;
    if moved {
        flags |= SWP_NOCOPYBITS;
    } else {
        flags |= SWP_NOMOVE;
    }

    let ok = unsafe { SetWindowPos(hwnd.0, null_mut(), x, y, w_px, h_px, flags) };
    if ok == 0 {
        return Err("SetWindowPos 调整窗口尺寸失败".to_string());
    }
    Ok(())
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

    mark_programmatic_move(300);

    let scale = win.scale_factor().unwrap_or(1.0);
    let old_pos = win.outer_position().ok();
    let old_size = win.outer_size().ok();

    let new_w_px = (logical_width * scale).round() as i32;
    let new_h_px = (logical_height * scale).round() as i32;

    if let (Some(pos), Some(old_sz), Ok(Some(monitor))) =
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

        // Skip redundant OS resize if bounds are already identical
        if nx == pos.x
            && ny == pos.y
            && new_w_px == old_sz.width as i32
            && new_h_px == old_sz.height as i32
        {
            return Ok(());
        }

        #[cfg(target_os = "windows")]
        {
            return set_window_bounds_atomic(
                &win,
                nx,
                ny,
                new_w_px,
                new_h_px,
                nx != pos.x || ny != pos.y,
            );
        }

        #[cfg(not(target_os = "windows"))]
        {
            let growing_up = ny < pos.y;
            if growing_up {
                let _ = win.set_position(PhysicalPosition::new(nx, ny));
                win.set_size(LogicalSize::new(logical_width, logical_height))
                    .map_err(|e| format!("调整窗口尺寸失败: {e}"))?;
            } else {
                win.set_size(LogicalSize::new(logical_width, logical_height))
                    .map_err(|e| format!("调整窗口尺寸失败: {e}"))?;
                if nx != pos.x || ny != pos.y {
                    let _ = win.set_position(PhysicalPosition::new(nx, ny));
                }
            }
            return Ok(());
        }
    }

    win.set_size(LogicalSize::new(logical_width, logical_height))
        .map_err(|e| format!("调整窗口尺寸失败: {e}"))
}

/// Magnetically snap the floating player card to nearby monitor work-area edges
/// and return the collapsed anchor coordinates to persist.
pub fn snap_and_get_position(
    app: &AppHandle,
    enable_snap: bool,
    mini_mode: bool,
) -> Option<WindowPosition> {
    let win = app.get_webview_window("main")?;
    let scale = win.scale_factor().unwrap_or(1.0);
    let pos = win.outer_position().ok()?;
    let size = win.outer_size().ok()?;

    let mut nx = pos.x;
    let mut ny = pos.y;

    if let Ok(Some(monitor)) = win.current_monitor() {
        let area = monitor.work_area();
        let pad_px = (WINDOW_PAD * scale).round() as i32;
        let snap_px = (28.0 * scale).round() as i32;
        let dock_margin = (8.0 * scale).round() as i32;

        let area_left = area.position.x;
        let area_top = area.position.y;
        let area_right = area_left + area.size.width as i32;
        let area_bottom = area_top + area.size.height as i32;

        let w = size.width as i32;
        let h = size.height as i32;

        // Visual card bounds inset by transparent shadow padding
        let card_left = nx + pad_px;
        let card_right = nx + w - pad_px;
        let card_top = ny + pad_px;
        let card_bottom = ny + h - pad_px;

        if enable_snap {
            // Snap cleanly if near OR dragged slightly past any edge of the monitor work area
            if card_left <= area_left + snap_px {
                nx = area_left + dock_margin - pad_px;
            } else if card_right >= area_right - snap_px {
                nx = area_right - dock_margin - w + pad_px;
            }

            if card_top <= area_top + snap_px {
                ny = area_top + dock_margin - pad_px;
            } else if card_bottom >= area_bottom - snap_px {
                ny = area_bottom - dock_margin - h + pad_px;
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
            mark_programmatic_move(300);
            let _ = win.set_position(PhysicalPosition::new(nx, ny));
        }
    }

    read_collapsed_logical_position_at(&win, nx, ny, mini_mode)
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
    let pos = win.outer_position().ok()?;
    read_collapsed_logical_position_at(win, pos.x, pos.y, mini_mode)
}

fn read_collapsed_logical_position_at(
    win: &WebviewWindow,
    px_x: i32,
    px_y: i32,
    mini_mode: bool,
) -> Option<WindowPosition> {
    let scale = win.scale_factor().unwrap_or(1.0);
    let size = win.outer_size().ok()?;
    let (_, collapsed_h) = collapsed_size(mini_mode);
    let collapsed_h_px = (collapsed_h * scale).round() as i32;

    let mut y = px_y;
    if size.height as i32 > collapsed_h_px + 4 {
        if let Ok(Some(monitor)) = win.current_monitor() {
            let area = monitor.work_area();
            let area_mid_y = area.position.y + (area.size.height as i32 / 2);
            let win_bottom = px_y + size.height as i32;
            if win_bottom > area_mid_y {
                y = win_bottom - collapsed_h_px;
            }
        }
    }

    Some(WindowPosition {
        x: (px_x as f64 / scale).round() as i32,
        y: (y as f64 / scale).round() as i32,
    })
}

fn place_default_bottom_right(win: &WebviewWindow) {
    if let Ok(Some(monitor)) = win.primary_monitor().or_else(|_| win.current_monitor()) {
        let scale = monitor.scale_factor();
        let area = monitor.work_area();
        if let Ok(size) = win.outer_size() {
            let margin = (14.0 * scale).round() as i32;
            let x = area.position.x + area.size.width as i32 - size.width as i32 - margin;
            let y = area.position.y + area.size.height as i32 - size.height as i32 - margin;
            mark_programmatic_move(400);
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
            mark_programmatic_move(400);
            let _ = win.set_position(PhysicalPosition::new(nx, ny));
        }
    }
}
