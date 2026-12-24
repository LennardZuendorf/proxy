//! Shared immutable transport for a single hosted-provider credential.
use crate::quota::Observation;
use rig_reqwest::reqwest::{
    self,
    header::{AUTHORIZATION, HeaderValue, USER_AGENT},
};
use serde_json::Value;
use std::{
    collections::{HashMap, HashSet},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostedProvider {
    Ollama,
    Go,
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
    GoQuota {
        retry_at: Option<SystemTime>,
    },
    Unavailable,
    /// The upstream answered with this 5xx status.
    Server(u16),
    InvalidResponse,
}
pub struct ModelCapabilities {
    text: bool,
    tools: bool,
    efforts: Vec<String>,
}

impl ModelCapabilities {
    pub fn compatible(
        &self,
        provider: HostedProvider,
        tools: bool,
        effort: Option<&str>,
    ) -> Result<(), &'static str> {
        if !self.text {
            return Err("text_unsupported");
        }
        if tools && !self.tools {
            return Err("tools_unverified");
        }
        if provider == HostedProvider::Go
            && effort.is_some_and(|effort| !self.efforts.iter().any(|value| value == effort))
        {
            return Err("effort_unverified");
        }
        Ok(())
    }
}

pub(crate) fn models(
    provider: HostedProvider,
    catalog: &Value,
) -> Result<HashMap<String, ModelCapabilities>, HostedError> {
    let (list_key, id_key) = match provider {
        HostedProvider::Ollama => ("models", "name"),
        HostedProvider::Go => ("data", "id"),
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
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        };
        models.insert(id.to_owned(), caps);
    }
    Ok(models)
}

