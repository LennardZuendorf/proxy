//! Shared immutable transport for a single hosted-provider credential.
use crate::{quota::Observation, rig_hosted};
use rig_core::wire::Secret;
use rig_reqwest::reqwest::{
    self,
    header::{AUTHORIZATION, HeaderMap, HeaderValue, USER_AGENT},
};
use serde_json::{Map, Value};
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostedProvider {
    Ollama,
    Go,
    Openrouter,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Protocol {
    Responses,
    Messages,
}
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostedError {
    InvalidRequest,
    Unauthorized,
    Forbidden,
    Payment,
    Throttled {
        retry_at: Option<SystemTime>,
    },
    /// The account can serve nothing until `retry_at`, or for an unknown time.
    Exhausted {
        retry_at: Option<SystemTime>,
    },
    Unavailable,
    /// The upstream answered with this 5xx status.
    Server {
        status: u16,
        retry_at: Option<SystemTime>,
    },
    InvalidResponse,
}
pub struct ModelCapabilities {
    text: bool,
    tools: bool,
    /// `None` if the catalog does not say.
    efforts: Option<Vec<String>>,
    responses: bool,
    messages: bool,
    images: bool,
    reasoning: bool,
}

impl ModelCapabilities {
    pub fn compatible(
        &self,
        provider: HostedProvider,
        protocol: Protocol,
        tools: bool,
        effort: Option<&str>,
    ) -> Result<(), &'static str> {
        let spoken = match protocol {
            Protocol::Responses => self.responses,
            Protocol::Messages => self.messages,
        };
        if !spoken {
            return Err("protocol_unsupported");
        }
        if !self.text {
            return Err("text_unsupported");
        }
        if tools && !self.tools {
            return Err("tools_unverified");
        }
        let listed = |effort| match &self.efforts {
            Some(efforts) => efforts.iter().any(|value| value == effort),
            None => provider != HostedProvider::Go,
        };
        if effort.is_some_and(|effort| !listed(effort)) {
            return Err("effort_unverified");
        }
        Ok(())
    }

    /// Whether the model takes the kinds of content in the body's history.
    pub fn accepts(&self, body: &Value) -> Result<(), &'static str> {
        let history = &body[if body.get("input").is_some() {
            "input"
        } else {
            "messages"
        }];
        if !self.images && holds(history, &["input_image", "image"]) {
            return Err("This model takes no images.");
        }
        if !self.reasoning && holds(history, &["reasoning", "thinking", "redacted_thinking"]) {
            return Err("This model takes no reasoning items.");
        }
        if !self.tools && holds(history, &["custom_tool_call", "custom_tool_call_output"]) {
            return Err("This model takes no custom tool calls.");
        }
        Ok(())
    }
}

/// Whether a history has a part of one of these types. Tool arguments are not parts.
fn holds(value: &Value, kinds: &[&str]) -> bool {
    match value {
        Value::Array(values) => values.iter().any(|value| holds(value, kinds)),
        Value::Object(object) => {
            object
                .get("type")
                .and_then(Value::as_str)
                .is_some_and(|kind| kinds.contains(&kind))
                || ["content", "output"]
                    .iter()
                    .filter_map(|key| object.get(*key))
                    .any(|value| holds(value, kinds))
        }
        _ => false,
    }
}

/// OpenRouter leaves out what it does not know, which rules nothing out.
fn openrouter_capabilities(row: &Value) -> ModelCapabilities {
    let list = |side: &str| -> Option<Vec<String>> {
        row.pointer(side)?
            .as_array()?
            .iter()
            .map(|value| value.as_str().map(str::to_owned))
            .collect()
    };
    let allows = |side: &str, names: &[&str]| {
        list(side).is_none_or(|values| values.iter().any(|value| names.contains(&value.as_str())))
    };
    const INPUT: &str = "/architecture/input_modalities";
    const PARAMETERS: &str = "/supported_parameters";
    ModelCapabilities {
        text: allows(INPUT, &["text"]) && allows("/architecture/output_modalities", &["text"]),
        tools: allows(PARAMETERS, &["tools"]),
        efforts: list("/reasoning/supported_efforts"),
        responses: allows("/endpoints", &["/api/v1/responses"]),
        messages: allows("/endpoints", &["/api/v1/messages"]),
        images: allows(INPUT, &["image"]),
        reasoning: allows(
            PARAMETERS,
            &["reasoning", "reasoning_effort", "include_reasoning"],
        ),
    }
}

