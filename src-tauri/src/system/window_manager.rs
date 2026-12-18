use crate::config::{AppConfig, WindowPosition};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tauri::window::Color;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

/// Transparent outer margin around floating windows so soft shadows never clip.
pub const WINDOW_PAD: f64 = 6.0;
pub const CARD_WIDTH: f64 = 308.0;
pub const CARD_HEIGHT: f64 = 68.0;
pub const CAPSULE_WIDTH: f64 = 224.0;
pub const CAPSULE_HEIGHT: f64 = 40.0;

/// Visual gap (logical px) between the floating player card/capsule and the channel popover.
const DRAWER_VISUAL_GAP: f64 = 4.0;

/// Destroy hidden channel drawer WebView after 45s idle to reclaim renderer memory automatically.
const DRAWER_IDLE_DESTROY_SECS: u64 = 45;

/// Timestamp (in epoch ms) until which `WindowEvent::Moved` events should be treated as
/// programmatic (resize / snap / initial placement) rather than user drags.
static PROGRAMMATIC_MOVE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

static DRAWER_OPEN: AtomicBool = AtomicBool::new(false);
static DRAWER_UPWARD: AtomicBool = AtomicBool::new(false);
static DRAWER_MINI: AtomicBool = AtomicBool::new(false);
static DRAWER_READY: AtomicBool = AtomicBool::new(false);
static DRAWER_IDLE_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DrawerStatePayload {
    pub open: bool,
    pub upward: bool,
    pub mini_mode: bool,
}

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

pub fn is_drawer_open() -> bool {
    DRAWER_OPEN.load(Ordering::Acquire)
}

pub fn current_drawer_state() -> DrawerStatePayload {
    DrawerStatePayload {
        open: DRAWER_OPEN.load(Ordering::Acquire),
        upward: DRAWER_UPWARD.load(Ordering::Acquire),
        mini_mode: DRAWER_MINI.load(Ordering::Acquire),
    }
}

