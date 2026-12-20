//! Optional link to Spotlight-Win, a separate launcher app that indexes apps,
//! files and folders. When it is running, Byte searches and opens things
//! through its local named pipe; when it isn't, connecting fails fast and
//! callers fall back to Byte's own lookups.
//!
//! Protocol 1: one JSON object per line each way over `PIPE`. The server drops
//! idle connections, so connect per task instead of keeping a link open.

use std::time::Duration;

use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};

pub const PIPE: &str = r"\\.\pipe\spotlight-win.v1";
const PROTOCOL: u64 = 1;
const CONNECT_TIMEOUT: Duration = Duration::from_millis(400);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(4);
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const ERROR_PIPE_BUSY: i32 = 231;

#[link(name = "user32")]
extern "system" {
    fn AllowSetForegroundWindow(pid: u32) -> i32;
}

/// How well a result's name fits the query, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Match {
    Exact,
    Prefix,
    Acronym,
    Word,
    /// Nothing was searched by name; the item only passed the filters.
    Filter,
    /// A loose guess. Also used for kinds this version doesn't know.
    #[default]
    #[serde(other)]
    Fuzzy,
}

#[derive(Debug, Clone, Deserialize)]
pub struct Item {
    pub name: String,
    pub path: String,
    #[serde(default)]
    pub location: Option<String>,
    #[serde(default, rename = "match")]
    pub matched: Match,
}

#[derive(Debug, Clone, Default)]
pub struct Query<'a> {
    pub text: &'a str,
    /// app, file or folder.
    pub kind: &'a str,
    /// Spotlight categories such as DOC or AUDIO; empty means all.
    pub categories: &'a [&'a str],
    /// Only items inside a folder with this name.
    pub within: Option<&'a str>,
    pub newest_first: bool,
    pub limit: u32,
}

impl Query<'_> {
    fn to_json(&self) -> Value {
        let mut body = json!({
            "op": "search",
            "query": self.text,
            "kind": self.kind,
            "sort": if self.newest_first { "modified" } else { "relevance" },
            "limit": self.limit,
        });
        if !self.categories.is_empty() {
            body["categories"] = json!(self.categories);
        }
        if let Some(folder) = self.within {
            body["within"] = json!(folder);
        }
        body
    }
}

/// The `data` of a response line, or a message fit to be spoken.
fn parse_response(line: &str, id: u64) -> Result<Value, String> {
    let mut value: Value = serde_json::from_str(line).map_err(|_| "Spotlight closed the connection.".to_string())?;
    if value["id"].as_u64() != Some(id) {
        return Err("Spotlight's answer didn't match the request.".to_string());
    }
    if value["ok"].as_bool() == Some(true) {
        return Ok(value["data"].take());
    }
    log::warn!("Spotlight error: {}", value["error"]);
    Err(match value["error"]["code"].as_str() {
        Some("not_found") => "That file isn't there any more.",
        Some("not_indexed") => "Spotlight doesn't have that in its index.",
        _ => "Spotlight couldn't do that.",
    }
    .to_string())
}

pub struct Spotlight {
    stream: BufReader<NamedPipeClient>,
    next_id: u64,
    pid: u32,
    pub version: String,
}

impl Spotlight {
    /// Connect to a running Spotlight-Win. Returns `None` quickly if it isn't
    /// running, is too old, or speaks another protocol version.
    pub async fn connect() -> Option<Self> {
        Self::connect_to(PIPE).await
    }

    pub async fn connect_to(pipe: &str) -> Option<Self> {
        tokio::time::timeout(CONNECT_TIMEOUT, async {
            let client = loop {
                match ClientOptions::new().open(pipe) {
                    Ok(client) => break client,
                    Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                    }
                    Err(_) => return None,
                }
            };
            let mut link = Self { stream: BufReader::new(client), next_id: 1, pid: 0, version: String::new() };
            let hello = link.exchange(json!({ "op": "hello" })).await.ok()?;
            if hello["protocol"].as_u64() != Some(PROTOCOL) {
                log::warn!("Spotlight-Win uses protocol {}, expected {PROTOCOL}", hello["protocol"]);
                return None;
            }
            link.version = hello["version"].as_str().unwrap_or("unknown").to_string();
            link.pid = hello["pid"].as_u64().and_then(|p| u32::try_from(p).ok()).unwrap_or(0);
            Some(link)
        })
        .await
        .ok()
        .flatten()
    }

    async fn exchange(&mut self, mut body: Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        body["id"] = json!(id);
        let lost = |e: std::io::Error| {
            log::warn!("Spotlight link lost: {e}");
            "I lost the connection to Spotlight.".to_string()
        };
        self.stream.get_mut().write_all(format!("{body}\n").as_bytes()).await.map_err(lost)?;
        let mut line = String::new();
        (&mut self.stream).take(MAX_RESPONSE_BYTES).read_line(&mut line).await.map_err(lost)?;
        parse_response(&line, id)
    }

    async fn request(&mut self, body: Value) -> Result<Value, String> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.exchange(body))
            .await
            .map_err(|_| "Spotlight took too long to answer.".to_string())?
    }

    pub async fn search(&mut self, query: &Query<'_>) -> Result<Vec<Item>, String> {
        let mut data = self.request(query.to_json()).await?;
        serde_json::from_value(data["results"].take()).map_err(|e| {
            log::warn!("Unreadable Spotlight results: {e}");
            "I couldn't read Spotlight's results.".to_string()
        })
    }

    /// Open an indexed item with its default app. This also teaches
    /// Spotlight's ranking.
    pub async fn open(&mut self, path: &str) -> Result<(), String> {
        self.allow_foreground();
        self.request(json!({ "op": "open", "path": path })).await.map(|_| ())
    }

    /// Show an indexed item in File Explorer.
    pub async fn reveal(&mut self, path: &str) -> Result<(), String> {
        self.allow_foreground();
        self.request(json!({ "op": "reveal", "path": path })).await.map(|_| ())
    }

    /// Pass on the right to take focus, so the opened window doesn't stay
    /// behind the others. Best effort.
    fn allow_foreground(&self) {
        if self.pid != 0 {
            unsafe { AllowSetForegroundWindow(self.pid) };
        }
    }
}

