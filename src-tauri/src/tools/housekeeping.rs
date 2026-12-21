//! Small, useful PC chores: wallpaper, Recycle Bin, temporary files, theme.
//!
//! When a detail is missing (e.g. where the wallpapers are), tools reply with
//! a short question instead of failing; Byte keeps listening after a question,
//! and the user's answer comes back to the model as the next turn.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::platform::personalize::{self, format_bytes};
use crate::tools::files::{find_folder, folder_label};
use crate::tools::{str_param, DesktopTool, ToolFuture, ToolRiskLevel};

/// Memory preference key for the folder the user keeps wallpapers in.
const WALLPAPER_FOLDER_PREF: &str = "wallpaper_folder";

// ---------------------------------------------------------------- wallpaper

pub struct SetWallpaperTool;

fn wallpaper_images(folder: &Path) -> Vec<PathBuf> {
    let mut images = Vec::new();
    let mut dirs = vec![(folder.to_path_buf(), 0)];
    while let Some((dir, depth)) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if depth < 1 {
                    dirs.push((path, depth + 1));
                }
            } else if personalize::is_wallpaper_image(&path) {
                images.push(path);
            }
        }
    }
    images.sort();
    images
}

/// Pick a random image that isn't the current wallpaper.
fn pick_random(images: &[PathBuf], current: Option<&Path>) -> Option<PathBuf> {
    let choices: Vec<&PathBuf> = images.iter().filter(|p| Some(p.as_path()) != current).collect();
    let pool = if choices.is_empty() { images.iter().collect() } else { choices };
    if pool.is_empty() {
        return None;
    }
    let seed = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let index = (seed ^ (seed >> 17)).wrapping_mul(0x9E37_79B9_7F4A_7C15) as usize % pool.len();
    Some(pool[index].clone())
}

fn wallpaper_name(path: &Path) -> String {
    path.file_stem().map(|s| s.to_string_lossy().replace(['_', '-'], " ")).unwrap_or_default()
}

impl DesktopTool for SetWallpaperTool {
    fn name(&self) -> &str { "set_wallpaper" }
    fn description(&self) -> &str {
        "Change the desktop wallpaper. For \"change my wallpaper\" or \"surprise me\", call it with no arguments: it picks a random image \
         from the remembered folder, and asks the user itself if it needs one. Never ask which wallpaper."
    }
    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "folder": {
                    "type": "string",
                    "description": "Folder with wallpapers, as the user said it (e.g. 'desktop wallpapers') or a full path. Omit to use the remembered folder."
                },
                "location": {
                    "type": "string",
                    "description": "Where that folder is, if the user said (e.g. 'downloads', 'pictures')"
                },
                "image": {
                    "type": "string",
                    "description": "A specific image file name or full path, only if the user named one"
                }
            }
        })
    }
    fn risk_level(&self) -> ToolRiskLevel { ToolRiskLevel::LowRisk }

    fn execute<'a>(
        &self,
        params: &'a HashMap<String, serde_json::Value>,
        _window: &'a tauri::WebviewWindow,
        _client: &'a reqwest::Client,
        _transcription: &'a str,
        state: &'a tauri::State<'_, crate::AppState>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let folder_said = str_param(params, "folder").map(str::to_string);
            let location = str_param(params, "location").map(str::to_string);
            let image_said = str_param(params, "image").map(str::to_string);
            let remembered = state.memory.lock().ok()
                .and_then(|m| m.user_profile.preferences.get(WALLPAPER_FOLDER_PREF).cloned())
                .map(PathBuf::from)
                .filter(|p| p.is_dir());

            let (folder_said2, location2, image2, remembered2) = (folder_said.clone(), location.clone(), image_said.clone(), remembered.clone());
            let outcome = tokio::task::spawn_blocking(move || -> Result<(PathBuf, Option<PathBuf>), String> {
                // A full path to an image: use it directly.
                if let Some(img) = image2.as_deref().map(PathBuf::from).filter(|p| p.is_file()) {
                    return Ok((img, None));
                }
                let folder = match (folder_said2.as_deref(), location2.as_deref()) {
                    (Some(f), loc) => find_folder(f, loc).ok_or_else(|| {
                        format!("I couldn't find a folder called {f}. Which folder are your wallpapers in?")
                    })?,
                    (None, Some(loc)) => find_folder(loc, None)
                        .ok_or_else(|| format!("I couldn't find {loc}. Which folder are your wallpapers in?"))?,
                    (None, None) => remembered2.ok_or("Which folder are your wallpapers in?")?,
                };
                let images = wallpaper_images(&folder);
                if images.is_empty() {
                    return Err(format!(
                        "I didn't find any JPG, PNG or BMP images in {}. Is there another folder I should use?",
                        folder_label(&folder)
                    ));
                }
                let chosen = match image2.as_deref() {
                    Some(name) => {
                        let wanted = name.to_lowercase();
                        images.iter()
                            .find(|p| p.file_name().map(|n| n.to_string_lossy().to_lowercase().contains(&wanted)).unwrap_or(false))
                            .cloned()
                            .ok_or_else(|| format!("I couldn't find an image called {name} in {}.", folder_label(&folder)))?
                    }
                    None => pick_random(&images, personalize::current_wallpaper().as_deref())
                        .ok_or("I couldn't pick an image.")?,
                };
                personalize::set_wallpaper(&chosen)?;
                Ok((chosen, Some(folder)))
            })
            .await
            .map_err(|e| format!("Wallpaper task failed: {e}"))??;

            let (image, folder) = outcome;
            // Remember the folder so "change my wallpaper" works next time without asking.
            if let Some(folder) = folder.filter(|f| Some(f) != remembered.as_ref()) {
                if let Ok(mut mem) = state.memory.lock() {
                    mem.user_profile.preferences.insert(WALLPAPER_FOLDER_PREF.to_string(), folder.to_string_lossy().into_owned());
                    if let Err(e) = mem.save() {
                        log::warn!("Couldn't remember wallpaper folder: {e}");
                    }
                }
                log::info!("Remembered wallpaper folder: {}", folder.display());
            }
            let name = wallpaper_name(&image);
            Ok(if name.is_empty() { "Wallpaper changed.".to_string() } else { format!("Done, your new wallpaper is {name}.") })
        })
    }
}

