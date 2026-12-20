pub mod apps;
pub mod browser;
pub mod windows;
pub mod files;
pub mod system;
pub mod clipboard;
pub mod utility;
pub mod memory;
pub mod vision;
pub mod media;
pub mod housekeeping;
pub mod spotlight;

use serde::Deserialize;
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

#[derive(serde::Serialize, Deserialize, Debug, Clone)]
pub struct ToolCall {
    pub tool: String,
    pub parameters: HashMap<String, serde_json::Value>,
}

pub fn parse_tool_call(text: &str) -> Option<ToolCall> {
    let text = text.trim();
    let start = text.find('{')?;
    let end = text.rfind('}')?;
    if end > start {
        let json_str = &text[start..=end];
        if let Ok(tc) = serde_json::from_str::<ToolCall>(json_str) {
            return Some(tc);
        }
        let cleaned = json_str
            .replace("\\n", " ")
            .replace("\\\"", "\"");
        if let Ok(tc) = serde_json::from_str::<ToolCall>(&cleaned) {
            return Some(tc);
        }
        None
    } else {
        None
    }
}

pub fn coerce_to_u64(val: &serde_json::Value) -> Option<u64> {
    match val {
        serde_json::Value::Number(n) => n.as_u64(),
        serde_json::Value::String(s) => s.parse::<u64>().ok(),
        _ => None,
    }
}

pub fn coerce_to_f64(val: &serde_json::Value) -> Option<f64> {
    match val {
        serde_json::Value::Number(n) => n.as_f64(),
        serde_json::Value::String(s) => s.parse::<f64>().ok(),
        _ => None,
    }
}

/// A trimmed, non-empty string parameter.
pub fn str_param<'a>(params: &'a HashMap<String, serde_json::Value>, key: &str) -> Option<&'a str> {
    params.get(key).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty())
}

pub type ToolFuture<'a> = Pin<Box<dyn Future<Output = Result<String, String>> + Send + 'a>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
pub enum ToolRiskLevel {
    /// Read-only, informational, timers, notifications, system stats
    Safe,
    /// Window management, application launch, browser navigation, clipboard
    LowRisk,
    /// Irreversible changes such as emptying the Recycle Bin or deleting files
    Destructive,
}

pub trait DesktopTool: Send + Sync {
    fn name(&self) -> &str;
    fn description(&self) -> &str;
    fn parameters_schema(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {}
        })
    }
    fn risk_level(&self) -> ToolRiskLevel {
        ToolRiskLevel::Safe
    }
    fn requires_confirmation(&self) -> bool {
        self.risk_level() == ToolRiskLevel::Destructive
    }
    /// Spoken question asked before running a tool that needs confirmation.
    fn confirmation_prompt(&self, _params: &HashMap<String, serde_json::Value>) -> String {
        format!("Should I go ahead with {}?", self.name().replace('_', " "))
    }
    /// When true, the tool output is raw data: the model turns it into a spoken
    /// answer to the user's actual question instead of reading it verbatim.
    fn answer_from_result(&self) -> bool {
        false
    }
    /// Maximum time this tool may run.
    fn timeout_secs(&self) -> u64 {
        crate::core::TOOL_TIMEOUT_SECS
    }
    fn execute<'a>(
        &self,
        params: &'a HashMap<String, serde_json::Value>,
        window: &'a tauri::WebviewWindow,
        client: &'a reqwest::Client,
        transcription: &'a str,
        state: &'a tauri::State<'_, crate::AppState>,
    ) -> ToolFuture<'a>;
}

pub struct ToolRegistry {
    pub tools: HashMap<&'static str, Box<dyn DesktopTool>>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolRegistry {
    pub fn new() -> Self {
        let mut tools: HashMap<&'static str, Box<dyn DesktopTool>> = HashMap::new();
        tools.insert("open_application", Box::new(apps::OpenApplicationTool));
        tools.insert("open_url", Box::new(browser::OpenUrlTool));
        tools.insert("web_search", Box::new(browser::WebSearchTool));
        tools.insert("window_control", Box::new(windows::WindowControlTool));
        tools.insert("open_folder", Box::new(files::OpenFolderTool));
        tools.insert("system_control", Box::new(system::SystemControlTool));
        tools.insert("get_system_stats", Box::new(system::GetSystemStatsTool));
        tools.insert("clipboard_access", Box::new(clipboard::ClipboardAccessTool));
        tools.insert("set_timer", Box::new(utility::SetTimerTool));
        tools.insert("show_notification", Box::new(utility::ShowNotificationTool));
        tools.insert("update_memory", Box::new(memory::UpdateMemoryTool));
        tools.insert("analyze_screen", Box::new(vision::AnalyzeScreenTool));
        tools.insert("play_media", Box::new(media::PlayMediaTool));
        tools.insert("open_file", Box::new(spotlight::OpenFileTool));
        tools.insert("set_wallpaper", Box::new(housekeeping::SetWallpaperTool));
        tools.insert("empty_recycle_bin", Box::new(housekeeping::EmptyRecycleBinTool));
        tools.insert("clean_temp_files", Box::new(housekeeping::CleanTempFilesTool));
        tools.insert("set_theme", Box::new(housekeeping::SetThemeTool));
        Self { tools }
    }

