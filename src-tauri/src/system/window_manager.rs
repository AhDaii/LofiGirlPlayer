use crate::config::{AppConfig, WindowPosition};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::window::Color;
use tauri::{
    AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, WebviewUrl, WebviewWindow,
    WebviewWindowBuilder,
};

/// Transparent outer margin around the floating card so subtle shadows never clip.
pub const WINDOW_PAD: f64 = 6.0;
pub const CARD_WIDTH: f64 = 308.0;
pub const CARD_HEIGHT: f64 = 68.0;
pub const CAPSULE_WIDTH: f64 = 224.0;
pub const CAPSULE_HEIGHT: f64 = 40.0;

/// Fixed canvas heights on Windows so opening/closing the channel drawer NEVER triggers `WM_SIZE`
/// or WebView2 DXGI swapchain reallocation (zero blank-frame flicker!).
/// Includes: card + optional 24px error bar + 244px max drawer + 12px outer pad.
pub const CARD_CANVAS_HEIGHT: f64 = 348.0;
/// Includes: 40px capsule + 6px gap + 244px max drawer + 12px outer pad.
pub const CAPSULE_CANVAS_HEIGHT: f64 = 302.0;

/// Timestamp (in epoch ms) until which `WindowEvent::Moved` events should be treated as
/// programmatic (resize / snap / initial placement) rather than user drags.
static PROGRAMMATIC_MOVE_UNTIL_MS: AtomicU64 = AtomicU64::new(0);

/// Tracks whether the visual player card sits at the bottom of the fixed canvas (`true` -> drawer unfolds upward)
/// or at the top of the fixed canvas (`false` -> drawer unfolds downward).
static ANCHOR_BOTTOM: AtomicBool = AtomicBool::new(true);

/// Tracks whether the channel drawer is currently open (unclipped).
static DRAWER_OPEN: AtomicBool = AtomicBool::new(false);