/// Stand-in for Spotlight-Win on a private pipe, for tests.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::sync::{Arc, Mutex};
    use tokio::net::windows::named_pipe::ServerOptions;

    /// Serve one connection; returns the pipe name and the requests received.
    /// `answer` gives the response data, or an error code.
    pub fn serve(
        answer: impl Fn(&Value) -> Result<Value, &'static str> + Send + 'static,
    ) -> (String, Arc<Mutex<Vec<Value>>>) {
        let name = format!(r"\\.\pipe\byte-test-{}", uuid::Uuid::new_v4());
        let server = ServerOptions::new().first_pipe_instance(true).create(&name).unwrap();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        tokio::spawn(async move {
            server.connect().await.unwrap();
            let mut stream = BufReader::new(server);
            let mut line = String::new();
            while stream.read_line(&mut line).await.unwrap_or(0) > 0 {
                let request: Value = serde_json::from_str(&line).unwrap();
                line.clear();
                let reply = match answer(&request) {
                    Ok(data) => json!({ "id": request["id"], "ok": true, "data": data }),
                    Err(code) => json!({ "id": request["id"], "ok": false, "error": { "code": code, "message": "" } }),
                };
                log.lock().unwrap().push(request);
                if stream.get_mut().write_all(format!("{reply}\n").as_bytes()).await.is_err() {
                    break;
                }
            }
        });
        (name, seen)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_spotlight_fails_fast() {
        let started = std::time::Instant::now();
        assert!(Spotlight::connect_to(r"\\.\pipe\byte-test-nobody-home").await.is_none());
        assert!(started.elapsed() < Duration::from_millis(300));
    }

    #[tokio::test]
    async fn talks_over_a_real_pipe() {
        let (pipe, seen) = fake::serve(|r| match r["op"].as_str().unwrap() {
            "hello" => Ok(json!({ "version": "0.6.2", "protocol": 1 })),
            "search" => Ok(json!({ "results": [
                { "name": "a.mp3", "path": "D:\\a.mp3", "location": null, "match": "word", "new_field": 1 },
                { "name": "b.mp3", "path": "D:\\b.mp3", "match": "something-new" },
            ] })),
            _ => Err("not_found"),
        });
        let mut link = Spotlight::connect_to(&pipe).await.expect("connects");
        assert_eq!(link.version, "0.6.2");
        let query = Query { text: "a", kind: "file", categories: &["AUDIO"], within: Some("comfy ui"), newest_first: true, limit: 5 };
        let found = link.search(&query).await.unwrap();
        assert_eq!((found[0].matched, found[1].matched), (Match::Word, Match::Fuzzy));
        assert_eq!(link.open("D:\\b").await.unwrap_err(), "That file isn't there any more.");
        assert_eq!(seen.lock().unwrap()[1], json!({
            "id": 2, "op": "search", "query": "a", "kind": "file", "categories": ["AUDIO"],
            "within": "comfy ui", "sort": "modified", "limit": 5
        }));
    }

    #[tokio::test]
    async fn other_protocol_versions_are_ignored() {
        let (pipe, _) = fake::serve(|_| Ok(json!({ "version": "9", "protocol": 2 })));
        assert!(Spotlight::connect_to(&pipe).await.is_none());
    }

    #[test]
    fn rejects_bad_replies() {
        assert!(parse_response(r#"{"id":1,"ok":true,"data":{}}"#, 2).is_err());
        assert!(parse_response("", 1).is_err());
    }
}