// --------------------------------------------------------------- recycle bin

pub struct EmptyRecycleBinTool;

impl DesktopTool for EmptyRecycleBinTool {
    fn name(&self) -> &str { "empty_recycle_bin" }
    fn description(&self) -> &str { "Permanently delete everything in the Recycle Bin. Byte asks for confirmation first." }
    fn risk_level(&self) -> ToolRiskLevel { ToolRiskLevel::Destructive }
    fn confirmation_prompt(&self, _params: &HashMap<String, serde_json::Value>) -> String {
        match personalize::recycle_bin_info() {
            Ok((0, _)) => "The Recycle Bin looks empty already. Empty it anyway?".to_string(),
            Ok((items, bytes)) => format!(
                "The Recycle Bin has {items} {} using {}. Permanently delete {}?",
                if items == 1 { "item" } else { "items" },
                format_bytes(bytes),
                if items == 1 { "it" } else { "them" },
            ),
            Err(_) => "Permanently delete everything in the Recycle Bin?".to_string(),
        }
    }
    fn timeout_secs(&self) -> u64 { 120 }

    fn execute<'a>(
        &self,
        _params: &'a HashMap<String, serde_json::Value>,
        _window: &'a tauri::WebviewWindow,
        _client: &'a reqwest::Client,
        _transcription: &'a str,
        _state: &'a tauri::State<'_, crate::AppState>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            tokio::task::spawn_blocking(|| {
                let (items, bytes) = personalize::recycle_bin_info().unwrap_or((1, 0));
                if items == 0 {
                    return Ok("The Recycle Bin is already empty.".to_string());
                }
                personalize::empty_recycle_bin()?;
                Ok(if bytes > 0 {
                    format!("Recycle Bin emptied. That freed {}.", format_bytes(bytes))
                } else {
                    "Recycle Bin emptied.".to_string()
                })
            })
            .await
            .map_err(|e| format!("Recycle Bin task failed: {e}"))?
        })
    }
}

// ------------------------------------------------------------ temp files

pub struct CleanTempFilesTool;

/// Files untouched for this long are considered safe to delete.
const TEMP_MIN_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// The user's temp folder, only if it really looks like one: never a drive
/// root or the profile folder, even if TEMP is set to something odd.
fn user_temp_dir() -> Option<PathBuf> {
    let temp = std::env::temp_dir();
    let name_ok = temp.file_name().map(|n| n.to_string_lossy().eq_ignore_ascii_case("temp") || n.to_string_lossy().eq_ignore_ascii_case("tmp")).unwrap_or(false);
    let deep_enough = temp.components().count() >= 3;
    (name_ok && deep_enough && temp.is_dir()).then_some(temp)
}

fn is_old(meta: &std::fs::Metadata, now: SystemTime) -> bool {
    meta.modified().ok()
        .and_then(|m| now.duration_since(m).ok())
        .map(|age| age >= TEMP_MIN_AGE)
        .unwrap_or(false)
}

/// Walk `dir`, summing (and optionally deleting) old files. Files in use
/// can't be deleted and are skipped. Returns (files, bytes).
fn sweep(dir: &Path, delete: bool, now: SystemTime) -> (u64, u64) {
    let (mut files, mut bytes) = (0u64, 0u64);
    let Ok(entries) = std::fs::read_dir(dir) else { return (0, 0) };
    for entry in entries.flatten() {
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
        if meta.file_type().is_symlink() {
            continue; // never follow links out of the temp folder
        }
        let path = entry.path();
        if meta.is_dir() {
            let (f, b) = sweep(&path, delete, now);
            files += f;
            bytes += b;
            if delete && is_old(&meta, now) {
                let _ = std::fs::remove_dir(&path); // only succeeds if now empty
            }
        } else if is_old(&meta, now) {
            // When deleting, only count files that were actually removed.
            if !delete || std::fs::remove_file(&path).is_ok() {
                files += 1;
                bytes += meta.len();
            }
        }
    }
    (files, bytes)
}

