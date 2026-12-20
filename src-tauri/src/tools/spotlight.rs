//! `open_file`: find a file on the PC by name, type, folder or date and open
//! it. Works through Spotlight-Win's index, so it needs that app running.

use std::collections::HashMap;
use std::path::Path;

use crate::platform::spotlight::{Item, Match, Query, Spotlight};
use crate::tools::{str_param, DesktopTool, ToolFuture, ToolRiskLevel};

pub struct OpenFileTool;

/// Programs and scripts: a misheard name must never run one of these.
const RUNNABLE: &[&str] = &[
    "exe", "com", "msi", "msix", "msixbundle", "appx", "appxbundle", "appinstaller", "application", "bat", "cmd", "ps1",
    "psm1", "vbs", "vbe", "js", "jse", "wsf", "wsh", "hta", "reg", "scr", "pif", "cpl", "msc", "jar", "py", "pyw", "lnk",
    "url", "sh", "dll", "inf", "chm", "settingcontent-ms",
];

/// Words that describe the request rather than the file's name.
const FILLER: &[&str] = &[
    "my", "the", "a", "an", "latest", "newest", "recent", "recently", "most", "last", "file", "files", "folder", "i",
    "generated", "made", "created", "saved", "open", "play", "find", "show", "me", "and", "with", "from", "in", "using",
    "via", "of", "called", "named",
];

/// Spotlight categories for a file type.
fn categories(kind: &str) -> &'static [&'static str] {
    match kind {
        "audio" => &["AUDIO"],
        "video" => &["VID"],
        "image" => &["IMG"],
        "document" => &["DOC", "PPT", "XLS"],
        _ => &[],
    }
}

/// File type implied by a generic word such as "song" or "photo".
fn type_of_word(word: &str) -> Option<&'static str> {
    Some(match word {
        "music" | "song" | "songs" | "track" | "tracks" | "audio" => "audio",
        "video" | "videos" | "movie" | "movies" | "clip" => "video",
        "photo" | "photos" | "picture" | "pictures" | "image" | "images" => "image",
        "document" | "documents" => "document",
        _ => return None,
    })
}

fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_string)
        .collect()
}

/// Small models often drop the "latest" flag, so also trust the user's words.
fn wants_newest(text: &str) -> bool {
    words(text).iter().any(|w| matches!(w.as_str(), "latest" | "newest" | "recent" | "last"))
}

#[derive(Debug, Clone, PartialEq)]
struct Attempt {
    text: String,
    kind: &'static str,
    within: Option<String>,
}

/// Searches to try in order: first as asked, then looser readings. Every query
/// word must match a name, so one stray word would otherwise find nothing.
fn attempts(query: &str, kind: &str, folder: Option<&str>) -> Vec<Attempt> {
    let raw = words(query);
    let kind = ["audio", "video", "image", "document"]
        .into_iter()
        .find(|k| *k == kind)
        .or_else(|| raw.iter().find_map(|w| type_of_word(w)));
    let named: Vec<&str> = raw.iter().map(String::as_str).filter(|w| !FILLER.contains(w)).collect();
    // "ace music flash" as an audio search: the type already covers "music".
    let specific: Vec<&str> = named.iter().copied().filter(|w| type_of_word(w).is_none()).collect();
    let within = folder.map(str::trim).filter(|f| !f.is_empty()).map(str::to_string);

    let mut list: Vec<Attempt> = Vec::new();
    let mut add = |text: String, kind: Option<&'static str>, within: Option<String>| {
        let attempt = Attempt { text, kind: kind.unwrap_or("any"), within };
        // Something must narrow the search, or "newest" would open any file.
        let narrowed = !attempt.text.is_empty() || attempt.kind != "any" || attempt.within.is_some();
        if narrowed && !list.contains(&attempt) {
            list.push(attempt);
        }
    };
    add(specific.join(" "), kind, within.clone());
    add(named.join(" "), None, within.clone());
    if within.is_some() {
        // The "folder" may have been misheard or be part of the file's name.
        if !specific.is_empty() {
            add(specific.join(" "), kind, None);
        }
    } else if specific.len() > 1 {
        // "ace flash comfyui": one of the words may be a folder.
        for i in (0..specific.len()).rev().take(3) {
            let rest: Vec<&str> = specific.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, w)| *w).collect();
            add(rest.join(" "), kind, Some(specific[i].to_string()));
        }
    } else if let ([word], Some(_)) = (&specific[..], kind) {
        // "latest song from comfyui"
        add(String::new(), kind, Some(word.to_string()));
    }
    list
}

