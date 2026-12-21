use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use crate::audio::tts::{TextToSpeech, apply_pronunciation_rules, clean_for_speech};
use crate::config::paths::BytePaths;
use crate::Command;

/// Phonon TTS: a fully offline, CPU-only command-line synthesizer.
///
/// Text goes in on stdin as UTF-8 and a 16-bit mono 24 kHz WAV is written to
/// `--output_file`. The voice is built into the exe and the speaking speed is
/// fixed, so there is nothing to select or tune here.
pub struct PhononTts {
    pub exe_path: PathBuf,
    pub model_dir: PathBuf,
}

impl Default for PhononTts {
    fn default() -> Self {
        Self {
            exe_path: BytePaths::phonon_exe(),
            model_dir: BytePaths::phonon_model(),
        }
    }
}

impl TextToSpeech for PhononTts {
    fn synthesize(&self, text: &str, output_wav: &Path) -> Result<(), String> {
        if !self.exe_path.exists() {
            return Err(format!("Phonon binary not found at: {}", self.exe_path.display()));
        }
        if !self.model_dir.is_dir() {
            return Err(format!("Phonon model folder not found at: {}", self.model_dir.display()));
        }

        let cleaned = clean_for_speech(text);
        if cleaned.is_empty() {
            return Ok(());
        }
        let pronounced = apply_pronunciation_rules(&cleaned);

        let mut child = Command::new(&self.exe_path)
            .arg("--model")
            .arg(&self.model_dir)
            .arg("--output_file")
            .arg(output_wav)
            .arg("-q")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed to spawn Phonon: {}", e))?;

        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(pronounced.as_bytes())
                .map_err(|e| format!("Failed to send text to Phonon: {}", e))?;
            // Dropping stdin closes it so Phonon sees end of input.
        }

        let output = child
            .wait_with_output()
            .map_err(|e| format!("Phonon process failed: {}", e))?;
        if output.status.success() {
            Ok(())
        } else {
            let stderr = String::from_utf8_lossy(&output.stderr);
            Err(format!("Phonon exited with {}: {}", output.status, stderr.trim()))
        }
    }
}
