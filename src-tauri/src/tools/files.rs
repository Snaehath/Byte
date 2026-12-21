use std::collections::HashMap;
use std::path::{Path, PathBuf};
use crate::platform::windows::{known_folder, shell_open};
use crate::platform::spotlight::Match;
use crate::tools::spotlight::best_match;
use crate::tools::{str_param, DesktopTool, ToolFuture};

/// Resolve spoken folder names ("downloads", "my documents") or full paths.
fn resolve_folder(spoken: &str) -> Option<PathBuf> {
    let lower = spoken.trim().to_lowercase();
    let lower = lower.trim_start_matches("my ").trim_end_matches(" folder");
    let home = std::env::var("USERPROFILE").ok().map(PathBuf::from);
    let known = match lower {
        "downloads" | "download" => Some("downloads"),
        "documents" | "docs" => Some("documents"),
        "desktop" => Some("desktop"),
        "pictures" | "photos" | "images" => Some("pictures"),
        "music" => Some("music"),
        "videos" => Some("videos"),
        _ => None,
    };
    let path = match (known, lower) {
        // Ask Windows, so relocated folders (e.g. D:\Downloads) are found.
        (Some(id), _) => known_folder(id).or_else(|| home.map(|h| h.join(id)))?,
        (None, "home" | "user") => home?,
        (None, _) => PathBuf::from(spoken.trim()),
    };
    path.is_dir().then_some(path)
}

/// Lowercase letters and digits only, with a trailing plural "s" dropped, so
/// "Desktop-Wallpapers" and "desktop wallpaper" compare equal.
fn normalize_name(name: &str) -> String {
    let n: String = name.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect();
    match n.strip_suffix('s') {
        Some(stem) if stem.len() >= 3 => stem.to_string(),
        _ => n,
    }
}

/// Folders worth searching when the user names a folder without a path.
fn default_search_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = ["downloads", "pictures", "desktop", "documents"]
        .iter()
        .filter_map(|id| resolve_folder(id))
        .collect();
    if let Some(home) = std::env::var("USERPROFILE").ok().map(PathBuf::from) {
        roots.push(home);
    }
    roots.dedup();
    roots
}

/// Find a folder from a spoken description: a known name ("downloads"), a
/// full path, or a folder name ("desktop wallpapers"), optionally inside a
/// known location ("in downloads"). Searches a few levels deep and prefers
/// exact name matches, then the shallowest partial match.
pub fn find_folder(spoken: &str, location: Option<&str>) -> Option<PathBuf> {
    let spoken = spoken.trim();
    if spoken.is_empty() {
        return location.and_then(resolve_folder);
    }
    if let Some(path) = resolve_folder(spoken) {
        return Some(path);
    }

    // "wallpapers in downloads" -> name "wallpapers", location "downloads".
    let (name, location) = match (location.map(str::trim).filter(|l| !l.is_empty()), spoken.to_lowercase().rfind(" in ")) {
        (Some(loc), _) => (spoken, Some(loc.to_string())),
        (None, Some(i)) => (&spoken[..i], Some(spoken[i + 4..].to_string())),
        (None, None) => (spoken, None),
    };
    let name = name.trim().trim_start_matches("the ").trim_end_matches(" folder");
    let target = normalize_name(name);
    if target.is_empty() {
        return None;
    }

    let roots = match location.as_deref().and_then(resolve_folder) {
        Some(root) => vec![root],
        None => default_search_roots(),
    };

    const MAX_DEPTH: usize = 3;
    const MAX_DIRS: usize = 4000;
    let mut best: Option<(u8, usize, PathBuf)> = None; // (rank, depth, path); lower is better
    let mut queue: std::collections::VecDeque<(PathBuf, usize)> = roots.into_iter().filter(|r| r.is_dir()).map(|r| (r, 0)).collect();
    let mut visited = 0;
    while let Some((dir, depth)) = queue.pop_front() {
        visited += 1;
        if visited > MAX_DIRS {
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if file_name.starts_with('.') || matches!(file_name.as_str(), "AppData" | "node_modules" | "$RECYCLE.BIN") {
                continue;
            }
            let candidate = normalize_name(&file_name);
            let rank = if candidate == target {
                0
            } else if target.len() >= 4 && (candidate.contains(&target) || (candidate.len() >= 4 && target.contains(&candidate))) {
                1
            } else {
                2
            };
            if rank < 2 && best.as_ref().map_or(true, |(r, d, _)| (rank, depth) < (*r, *d)) {
                best = Some((rank, depth, entry.path()));
            }
            if depth + 1 < MAX_DEPTH {
                queue.push_back((entry.path(), depth + 1));
            }
        }
        if matches!(best, Some((0, _, _))) {
            break;
        }
    }
    best.map(|(_, _, path)| path)
}

pub fn folder_label(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

pub struct OpenFolderTool;

impl DesktopTool for OpenFolderTool {
    fn name(&self) -> &str { "open_folder" }
    fn description(&self) -> &str { "Open a folder in File Explorer, e.g. downloads, documents, desktop, pictures, or a full path." }
    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Folder name (downloads, documents, desktop, pictures, music, videos) or a full path"
                }
            },
            "required": ["path"]
        })
    }

    fn execute<'a>(
        &self,
        params: &'a HashMap<String, serde_json::Value>,
        _window: &'a tauri::WebviewWindow,
        _client: &'a reqwest::Client,
        _transcription: &'a str,
        _state: &'a tauri::State<'_, crate::AppState>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let spoken = str_param(params, "path").ok_or("Which folder should I open?")?;
            let path = match resolve_folder(spoken) {
                Some(path) => path,
                None => {
                    // Spotlight-Win, if running, also covers the other drives.
                    if let Some((mut link, item)) = best_match(spoken, "folder").await {
                        if item.matched == Match::Exact && link.open(&item.path).await.is_ok() {
                            return Ok(format!("Opening {}.", item.name));
                        }
                    }
                    let name = spoken.to_string();
                    tokio::task::spawn_blocking(move || find_folder(&name, None))
                        .await
                        .map_err(|e| format!("Folder search failed: {e}"))?
                        .ok_or_else(|| format!("I couldn't find a folder called {spoken}. Where is it?"))?
                }
            };
            shell_open(&path.to_string_lossy(), None)?;
            Ok(format!("Opening {}.", folder_label(&path)))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_normalize() {
        assert_eq!(normalize_name("Desktop-Wallpapers"), normalize_name("desktop wallpaper"));
        assert_eq!(normalize_name("Bus"), "bus");
    }

    #[test]
    fn finds_nested_folder_by_spoken_name() {
        let root = std::env::temp_dir().join(format!("byte_find_{}", uuid::Uuid::new_v4()));
        let target = root.join("Stuff").join("Desktop Wallpapers");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::create_dir_all(root.join("Wallpaper Engine backup")).unwrap();
        let loc = root.to_string_lossy().into_owned();

        assert_eq!(find_folder("desktop wallpapers", Some(&loc)), Some(target.clone()));
        assert_eq!(find_folder(&format!("desktop wallpaper folder in {loc}"), None), Some(target.clone()));
        assert_eq!(find_folder("nothing like this", Some(&loc)), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