/// Tracks current collapsed visual card height (logical px, including 2*WINDOW_PAD and optional error bar).
static COLLAPSED_HEIGHT_BITS: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowAnchorState {
    pub fixed_canvas: bool,
    pub anchor_bottom: bool,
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

pub fn current_anchor_state() -> WindowAnchorState {
    WindowAnchorState {
        fixed_canvas: cfg!(target_os = "windows"),
        anchor_bottom: ANCHOR_BOTTOM.load(Ordering::Acquire),
    }
}

pub fn set_collapsed_logical_height(h: f64) {
    COLLAPSED_HEIGHT_BITS.store(h.to_bits(), Ordering::Release);
}

fn current_collapsed_logical_height(mini_mode: bool) -> f64 {
    let bits = COLLAPSED_HEIGHT_BITS.load(Ordering::Acquire);
    if bits != 0 {
        let v = f64::from_bits(bits);
        if v >= 40.0 && v <= 140.0 {
            return v;
        }
    }
    collapsed_size(mini_mode).1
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

pub fn canvas_size(mini_mode: bool) -> (f64, f64) {
    #[cfg(target_os = "windows")]
    {
        if mini_mode {
            (CAPSULE_WIDTH + WINDOW_PAD * 2.0, CAPSULE_CANVAS_HEIGHT)
        } else {
            (CARD_WIDTH + WINDOW_PAD * 2.0, CARD_CANVAS_HEIGHT)
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        collapsed_size(mini_mode)
    }
}

/// Apply or clear Win32 `SetWindowRgn` on the fixed-canvas floating window.
/// When `drawer_open == false`, clips hit-testing & presentation strictly to the collapsed card rect
/// so every transparent pixel outside the card is 100% OS-level click-through with ZERO `WM_SIZE`!
#[cfg(target_os = "windows")]
pub fn apply_windows_region(win: &WebviewWindow, drawer_open: bool, mini_mode: bool) {
    use std::ptr::null_mut;
    use windows_sys::Win32::Graphics::Gdi::{CreateRectRgn, DeleteObject, SetWindowRgn};

    let Ok(hwnd) = win.hwnd() else {
        return;
    };

    if drawer_open {
        unsafe {
            // Unclip to full pre-allocated fixed canvas — instant (<0.05ms), zero swapchain rebuild!
            let _ = SetWindowRgn(hwnd.0, null_mut(), 1);
        }
        return;
    }

    let Ok(size) = win.outer_size() else {
        return;
    };
    let scale = win.scale_factor().unwrap_or(1.0);
    let w_px = size.width as i32;
    let h_px = size.height as i32;
    let card_h_px = (current_collapsed_logical_height(mini_mode) * scale)
        .ceil()
        .clamp(40.0, h_px as f64) as i32;

    let (top, bottom) = if ANCHOR_BOTTOM.load(Ordering::Acquire) {
        ((h_px - card_h_px).max(0), h_px)
    } else {
        (0, card_h_px.min(h_px))
    };

    unsafe {
        let rgn = CreateRectRgn(0, top, w_px, bottom);
        if !rgn.is_null() {
            // Note: on success Windows takes ownership of `rgn`; only delete on failure!
            if SetWindowRgn(hwnd.0, rgn, 1) == 0 {
                DeleteObject(rgn);
            }
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn apply_windows_region(_win: &WebviewWindow, _drawer_open: bool, _mini_mode: bool) {}

/// Update drawer clip state on Windows (zero resize, zero flicker!).
pub fn set_drawer_open_region(
    app: &AppHandle,
    open: bool,
    collapsed_logical_h: Option<f64>,
    mini_mode: bool,
) {
    DRAWER_OPEN.store(open, Ordering::Release);
    if let Some(h) = collapsed_logical_h {
        set_collapsed_logical_height(h);
    }
    if let Some(win) = app.get_webview_window("main") {
        apply_windows_region(&win, open, mini_mode);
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
    let (collapsed_w, collapsed_h) = collapsed_size(config.mini_mode);
    set_collapsed_logical_height(collapsed_h);
    let (win_w, win_h) = canvas_size(config.mini_mode);

    let win = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("Lofi Girl Player")
        .inner_size(win_w, win_h)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .background_color(Color(0, 0, 0, 0))
        .shadow(false)
        .always_on_top(config.always_on_top)
        .skip_taskbar(true)
        .visible(false)
        .build()
        .map_err(|e| format!("创建悬浮窗失败: {e}"))?;

    if let Some(saved_card_pos) = &config.window_position {
        place_at_saved_card_position(&win, saved_card_pos, collapsed_w, collapsed_h, win_h);
    } else {
        place_default_bottom_right(&win, collapsed_h, win_h);
    }

    // Clip to collapsed card BEFORE showing; App.svelte calls show() once anchor & state hydrate (zero flash!)
    apply_windows_region(&win, false, config.mini_mode);
    Ok(())
}

/// Hide the floating player window, optionally destroying its WebView to free ~80-150MB RAM.
/// Returns the collapsed visual card's top-left logical position.
pub fn hide_main_window(
    app: &AppHandle,
    destroy_webview: bool,
    mini_mode: bool,
) -> Option<WindowPosition> {
    let win = app.get_webview_window("main")?;
    let saved_pos = read_visual_card_logical_position(&win, mini_mode);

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

/// Determine whether expanding a drawer of `extra_logical_height` should open upward.
pub fn should_open_drawer_upward(app: &AppHandle, extra_logical_height: f64) -> bool {
    #[cfg(target_os = "windows")]
    {
        let _ = (app, extra_logical_height);
        return ANCHOR_BOTTOM.load(Ordering::Acquire);
    }

    #[cfg(not(target_os = "windows"))]
    {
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
}

/// Resize floating window when switching Mini Capsule <-> Full Card mode (or on non-Windows drawer toggle).
pub fn switch_mode_window_size(app: &AppHandle, mini_mode: bool) -> Result<(), String> {
    let Some(win) = app.get_webview_window("main") else {
        return Ok(());
    };

    DRAWER_OPEN.store(false, Ordering::Release);
    let (_, new_collapsed_h) = collapsed_size(mini_mode);
    set_collapsed_logical_height(new_collapsed_h);
    let (new_w, new_h) = canvas_size(mini_mode);

    let anchor_bottom = ANCHOR_BOTTOM.load(Ordering::Acquire);
    resize_main_window(app, new_w, new_h, anchor_bottom)?;
    apply_windows_region(&win, false, mini_mode);
    Ok(())
}

/// Dynamically resize floating player window (used on macOS/Linux for drawer, and on Windows only for mode switch).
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
        #[allow(unused_mut)]
        let mut ny = if anchor_bottom {
            pos.y + (old_sz.height as i32 - new_h_px)
        } else {
            pos.y
        };

        // Keep visual card inside monitor horizontally; vertically allow off-screen clipped canvas headroom on Windows
        if nx + new_w_px > area_right {
            nx = (area_right - new_w_px).max(area_left);
        }
        if nx < area_left {
            nx = area_left;
        }
        #[cfg(not(target_os = "windows"))]
        {
            if ny + new_h_px > area_bottom {
                ny = (area_bottom - new_h_px).max(area_top);
            }
            if ny < area_top {
                ny = area_top;
            }
        }
        #[cfg(target_os = "windows")]
        {
            let _ = (area_top, area_bottom);
        }

        if nx == pos.x
            && ny == pos.y
            && new_w_px == old_sz.width as i32
            && new_h_px == old_sz.height as i32
        {
            return Ok(());
        }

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

    win.set_size(LogicalSize::new(logical_width, logical_height))
        .map_err(|e| format!("调整窗口尺寸失败: {e}"))
}

/// Magnetically snap the **visual card** (not the invisible clipped canvas!) to nearby monitor
/// work-area edges, update top/bottom drawer anchor when crossing monitor halves on Windows,
/// and return the visual card's collapsed logical coordinates to persist.
pub fn snap_and_get_position(
    app: &AppHandle,
    enable_snap: bool,
    mini_mode: bool,
) -> Option<WindowPosition> {
    let win = app.get_webview_window("main")?;
    let scale = win.scale_factor().unwrap_or(1.0);
    let pos = win.outer_position().ok()?;
    let size = win.outer_size().ok()?;

    let w_px = size.width as i32;
    let h_px = size.height as i32;
    let card_h_px = (current_collapsed_logical_height(mini_mode) * scale).round() as i32;
    let pad_px = (WINDOW_PAD * scale).round() as i32;

    let is_bottom_anchored = cfg!(target_os = "windows") && ANCHOR_BOTTOM.load(Ordering::Acquire);
    let card_offset_y = if is_bottom_anchored {
        (h_px - card_h_px).max(0)
    } else {
        0
    };

    // Current visual card outer box (including WINDOW_PAD on all 4 sides)
    let mut card_box_x = pos.x;
    let mut card_box_y = pos.y + card_offset_y;

    let mut desired_anchor_bottom = ANCHOR_BOTTOM.load(Ordering::Acquire);

    if let Ok(Some(monitor)) = win.current_monitor() {
        let area = monitor.work_area();
        let snap_px = (28.0 * scale).round() as i32;
        let dock_margin = (8.0 * scale).round() as i32;

        let area_left = area.position.x;
        let area_top = area.position.y;
        let area_right = area_left + area.size.width as i32;
        let area_bottom = area_top + area.size.height as i32;

        let vis_left = card_box_x + pad_px;
        let vis_right = card_box_x + w_px - pad_px;
        let vis_top = card_box_y + pad_px;
        let vis_bottom = card_box_y + card_h_px - pad_px;

        if enable_snap {
            if vis_left <= area_left + snap_px {
                card_box_x = area_left + dock_margin - pad_px;
            } else if vis_right >= area_right - snap_px {
                card_box_x = area_right - dock_margin - w_px + pad_px;
            }

            if vis_top <= area_top + snap_px {
                card_box_y = area_top + dock_margin - pad_px;
            } else if vis_bottom >= area_bottom - snap_px {
                card_box_y = area_bottom - dock_margin - card_h_px + pad_px;
            }
        }

        // Clamp visual card strictly inside monitor work area so it never gets lost off-screen
        let min_x = area_left - pad_px;
        let max_x = (area_right - w_px + pad_px).max(min_x);
        let min_y = area_top - pad_px;
        let max_y = (area_bottom - card_h_px + pad_px).max(min_y);
        card_box_x = card_box_x.clamp(min_x, max_x);
        card_box_y = card_box_y.clamp(min_y, max_y);

        // Decide optimal drawer direction for this visual position (only switch anchor while closed)
        #[cfg(target_os = "windows")]
        if !DRAWER_OPEN.load(Ordering::Acquire) {
            let space_below = area_bottom - (card_box_y + card_h_px);
            let space_above = card_box_y - area_top;
            let needed_px = (255.0 * scale).round() as i32;
            desired_anchor_bottom = space_below < needed_px && space_above > space_below;
        }
    }

    let anchor_changed =
        cfg!(target_os = "windows") && desired_anchor_bottom != ANCHOR_BOTTOM.load(Ordering::Acquire);
    if anchor_changed {
        ANCHOR_BOTTOM.store(desired_anchor_bottom, Ordering::Release);
    }

    let new_card_offset_y = if cfg!(target_os = "windows") && desired_anchor_bottom {
        (h_px - card_h_px).max(0)
    } else {
        0
    };

    let target_win_x = card_box_x;
    let target_win_y = card_box_y - new_card_offset_y;

    if target_win_x != pos.x || target_win_y != pos.y || anchor_changed {
        mark_programmatic_move(320);
        if anchor_changed {
            let _ = app.emit("window-anchor-changed", current_anchor_state());
        }
        let _ = win.set_position(PhysicalPosition::new(target_win_x, target_win_y));
        if anchor_changed {
            apply_windows_region(&win, DRAWER_OPEN.load(Ordering::Acquire), mini_mode);
        }
    }

    Some(WindowPosition {
        x: (card_box_x as f64 / scale).round() as i32,
        y: (card_box_y as f64 / scale).round() as i32,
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
        let _ = win.destroy();
    }
}

fn read_visual_card_logical_position(win: &WebviewWindow, mini_mode: bool) -> Option<WindowPosition> {
    let scale = win.scale_factor().unwrap_or(1.0);
    let pos = win.outer_position().ok()?;
    let size = win.outer_size().ok()?;
    let card_h_px = (current_collapsed_logical_height(mini_mode) * scale).round() as i32;

    let offset_y = if cfg!(target_os = "windows") && ANCHOR_BOTTOM.load(Ordering::Acquire) {
        (size.height as i32 - card_h_px).max(0)
    } else {
        0
    };

    Some(WindowPosition {
        x: (pos.x as f64 / scale).round() as i32,
        y: ((pos.y + offset_y) as f64 / scale).round() as i32,
    })
}

fn place_default_bottom_right(win: &WebviewWindow, collapsed_h: f64, win_h: f64) {
    ANCHOR_BOTTOM.store(true, Ordering::Release);
    if let Ok(Some(monitor)) = win.primary_monitor().or_else(|_| win.current_monitor()) {
        let scale = monitor.scale_factor();
        let area = monitor.work_area();
        if let Ok(size) = win.outer_size() {
            let margin = (10.0 * scale).round() as i32;
            let card_h_px = (collapsed_h * scale).round() as i32;
            let win_h_px = (win_h * scale).round() as i32;
            let card_x = area.position.x + area.size.width as i32 - size.width as i32 - margin;
            let card_y = area.position.y + area.size.height as i32 - card_h_px - margin;
            let offset_y = if cfg!(target_os = "windows") {
                (win_h_px - card_h_px).max(0)
            } else {
                0
            };
            mark_programmatic_move(400);
            let _ = win.set_position(PhysicalPosition::new(
                card_x.max(area.position.x),
                card_y - offset_y,
            ));
        }
    }
}

fn place_at_saved_card_position(
    win: &WebviewWindow,
    saved: &WindowPosition,
    collapsed_w: f64,
    collapsed_h: f64,
    win_h: f64,
) {
    let scale = win.scale_factor().unwrap_or(1.0);
    let mut card_x = (saved.x as f64 * scale).round() as i32;
    let mut card_y = (saved.y as f64 * scale).round() as i32;
    let card_w_px = (collapsed_w * scale).round() as i32;
    let card_h_px = (collapsed_h * scale).round() as i32;
    let win_h_px = (win_h * scale).round() as i32;

    let mut anchor_bottom = true;
    if let Ok(Some(monitor)) = win.primary_monitor().or_else(|_| win.current_monitor()) {
        let area = monitor.work_area();
        let area_left = area.position.x;
        let area_top = area.position.y;
        let area_right = area_left + area.size.width as i32;
        let area_bottom = area_top + area.size.height as i32;

        card_x = card_x.clamp(area_left, (area_right - card_w_px).max(area_left));
        card_y = card_y.clamp(area_top, (area_bottom - card_h_px).max(area_top));

        let space_below = area_bottom - (card_y + card_h_px);
        let space_above = card_y - area_top;
        let needed_px = (255.0 * scale).round() as i32;
        anchor_bottom = space_below < needed_px && space_above > space_below;
    }

    ANCHOR_BOTTOM.store(anchor_bottom, Ordering::Release);
    let offset_y = if cfg!(target_os = "windows") && anchor_bottom {
        (win_h_px - card_h_px).max(0)
    } else {
        0
    };

    mark_programmatic_move(400);
    let _ = win.set_position(PhysicalPosition::new(card_x, card_y - offset_y));
}
