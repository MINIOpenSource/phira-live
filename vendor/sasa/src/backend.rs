#[cfg(feature = "cpal")]
pub mod cpal;

#[cfg(feature = "oboe")]
pub mod oboe;

#[cfg(feature = "ohos")]
pub mod ohos;

use std::sync::mpsc;

use crate::{
    mixer::{Mixer, MixerCommand},
    LatencyRecorder,
};
use anyhow::Result;

pub struct BackendSetup {
    pub(crate) mixer_rx: mpsc::Receiver<MixerCommand>,
    pub(crate) latency_rec: LatencyRecorder,
}

pub trait Backend {
    fn setup(&mut self, setup: BackendSetup) -> Result<()>;
    fn start(&mut self) -> Result<()>;
    fn consume_broken(&self) -> bool;
}

struct State {
    pub mixer: Mixer,
    pub recorder: LatencyRecorder,
}

impl From<BackendSetup> for State {
    fn from(value: BackendSetup) -> Self {
        Self {
            mixer: Mixer::new(0, value.mixer_rx),
            recorder: value.latency_rec,
        }
    }
}

/// Zero-hardware silent backend that periodically drains mixer/renderer command
/// channels so `AudioManager`/`Music`/`Sfx` never deadlock on full bounded
/// `SyncSender` channels when audio playback is offloaded elsewhere.
pub struct SilentBackend {
    stop: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
    #[cfg(target_arch = "wasm32")]
    _rx: Option<mpsc::Receiver<MixerCommand>>,
}

impl SilentBackend {
    pub fn new() -> Self {
        Self {
            stop: None,
            #[cfg(target_arch = "wasm32")]
            _rx: None,
        }
    }
}

impl Default for SilentBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SilentBackend {
    fn drop(&mut self) {
        if let Some(stop) = &self.stop {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

impl Backend for SilentBackend {
    fn setup(&mut self, setup: BackendSetup) -> Result<()> {
        #[cfg(target_arch = "wasm32")]
        {
            self._rx = Some(setup.mixer_rx);
            return Ok(());
        }
        #[cfg(not(target_arch = "wasm32"))]
        {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop_clone = std::sync::Arc::clone(&stop);
            self.stop = Some(stop);
            std::thread::Builder::new()
                .name("sasa-silent".into())
                .spawn(move || {
                    let mut mixer = Mixer::new(48000, setup.mixer_rx);
                    let mut buf = [0.0f32; 2];
                    while !stop_clone.load(std::sync::atomic::Ordering::Relaxed) {
                        mixer.render_stereo(&mut buf);
                        std::thread::sleep(std::time::Duration::from_millis(50));
                    }
                })?;
            Ok(())
        }
    }

    fn start(&mut self) -> Result<()> {
        Ok(())
    }

    fn consume_broken(&self) -> bool {
        false
    }
}
