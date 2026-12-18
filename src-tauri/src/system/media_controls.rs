use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, PlatformConfig};
use tokio::sync::mpsc::UnboundedSender;

#[derive(Debug, Clone)]
pub enum MediaCommand {
    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Stop,
}

enum MediaControlMsg {
    SetMetadata {
        title: String,
        artist: String,
        cover_url: Option<String>,
    },
    SetPlayback {
        playing: bool,
        stopped: bool,
    },
    Shutdown,
}

#[cfg(target_os = "windows")]
const WM_APP_WAKE: u32 = 0x8000 + 1; // WM_APP + 1

/// Cross-platform system media controls wrapper (Windows SMTC / macOS Now Playing / Linux MPRIS).
/// On Windows, runs a COM STA thread owning an invisible top-level tool HWND (never `HWND_MESSAGE`)
/// with a zero-polling `GetMessageW` loop so Windows 10/11 SMTC, Bluetooth headphone AVRCP controls,
/// and keyboard media keys remain responsive even when the floating WebView is destroyed in tray mode.
pub struct MediaControlsController {
    tx: std::sync::mpsc::Sender<MediaControlMsg>,
    #[cfg(target_os = "windows")]
    hwnd_raw: isize,
}

impl MediaControlsController {
    pub fn start(cmd_tx: UnboundedSender<MediaCommand>) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<MediaControlMsg>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<isize, String>>();