fn emit_drawer_state(app: &AppHandle) {
    let _ = app.emit("drawer-state", current_drawer_state());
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

pub fn player_window_size(mini_mode: bool) -> (f64, f64) {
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
    DRAWER_OPEN.store(false, Ordering::Release);
    let (win_w, win_h) = player_window_size(config.mini_mode);

    let win = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Lofi Girl Player")
        .inner_size(win_w, win_h)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .decorations(false)
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .shadow(false)
        .always_on_top(config.always_on_top)
        .skip_taskbar(true)
        .visible(false)
        .build()
        .map_err(|e| format!("创建悬浮窗失败: {e}"))?;

    if let Some(saved_pos) = &config.window_position {
        place_at_saved_position(&win, saved_pos, win_w, win_h);
    } else {
        place_default_bottom_right(&win, win_w, win_h);
    }

    Ok(())
}

/// Hide the floating player window (and destroy any drawer WebView to guarantee 0-WebView tray mode).
pub fn hide_main_window(
    app: &AppHandle,
    destroy_webview: bool,
) -> Option<WindowPosition> {
    destroy_drawer_window(app);

    let win = app.get_webview_window("main")?;
    let saved_pos = read_logical_position(&win);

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

/// Resize floating player window ONLY when switching Mini Capsule <-> Full Card mode.
/// Never called when opening/closing the channel list, guaranteeing zero flicker on `main`!
pub fn switch_mode_window_size(app: &AppHandle, mini_mode: bool) -> Result<(), String> {
    hide_drawer_immediately(app);

    let Some(win) = app.get_webview_window("main") else {
        return Ok(());
    };

    let (new_w, new_h) = player_window_size(mini_mode);
    mark_programmatic_move(350);

    let scale = win.scale_factor().unwrap_or(1.0);
    let old_pos = win.outer_position().ok();
    let old_size = win.outer_size().ok();

    let new_w_px = (new_w * scale).round() as i32;
    let new_h_px = (new_h * scale).round() as i32;

    if let (Some(pos), Some(old_sz), Ok(Some(monitor))) =
        (old_pos, old_size, win.current_monitor())
    {
        let area = monitor.work_area();
        let pad_px = (WINDOW_PAD * scale).round() as i32;
        let area_left = area.position.x - pad_px;
        let area_top = area.position.y - pad_px;
        let area_right = area.position.x + area.size.width as i32 + pad_px;
        let area_bottom = area.position.y + area.size.height as i32 + pad_px;

        // Keep bottom edge anchored if near bottom half, else keep top edge anchored
        let near_bottom = (pos.y + old_sz.height as i32 / 2) > (area.position.y + area.size.height as i32 / 2);
        let near_right = (pos.x + old_sz.width as i32 / 2) > (area.position.x + area.size.width as i32 / 2);

        let mut nx = if near_right {
            pos.x + (old_sz.width as i32 - new_w_px)
        } else {
            pos.x
        };
        let mut ny = if near_bottom {
            pos.y + (old_sz.height as i32 - new_h_px)
        } else {
            pos.y
        };

        nx = nx.clamp(area_left, (area_right - new_w_px).max(area_left));
        ny = ny.clamp(area_top, (area_bottom - new_h_px).max(area_top));

        win.set_size(LogicalSize::new(new_w, new_h))
            .map_err(|e| format!("调整窗口尺寸失败: {e}"))?;
        if nx != pos.x || ny != pos.y {
            let _ = win.set_position(PhysicalPosition::new(nx, ny));
        }
        return Ok(());
    }

    win.set_size(LogicalSize::new(new_w, new_h))
        .map_err(|e| format!("调整窗口尺寸失败: {e}"))
}

/// Magnetically snap the floating card/capsule to nearby monitor work-area edges and
/// return the logical coordinates to persist.
pub fn snap_and_get_position(app: &AppHandle, enable_snap: bool) -> Option<WindowPosition> {
    let win = app.get_webview_window("main")?;
    let scale = win.scale_factor().unwrap_or(1.0);
    let pos = win.outer_position().ok()?;
    let size = win.outer_size().ok()?;

    let w_px = size.width as i32;
    let h_px = size.height as i32;
    let pad_px = (WINDOW_PAD * scale).round() as i32;

    let mut target_x = pos.x;
    let mut target_y = pos.y;

    if let Ok(Some(monitor)) = win.current_monitor() {
        let area = monitor.work_area();
        let snap_px = (28.0 * scale).round() as i32;
        let dock_margin = (8.0 * scale).round() as i32;

        let area_left = area.position.x;
        let area_top = area.position.y;
        let area_right = area_left + area.size.width as i32;
        let area_bottom = area_top + area.size.height as i32;

        let vis_left = target_x + pad_px;
        let vis_right = target_x + w_px - pad_px;
        let vis_top = target_y + pad_px;
        let vis_bottom = target_y + h_px - pad_px;

        if enable_snap {
            if vis_left <= area_left + snap_px {
                target_x = area_left + dock_margin - pad_px;
            } else if vis_right >= area_right - snap_px {
                target_x = area_right - dock_margin - w_px + pad_px;
            }

            if vis_top <= area_top + snap_px {
                target_y = area_top + dock_margin - pad_px;
            } else if vis_bottom >= area_bottom - snap_px {
                target_y = area_bottom - dock_margin - h_px + pad_px;
            }
        }

        // Clamp strictly inside monitor work area so card can never be lost off-screen
        let min_x = area_left - pad_px;
        let max_x = (area_right - w_px + pad_px).max(min_x);
        let min_y = area_top - pad_px;
        let max_y = (area_bottom - h_px + pad_px).max(min_y);
        target_x = target_x.clamp(min_x, max_x);
        target_y = target_y.clamp(min_y, max_y);
    }

    if target_x != pos.x || target_y != pos.y {
        mark_programmatic_move(300);
        let _ = win.set_position(PhysicalPosition::new(target_x, target_y));
    }

    Some(WindowPosition {
        x: (target_x as f64 / scale).round() as i32,
        y: (target_y as f64 / scale).round() as i32,
    })
}

// =========================================================================
// DEDICATED ZERO-FLICKER CHANNEL POPOVER WINDOW (`drawer`)
// Pure DWM transparent frameless window — NEVER calls SetWindowRgn and NEVER resizes `main`!
// =========================================================================

fn compute_drawer_geometry(
    main_win: &WebviewWindow,
    mini_mode: bool,
    channel_count: usize,
    has_error: bool,
) -> Option<(f64, f64, PhysicalPosition<i32>, bool)> {
    let scale = main_win.scale_factor().unwrap_or(1.0);
    let main_pos = main_win.outer_position().ok()?;
    let main_size = main_win.outer_size().ok()?;

    let inner_w = if mini_mode { CAPSULE_WIDTH } else { CARD_WIDTH };
    let rows = channel_count.clamp(1, 6);
    let list_pad = if mini_mode { 8.0 } else { 10.0 };
    let list_h = ((rows as f64) * 31.0 + (rows.saturating_sub(1) as f64) * 2.0 + list_pad).min(206.0);
    let err_h = if has_error { 24.0 } else { 0.0 };
    // 28px header + list + optional 24px error bar + 2px top/bottom hairline border
    let inner_h = 28.0 + list_h + err_h + 2.0;

    let drawer_w = inner_w + WINDOW_PAD * 2.0;
    let drawer_h = inner_h + WINDOW_PAD * 2.0;
    let drawer_w_px = (drawer_w * scale).round() as i32;
    let drawer_h_px = (drawer_h * scale).round() as i32;
    let pad_px = (WINDOW_PAD * scale).round() as i32;
    let overlap_px = ((WINDOW_PAD * 2.0 - DRAWER_VISUAL_GAP) * scale).round() as i32;

    let mut upward = false;
    let mut x = main_pos.x;
    let mut y = main_pos.y + main_size.height as i32 - overlap_px;

    if let Ok(Some(monitor)) = main_win.current_monitor() {
        let area = monitor.work_area();
        let area_left = area.position.x;
        let area_top = area.position.y;
        let area_right = area_left + area.size.width as i32;
        let area_bottom = area_top + area.size.height as i32;

        let space_below = area_bottom - (main_pos.y + main_size.height as i32 - pad_px);
        let space_above = (main_pos.y + pad_px) - area_top;
        let needed_px = ((inner_h + DRAWER_VISUAL_GAP + 4.0) * scale).round() as i32;

        upward = space_below < needed_px && space_above > space_below;
        y = if upward {
            main_pos.y - drawer_h_px + overlap_px
        } else {
            main_pos.y + main_size.height as i32 - overlap_px
        };

        let min_x = area_left - pad_px;
        let max_x = (area_right - drawer_w_px + pad_px).max(min_x);
        let min_y = area_top - pad_px;
        let max_y = (area_bottom - drawer_h_px + pad_px).max(min_y);
        x = x.clamp(min_x, max_x);
        y = y.clamp(min_y, max_y);
    }

    Some((drawer_w, drawer_h, PhysicalPosition::new(x, y), upward))
}

pub fn open_drawer_window(
    app: &AppHandle,
    config: &AppConfig,
    channel_count: usize,
    has_error: bool,
) -> Result<(), String> {
    let Some(main_win) = app.get_webview_window("main") else {
        return Ok(());
    };
    let Some((drawer_w, drawer_h, pos, upward)) =
        compute_drawer_geometry(&main_win, config.mini_mode, channel_count, has_error)
    else {
        return Ok(());
    };

    // Cancel any pending idle destroy timer
    DRAWER_IDLE_SEQ.fetch_add(1, Ordering::AcqRel);
    DRAWER_OPEN.store(true, Ordering::Release);
    DRAWER_UPWARD.store(upward, Ordering::Release);
    DRAWER_MINI.store(config.mini_mode, Ordering::Release);

    if let Some(drawer) = app.get_webview_window("drawer") {
        let _ = drawer.set_always_on_top(config.always_on_top);
        let _ = drawer.set_size(LogicalSize::new(drawer_w, drawer_h));
        let _ = drawer.set_position(pos);
        if DRAWER_READY.load(Ordering::Acquire) {
            let _ = drawer.show();
            let _ = drawer.set_focus();
        }
        emit_drawer_state(app);
        return Ok(());
    }

    DRAWER_READY.store(false, Ordering::Release);
    let drawer = WebviewWindowBuilder::new(app, "drawer", WebviewUrl::App("drawer.html".into()))
        .title("Lofi Girl Channels")
        .inner_size(drawer_w, drawer_h)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
        .decorations(false)
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .shadow(false)
        .always_on_top(config.always_on_top)
        .skip_taskbar(true)
        .visible(false)
        .build()
        .map_err(|e| format!("创建频道列表浮窗失败: {e}"))?;

    let _ = drawer.set_position(pos);
    emit_drawer_state(app);
    Ok(())
}

/// Called by `DrawerApp.svelte` once mounted, hydrated, and scrolled so first reveal has zero flash.
pub fn mark_drawer_ready(app: &AppHandle) {
    DRAWER_READY.store(true, Ordering::Release);
    if DRAWER_OPEN.load(Ordering::Acquire) {
        if let Some(drawer) = app.get_webview_window("drawer") {
            let _ = drawer.show();
            let _ = drawer.set_focus();
        }
    }
}

/// Smoothly trigger glide-out close animation, then hide (with safety fallback).
pub fn request_close_drawer(app: &AppHandle) {
    if !DRAWER_OPEN.swap(false, Ordering::AcqRel) {
        return;
    }
    emit_drawer_state(app);

    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_millis(190)).await;
        if !DRAWER_OPEN.load(Ordering::Acquire) {
            commit_hide_drawer(&app_clone);
        }
    });
}

