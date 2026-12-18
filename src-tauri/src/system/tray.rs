use crate::audio::PlaybackStatus;
use crate::youtube::Channel;
use tauri::image::Image;
use tauri::menu::{Menu, MenuBuilder, MenuItem, PredefinedMenuItem, SubmenuBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Wry};

pub const TRAY_ID: &str = "lofi-tray";

static TRAY_ICON_PNG: &[u8] = include_bytes!("../../icons/32x32.png");

pub fn setup_tray(
    app: &AppHandle,
    channels: &[Channel],
    current_id: Option<&str>,
    status: &PlaybackStatus,
    window_visible: bool,
    mini_mode: bool,
    on_menu_id: impl Fn(&AppHandle, String) + Send + Sync + 'static,
    on_left_click: impl Fn(&AppHandle) + Send + Sync + 'static,
) -> Result<TrayIcon<Wry>, String> {
    let icon = Image::from_bytes(TRAY_ICON_PNG).map_err(|e| format!("加载托盘图标失败: {e}"))?;
    let menu = build_tray_menu(
        app,
        channels,
        current_id,
        status,
        window_visible,
        mini_mode,
        None,
    )?;

    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("Lofi Girl Player")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(move |app, event| {
            on_menu_id(app, event.id.as_ref().to_string());
        })
        .on_tray_icon_event(move |tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                on_left_click(tray.app_handle());
            }
        })
        .build(app)
        .map_err(|e| format!("创建系统托盘失败: {e}"))
}

pub fn refresh_tray(
    app: &AppHandle,
    channels: &[Channel],
    current_id: Option<&str>,
    status: &PlaybackStatus,
    window_visible: bool,
    mini_mode: bool,
    available_update: Option<&str>,
) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };

    let current_title = current_id
        .and_then(|id| channels.iter().find(|c| c.id == id))
        .map(|c| c.title.as_str())
        .unwrap_or("Lofi Girl Player");

    let status_label = match status {
        PlaybackStatus::Playing => "正在播放",
        PlaybackStatus::Buffering => "缓冲中",
        PlaybackStatus::Paused => "已暂停",
        PlaybackStatus::Error => "连接异常",
        PlaybackStatus::Stopped => "已停止",
    };

    let _ = tray.set_tooltip(Some(format!("Lofi Girl — {current_title} ({status_label})")));

    if let Ok(menu) = build_tray_menu(
        app,
        channels,
        current_id,
        status,
        window_visible,
        mini_mode,
        available_update,
    ) {
        let _ = tray.set_menu(Some(menu));
    }
}

fn build_tray_menu(
    app: &AppHandle,
    channels: &[Channel],
    current_id: Option<&str>,
    status: &PlaybackStatus,
    window_visible: bool,
    mini_mode: bool,
    available_update: Option<&str>,
) -> Result<Menu<Wry>, String> {
    let current_title = current_id
        .and_then(|id| channels.iter().find(|c| c.id == id))
        .map(|c| format!("♪ {}", truncate_label(&c.title, 28)))
        .unwrap_or_else(|| "♪ Lofi Girl Radio".to_string());

    let play_label = match status {
        PlaybackStatus::Playing | PlaybackStatus::Buffering => "暂停播放",
        _ => "开始播放",
    };

    let toggle_win_label = if window_visible {
        "隐藏悬浮窗（极省内存后台）"
    } else {
        "显示悬浮窗"
    };

    let mode_label = if mini_mode {
        "切换为完整微卡"
    } else {
        "切换为迷你胶囊"
    };

    let mut ch_sub = SubmenuBuilder::new(app, "快速切台");
    for ch in channels.iter().take(12) {
        let prefix = if current_id == Some(ch.id.as_str()) {
            "● "
        } else {
            "   "
        };
        let label = format!("{prefix}{}", truncate_label(&ch.title, 30));
        let item = MenuItem::with_id(app, format!("ch:{}", ch.id), label, true, None::<&str>)
            .map_err(|e| e.to_string())?;
        ch_sub = ch_sub.item(&item);
    }
    let ch_submenu = ch_sub.build().map_err(|e| e.to_string())?;

    let header_item = MenuItem::with_id(app, "noop", current_title, false, None::<&str>)
        .map_err(|e| e.to_string())?;
    let play_item = MenuItem::with_id(app, "toggle_play", play_label, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let next_item = MenuItem::with_id(app, "next_ch", "下一频道", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let prev_item = MenuItem::with_id(app, "prev_ch", "上一频道", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let rand_item = MenuItem::with_id(app, "random_ch", "随机电台", true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let show_item =
        MenuItem::with_id(app, "toggle_window", toggle_win_label, true, None::<&str>)
            .map_err(|e| e.to_string())?;
    let mode_item = MenuItem::with_id(app, "toggle_mini", mode_label, true, None::<&str>)
        .map_err(|e| e.to_string())?;
    let settings_item =
        MenuItem::with_id(app, "open_settings", "设置...", true, None::<&str>)
            .map_err(|e| e.to_string())?;
    let quit_item = MenuItem::with_id(app, "quit", "退出 Lofi Girl Player", true, None::<&str>)
        .map_err(|e| e.to_string())?;

    let mut builder = MenuBuilder::new(app)
        .item(&header_item)
        .item(&PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?)
        .item(&play_item)
        .item(&next_item)
        .item(&prev_item)
        .item(&rand_item)
        .item(&ch_submenu)
        .item(&PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?)
        .item(&show_item)
        .item(&mode_item);

    if let Some(ver) = available_update {
        let update_item = MenuItem::with_id(
            app,
            "update_now",
            format!("✨ 发现新版本 v{ver}..."),
            true,
            None::<&str>,
        )
        .map_err(|e| e.to_string())?;
        builder = builder.item(&update_item);
    }

    builder
        .item(&settings_item)
        .item(&PredefinedMenuItem::separator(app).map_err(|e| e.to_string())?)
        .item(&quit_item)
        .build()
        .map_err(|e| e.to_string())
}

fn truncate_label(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max_chars.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