        std::thread::Builder::new()
            .name("lofi-media-controls".into())
            .spawn(move || {
                #[cfg(target_os = "windows")]
                let com_guard = WindowsComStaGuard::init();

                #[cfg(target_os = "windows")]
                let hwnd_ptr = match create_windows_smtc_hwnd() {
                    Some(h) => h,
                    None => {
                        let _ = ready_tx.send(Err("CreateWindowExW returned null".to_string()));
                        return;
                    }
                };
                #[cfg(target_os = "windows")]
                let hwnd_raw = hwnd_ptr as isize;
                #[cfg(target_os = "windows")]
                let hwnd: Option<*mut std::ffi::c_void> = Some(hwnd_ptr);

                #[cfg(not(target_os = "windows"))]
                let hwnd_raw: isize = 0;
                #[cfg(not(target_os = "windows"))]
                let hwnd: Option<*mut std::ffi::c_void> = None;

                let config = PlatformConfig {
                    dbus_name: "lofi_girl_player",
                    display_name: "Lofi Girl Player",
                    hwnd,
                };

                let init_result = run_in_autorelease_pool(|| {
                    let mut controls = MediaControls::new(config)?;
                    let attach_tx = cmd_tx.clone();
                    controls.attach(move |event: MediaControlEvent| {
                        let mapped = match event {
                            MediaControlEvent::Play => Some(MediaCommand::Play),
                            MediaControlEvent::Pause => Some(MediaCommand::Pause),
                            MediaControlEvent::Toggle => Some(MediaCommand::Toggle),
                            MediaControlEvent::Next => Some(MediaCommand::Next),
                            MediaControlEvent::Previous => Some(MediaCommand::Previous),
                            MediaControlEvent::Stop => Some(MediaCommand::Stop),
                            _ => None,
                        };
                        if let Some(cmd) = mapped {
                            let _ = attach_tx.send(cmd);
                        }
                    })?;
                    let _ = controls.set_playback(MediaPlayback::Paused { progress: None });
                    Ok::<MediaControls, souvlaki::Error>(controls)
                });

                let mut controls = match init_result {
                    Ok(c) => c,
                    Err(e) => {
                        log::warn!("MediaControls init skipped: {e:?}");
                        #[cfg(target_os = "windows")]
                        destroy_windows_hwnd(hwnd_raw);
                        let _ = ready_tx.send(Err(format!("{e:?}")));
                        return;
                    }
                };

                let _ = ready_tx.send(Ok(hwnd_raw));

                // Event loop: zero-polling GetMessageW on Windows (instant COM STA + SMTC dispatch),
                // blocking recv on macOS/Linux.
                #[cfg(target_os = "windows")]
                {
                    run_windows_smtc_loop(hwnd_raw, &rx, &mut controls);
                    drop(controls);
                    destroy_windows_hwnd(hwnd_raw);
                    drop(com_guard);
                }

                #[cfg(not(target_os = "windows"))]
                {
                    while let Ok(msg) = rx.recv() {
                        if matches!(msg, MediaControlMsg::Shutdown) {
                            break;
                        }
                        apply_media_msg(&mut controls, msg);
                    }
                }
            })
            .ok()?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(Ok(hwnd_raw)) => Some(Self {
                tx,
                #[cfg(target_os = "windows")]
                hwnd_raw,
            }),
            Ok(Err(err)) => {
                log::warn!("System media controls unavailable: {err}");
                None
            }
            Err(_) => None,
        }
    }

    pub fn update_metadata(&self, title: String, subtitle: String, cover_url: Option<String>) {
        let _ = self.tx.send(MediaControlMsg::SetMetadata {
            title,
            artist: if subtitle.is_empty() {
                "Lofi Girl".to_string()
            } else {
                subtitle
            },
            cover_url,
        });
        self.wake_windows_loop();
    }

    pub fn update_playback(&self, playing: bool, stopped: bool) {
        let _ = self
            .tx
            .send(MediaControlMsg::SetPlayback { playing, stopped });
        self.wake_windows_loop();
    }

    #[cfg(target_os = "windows")]
    fn wake_windows_loop(&self) {
        use windows_sys::Win32::UI::WindowsAndMessaging::PostMessageW;
        if self.hwnd_raw != 0 {
            unsafe {
                let _ = PostMessageW(self.hwnd_raw as *mut std::ffi::c_void, WM_APP_WAKE, 0, 0);
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn wake_windows_loop(&self) {}
}

impl Drop for MediaControlsController {
    fn drop(&mut self) {
        let _ = self.tx.send(MediaControlMsg::Shutdown);
        self.wake_windows_loop();
    }
}

fn apply_media_msg(controls: &mut MediaControls, msg: MediaControlMsg) {
    match msg {
        MediaControlMsg::SetMetadata {
            title,
            artist,
            cover_url,
        } => {
            run_in_autorelease_pool(|| {
                let res = controls.set_metadata(MediaMetadata {
                    title: Some(&title),
                    artist: Some(&artist),
                    album: Some("Lofi Girl Live Radio"),
                    cover_url: cover_url.as_deref(),
                    duration: None,
                });
                // If thumbnail URI fails on Windows SMTC, retry without cover_url so title/artist still update!
                if res.is_err() && cover_url.is_some() {
                    let _ = controls.set_metadata(MediaMetadata {
                        title: Some(&title),
                        artist: Some(&artist),
                        album: Some("Lofi Girl Live Radio"),
                        cover_url: None,
                        duration: None,
                    });
                }
            });
        }
        MediaControlMsg::SetPlayback { playing, stopped } => {
            run_in_autorelease_pool(|| {
                let state = if stopped {
                    MediaPlayback::Stopped
                } else if playing {
                    MediaPlayback::Playing { progress: None }
                } else {
                    MediaPlayback::Paused { progress: None }
                };
                let _ = controls.set_playback(state);
            });
        }
        MediaControlMsg::Shutdown => {}
    }
}

#[cfg(target_os = "macos")]
fn run_in_autorelease_pool<R>(f: impl FnOnce() -> R) -> R {
    objc2::rc::autoreleasepool(|_| f())
}

#[cfg(not(target_os = "macos"))]
fn run_in_autorelease_pool<R>(f: impl FnOnce() -> R) -> R {
    f()
}

#[cfg(target_os = "windows")]
struct WindowsComStaGuard {
    initialized: bool,
}

#[cfg(target_os = "windows")]
impl WindowsComStaGuard {
    fn init() -> Self {
        use std::ptr::null;
        use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        // S_OK (0) or S_FALSE (1) both mean COM is initialized and requires balanced CoUninitialize
        let hr = unsafe { CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32) };
        Self {
            initialized: hr >= 0,
        }
    }
}

#[cfg(target_os = "windows")]
impl Drop for WindowsComStaGuard {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                windows_sys::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

/// Create a hidden **top-level** tool window (`parent = NULL`, NOT `HWND_MESSAGE`).
/// `ISystemMediaTransportControlsInterop::GetForWindow` requires a real top-level HWND
/// so Windows 10/11 SMTC and Bluetooth AVRCP headphone controls discover and route media keys to us.
#[cfg(target_os = "windows")]
fn create_windows_smtc_hwnd() -> Option<*mut std::ffi::c_void> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, RegisterClassW, WNDCLASSW, WS_EX_NOACTIVATE,
        WS_EX_TOOLWINDOW, WS_OVERLAPPEDWINDOW,
    };

    let class_name: Vec<u16> = "LofiGirlSmtcWindowClass\0".encode_utf16().collect();
    let window_title: Vec<u16> = "Lofi Girl Player\0".encode_utf16().collect();
    unsafe {
        let hinstance = GetModuleHandleW(null());
        let wc = WNDCLASSW {
            style: 0,
            lpfnWndProc: Some(DefWindowProcW),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: hinstance,
            hIcon: null_mut(),
            hCursor: null_mut(),
            hbrBackground: null_mut(),
            lpszMenuName: null(),
            lpszClassName: class_name.as_ptr(),
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_name.as_ptr(),
            window_title.as_ptr(),
            WS_OVERLAPPEDWINDOW, // Invisible (no WS_VISIBLE) top-level window for SMTC
            0,
            0,
            0,
            0,
            null_mut(), // Top-level (NOT HWND_MESSAGE!)
            null_mut(),
            hinstance,
            null(),
        );
        if hwnd.is_null() {
            None
        } else {
            Some(hwnd as *mut std::ffi::c_void)
        }
    }
}

#[cfg(target_os = "windows")]
fn destroy_windows_hwnd(hwnd_raw: isize) {
    if hwnd_raw != 0 {
        unsafe {
            let _ = windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(
                hwnd_raw as *mut std::ffi::c_void,
            );
        }
    }
}

#[cfg(target_os = "windows")]
fn run_windows_smtc_loop(
    _hwnd_raw: isize,
    rx: &std::sync::mpsc::Receiver<MediaControlMsg>,
    controls: &mut MediaControls,
) {
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, GetMessageW, TranslateMessage, MSG,
    };

    // Drain any messages queued immediately after startup
    while let Ok(m) = rx.try_recv() {
        if matches!(m, MediaControlMsg::Shutdown) {
            return;
        }
        apply_media_msg(controls, m);
    }

    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            if msg.message == WM_APP_WAKE {
                loop {
                    match rx.try_recv() {
                        Ok(MediaControlMsg::Shutdown) => return,
                        Ok(m) => apply_media_msg(controls, m),
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => return,
                    }
                }
            } else {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }
}