#[derive(Clone)]
pub struct HostedConnection {
    provider: HostedProvider,
    base: String,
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
            authorization,
            client,
        })
    }
    pub fn provider(&self) -> HostedProvider {
        self.provider
    }
    async fn request(
        &self,
        path: &str,
        body: Option<Value>,
        protocol: Option<Protocol>,
        session: Option<&str>,
    ) -> Result<reqwest::Response, HostedError> {
        let url = format!("{}{path}", self.base);
        let mut request = if let Some(body) = body {
            self.client.post(url).json(&body)
        } else {
            self.client.get(url)
        };
        request = request.header(AUTHORIZATION, self.authorization.clone());
        if self.provider == HostedProvider::Go {
            request = request.header(USER_AGENT, concat!("rproxy/", env!("CARGO_PKG_VERSION")));
        }
        if protocol == Some(Protocol::Messages) {
            request = request.header("anthropic-version", "2023-06-01");
        }
        if let Some(s) = session {
            request = request.header("x-opencode-session", s);
        }
        let response = request.send().await.map_err(|_| HostedError::Unavailable)?;
        if response.status().is_success() {
            return Ok(response);
        }
        let status = response.status().as_u16();
        let retry_at = response
            .headers()
            .get(reqwest::header::RETRY_AFTER)
            .and_then(|v| retry_after(v, SystemTime::now()));
        // Explicit Go quota errors are distinguishable only if the provider supplies a code.
        if self.provider == HostedProvider::Go && status == 429 {
            let body = tokio::time::timeout(Duration::from_secs(15), limited_json(response))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or(Value::Null);
            let code = body
                .pointer("/error/code")
                .and_then(Value::as_str)
                .or_else(|| body.get("code").and_then(Value::as_str));
            return Err(
                if matches!(code, Some("go_usage_limit") | Some("usage_limit_exceeded"))
                    || body.pointer("/error/type").and_then(Value::as_str)
                        == Some("GoUsageLimitError")
                {
                    HostedError::GoQuota { retry_at }
                } else {
                    HostedError::Throttled { retry_at }
                },
            );
        }
        Err(match status {
            401 => HostedError::Unauthorized,
            403 => HostedError::Forbidden,
            402 => HostedError::Payment,
            429 => HostedError::Throttled { retry_at },
            400..=499 => HostedError::InvalidRequest,
            500..=599 => HostedError::Server(status),
            _ => HostedError::Unavailable,
        })
    }
    pub async fn catalog(&self) -> Result<HashMap<String, ModelCapabilities>, HostedError> {
        let path = match self.provider {
            HostedProvider::Ollama => "/api/tags",
            HostedProvider::Go => "/inference/go/v1/models",
        };
        tokio::time::timeout(Duration::from_secs(15), async {
            let response = limited_json(self.request(path, None, None, None).await?).await?;
            models(self.provider, &response)
        })
        .await
        .map_err(|_| HostedError::Unavailable)?
    }
    pub async fn quota(&self) -> Result<Observation, HostedError> {
        let path = match self.provider {
            HostedProvider::Ollama => "/api/balance",
            HostedProvider::Go => "/inference/go/v1/usage",
        };
        let value = tokio::time::timeout(Duration::from_secs(15), async {
            limited_json(self.request(path, None, None, None).await?).await
        })
        .await
        .map_err(|_| HostedError::Unavailable)??;
        match self.provider {
            HostedProvider::Ollama => {
                crate::ollama_cloud::normalize_balance(&value, SystemTime::now())
                    .map(|x| x.observation)
            }
            HostedProvider::Go => crate::opencode_go::normalize_usage(&value, SystemTime::now()),
        }
        .map_err(|_| HostedError::InvalidResponse)
    }
    pub async fn inference(
        &self,
        protocol: Protocol,
        body: Value,
        session: Option<&str>,
    ) -> Result<reqwest::Response, HostedError> {
        validate_provider_body(self.provider, protocol, &body)?;
        if self.provider == HostedProvider::Go
            && session
                .is_none_or(|s| s.is_empty() || s.len() > 256 || HeaderValue::from_str(s).is_err())
        {
            return Err(HostedError::InvalidRequest);
        }
        let path = match (self.provider, protocol) {
            (HostedProvider::Ollama, Protocol::Responses) => "/v1/responses",
            (HostedProvider::Ollama, Protocol::Messages) => "/v1/messages",
            (HostedProvider::Go, Protocol::Responses) => "/inference/go/openai/v1/responses",
            (HostedProvider::Go, Protocol::Messages) => "/inference/go/anthropic/v1/messages",
        };
        self.request(
            path,
            Some(body),
            Some(protocol),
            if self.provider == HostedProvider::Go {
                session
            } else {
                None
            },
        )
        .await
    }
}
fn validate_body(protocol: Protocol, body: &Value) -> Result<(), HostedError> {
    let o = body.as_object().ok_or(HostedError::InvalidRequest)?;
    if o.get("model")
        .and_then(Value::as_str)
        .is_none_or(str::is_empty)
    {
        return Err(HostedError::InvalidRequest);
    }
    if protocol == Protocol::Responses {
        if o.get("store").is_some_and(|v| v != false)
            || o.get("previous_response_id").is_some_and(|v| !v.is_null())
            || o.get("conversation").is_some_and(|v| !v.is_null())
            || o.get("prompt").is_some_and(|v| !v.is_null())
        {
            return Err(HostedError::InvalidRequest);
        }
        if let Some(tools) = o.get("tools")
            && !tools.as_array().is_some_and(|ts| {
                ts.iter()
                    .all(|t| t.get("type").and_then(Value::as_str) == Some("function"))
            })
        {
            return Err(HostedError::InvalidRequest);
        }
        if let Some(input) = o.get("input").and_then(Value::as_array) {
            let mut calls = std::collections::HashSet::new();
            for item in input {
                match item.get("type").and_then(Value::as_str) {
                    Some("function_call") => {
                        let id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .ok_or(HostedError::InvalidRequest)?;
                        calls.insert(id);
                    }
                    Some("function_call_output") => {
                        let id = item
                            .get("call_id")
                            .and_then(Value::as_str)
                            .ok_or(HostedError::InvalidRequest)?;
                        if !calls.contains(id) {
                            return Err(HostedError::InvalidRequest);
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
                            return Err(HostedError::InvalidRequest);
                        }
                    }
                    _ => return Err(HostedError::InvalidRequest),
                }
            }
        } else if !o.get("input").is_some_and(Value::is_string) {
            return Err(HostedError::InvalidRequest);
        }
    }
    Ok(())
}
async fn limited_json(mut response: reqwest::Response) -> Result<Value, HostedError> {
    const LIMIT: usize = 1024 * 1024;
    if response
        .content_length()
        .is_some_and(|length| length > LIMIT as u64)
    {
        return Err(HostedError::InvalidResponse);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| HostedError::Unavailable)?
    {
        if bytes.len().saturating_add(chunk.len()) > LIMIT {
            return Err(HostedError::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| HostedError::InvalidResponse)
}
pub(crate) fn validate_provider_body(
    provider: HostedProvider,
    protocol: Protocol,
    body: &Value,
) -> Result<(), HostedError> {
    validate_body(protocol, body)?;
    if provider == HostedProvider::Ollama && protocol == Protocol::Messages {
        if body
            .get("tool_choice")
            .and_then(|v| v.get("type"))
            .and_then(Value::as_str)
            .is_some_and(|t| t != "auto")
        {
            return Err(HostedError::InvalidRequest);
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
        if body.get("messages").is_some_and(unsupported) {
            return Err(HostedError::InvalidRequest);
        }
    }
    Ok(())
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
            validate_body(Protocol::Responses, &unlinked),
            Err(HostedError::InvalidRequest)
        );
        let hosted = serde_json::json!({"model":"m","input":"x","tools":[{"type":"web_search"}]});
        assert_eq!(
            validate_body(Protocol::Responses, &hosted),
            Err(HostedError::InvalidRequest)
        );
    }
    #[test]
    fn accepts_linked_stateless_function_history() {
        let linked = serde_json::json!({"model":"m","store":false,"input":[{"type":"function_call","call_id":"call-1","name":"f","arguments":"{}"},{"type":"function_call_output","call_id":"call-1","output":"ok"}]});
        assert_eq!(validate_body(Protocol::Responses, &linked), Ok(()));
    }
    #[test]
    fn ollama_rejects_forced_none_and_url_images() {
        let none = serde_json::json!({"model":"m","messages":[],"tool_choice":{"type":"none"}});
        assert_eq!(
            validate_provider_body(HostedProvider::Ollama, Protocol::Messages, &none),
            Err(HostedError::InvalidRequest)
        );
        let image = serde_json::json!({"model":"m","messages":[{"role":"user","content":[{"type":"image","source":{"type":"url","url":"https://example.com/image"}}]}]});
        assert_eq!(
            validate_provider_body(HostedProvider::Ollama, Protocol::Messages, &image),
            Err(HostedError::InvalidRequest)
        );
        assert_eq!(
            validate_provider_body(HostedProvider::Go, Protocol::Messages, &image),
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