pub(crate) fn models(
    provider: HostedProvider,
    catalog: &Value,
) -> Result<HashMap<String, ModelCapabilities>, HostedError> {
    let (list_key, id_key) = match provider {
        HostedProvider::Ollama => ("models", "name"),
        HostedProvider::Go | HostedProvider::Openrouter => ("data", "id"),
    };
    let rows = catalog[list_key]
        .as_array()
        .ok_or(HostedError::InvalidResponse)?;
    let mut models = HashMap::new();
    let mut seen = HashSet::new();
    for row in rows {
        let Some(id) = row[id_key].as_str().filter(|id| !id.is_empty()) else {
            continue;
        };
        if !seen.insert(id) {
            models.remove(id);
            continue;
        }
        if provider == HostedProvider::Openrouter {
            models.insert(id.to_owned(), openrouter_capabilities(row));
            continue;
        }
        let text = |side| {
            row.pointer(side)
                .and_then(Value::as_array)
                .is_some_and(|values| values.iter().any(|value| value.as_str() == Some("text")))
        };
        let caps = ModelCapabilities {
            text: provider == HostedProvider::Ollama
                || (row["type"].as_str() == Some("chat")
                    && text("/modalities/input")
                    && text("/modalities/output")),
            tools: provider == HostedProvider::Ollama
                || row
                    .pointer("/capabilities/tools/supported")
                    .and_then(Value::as_bool)
                    == Some(true),
            efforts: row
                .pointer("/capabilities/reasoning/effort")
                .or_else(|| row.pointer("/capabilities/reasoning/efforts"))
                .and_then(Value::as_array)
                .map(|values| {
                    let names = values.iter().filter_map(Value::as_str);
                    names.map(str::to_owned).collect()
                }),
            responses: true,
            messages: true,
            // `HostedConnection::accepts` decides for every model of these providers.
            images: true,
            reasoning: true,
        };
        models.insert(id.to_owned(), caps);
    }
    Ok(models)
}

