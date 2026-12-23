//! Windows System Media Transport Controls (SMTC) broadcaster for Phira Live.
//! Broadcasts track title, composer/artist, level/album, cover art thumbnail,
//! playback status (Playing/Paused/Stopped), and live playback timeline progress.

use std::path::PathBuf;

#[cfg(not(target_os = "windows"))]
pub fn set_track(_title: String, _artist: String, _album: String, _cover_path: Option<PathBuf>, _duration_sec: f64) {}

#[cfg(not(target_os = "windows"))]
pub fn set_paused_track(_title: String, _artist: String, _album: String, _cover_path: Option<PathBuf>, _duration_sec: f64) {}

#[cfg(not(target_os = "windows"))]
pub fn set_placeholder(_status: String) {}

#[cfg(not(target_os = "windows"))]
pub fn set_preview_track(_title: String, _artist: String, _album: String, _cover_path: Option<PathBuf>) {}

#[cfg(not(target_os = "windows"))]
pub fn update_progress(_position_sec: f64, _duration_sec: f64, _paused: bool) {}

#[cfg(not(target_os = "windows"))]
pub fn pause_at_end(_duration_sec: f64) {}

#[cfg(not(target_os = "windows"))]
pub fn stop() {}

#[cfg(target_os = "windows")]
mod imp {
    use once_cell::sync::OnceCell;
    use std::{
        path::PathBuf,
        sync::{
            mpsc::{self, Sender},
            Mutex,
        },
        thread,
        time::Instant,
    };
    use windows::{
        core::HSTRING,
        Foundation::TimeSpan,
        Media::{
            MediaPlaybackStatus, MediaPlaybackType,
            Playback::MediaPlayer,
            SystemMediaTransportControlsTimelineProperties,
        },
        Storage::{StorageFile, Streams::RandomAccessStreamReference},
        Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED},
    };

    enum SmtcCmd {
        SetTrack {
            title: String,
            artist: String,
            album: String,
            cover_path: Option<PathBuf>,
            duration_sec: f64,
            paused: bool,
        },
        UpdateProgress {
            position_sec: f64,
            duration_sec: f64,
            paused: bool,
        },
        Stop,
    }

    static TX: OnceCell<Sender<SmtcCmd>> = OnceCell::new();
    static LAST_PROGRESS: OnceCell<Mutex<(Instant, bool)>> = OnceCell::new();
    static DEFAULT_COVER: OnceCell<Option<PathBuf>> = OnceCell::new();

    fn default_cover_path() -> Option<PathBuf> {
        DEFAULT_COVER
            .get_or_init(|| {
                for name in ["icon.png", "background.jpg"] {
                    let disk = PathBuf::from("assets").join(name);
                    if disk.exists() {
                        return Some(disk);
                    }
                    if let Some(bytes) = crate::embedded_assets::read_asset(name) {
                        let tmp = std::env::temp_dir().join(format!("phira_live_smtc_{name}"));
                        if std::fs::write(&tmp, &bytes).is_ok() {
                            return Some(tmp);
                        }
                    }
                }
                None
            })
            .clone()
    }

    fn secs_to_timespan(s: f64) -> TimeSpan {
        TimeSpan {
            Duration: (s.max(0.0) * 10_000_000.0).round() as i64,
        }
    }

    fn init_worker() -> &'static Sender<SmtcCmd> {
        TX.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<SmtcCmd>();
            let _ = thread::Builder::new()
                .name("phira-smtc".to_string())
                .spawn(move || {
                    unsafe {
                        let _ = RoInitialize(RO_INIT_MULTITHREADED);
                    }
                    let Ok(player) = MediaPlayer::new() else {
                        return;
                    };
                    let Ok(cmd_mgr) = player.CommandManager() else {
                        return;
                    };
                    let _ = cmd_mgr.SetIsEnabled(false);
                    let Ok(smtc) = player.SystemMediaTransportControls() else {
                        return;
                    };
                    let _ = smtc.SetIsEnabled(true);
                    let _ = smtc.SetIsPlayEnabled(true);
                    let _ = smtc.SetIsPauseEnabled(true);
                    let _ = smtc.SetIsStopEnabled(true);

                    while let Ok(cmd) = rx.recv() {
                        match cmd {
                            SmtcCmd::SetTrack {
                                title,
                                artist,
                                album,
                                cover_path,
                                duration_sec,
                                paused,
                            } => {
                                let _ = smtc.SetIsEnabled(true);
                                if let Ok(updater) = smtc.DisplayUpdater() {
                                    let _ = updater.ClearAll();
                                    let _ = updater.SetType(MediaPlaybackType::Music);
                                    if let Ok(props) = updater.MusicProperties() {
                                        let _ = props.SetTitle(&HSTRING::from(&title));
                                        let _ = props.SetArtist(&HSTRING::from(&artist));
                                        let _ = props.SetAlbumTitle(&HSTRING::from(&album));
                                    }
                                    if let Some(path) = cover_path {
                                        if let Ok(abs) = std::fs::canonicalize(&path) {
                                            let s = abs.to_string_lossy();
                                            let clean = s.strip_prefix(r"\\?\").unwrap_or(&s);
                                            if let Ok(op) = StorageFile::GetFileFromPathAsync(&HSTRING::from(clean)) {
                                                if let Ok(file) = op.join() {
                                                    if let Ok(thumb) = RandomAccessStreamReference::CreateFromFile(&file) {
                                                        let _ = updater.SetThumbnail(&thumb);
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    let _ = updater.Update();
                                }
                                let _ = smtc.SetPlaybackStatus(if paused {
                                    MediaPlaybackStatus::Paused
                                } else {
                                    MediaPlaybackStatus::Playing
                                });
                                if let Ok(tl) = SystemMediaTransportControlsTimelineProperties::new() {
                                    let dur = secs_to_timespan(duration_sec.max(1.0));
                                    let _ = tl.SetStartTime(secs_to_timespan(0.0));
                                    let _ = tl.SetMinSeekTime(secs_to_timespan(0.0));
                                    let _ = tl.SetEndTime(dur);
                                    let _ = tl.SetMaxSeekTime(dur);
                                    let _ = tl.SetPosition(secs_to_timespan(0.0));
                                    let _ = smtc.UpdateTimelineProperties(&tl);
                                }
                            }
                            SmtcCmd::UpdateProgress {
                                position_sec,
                                duration_sec,
                                paused,
                            } => {
                                let status = if paused {
                                    MediaPlaybackStatus::Paused
                                } else {
                                    MediaPlaybackStatus::Playing
                                };
                                let _ = smtc.SetPlaybackStatus(status);
                                if let Ok(tl) = SystemMediaTransportControlsTimelineProperties::new() {
                                    let dur_f = duration_sec.max(position_sec).max(1.0);
                                    let dur = secs_to_timespan(dur_f);
                                    let _ = tl.SetStartTime(secs_to_timespan(0.0));
                                    let _ = tl.SetMinSeekTime(secs_to_timespan(0.0));
                                    let _ = tl.SetEndTime(dur);
                                    let _ = tl.SetMaxSeekTime(dur);
                                    let _ = tl.SetPosition(secs_to_timespan(position_sec.clamp(0.0, dur_f)));
                                    let _ = smtc.UpdateTimelineProperties(&tl);
                                }
                            }
                            SmtcCmd::Stop => {
                                let _ = smtc.SetPlaybackStatus(MediaPlaybackStatus::Stopped);
                                let _ = smtc.SetIsEnabled(false);
                            }
                        }
                    }
                });
            tx
        })
    }

    pub fn set_track(
        title: String,
        artist: String,
        album: String,
        cover_path: Option<PathBuf>,
        duration_sec: f64,
    ) {
        let cover = cover_path.filter(|p| p.exists()).or_else(default_cover_path);
        if let Some(cell) = LAST_PROGRESS.get() {
            if let Ok(mut g) = cell.lock() {
                *g = (Instant::now() - std::time::Duration::from_secs(2), false);
            }
        }
        let _ = init_worker().send(SmtcCmd::SetTrack {
            title,
            artist,
            album,
            cover_path: cover,
            duration_sec,
            paused: false,
        });
    }

    pub fn set_paused_track(
        title: String,
        artist: String,
        album: String,
        cover_path: Option<PathBuf>,
        duration_sec: f64,
    ) {
        let cover = cover_path.filter(|p| p.exists()).or_else(default_cover_path);
        if let Some(cell) = LAST_PROGRESS.get() {
            if let Ok(mut g) = cell.lock() {
                *g = (Instant::now() - std::time::Duration::from_secs(2), true);
            }
        }
        let _ = init_worker().send(SmtcCmd::SetTrack {
            title,
            artist,
            album,
            cover_path: cover,
            duration_sec: duration_sec.max(1.0),
            paused: true,
        });
    }

    pub fn set_preview_track(title: String, artist: String, album: String, cover_path: Option<PathBuf>) {
        let cover = cover_path.filter(|p| p.exists()).or_else(default_cover_path);
        let _ = init_worker().send(SmtcCmd::SetTrack {
            title,
            artist,
            album,
            cover_path: cover,
            duration_sec: 180.0,
            paused: true,
        });
    }

    pub fn set_placeholder(status: String) {
        let cover = default_cover_path();
        let _ = init_worker().send(SmtcCmd::SetTrack {
            title: "Phira Live".to_string(),
            artist: status,
            album: "Phira Live".to_string(),
            cover_path: cover,
            duration_sec: 1.0,
            paused: true,
        });
    }

    pub fn update_progress(position_sec: f64, duration_sec: f64, paused: bool) {
        let cell = LAST_PROGRESS.get_or_init(|| Mutex::new((Instant::now(), false)));
        if let Ok(mut g) = cell.lock() {
            if g.1 == paused && g.0.elapsed().as_millis() < 500 {
                return;
            }
            *g = (Instant::now(), paused);
        }
        let _ = init_worker().send(SmtcCmd::UpdateProgress {
            position_sec,
            duration_sec,
            paused,
        });
    }

    pub fn pause_at_end(duration_sec: f64) {
        let dur = duration_sec.max(1.0);
        if let Some(cell) = LAST_PROGRESS.get() {
            if let Ok(mut g) = cell.lock() {
                *g = (Instant::now(), true);
            }
        }
        let _ = init_worker().send(SmtcCmd::UpdateProgress {
            position_sec: dur,
            duration_sec: dur,
            paused: true,
        });
    }

    pub fn stop() {
        set_placeholder("正在等待选歌".to_string());
    }
}

#[cfg(target_os = "windows")]
pub use imp::{pause_at_end, set_paused_track, set_placeholder, set_preview_track, set_track, stop, update_progress};