    pub fn get_openai_tools(&self) -> Vec<serde_json::Value> {
        let mut tools = Vec::new();
        let mut sorted_keys: Vec<&&str> = self.tools.keys().collect();
        sorted_keys.sort();
        for key in sorted_keys {
            if let Some(tool) = self.tools.get(*key) {
                tools.push(serde_json::json!({
                    "type": "function",
                    "function": {
                        "name": tool.name(),
                        "description": tool.description(),
                        "parameters": tool.parameters_schema()
                    }
                }));
            }
        }
        tools
    }

    pub fn get_tool(&self, name: &str) -> Option<&dyn DesktopTool> {
        self.tools.get(name).map(|tool| tool.as_ref())
    }

    pub fn validate_execution(&self, tool_name: &str, confirmed: bool) -> Result<(), String> {
        if let Some(tool) = self.tools.get(tool_name) {
            if tool.requires_confirmation() && !confirmed {
                return Err(format!(
                    "Tool '{}' requires explicit user confirmation before execution.",
                    tool.name()
                ));
            }
            Ok(())
        } else {
            Err(format!("Unknown tool: {}", tool_name))
        }
    }

    pub async fn execute_tool(
        &self,
        tool_call: &ToolCall,
        window: &tauri::WebviewWindow,
        client: &reqwest::Client,
        transcription: &str,
        state: &tauri::State<'_, crate::AppState>,
        confirmed: bool,
    ) -> Result<String, String> {
        self.validate_execution(&tool_call.tool, confirmed)?;
        let tool = self.tools.get(tool_call.tool.as_str())
            .ok_or_else(|| format!("Unknown tool: {}", tool_call.tool))?;
        tool.execute(&tool_call.parameters, window, client, transcription, state).await
    }
}

pub fn extract_think(text: &str) -> (String, String) {
    if let Some(start) = text.find("<think>") {
        if let Some(end) = text.find("</think>") {
            let thinking = text[start + 7..end].trim().to_string();
            let response = format!("{}{}", &text[..start], &text[end + 8..]).trim().to_string();
            return (thinking, response);
        }
    }
    ("".to_string(), text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_tool_call() {
        let input = r#"{"tool": "open_application", "parameters": {"name": "notepad"}}"#;
        let parsed = parse_tool_call(input).expect("Should parse valid tool call");
        assert_eq!(parsed.tool, "open_application");
        assert_eq!(parsed.parameters.get("name").unwrap(), "notepad");
    }

    #[test]
    fn test_parse_tool_call_embedded() {
        let input = r#"Here is the call: {"tool": "window_control", "parameters": {"action": "minimize"}} thanks!"#;
        let parsed = parse_tool_call(input).expect("Should extract embedded tool call");
        assert_eq!(parsed.tool, "window_control");
    }

    #[test]
    fn test_tool_risk_level_policy() {
        let registry = ToolRegistry::new();
        let screen_tool = registry.get_tool("analyze_screen").expect("analyze_screen must exist");
        assert!(screen_tool.requires_confirmation());
        assert!(registry.get_tool("organize_folder").is_none());

        let stats_tool = registry.get_tool("get_system_stats").expect("get_system_stats must exist");
        assert_eq!(stats_tool.risk_level(), ToolRiskLevel::Safe);
        assert!(!stats_tool.requires_confirmation());
    }

    #[test]
    fn test_validate_execution_policy() {
        let registry = ToolRegistry::new();
        // Tool needing confirmation, without it -> BLOCKED
        let unconfirmed_res = registry.validate_execution("analyze_screen", false);
        assert!(unconfirmed_res.is_err(), "Confirmable tool must be blocked without confirmation");
        assert!(unconfirmed_res.unwrap_err().contains("requires explicit user confirmation"));

        // Tool needing confirmation, with it -> ALLOWED
        let confirmed_res = registry.validate_execution("analyze_screen", true);
        assert!(confirmed_res.is_ok(), "Confirmable tool must be allowed with confirmation");

        // Safe tool without confirmation -> ALLOWED
        let safe_res = registry.validate_execution("get_system_stats", false);
        assert!(safe_res.is_ok(), "Safe tool must be allowed without confirmation");

        // Unknown tool -> BLOCKED
        let unknown_res = registry.validate_execution("non_existent_tool", false);
        assert!(unknown_res.is_err());
    }

    #[test]
    fn test_parse_tool_call_malformed() {
        assert!(parse_tool_call("").is_none());
        assert!(parse_tool_call("just random text without braces").is_none());
        assert!(parse_tool_call(r#"{"tool": "broken"#).is_none());
        assert!(parse_tool_call(r#"{"tool": 12345, "parameters": {}}"#).is_none());
        assert!(parse_tool_call(r#"{"missing_tool_field": true}"#).is_none());
    }

    #[test]
    fn test_coerce_edge_cases() {
        use serde_json::json;
        // u64 coercion
        assert_eq!(coerce_to_u64(&json!(42)), Some(42));
        assert_eq!(coerce_to_u64(&json!("100")), Some(100));
        assert_eq!(coerce_to_u64(&json!("not_a_number")), None);
        assert_eq!(coerce_to_u64(&json!(null)), None);
        assert_eq!(coerce_to_u64(&json!({"obj": 1})), None);
        assert_eq!(coerce_to_u64(&json!([1, 2, 3])), None);

        // f64 coercion
        assert_eq!(coerce_to_f64(&json!(1.25)), Some(1.25));
        assert_eq!(coerce_to_f64(&json!("2.5")), Some(2.5));
        assert_eq!(coerce_to_f64(&json!("invalid")), None);
        assert_eq!(coerce_to_f64(&json!(null)), None);
    }
}

