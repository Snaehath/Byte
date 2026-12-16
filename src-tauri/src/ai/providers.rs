//! Cloud model providers Byte can use instead of local Ollama models.
//!
//! OpenAI, Gemini and OpenRouter are called through their OpenAI-compatible
//! chat completions endpoints. Claude is called through Anthropic's own
//! Messages API, which has a different request and response shape.

/// API version sent to Anthropic (`anthropic-version` header).
pub const ANTHROPIC_VERSION: &str = "2026-10-21";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CloudProvider {
    OpenAi,
    Anthropic,
    Gemini,
    OpenRouter,
}

impl CloudProvider {
    pub const ALL: [Self; 4] = [Self::OpenAi, Self::Anthropic, Self::Gemini, Self::OpenRouter];

    /// Stable id used in config.json and by the settings UI.
    pub fn id(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
            Self::Gemini => "gemini",
            Self::OpenRouter => "openrouter",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|p| p.id() == id.trim())
    }

    /// Name shown to the user.
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Claude",
            Self::Gemini => "Gemini",
            Self::OpenRouter => "OpenRouter",
        }
    }

    pub fn chat_url(self) -> &'static str {
        match self {
            Self::OpenAi => "https://api.openai.com/v1/chat/completions",
            Self::Anthropic => "https://api.anthropic.com/v1/messages",
            Self::Gemini => "https://generativelanguage.googleapis.com/v1beta/openai/chat/completions",
            Self::OpenRouter => "https://openrouter.ai/api/v1/chat/completions",
        }
    }

    /// Default model: handles conversation, tool calling and images.
    pub fn default_model(self) -> &'static str {
        match self {
            Self::OpenAi => "gpt-4.1-mini",
            Self::Anthropic => "claude-opus-5-5",
            Self::Gemini => "gemini-4-hydrogen",
            Self::OpenRouter => "openai/gpt-4.1-mini",
        }
    }

    /// Windows Credential Manager entry holding this provider's API key.
    /// OpenAI keeps the original entry name so existing keys still work.
    pub fn credential_target(self) -> &'static str {
        match self {
            Self::OpenAi => "Byte:CloudModelApiKey",
            Self::Anthropic => "Byte:CloudApiKey:anthropic",
            Self::Gemini => "Byte:CloudApiKey:gemini",
            Self::OpenRouter => "Byte:CloudApiKey:openrouter",
        }
    }

    /// True when requests use Anthropic's Messages API rather than chat completions.
    pub fn is_anthropic(self) -> bool {
        self == Self::Anthropic
    }

    /// Add this provider's authentication and required headers.
    pub fn authorize(self, req: reqwest::RequestBuilder, api_key: &str) -> reqwest::RequestBuilder {
        match self {
            Self::Anthropic => req.header("x-api-key", api_key).header("anthropic-version", ANTHROPIC_VERSION),
            // Optional attribution header: shows requests as "Byte" in the OpenRouter dashboard.
            Self::OpenRouter => req.bearer_auth(api_key).header("X-OpenRouter-Title", "Byte"),
            Self::OpenAi | Self::Gemini => req.bearer_auth(api_key),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for p in CloudProvider::ALL {
            assert_eq!(CloudProvider::from_id(p.id()), Some(p));
        }
        assert_eq!(CloudProvider::from_id("vertex"), None);
    }
}