#[derive(Clone)]
pub struct HostedConnection {
    provider: HostedProvider,
    base: String,
    key: Secret,
    authorization: HeaderValue,
    client: reqwest::Client,
}
impl HostedConnection {
    pub fn new(
        provider: HostedProvider,
        key: &str,
        fixture_base: Option<&str>,
    ) -> Result<Self, &'static str> {
        if key.is_empty() {
            return Err("Credential is unavailable");
        }
        let mut authorization =
            HeaderValue::from_str(&format!("Bearer {key}")).map_err(|_| "Credential is invalid")?;
        authorization.set_sensitive(true);
        let base = if let Some(base) = fixture_base {
            let url = reqwest::Url::parse(base).map_err(|_| "Invalid fixture address")?;
            if url.scheme() != "http"
                || !matches!(
                    url.host_str(),
                    Some("127.0.0.1") | Some("::1") | Some("[::1]")
                )
                || url.path() != "/"
                || url.query().is_some()
                || url.fragment().is_some()
                || !url.username().is_empty()
                || url.password().is_some()
                || !key.starts_with("fixture-")
            {
                return Err("Fixture requires a loopback address and synthetic credential");
            }
            base.trim_end_matches('/').to_owned()
        } else {
            match provider {
                HostedProvider::Ollama => "https://ollama.com",
                HostedProvider::Go => "https://opencode.ai",
                HostedProvider::Openrouter => "https://openrouter.ai/api",
            }
            .into()
        };
        let mut builder = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(10));
        if fixture_base.is_some() {
            builder = builder.no_proxy();
        }
        let client = builder
            .build()
            .map_err(|_| "Could not initialize transport")?;
        Ok(Self {
            provider,
            base,
            key: key.into(),
            authorization,
            client,
        })
    }
    pub fn provider(&self) -> HostedProvider {
        self.provider
    }
    async fn get(&self, path: &str, limit: usize) -> Result<Value, HostedError> {
        let request = self
            .client
            .get(format!("{}{path}", self.base))
            .header(AUTHORIZATION, self.authorization.clone())
            .build()
            .map_err(|_| HostedError::Unavailable)?;
        limited_json(self.execute(request).await?, limit).await
    }
    async fn execute(
        &self,
        mut request: reqwest::Request,
    ) -> Result<reqwest::Response, HostedError> {
        if self.provider == HostedProvider::Go {
            const AGENT: &str = concat!("rproxy/", env!("CARGO_PKG_VERSION"));
            let agent = HeaderValue::from_static(AGENT);
            request.headers_mut().insert(USER_AGENT, agent);
        }
        let response = self
            .client
            .execute(request)
            .await
            .map_err(|_| HostedError::Unavailable)?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status().as_u16();
        let retry_at = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| retry_after(v, SystemTime::now()));
        // These statuses mean different things, which only the body tells apart.
        match (self.provider, status) {
            (HostedProvider::Go, 429) => {
                let body = error_body(response).await;
                let code = body
                    .pointer("/error/code")
                    .and_then(Value::as_str)
                    .or_else(|| body.get("code").and_then(Value::as_str));
                let exhausted = matches!(code, Some("go_usage_limit" | "usage_limit_exceeded"))
                    || body.pointer("/error/type").and_then(Value::as_str)
                        == Some("GoUsageLimitError");
                return Err(if exhausted {
                    HostedError::Exhausted { retry_at }
                } else {
                    HostedError::Throttled { retry_at }
                });
            }
            (HostedProvider::Openrouter, 402) => {
                let body = error_body(response).await;
                // Requests in flight hold part of the budget. It is free again
                // after Retry-After. Any other source needs the user to act.
                let in_flight = body.pointer("/error/metadata/limit_source")
                    == Some(&Value::from("openrouter_in_flight_budget"));
                return Err(if in_flight && retry_at.is_none() {
                    HostedError::Throttled { retry_at }
                } else {
                    HostedError::Exhausted {
                        retry_at: retry_at.filter(|_| in_flight),
                    }
                });
            }
            _ => {}
        }
        Err(match status {
            401 => HostedError::Unauthorized,
            403 => HostedError::Forbidden,
            402 => HostedError::Payment,
            429 => HostedError::Throttled { retry_at },
            400..=499 => HostedError::InvalidRequest,
            500..=599 => HostedError::Server { status, retry_at },
            _ => HostedError::Unavailable,
        })
    }
    pub async fn catalog(&self) -> Result<HashMap<String, ModelCapabilities>, HostedError> {
        let (path, limit) = match self.provider {
            HostedProvider::Ollama => ("/api/tags", LIMIT),
            HostedProvider::Go => ("/inference/go/v1/models", LIMIT),
            // Hundreds of models, each with a description and prices.
            HostedProvider::Openrouter => ("/v1/models", 16 * LIMIT),
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            models(self.provider, &self.get(path, limit).await?)
        })
        .await
        .map_err(|_| HostedError::Unavailable)?
    }
    /// The provider's own usage report, for `normalize_usage`.
    pub async fn read_usage(&self) -> Result<Value, HostedError> {
        let path = match self.provider {
            HostedProvider::Ollama => "/api/balance",
            HostedProvider::Go => "/inference/go/v1/usage",
            HostedProvider::Openrouter => "/v1/key",
        };
        tokio::time::timeout(Duration::from_secs(15), self.get(path, LIMIT))
            .await
            .map_err(|_| HostedError::Unavailable)?
    }
    /// Only OpenRouter connections have a monthly budget.
    pub fn normalize_usage(
        &self,
        value: &Value,
        monthly_budget: Option<f64>,
        now: SystemTime,
    ) -> Result<Observation, &'static str> {
        match self.provider {
            HostedProvider::Ollama => {
                crate::ollama_cloud::normalize_balance(value, now).map(|x| x.observation)
            }
            HostedProvider::Go => crate::opencode_go::normalize_usage(value, now),
            HostedProvider::Openrouter => {
                crate::openrouter::normalize_key(value, monthly_budget, now)
            }
        }
    }
    /// Whether this provider takes the body, or what is wrong with it. Sends nothing.
    pub fn accepts(&self, protocol: Protocol, body: &Value) -> Result<(), &'static str> {
        validate(self.provider, protocol, body)
    }
    pub async fn inference(
        &self,
        protocol: Protocol,
        body: Value,
        session: Option<&str>,
        client: &HeaderMap,
    ) -> Result<reqwest::Response, HostedError> {
        self.accepts(protocol, &body)
            .map_err(|_| HostedError::InvalidRequest)?;
        let Value::Object(body) = body else {
            return Err(HostedError::InvalidRequest);
        };
        let mut request =
            rig_hosted::encode(self.provider, protocol, self.key.expose(), &self.base, body)?;
        if self.provider == HostedProvider::Go {
            let session = session
                .filter(|s| !s.is_empty() && s.len() <= 256)
                .and_then(|s| HeaderValue::from_str(s).ok())
                .ok_or(HostedError::InvalidRequest)?;
            request.headers_mut().insert("x-opencode-session", session);
        }
        // Without the client's version and beta features OpenRouter refuses fields that the
        // client may send with them. Ollama and Go get what they got in 0.3.0, because what
        // they do with other values is not known without a live check.
        if (self.provider, protocol) == (HostedProvider::Openrouter, Protocol::Messages) {
            for name in ["anthropic-version", "anthropic-beta"] {
                let mut sent = client.get_all(name).iter().cloned();
                if let Some(first) = sent.next() {
                    request.headers_mut().insert(name, first);
                    for value in sent {
                        request.headers_mut().append(name, value);
                    }
                }
            }
        }
        let request =
            reqwest::Request::try_from(request).map_err(|_| HostedError::InvalidRequest)?;
        self.execute(request).await
    }
}
fn validate(
    provider: HostedProvider,
    protocol: Protocol,
    body: &Value,
) -> Result<(), &'static str> {
    let object = body.as_object().ok_or("Expected a JSON object.")?;
    if object
        .get("model")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err("Expected a model.");
    }
    match (provider, protocol) {
        (HostedProvider::Openrouter, Protocol::Responses) => {
            // Its catalog decides about the content.
            if crate::portability::stored(object) {
                return Err(STATELESS);
            }
            Ok(())
        }
        (_, Protocol::Responses) => validate_responses(object),
        (HostedProvider::Ollama, Protocol::Messages) => validate_ollama_messages(object),
        (_, Protocol::Messages) => Ok(()),
    }
}
const STATELESS: &str =
    "This provider stores no responses. Send the whole history and leave store off.";