/// "ace_music_flash_00012.mp3" -> "ace music flash 00012".
fn spoken_name(item: &Item) -> String {
    let stem = Path::new(&item.name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    stem.split(['_', '-', ' ']).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
}

fn spoken_choice(item: &Item) -> String {
    // "output > audio" -> "audio"
    match item.location.as_deref().and_then(|l| l.rsplit(" > ").next()).filter(|l| !l.is_empty()) {
        Some(place) => format!("{} in {place}", spoken_name(item)),
        None => spoken_name(item),
    }
}

/// The result to open, or `None` when the user should choose.
fn clear_winner(items: &[Item], newest: bool) -> Option<&Item> {
    let (first, others) = items.split_first()?;
    if first.matched == Match::Fuzzy {
        return None;
    }
    // "Resume_A" is no better an answer to "my resume" than "Sam_Resume", so
    // only a single exact name beats other matches.
    let best = first.matched == Match::Exact && others.iter().all(|o| o.matched != Match::Exact);
    (newest || others.is_empty() || best).then_some(first)
}

async fn find_and_open(
    link: &mut Spotlight,
    params: &HashMap<String, serde_json::Value>,
    transcription: &str,
) -> Result<String, String> {
    let query = str_param(params, "query").unwrap_or("");
    let kind = str_param(params, "type").unwrap_or("any");
    let newest = params.get("latest").and_then(|v| v.as_bool()).unwrap_or(false)
        || wants_newest(query)
        || wants_newest(transcription);
    let attempts = attempts(query, kind, str_param(params, "folder"));
    if attempts.is_empty() {
        return Err("Which file should I look for?".to_string());
    }

    let mut items = Vec::new();
    for attempt in &attempts {
        items = link
            .search(&Query {
                text: &attempt.text,
                kind: "file",
                categories: categories(attempt.kind),
                within: attempt.within.as_deref(),
                newest_first: newest,
                limit: 5,
            })
            .await?;
        if !items.is_empty() {
            break;
        }
    }
    if items.is_empty() {
        let what = if query.is_empty() { "that file" } else { query };
        return Err(format!("I couldn't find {what}. What is the file called?"));
    }

    let Some(item) = clear_winner(&items, newest) else {
        let choices: Vec<String> = items.iter().take(3).map(spoken_choice).collect();
        return Ok(match &choices[..] {
            [only] => format!("I found {only}. Is that the one?"),
            [rest @ .., last] => format!("I found {}, and {last}. Which one?", rest.join(", ")),
            [] => "What is the file called?".to_string(),
        });
    };

    let name = spoken_name(item);
    let ext = Path::new(&item.path).extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    if RUNNABLE.contains(&ext.as_str()) {
        link.reveal(&item.path).await?;
        return Ok(format!("{name} is a program or script, so I've shown it in its folder instead of running it."));
    }
    let asked_where = words(transcription).iter().any(|w| w == "where");
    if asked_where || str_param(params, "action") == Some("show_in_folder") {
        link.reveal(&item.path).await?;
        return Ok(format!("Here's {name} in its folder."));
    }
    link.open(&item.path).await?;
    Ok(format!("Opening {name}."))
}

impl DesktopTool for OpenFileTool {
    fn name(&self) -> &str { "open_file" }
    fn description(&self) -> &str {
        "Search this PC for a saved file by name, type or date, and open or play it, e.g. \"open my latest resume\", \"play the last song I generated with ComfyUI\", \"play sunrise from my recordings folder\", \"find the invoice pdf\". \
         Use for the user's own documents, photos, recordings, and music or videos they made or generated, and whenever they say which folder or app a file is from."
    }
    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "query": {
                    "type": "string",
                    "description": "Words from the file's name, e.g. \"resume\" or \"ace music flash\". Omit if the user gave no name."
                },
                "type": { "type": "string", "enum": ["any", "document", "image", "video", "audio"] },
                "folder": {
                    "type": "string",
                    "description": "Folder or app the file is in, only if the user said one, e.g. \"ComfyUI\" or \"Downloads\""
                },
                "latest": { "type": "boolean", "description": "True if the user wants the latest, newest or last one" },
                "action": { "type": "string", "enum": ["open", "show_in_folder"] }
            }
        })
    }
    fn risk_level(&self) -> ToolRiskLevel { ToolRiskLevel::LowRisk }
    fn timeout_secs(&self) -> u64 { 30 }

    fn execute<'a>(
        &self,
        params: &'a HashMap<String, serde_json::Value>,
        _window: &'a tauri::WebviewWindow,
        _client: &'a reqwest::Client,
        transcription: &'a str,
        _state: &'a tauri::State<'_, crate::AppState>,
    ) -> ToolFuture<'a> {
        Box::pin(async move {
            let mut link = Spotlight::connect()
                .await
                .ok_or("I need Spotlight-Win to find files, and it isn't running.")?;
            find_and_open(&mut link, params, transcription).await
        })
    }
}

