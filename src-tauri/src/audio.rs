pub mod capture;
pub mod vad;
pub mod resampler;
pub mod playback;
pub mod stt;
pub mod tts;
pub mod service;
pub mod envelope;

pub use service::SpeechService;
pub use playback::{stop_audio, reset_cancellation};
pub use capture::{start_recording, start_wake_word_detector};
pub use resampler::{resample, save_wav};

/// Speak text with the configured voice speed (blocking until playback ends).
pub fn speak_text(text: &str) {
    let speed = crate::config::AppConfig::load().audio.voice_speed;
    let _ = SpeechService::default().speak(text, speed);
}

/// Speak text outside a conversation (greeting, reminders) with the orb
/// animating to the voice. Blocks until playback ends.
///
/// If Byte is hidden, the orb appears (without taking focus) for the length of
/// the message and hides again afterwards. If a conversation is in progress,
/// the orb is left alone and the text is simply spoken.
pub fn speak_with_orb(app: &tauri::AppHandle, text: &str) {
    use std::sync::atomic::Ordering;
    use tauri::{Emitter, Manager};
    use crate::presence::{Anchor, PlacementEngine, PresenceState};

    let Some(window) = app.get_webview_window("main") else {
        speak_text(text);
        return;
    };
    let state = app.state::<crate::AppState>();
    if state.is_interacting.load(Ordering::SeqCst) {
        speak_text(text);
        return;
    }

    let speed = crate::config::AppConfig::load().audio.voice_speed;
    let speech = SpeechService::default();
    let wav = match speech.synthesize(text, speed) {
        Ok(path) => path,
        Err(e) => {
            log::error!("Couldn't synthesize \"{text}\": {e}");
            return;
        }
    };

    let was_hidden = !window.is_visible().unwrap_or(false);
    if was_hidden {
        let _ = PlacementEngine::position_window(&window, Anchor::BottomRight);
        let _ = window.show();
        let _ = window.set_always_on_top(true);
    }
    state.presence.set_state(&window, PresenceState::Speaking);

    let envelope = envelope::from_wav(&wav);
    let voice_window = window.clone();
    speech.play_with(&wav, move || {
        if let Some(env) = envelope {
            let _ = voice_window.emit("voice_envelope", env);
        }
    });

    // Only restore if nothing else (a click to stop, a new conversation) has
    // taken over the orb in the meantime.
    if state.presence.get_state() == PresenceState::Speaking {
        if was_hidden && !state.is_interacting.load(Ordering::SeqCst) {
            state.presence.set_state(&window, PresenceState::Hidden);
            let _ = window.hide();
        } else {
            state.presence.set_state(&window, PresenceState::Idle);
        }
    }
}
