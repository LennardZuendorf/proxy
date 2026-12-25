//! Public v1 display data. No request, session or provider object is serializable here.
pub(crate) mod labels;
mod terminal;
pub(crate) mod usage;
pub(crate) use terminal::help;

use crate::settings::ConnectionProvider;
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io,
    sync::{Arc, Mutex},
    time::{SystemTime, UNIX_EPOCH},
};

pub(crate) const MAX_BYTES: usize = 256 * 1024;
const HISTORY: usize = 20;

pub(crate) fn millis(at: SystemTime) -> Option<u64> {
    at.duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

pub(crate) fn provider_name(provider: ConnectionProvider) -> &'static str {
    match provider {
        ConnectionProvider::Meridian => "meridian",
        ConnectionProvider::Chatgpt => "chatgpt",
        ConnectionProvider::Ollama => "ollama-cloud",
        ConnectionProvider::OpencodeGo => "opencode-go",
        ConnectionProvider::Openrouter => "openrouter",
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum State {
    Stopped,
    Starting,
    Running,
    Recovering,
    Failed,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum FailureCode {
    #[serde(alias = "worker_exited")]
    UnexpectedExit,
    #[serde(
        alias = "address_in_use",
        alias = "invalid_settings",
        alias = "upgrade_failed",
        alias = "startup_timeout",
        alias = "start_failed"
    )]
    StartupFailed,
    #[serde(alias = "retry_limit")]
    RestartLimit,
    #[serde(other)]
    Other,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Failure {
    pub code: FailureCode,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Service {
    pub state: State,
    // Only the supervisor can authorize retry. Never trust a worker snapshot.
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub can_start: Option<bool>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_failure: Option<Failure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_at_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Route {
    alias: String,
    provider: String,
    model: String,
    reason: String,
    at_ms: u64,
}

pub(crate) mod quota_view;
pub(crate) use quota_view::{QuotaView, TargetView, WindowView};

// A malformed optional section must not hide a valid service observation.
fn optional<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned>(
    de: D,
) -> Result<Option<T>, D::Error> {
    let value = serde_json::Value::deserialize(de)?;
    Ok(serde_json::from_value(value).ok())
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    schema_version: u32,
    pub observed_at_ms: u64,
    pub service: Service,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    recent_routes: Option<Vec<Route>>,
    #[serde(
        default,
        deserialize_with = "optional",
        skip_serializing_if = "Option::is_none"
    )]
    quota: Option<QuotaView>,
}

impl Snapshot {
    pub fn new(state: State) -> Self {
        Self {
            schema_version: 1,
            observed_at_ms: millis(SystemTime::now()).unwrap_or_default(),
            service: Service {
                state,
                can_start: None,
                last_failure: None,
                retry_at_ms: None,
            },
            recent_routes: None,
            quota: None,
        }
    }
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        let mut bytes = serde_json::to_vec(self)?;
        if bytes.len() >= MAX_BYTES {
            bytes = serde_json::to_vec(
                &serde_json::json!({"schema_version":1,"observed_at_ms":self.observed_at_ms,"service":self.service}),
            )?;
        }
        bytes.push(b'\n');
        Ok(bytes)
    }
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        if bytes.len() > MAX_BYTES {
            return Err(io::ErrorKind::InvalidData.into());
        }
        // Only a named service object may provide an actionable observation.
        let document: serde_json::Value = serde_json::from_slice(bytes)?;
        if !document
            .get("service")
            .is_some_and(serde_json::Value::is_object)
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut s: Self = serde_json::from_value(document)?;
        if s.schema_version != 1 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        if s.service.state != State::Running {
            s.recent_routes = None;
            s.quota = None;
        }
        if let Some(routes) = &mut s.recent_routes {
            routes.truncate(HISTORY);
            for r in routes {
                r.alias = labels::tier(&r.alias).into();
                r.provider = labels::provider(&r.provider).into();
                r.model = labels::model(&r.model).into();
                r.reason = labels::reason(&r.reason).into();
            }
        }
        if let Some(q) = &mut s.quota {
            q.sanitize();
        }
        Ok(s)
    }
}

