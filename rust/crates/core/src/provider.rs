use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProviderKind {
    Preset,
    Custom,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomModelSpec {
    pub id: String,
    pub name: Option<String>,
    pub context: Option<i64>,
    pub vision: Option<bool>,
    pub tools: Option<bool>,
    #[serde(rename = "recommendedAPI")]
    pub recommended_api: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderProfile {
    pub id: String,
    pub kind: ProviderKind,
    pub name: String,
    pub vendor: String,
    #[serde(rename = "upstreamBaseURL")]
    pub upstream_base_url: String,
    pub inject_session_header: bool,
    pub user_agent: String,
    #[serde(rename = "clientAPIKey")]
    pub client_api_key: String,
    pub custom_models: Option<Vec<CustomModelSpec>>,
}

impl ProviderProfile {
    pub fn opencode_go() -> Self {
        Self {
            id: "opencode-go".to_string(),
            kind: ProviderKind::Preset,
            name: "OpenCode Go".to_string(),
            vendor: "OpenCode Go".to_string(),
            upstream_base_url: "https://opencode.ai/inference/go/openai/v1".to_string(),
            inject_session_header: true,
            user_agent: "opencode-go-bridge/1.0 (WorkBuddy)".to_string(),
            client_api_key: "bridge".to_string(),
            custom_models: None,
        }
    }
}