/// Called by `DrawerApp.svelte` after its 135ms fade-out completes (or by safety fallback).
pub fn commit_hide_drawer(app: &AppHandle) {
    if DRAWER_OPEN.load(Ordering::Acquire) {
        return;
    }
    if let Some(drawer) = app.get_webview_window("drawer") {
        let _ = drawer.hide();
    }
    schedule_drawer_idle_destroy(app);
}

/// Immediately hide drawer (used when dragging `main` or switching modes).
pub fn hide_drawer_immediately(app: &AppHandle) {
    let was_open = DRAWER_OPEN.swap(false, Ordering::AcqRel);
    if let Some(drawer) = app.get_webview_window("drawer") {
        let _ = drawer.hide();
        schedule_drawer_idle_destroy(app);
    }
    if was_open {
        emit_drawer_state(app);
    }
}

/// Immediately destroy the drawer WebView to reclaim renderer RAM (e.g. hide-to-tray or idle).
pub fn destroy_drawer_window(app: &AppHandle) {
    DRAWER_IDLE_SEQ.fetch_add(1, Ordering::AcqRel);
    let was_open = DRAWER_OPEN.swap(false, Ordering::AcqRel);
    DRAWER_READY.store(false, Ordering::Release);
    if let Some(drawer) = app.get_webview_window("drawer") {
        let _ = drawer.destroy();
    }
    if was_open {
        emit_drawer_state(app);
    }
}

