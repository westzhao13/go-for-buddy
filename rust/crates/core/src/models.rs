use serde_json::Value;

#[derive(Debug, Clone, PartialEq)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub r#type: Option<String>,
    pub context: i64,
    pub vision: bool,
    pub tools: bool,
    pub quota_usd: Option<i64>,
    pub limited_regions: bool,
    pub training_required: bool,
    pub recommended_api: String,
}

impl ModelInfo {
    pub fn is_chat(&self) -> bool {
        self.r#type.as_deref() == Some("chat")
    }
}

pub fn parse_models(data: &[u8]) -> Vec<ModelInfo> {
    let Ok(root) = serde_json::from_slice::<Value>(data) else {
        return Vec::new();
    };
    let items = match &root {
        Value::Array(items) => items.as_slice(),
        Value::Object(map) => map
            .get("data")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
        _ => return Vec::new(),
    };
    items.iter().filter_map(parse_model).collect()
}

fn parse_model(json: &Value) -> Option<ModelInfo> {
    let id = json.get("id")?.as_str()?.to_string();
    let name = json
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(&id)
        .to_string();
    let limit = json.get("limit");
    let context = limit
        .and_then(|limit| limit.get("context"))
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let vision = json
        .get("modalities")
        .and_then(|modalities| modalities.get("input"))
        .and_then(Value::as_array)
        .map(|inputs| {
            inputs
                .iter()
                .filter_map(Value::as_str)
                .any(|input| input.starts_with("image/"))
        })
        .unwrap_or(false);
    let tools = json
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("tools"))
        .and_then(|tools| tools.get("supported"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let go = json.get("go");
    let quota_usd = go
        .and_then(|go| go.get("monthly_usage"))
        .and_then(|usage| usage.get("go"))
        .and_then(Value::as_i64);
    let limited_regions = go
        .and_then(|go| go.get("limited_regions"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let training_required = go
        .and_then(|go| go.get("training"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    Some(ModelInfo {
        id,
        name,
        r#type: json.get("type").and_then(Value::as_str).map(str::to_string),
        context,
        vision,
        tools,
        quota_usd,
        limited_regions,
        training_required,
        recommended_api: json
            .get("recommended_api")
            .and_then(Value::as_str)
            .unwrap_or("chat-completions")
            .to_string(),
    })
}