fn validate_responses(o: &Map<String, Value>) -> Result<(), &'static str> {
    if o.get("store").is_some_and(|v| v != false)
        || o.get("previous_response_id").is_some_and(|v| !v.is_null())
        || o.get("conversation").is_some_and(|v| !v.is_null())
        || o.get("prompt").is_some_and(|v| !v.is_null())
    {
        return Err(STATELESS);
    }
    if let Some(tools) = o.get("tools")
        && !tools.as_array().is_some_and(|ts| {
            ts.iter()
                .all(|t| t.get("type").and_then(Value::as_str) == Some("function"))
        })
    {
        return Err("This provider takes only function tools.");
    }
    if let Some(input) = o.get("input").and_then(Value::as_array) {
        const UNLINKED: &str = "A function call output needs its function call.";
        let mut calls = HashSet::new();
        for item in input {
            let call_id = item.get("call_id").and_then(Value::as_str);
            match item.get("type").and_then(Value::as_str) {
                Some("function_call") => {
                    let id = call_id
                        .filter(|s| !s.is_empty())
                        .ok_or("A function call needs a call_id.")?;
                    calls.insert(id);
                }
                Some("function_call_output") => {
                    if !calls.contains(call_id.ok_or(UNLINKED)?) {
                        return Err(UNLINKED);
                    }
                }
                None | Some("message") => {
                    if let Some(content) = item.get("content").and_then(Value::as_array)
                        && content.iter().any(|c| {
                            !matches!(
                                c.get("type").and_then(Value::as_str),
                                Some("input_text" | "output_text")
                            )
                        })
                    {
                        return Err("This provider takes only text in messages.");
                    }
                }
                _ => return Err("This provider takes only messages and function calls."),
            }
        }
    } else if !o.get("input").is_some_and(Value::is_string) {
        return Err("Expected input as a string or a list.");
    }
    Ok(())
}
fn validate_ollama_messages(o: &Map<String, Value>) -> Result<(), &'static str> {
    if o.get("tool_choice")
        .and_then(|v| v.get("type"))
        .and_then(Value::as_str)
        .is_some_and(|t| t != "auto")
    {
        return Err("This provider takes only the automatic tool choice.");
    }
    fn unsupported(v: &Value) -> bool {
        match v {
            Value::Array(values) => values.iter().any(unsupported),
            Value::Object(object) => {
                let kind = object.get("type").and_then(Value::as_str);
                if kind == Some("document")
                    || kind == Some("pdf")
                    || (kind == Some("image")
                        && object
                            .get("source")
                            .and_then(|s| s.get("type"))
                            .and_then(Value::as_str)
                            != Some("base64"))
                {
                    return true;
                }
                object.values().any(unsupported)
            }
            _ => false,
        }
    }
    if o.get("messages").is_some_and(unsupported) {
        return Err("This provider takes no documents and only inline images.");
    }
    Ok(())
}
const LIMIT: usize = 1024 * 1024;
/// The body of an error response, or null if it cannot be read.
async fn error_body(response: reqwest::Response) -> Value {
    tokio::time::timeout(Duration::from_secs(15), limited_json(response, LIMIT))
        .await
        .ok()
        .and_then(Result::ok)
        .unwrap_or(Value::Null)
}
async fn limited_json(mut response: reqwest::Response, limit: usize) -> Result<Value, HostedError> {
    if response
        .content_length()
        .is_some_and(|length| length > limit as u64)
    {
        return Err(HostedError::InvalidResponse);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| HostedError::Unavailable)?
    {
        if bytes.len().saturating_add(chunk.len()) > limit {
            return Err(HostedError::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| HostedError::InvalidResponse)
}
/// The year, month and day of a day count since 1970.
pub(crate) fn civil(days: u64) -> (u64, u64, u64) {
    // In 400-year eras that start on 1 March.
    let z = days + 719_468;
    let (era, doe) = (z / 146_097, z % 146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + u64::from(month <= 2);
    (year, month, day)
}
/// Parse the UTC RFC3339 timestamps supplied by the quota endpoints.
pub fn timestamp(value: &Value) -> Option<SystemTime> {
    if let Some(n) = value.as_u64() {
        return UNIX_EPOCH.checked_add(Duration::from_secs(n));
    }
    let s = value.as_str()?;
    let bytes = s.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || !s.ends_with('Z')
    {
        return None;
    }
    let parse = |a, b| s.get(a..b)?.parse::<i64>().ok();
    let (year, month, day, hour, minute, second) = (
        parse(0, 4)?,
        parse(5, 7)?,
        parse(8, 10)?,
        parse(11, 13)?,
        parse(14, 16)?,
        parse(17, 19)?,
    );
    if !(1970..=9999).contains(&year)
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    if s.len() > 20
        && !(bytes[19] == b'.'
            && bytes[20..bytes.len() - 1].iter().all(u8::is_ascii_digit)
            && bytes.len() > 21)
    {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y / 400;
    let yoe = y - era * 400;
    let m = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    UNIX_EPOCH.checked_add(Duration::from_secs(
        u64::try_from(days * 86400 + hour * 3600 + minute * 60 + second).ok()?,
    ))
}
pub fn bucket(
    id: &str,
    window: crate::quota::Window,
    remaining: f64,
    reset: SystemTime,
    now: SystemTime,
) -> crate::quota::QuotaBucket {
    use crate::quota::{Freshness, QuotaBucket, Scope, Units};
    QuotaBucket {
        id: id.into(),
        scope: Scope::Account,
        window,
        duration: None,
        units: Units::Percent,
        remaining_percent: Some(remaining),
        observed_at: now,
        reset_at: Some(reset),
        freshness: if reset <= now {
            Freshness::Stale
        } else {
            Freshness::Fresh
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_keeps_valid_models_and_omits_ambiguous_ids() {
        use serde_json::json;

        for (provider, list, id) in [
            (HostedProvider::Ollama, "models", "name"),
            (HostedProvider::Go, "data", "id"),
            (HostedProvider::Openrouter, "data", "id"),
        ] {
            let catalog = json!({ (list): [
                { (id): "good-a" }, { (id): "duplicate" }, {}, { (id): "" },
                { (id): "duplicate" }, { (id): 42 }, { (id): "good-b" }, { (id): "duplicate" },
            ] });
            let parsed = models(provider, &catalog).expect("catalog with usable records");
            assert_eq!(parsed.len(), 2);
            assert!(parsed.contains_key("good-a"));
            assert!(parsed.contains_key("good-b"));

            assert!(matches!(
                models(provider, &json!({ (list): {} })),
                Err(HostedError::InvalidResponse)
            ));
        }
    }

    #[test]
    fn openrouter_rows_rule_out_only_what_they_name() {
        use serde_json::json;
        let row = |row: Value| {
            let catalog = json!({"data": [{"id": "m", "endpoints": row["endpoints"],
                "supported_parameters": row["supported_parameters"],
                "architecture": row["architecture"], "reasoning": row["reasoning"]}]});
            let mut parsed = models(HostedProvider::Openrouter, &catalog).unwrap();
            parsed.remove("m").unwrap()
        };
        let fits = |row: &ModelCapabilities, protocol, tools, effort| {
            row.compatible(HostedProvider::Openrouter, protocol, tools, effort)
        };
        let image = json!({"input": [{"role": "user", "content": [{"type": "input_image"}]}]});
        let nested = json!({"messages": [{"role": "user", "content": [
            {"type": "tool_result", "content": [{"type": "image"}]}]}]});
        let reasoning = json!({"input": [{"type": "reasoning", "encrypted_content": "x"}]});
        let thinking =
            json!({"messages": [{"role": "assistant", "content": [{"type": "thinking"}]}]});
        let custom = json!({"input": [{"type": "custom_tool_call", "call_id": "c"}]});
        // A tool argument that looks like an image is not one.
        let argument = json!({"messages": [{"role": "assistant", "content": [
            {"type": "tool_use", "input": {"content": {"type": "image"}}}]}]});

        for silent in [
            json!({}),
            json!({"endpoints": "x", "supported_parameters": [1], "architecture": 1}),
        ] {
            let silent = row(silent);
            for protocol in [Protocol::Responses, Protocol::Messages] {
                assert_eq!(fits(&silent, protocol, true, Some("high")), Ok(()));
            }
            for body in [&image, &nested, &reasoning, &thinking, &custom, &argument] {
                assert_eq!(silent.accepts(body), Ok(()), "{body}");
            }
        }

        let plain = row(json!({
            "endpoints": ["/api/v1/chat/completions", "/api/v1/messages"],
            "supported_parameters": ["temperature"],
            "architecture": {"input_modalities": ["text"], "output_modalities": ["text"]},
            "reasoning": {"supported_efforts": ["low"]},
        }));
        let messages = Protocol::Messages;
        assert_eq!(
            fits(&plain, Protocol::Responses, false, None),
            Err("protocol_unsupported")
        );
        assert_eq!(fits(&plain, messages, false, Some("low")), Ok(()));
        assert_eq!(fits(&plain, messages, true, None), Err("tools_unverified"));
        assert_eq!(
            fits(&plain, messages, false, Some("high")),
            Err("effort_unverified")
        );
        for body in [&image, &nested, &reasoning, &thinking, &custom] {
            assert!(plain.accepts(body).is_err(), "{body}");
        }
        assert_eq!(plain.accepts(&argument), Ok(()));

        let drawing = row(json!({"architecture": {"output_modalities": ["image"]}}));
        assert_eq!(
            fits(&drawing, messages, false, None),
            Err("text_unsupported")
        );

        let full = row(json!({
            "supported_parameters": ["tools", "reasoning_effort"],
            "architecture": {"input_modalities": ["text", "image"]},
        }));
        for body in [&image, &nested, &reasoning, &thinking, &custom] {
            assert_eq!(full.accepts(body), Ok(()), "{body}");
        }
    }
    #[test]
    fn openrouter_takes_what_the_others_refuse_but_nothing_stored() {
        use serde_json::json;
        let check = |body: Value| validate(HostedProvider::Openrouter, Protocol::Responses, &body);
        assert_eq!(
            check(
                json!({"model": "m", "store": false, "previous_response_id": null,
                "tools": [{"type": "custom"}], "input": [{"type": "reasoning"}, {"type": "custom_tool_call"}]})
            ),
            Ok(())
        );
        for stored in [
            json!({"model": "m", "input": "x", "store": true}),
            json!({"model": "m", "input": "x", "previous_response_id": "r"}),
        ] {
            assert_eq!(check(stored), Err(STATELESS));
        }
    }
    #[test]
    fn detects_paid_final_event_across_chunk_boundaries() {
        let mut observer = PaidObserver::default();
        assert!(!observer.observe(
            b"event: response.completed\ndata: {\"response\":{\"usage\":{\"opencode\":{\"billing_"
        ));
        assert!(observer.observe(b"source\":\"balance\",\"cost\":1}}}}\n\n"));
    }
    #[test]
    fn free_event_does_not_report_paid() {
        let mut observer = PaidObserver::default();
        assert!(!observer.observe(b"data: {\"response\":{\"usage\":{\"opencode\":{\"billing_source\":\"subscription\",\"cost\":0}}}}\n\n"));
    }
    #[test]
    fn rejects_unlinked_function_output_and_hosted_tools() {
        let unlinked = serde_json::json!({"model":"m","input":[{"type":"function_call_output","call_id":"missing","output":"x"}]});
        assert_eq!(
            validate(HostedProvider::Go, Protocol::Responses, &unlinked),
            Err("A function call output needs its function call.")
        );
        let hosted = serde_json::json!({"model":"m","input":"x","tools":[{"type":"web_search"}]});
        assert_eq!(
            validate(HostedProvider::Go, Protocol::Responses, &hosted),
            Err("This provider takes only function tools.")
        );
    }
    #[test]
    fn accepts_linked_stateless_function_history() {
        let linked = serde_json::json!({"model":"m","store":false,"input":[{"type":"function_call","call_id":"call-1","name":"f","arguments":"{}"},{"type":"function_call_output","call_id":"call-1","output":"ok"}]});
        assert_eq!(
            validate(HostedProvider::Go, Protocol::Responses, &linked),
            Ok(())
        );
    }
    #[test]
    fn ollama_rejects_forced_none_and_url_images() {
        let none = serde_json::json!({"model":"m","messages":[],"tool_choice":{"type":"none"}});
        assert_eq!(
            validate(HostedProvider::Ollama, Protocol::Messages, &none),
            Err("This provider takes only the automatic tool choice.")
        );
        let image = serde_json::json!({"model":"m","messages":[{"role":"user","content":[{"type":"image","source":{"type":"url","url":"https://example.com/image"}}]}]});
        assert_eq!(
            validate(HostedProvider::Ollama, Protocol::Messages, &image),
            Err("This provider takes no documents and only inline images.")
        );
        assert_eq!(
            validate(HostedProvider::Go, Protocol::Messages, &image),
            Ok(())
        );
    }
    #[test]
    fn incomplete_if_final_billing_source_is_missing() {
        let mut observer = PaidObserver::default();
        observer.observe(
            b"data: {\"type\":\"response.completed\",\"response\":{\"usage\":{\"cost\":1}}}\n\n",
        );
        assert!(observer.incomplete());
    }
    #[test]
    fn retry_after_seconds_is_relative_to_observation() {
        assert_eq!(
            retry_after(&HeaderValue::from_static("120"), UNIX_EPOCH),
            Some(UNIX_EPOCH + Duration::from_secs(120))
        );
    }
}

pub fn retry_after(value: &HeaderValue, now: SystemTime) -> Option<SystemTime> {
    let value = value.to_str().ok()?;
    if let Ok(seconds) = value.trim().parse::<u64>() {
        return now.checked_add(Duration::from_secs(seconds));
    }
    // HTTP-date is IMF-fixdate, e.g. Wed, 21 Oct 2015 07:28:00 GMT.
    let parts: Vec<_> = value.split_whitespace().collect();
    if parts.len() != 6 || parts[5] != "GMT" {
        return None;
    }
    let month = match parts[2] {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let stamp = format!(
        "{}-{:02}-{:02}T{}Z",
        parts[3],
        month,
        parts[1].parse::<u8>().ok()?,
        parts[4]
    );
    timestamp(&Value::String(stamp))
}

/// Feed the original SSE chunks to this observer before forwarding them unchanged.
/// A true result is sticky: invalidate included-only billing evidence immediately.
#[derive(Default)]
pub struct PaidObserver {
    pending: Vec<u8>,
    data: Vec<u8>,
    paid: bool,
    overflowed: bool,
    final_event: bool,
    #[cfg(test)]
    billing_seen: bool,
}
impl PaidObserver {
    pub fn observe(&mut self, chunk: &[u8]) -> bool {
        if self.paid || self.overflowed {
            return self.paid;
        }
        if self.pending.len().saturating_add(chunk.len()) > 1024 * 1024 {
            self.overflowed = true;
            return false;
        }
        self.pending.extend_from_slice(chunk);
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let mut line: Vec<u8> = self.pending.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            if line.is_empty() {
                if let Ok(value) = serde_json::from_slice::<Value>(&self.data) {
                    let usage = value
                        .pointer("/response/usage")
                        .or_else(|| value.get("usage"));
                    #[cfg(test)]
                    let final_event = self.final_event
                        || value.get("type").and_then(Value::as_str) == Some("response.completed");
                    if let Some(source) = usage
                        .and_then(|usage| usage.pointer("/opencode/billing_source"))
                        .and_then(Value::as_str)
                    {
                        if source == "balance" {
                            self.paid = true;
                        }
                        #[cfg(test)]
                        if final_event {
                            self.billing_seen = true;
                        }
                    }
                }
                self.data.clear();
                self.final_event = false;
            } else if line
                .strip_prefix(b"event:")
                .is_some_and(|s| s.strip_prefix(b" ").unwrap_or(s) == b"response.completed")
            {
                self.final_event = true;
            } else if let Some(data) = line.strip_prefix(b"data:") {
                if !self.data.is_empty() {
                    self.data.push(b'\n');
                }
                self.data
                    .extend_from_slice(data.strip_prefix(b" ").unwrap_or(data));
                if self.data.len() > 1024 * 1024 {
                    self.data.clear();
                    self.overflowed = true;
                }
            }
        }
        self.paid
    }
    #[cfg(test)]
    pub fn incomplete(&self) -> bool {
        self.overflowed || !self.billing_seen || !self.pending.is_empty() || !self.data.is_empty()
    }
}