impl DesktopTool for CleanTempFilesTool {
    fn name(&self) -> &str { "clean_temp_files" }
    fn description(&self) -> &str {
        "Free up disk space by deleting old temporary files (the user's Temp folder, files older than a day). Use for 'clean the cache' or 'clear temp files'. Byte asks for confirmation first."
    }
    fn risk_level(&self) -> ToolRiskLevel { ToolRiskLevel::Destructive }
    fn confirmation_prompt(&self, _params: &HashMap<String, serde_json::Value>) -> String {
        match user_temp_dir() {
            Some(dir) => {
                let (files, bytes) = sweep(&dir, false, SystemTime::now());
                if files == 0 {
                    "Your temporary files are already clean. Check again anyway?".to_string()
                } else {
                    format!("I found about {} of old temporary files. Delete them?", format_bytes(bytes))
                }
            }
            None => "Delete old temporary files?".to_string(),
        }
    }
    fn timeout_secs(&self) -> u64 { 120 }

    fn execute<'a>(
        &self,
        _params: &'a HashMap<String, serde_json::Value>,
        _window: &'a tauri::WebviewWindow,
        _client: &'a reqwest::Client,
        _transcription: &'a str,
        _state: &'a tauri::State<'_, crate::AppState>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let dir = user_temp_dir().ok_or("I couldn't find your temporary files folder.")?;
            let (files, bytes) = tokio::task::spawn_blocking(move || sweep(&dir, true, SystemTime::now()))
                .await
                .map_err(|e| format!("Cleanup task failed: {e}"))?;
            Ok(if files == 0 {
                "There was nothing old enough to clean.".to_string()
            } else {
                format!("Cleaned up {} of temporary files.", format_bytes(bytes))
            })
        })
    }
}

// ------------------------------------------------------------------- theme

pub struct SetThemeTool;

impl DesktopTool for SetThemeTool {
    fn name(&self) -> &str { "set_theme" }
    fn description(&self) -> &str { "Switch Windows between dark mode and light mode." }
    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "mode": { "type": "string", "enum": ["dark", "light", "toggle"] }
            },
            "required": ["mode"]
        })
    }
    fn risk_level(&self) -> ToolRiskLevel { ToolRiskLevel::LowRisk }

    fn execute<'a>(
        &self,
        params: &'a HashMap<String, serde_json::Value>,
        _window: &'a tauri::WebviewWindow,
        _client: &'a reqwest::Client,
        _transcription: &'a str,
        _state: &'a tauri::State<'_, crate::AppState>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let currently_dark = personalize::is_dark_mode();
            let dark = match str_param(params, "mode").unwrap_or("toggle") {
                "dark" => true,
                "light" => false,
                _ => !currently_dark.unwrap_or(false),
            };
            if currently_dark == Some(dark) {
                return Ok(format!("You're already in {} mode.", if dark { "dark" } else { "light" }));
            }
            tokio::task::spawn_blocking(move || personalize::set_dark_mode(dark))
                .await
                .map_err(|e| format!("Theme task failed: {e}"))??;
            Ok(format!("Switched to {} mode.", if dark { "dark" } else { "light" }))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn random_pick_avoids_current() {
        let images: Vec<PathBuf> = ["a.jpg", "b.jpg"].iter().map(PathBuf::from).collect();
        for _ in 0..20 {
            assert_eq!(pick_random(&images, Some(Path::new("a.jpg"))), Some(PathBuf::from("b.jpg")));
        }
        assert_eq!(pick_random(&images[..1], Some(Path::new("a.jpg"))), Some(PathBuf::from("a.jpg")));
        assert_eq!(pick_random(&[], None), None);
    }

    #[test]
    fn finds_images_one_level_deep() {
        let root = std::env::temp_dir().join(format!("byte_wp_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("nature").join("deeper")).unwrap();
        for f in ["a.jpg", "notes.txt", "nature/b.PNG", "nature/deeper/c.jpg"] {
            std::fs::write(root.join(f), b"x").unwrap();
        }
        let names: Vec<String> = wallpaper_images(&root).iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(names.len(), 2, "{names:?}");
        assert!(names.contains(&"a.jpg".to_string()) && names.contains(&"b.PNG".to_string()));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn sweep_only_counts_old_files() {
        let root = std::env::temp_dir().join(format!("byte_sweep_{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("new.tmp"), vec![0u8; 100]).unwrap();
        // Pretend it's two days from now: the file now counts as old.
        let later = SystemTime::now() + Duration::from_secs(48 * 3600);
        assert_eq!(sweep(&root, false, SystemTime::now()), (0, 0));
        assert_eq!(sweep(&root, false, later), (1, 100));
        assert_eq!(sweep(&root, true, later), (1, 100));
        assert!(!root.join("new.tmp").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