#[derive(Default, Clone)]
pub(crate) struct StatusStore {
    routes: Arc<Mutex<VecDeque<Route>>>,
    quota: Arc<Mutex<Option<usage::QuotaProjection>>>,
}
impl StatusStore {
    pub fn record(
        &self,
        alias: &str,
        provider: ConnectionProvider,
        model: &str,
        reason: &'static str,
    ) {
        if let Ok(mut rows) = self.routes.lock() {
            if rows.len() == HISTORY {
                rows.pop_back();
            }
            rows.push_front(Route {
                alias: labels::tier(alias).into(),
                provider: provider_name(provider).into(),
                model: labels::model(model).into(),
                reason: labels::reason(reason).into(),
                at_ms: millis(SystemTime::now()).unwrap_or_default(),
            });
        }
    }
    pub fn publish_quota(&self, projection: Option<usage::QuotaProjection>) {
        if let Ok(mut slot) = self.quota.lock() {
            *slot = projection;
        }
    }
    pub fn snapshot(&self) -> Snapshot {
        let mut s = Snapshot::new(State::Running);
        s.recent_routes = self
            .routes
            .try_lock()
            .ok()
            .map(|rows| rows.iter().cloned().collect());
        let projection = self.quota.try_lock().ok().and_then(|q| q.clone());
        s.quota = projection.and_then(|q| q.view(SystemTime::now()));
        s
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn v1_round_trip() {
        for state in [
            State::Stopped,
            State::Starting,
            State::Running,
            State::Recovering,
            State::Failed,
        ] {
            let mut s = Snapshot::new(state);
            s.service.last_failure = Some(Failure {
                code: FailureCode::UnexpectedExit,
                at_ms: Some(42),
            });
            let bytes = s.encode().unwrap();
            assert_eq!(bytes.last(), Some(&b'\n'));
            let read = Snapshot::decode(&bytes).unwrap();
            assert_eq!(read.service.state, state);
            assert_eq!(read.service.last_failure.unwrap().at_ms, Some(42));
            assert!(read.recent_routes.is_none());
        }
        for bad in [
            b"{}".as_slice(),
            br#"{"schema_version":2,"observed_at_ms":42,"service":{"state":"running"}}"#,
            br#"{"schema_version":1,"observed_at_ms":42,"service":{"state":"oops"}}"#,
        ] {
            assert!(Snapshot::decode(bad).is_err());
        }
    }

    #[test]
    fn private_labels() {
        assert_eq!(labels::model("openai/gpt-6"), "openai/gpt-6");
        assert_eq!(labels::model("claude-opus-5-6"), "claude-opus-5-6");
        assert_eq!(labels::model("gpt-6-private-key"), "Private model");
        assert_eq!(labels::tier("project-secret"), "Custom route");
        let raw = json!({"schema_version":1,"observed_at_ms":42,"service":{"state":"running","message":"secret","last_failure":{"code":"secret","at_ms":12}},"recent_routes":[{"alias":"a-secret","model":"/home/secret","provider":"secret","reason":"prompt-secret","at_ms":8}],"quota":{"freshness":"secret","observed_at_ms":null}});
        let bytes = Snapshot::decode(raw.to_string().as_bytes())
            .unwrap()
            .encode()
            .unwrap();
        assert!(!String::from_utf8(bytes).unwrap().contains("secret"));
    }

    #[test]
    fn bounded_snapshot() {
        let store = StatusStore::default();
        for n in 1..=21 {
            store.record(
                "genius",
                crate::settings::ConnectionProvider::Chatgpt,
                &format!("gpt-{n}"),
                "Primary route",
            );
        }
        let bytes = store.snapshot().encode().unwrap();
        assert!(bytes.len() <= MAX_BYTES);
        let routes = Snapshot::decode(&bytes).unwrap().recent_routes.unwrap();
        assert_eq!(routes.len(), 20);
        assert_eq!(routes[0].model, "gpt-21");
        assert_eq!(routes[19].model, "gpt-2");
        assert!(Snapshot::decode(&vec![b' '; MAX_BYTES + 1]).is_err());
    }
}