fn schedule_drawer_idle_destroy(app: &AppHandle) {
    let seq = DRAWER_IDLE_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    let app_clone = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(Duration::from_secs(DRAWER_IDLE_DESTROY_SECS)).await;
        if DRAWER_IDLE_SEQ.load(Ordering::Acquire) == seq && !DRAWER_OPEN.load(Ordering::Acquire) {
            DRAWER_READY.store(false, Ordering::Release);
            if let Some(drawer) = app_clone.get_webview_window("drawer") {
                let _ = drawer.destroy();
            }
        }
    });
}

/// Keep drawer height/position synced if channel list count or error strip changes while open.
pub fn reposition_drawer_if_open(
    app: &AppHandle,
    mini_mode: bool,
    channel_count: usize,
    has_error: bool,
) {
    if !DRAWER_OPEN.load(Ordering::Acquire) {
        return;
    }
    let (Some(main_win), Some(drawer)) = (
        app.get_webview_window("main"),
        app.get_webview_window("drawer"),
    ) else {
        return;
    };
    if let Some((drawer_w, drawer_h, pos, upward)) =
        compute_drawer_geometry(&main_win, mini_mode, channel_count, has_error)
    {
        let prev_upward = DRAWER_UPWARD.swap(upward, Ordering::AcqRel);
        let _ = drawer.set_size(LogicalSize::new(drawer_w, drawer_h));
        let _ = drawer.set_position(pos);
        if prev_upward != upward {
            emit_drawer_state(app);
        }
    }
}