/// Best Spotlight match for an app or folder name. `None` if Spotlight isn't
/// running or found nothing.
pub async fn best_match(name: &str, kind: &str) -> Option<(Spotlight, Item)> {
    let mut link = Spotlight::connect().await?;
    let found = link.search(&Query { text: name, kind, limit: 1, ..Default::default() }).await.ok()?;
    found.into_iter().next().map(|item| (link, item))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::platform::spotlight::fake;
    use serde_json::{json, Value};

    /// Run the tool against a fake Spotlight; returns the reply and requests.
    async fn run(params: Value, said: &str, search: impl Fn(&Value) -> Value + Send + 'static) -> (Result<String, String>, Vec<Value>) {
        let (pipe, seen) = fake::serve(move |r| {
            Ok(match r["op"].as_str().unwrap() {
                "hello" => json!({ "version": "0.6.2", "protocol": 1 }),
                "search" => json!({ "results": search(r) }),
                _ => json!({}),
            })
        });
        let mut link = Spotlight::connect_to(&pipe).await.unwrap();
        let reply = find_and_open(&mut link, &serde_json::from_value(params).unwrap(), said).await;
        let requests = seen.lock().unwrap().clone();
        (reply, requests)
    }

    #[tokio::test]
    async fn opens_latest_resume_even_if_model_forgets_the_flag() {
        let (reply, sent) = run(json!({ "query": "resume" }), "Open my latest resume.", |_| json!([
            { "name": "Sam_Resume.pdf", "path": "D:\\Sam_Resume.pdf", "match": "word" },
            { "name": "Resume_old.pdf", "path": "D:\\Resume_old.pdf", "match": "prefix" },
        ])).await;
        assert_eq!(reply.unwrap(), "Opening Sam Resume.");
        assert_eq!(sent[1]["sort"], "modified");
        assert_eq!(sent.last().unwrap()["path"], "D:\\Sam_Resume.pdf");
    }

    #[tokio::test]
    async fn opens_latest_generated_song() {
        let params = json!({ "query": "ace_music_flash", "type": "audio", "folder": "Comfy UI", "latest": true });
        let (reply, sent) = run(params, "play it", |_| json!([
            { "name": "ace_music_flash_00012.mp3", "path": "D:\\ace_music_flash_00012.mp3", "match": "word" },
        ])).await;
        assert_eq!(reply.unwrap(), "Opening ace music flash 00012.");
        assert_eq!((&sent[1]["query"], &sent[1]["within"], &sent[1]["categories"]), (&json!("ace flash"), &json!("Comfy UI"), &json!(["AUDIO"])));
        assert_eq!(sent.last().unwrap()["op"], "open");
    }

    #[tokio::test]
    async fn asks_when_several_files_fit() {
        let (reply, sent) = run(json!({ "query": "resume" }), "open my resume", |_| json!([
            { "name": "Resume_A.pdf", "path": "D:\\Resume_A.pdf", "location": "Downloads", "match": "prefix" },
            { "name": "My_Resume.pdf", "path": "C:\\My_Resume.pdf", "location": "Work > Old", "match": "word" },
        ])).await;
        assert_eq!(reply.unwrap(), "I found Resume A in Downloads, and My Resume in Old. Which one?");
        assert!(sent.iter().all(|r| r["op"] != "open"));
    }

    #[tokio::test]
    async fn shows_the_folder_when_asked_where() {
        let (reply, sent) = run(json!({ "query": "resume" }), "Where is my latest resume?", |_| json!([
            { "name": "Resume.pdf", "path": "D:\\Resume.pdf", "match": "exact" },
        ])).await;
        assert_eq!(reply.unwrap(), "Here's Resume in its folder.");
        assert_eq!(sent.last().unwrap()["op"], "reveal");
    }

    #[tokio::test]
    async fn never_runs_programs_or_scripts() {
        for name in ["setup.BAT", "ace.py", "tool.exe", "x.lnk"] {
            let (reply, sent) = run(json!({ "query": "x" }), "open x", move |_| json!([
                { "name": name, "path": format!("D:\\{name}"), "match": "exact" },
            ])).await;
            assert!(reply.unwrap().contains("instead of running it"));
            assert_eq!(sent.last().unwrap()["op"], "reveal");
        }
    }

    #[tokio::test]
    async fn asks_when_nothing_fits() {
        let (reply, _) = run(json!({ "query": "unicorn" }), "open unicorn", |_| json!([])).await;
        assert_eq!(reply.unwrap_err(), "I couldn't find unicorn. What is the file called?");
        let (reply, sent) = run(json!({ "query": "latest file" }), "open the latest file", |_| json!([])).await;
        assert_eq!(reply.unwrap_err(), "Which file should I look for?");
        assert_eq!(sent.len(), 1, "an unbounded search must not be sent");
    }

    #[test]
    fn looser_readings_try_words_as_folders() {
        let list = attempts("latest song from comfyui", "any", None);
        assert_eq!(list[0], Attempt { text: "comfyui".into(), kind: "audio", within: None });
        assert!(list.contains(&Attempt { text: String::new(), kind: "audio", within: Some("comfyui".into()) }));
    }
}
