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
}

/// Cross-platform system media controls wrapper (Windows SMTC / macOS Now Playing / Linux MPRIS).
/// On Windows, runs a lightweight hidden HWND_MESSAGE window so media keys remain responsive
/// even when the floating WebView is destroyed in ultra-low-memory tray mode!
pub struct MediaControlsController {
    tx: std::sync::mpsc::Sender<MediaControlMsg>,
}

impl MediaControlsController {
    pub fn start(cmd_tx: UnboundedSender<MediaCommand>) -> Option<Self> {
        let (tx, rx) = std::sync::mpsc::channel::<MediaControlMsg>();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<bool>();

        std::thread::Builder::new()
            .name("lofi-media-controls".into())
            .spawn(move || {
                #[cfg(target_os = "windows")]
                let hwnd = create_windows_message_hwnd();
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
                    let _ = controls.set_playback(MediaPlayback::Stopped);
                    Ok::<MediaControls, souvlaki::Error>(controls)
                });

                let mut controls = match init_result {
                    Ok(c) => c,
                    Err(e) => {
                        log::warn!("MediaControls init skipped: {e:?}");
                        let _ = ready_tx.send(false);
                        return;
                    }
                };

                let _ = ready_tx.send(true);

                // Keep thread alive processing metadata/playback updates (and Win32 messages on Windows)
                loop {
                    #[cfg(target_os = "windows")]
                    pump_windows_messages();

                    match rx.recv_timeout(std::time::Duration::from_millis(80)) {
                        Ok(MediaControlMsg::SetMetadata {
                            title,
                            artist,
                            cover_url,
                        }) => {
                            run_in_autorelease_pool(|| {
                                let _ = controls.set_metadata(MediaMetadata {
                                    title: Some(&title),
                                    artist: Some(&artist),
                                    album: Some("Lofi Girl Live Radio"),
                                    cover_url: cover_url.as_deref(),
                                    duration: None,
                                });
                            });
                        }
                        Ok(MediaControlMsg::SetPlayback { playing, stopped }) => {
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
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .ok()?;

        match ready_rx.recv_timeout(std::time::Duration::from_secs(2)) {
            Ok(true) => Some(Self { tx }),
            _ => None,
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
    }

    pub fn update_playback(&self, playing: bool, stopped: bool) {
        let _ = self
            .tx
            .send(MediaControlMsg::SetPlayback { playing, stopped });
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
fn create_windows_message_hwnd() -> Option<*mut std::ffi::c_void> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, RegisterClassW, HWND_MESSAGE, WNDCLASSW,
    };

    let class_name: Vec<u16> = "LofiGirlSmtcMsgWindow\0".encode_utf16().collect();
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
            0,
            class_name.as_ptr(),
            class_name.as_ptr(),
            0,
            0,
            0,
            0,
            0,
            HWND_MESSAGE,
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
fn pump_windows_messages() {
    use std::ptr::null_mut;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE,
    };
    unsafe {
        let mut msg: MSG = std::mem::zeroed();
        while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