pub fn sync_drawer_always_on_top(app: &AppHandle, always_on_top: bool) {
    if let Some(drawer) = app.get_webview_window("drawer") {
        let _ = drawer.set_always_on_top(always_on_top);
    }
}

/// Open the independent lightweight Settings window (destroys its WebView upon close to free memory).
pub fn open_settings_window(app: &AppHandle) -> Result<(), String> {
    hide_drawer_immediately(app);

    if let Some(win) = app.get_webview_window("settings") {
        let _ = win.unminimize();
        let _ = win.show();
        let _ = win.set_focus();
        return Ok(());
    }

    let _win = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("settings.html".into()))
        .title("Lofi Girl Player — 设置")
        .inner_size(470.0, 576.0)
        .resizable(false)
        .minimizable(false)
        .maximizable(false)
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
        let _ = win.destroy();
    }
}

fn read_logical_position(win: &WebviewWindow) -> Option<WindowPosition> {
    let scale = win.scale_factor().unwrap_or(1.0);
    let pos = win.outer_position().ok()?;
    Some(WindowPosition {
        x: (pos.x as f64 / scale).round() as i32,
        y: (pos.y as f64 / scale).round() as i32,
    })
}

fn place_default_bottom_right(win: &WebviewWindow, win_w: f64, win_h: f64) {
    if let Ok(Some(monitor)) = win.primary_monitor().or_else(|_| win.current_monitor()) {
        let scale = monitor.scale_factor();
        let area = monitor.work_area();
        let margin = (10.0 * scale).round() as i32;
        let w_px = (win_w * scale).round() as i32;
        let h_px = (win_h * scale).round() as i32;
        let x = area.position.x + area.size.width as i32 - w_px - margin;
        let y = area.position.y + area.size.height as i32 - h_px - margin;
        mark_programmatic_move(400);
        let _ = win.set_position(PhysicalPosition::new(
            x.max(area.position.x),
            y.max(area.position.y),
        ));
    }
}

fn place_at_saved_position(win: &WebviewWindow, saved: &WindowPosition, win_w: f64, win_h: f64) {
    let scale = win.scale_factor().unwrap_or(1.0);
    let mut x = (saved.x as f64 * scale).round() as i32;
    let mut y = (saved.y as f64 * scale).round() as i32;
    let w_px = (win_w * scale).round() as i32;
    let h_px = (win_h * scale).round() as i32;
    let pad_px = (WINDOW_PAD * scale).round() as i32;

    if let Ok(Some(monitor)) = win.primary_monitor().or_else(|_| win.current_monitor()) {
        let area = monitor.work_area();
        let min_x = area.position.x - pad_px;
        let max_x = (area.position.x + area.size.width as i32 - w_px + pad_px).max(min_x);
        let min_y = area.position.y - pad_px;
        let max_y = (area.position.y + area.size.height as i32 - h_px + pad_px).max(min_y);
        x = x.clamp(min_x, max_x);
        y = y.clamp(min_y, max_y);
    }

    mark_programmatic_move(400);
    let _ = win.set_position(PhysicalPosition::new(x, y));
}
