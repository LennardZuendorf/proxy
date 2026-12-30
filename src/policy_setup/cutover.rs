use super::Result;
use crate::{
    HttpClient, meridian,
    meridian_usage::{CreditsPolicy, ProfileUsage},
    quota::Freshness,
    session_routes::SessionRoutes,
    settings::{
        Connection, ConnectionProvider, ModelProvider, RouteConfig, RouteTarget, Settings, is_gpt,
    },
    settings_shape::shown_id,
};
use axum::{
    body::{Body, to_bytes},
    http::{HeaderValue, Request, header},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    net::SocketAddr,
    path::Path,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

pub(super) fn chatgpt_seat(connection: &Connection) -> bool {
    connection.provider == ConnectionProvider::Meridian
        && connection.model_provider == Some(ModelProvider::Chatgpt)
        && connection.profile.is_some()
}

pub(super) fn legacy_targets(settings: &Settings) -> Vec<(&str, &RouteTarget)> {
    settings
        .routes
        .iter()
        .flat_map(|(id, route)| {
            route
                .all_targets()
                .filter(|target| {
                    settings
                        .connections
                        .get(&target.connection)
                        .is_some_and(|connection| {
                            connection.provider == ConnectionProvider::Chatgpt
                        })
                })
                .map(move |target| (id.as_str(), target))
        })
        .collect()
}

pub(super) fn check_bindings(settings: &Settings, path: &Path) -> Result<bool> {
    let legacy: BTreeSet<_> = legacy_targets(settings)
        .into_iter()
        .map(|(_, target)| target.connection.as_str())
        .collect();
    if legacy.is_empty() {
        return Ok(false);
    }
    let store = SessionRoutes::open(path.with_file_name("session-routes.json"))?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let mut existing = false;
    for (_, binding) in store.list_at(now) {
        if binding.held && legacy.contains(binding.target.connection.as_str()) {
            if binding.lease_until > now {
                return Err("A ChatGPT session still holds an active lease. Finish it before moving the routes.".into());
            }
            existing = true;
        }
    }
    Ok(existing)
}

pub(super) struct Verified {
    destination: String,
    connection: Connection,
    models: BTreeSet<String>,
    replacements: BTreeMap<String, TargetLists>,
    checked_at: Instant,
    pub(super) accept_fresh_sessions: bool,
}

#[derive(Clone, PartialEq)]
struct TargetLists {
    targets: Vec<RouteTarget>,
    saving: Option<Vec<RouteTarget>>,
}

impl From<&RouteConfig> for TargetLists {
    fn from(route: &RouteConfig) -> Self {
        Self {
            targets: route.targets.clone(),
            saving: route.saving.clone(),
        }
    }
}

pub(super) fn check_source(before: &Settings, draft: &Settings) -> Result<()> {
    for (name, _) in legacy_targets(before) {
        let previous = before.routes.get(name).map(TargetLists::from);
        let proposed = draft.routes.get(name).map(TargetLists::from);
        if previous != proposed {
            return Err(
                "Keep the existing ChatGPT target lists until the verified cutover is staged."
                    .into(),
            );
        }
    }
    Ok(())
}

impl Verified {
    pub(super) fn check(&self, draft: &Settings) -> Result<()> {
        if draft.connections.get(&self.destination) != Some(&self.connection)
            || self.checked_at.elapsed() > Duration::from_secs(120)
            || !legacy_targets(draft).is_empty()
            || self.replacements.iter().any(|(name, targets)| {
                draft.routes.get(name).map(TargetLists::from).as_ref() != Some(targets)
            })
            || draft
                .routes
                .values()
                .flat_map(RouteConfig::all_targets)
                .any(|target| {
                    target.connection == self.destination && !self.models.contains(&target.model)
                })
        {
            return Err(
                "ChatGPT targets changed or verification expired. Verify the seat again.".into(),
            );
        }
        Ok(())
    }

    pub(super) fn apply(&self, draft: &mut Settings) -> Result<()> {
        let mut next = draft.clone();
        for (name, targets) in &self.replacements {
            let route = next
                .routes
                .get_mut(name)
                .ok_or("A route was removed after verification.")?;
            route.targets.clone_from(&targets.targets);
            route.saving.clone_from(&targets.saving);
        }
        next.validate()?;
        self.check(&next)?;
        *draft = next;
        Ok(())
    }
}

fn replacements(draft: &Settings, destination: &str) -> BTreeMap<String, TargetLists> {
    let toolkit: BTreeSet<_> = legacy_targets(draft)
        .into_iter()
        .map(|(_, target)| target.connection.as_str())
        .collect();
    draft
        .routes
        .iter()
        .filter_map(|(id, route)| {
            if !route
                .all_targets()
                .any(|target| toolkit.contains(target.connection.as_str()))
            {
                return None;
            }
            let mut lists = TargetLists::from(route);
            for target in lists
                .targets
                .iter_mut()
                .chain(lists.saving.iter_mut().flatten())
            {
                if toolkit.contains(target.connection.as_str()) {
                    target.connection = destination.into();
                }
            }
            Some((id.clone(), lists))
        })
        .collect()
}

pub(super) async fn verify(draft: &Settings, destination: &str) -> Result<Verified> {
    let connection = draft
        .connections
        .get(destination)
        .filter(|c| chatgpt_seat(c))
        .ok_or("Choose a connection pinned to a Meridian ChatGPT seat.")?;
    let profile = connection.profile.as_deref().expect("checked pin");
    let models: BTreeSet<_> = legacy_targets(draft)
        .into_iter()
        .map(|(_, target)| target)
        .chain(
            draft
                .routes
                .values()
                .flat_map(RouteConfig::all_targets)
                .filter(|target| target.connection == destination),
        )
        .map(|target| target.model.clone())
        .collect();
    if models.is_empty() || models.iter().any(|id| !is_gpt(id)) {
        return Err(
            "The move contains a target that Meridian cannot route as a ChatGPT model.".into(),
        );
    }
    let addr = crate::address("MERIDIAN_ADDR", crate::MERIDIAN_ADDR)?;
    let key = crate::meridian_key()?;
    let client = crate::http_client();
    let catalog = meridian::catalog(&client, addr, key.as_ref())
        .await
        .map_err(|_| "Could not read the Meridian model catalog.")?;
    for model in &models {
        if !catalog.contains(model) {
            return Err(format!(
                "Meridian does not advertise {}. Check the mapped model IDs.",
                shown_id(model)
            )
            .into());
        }
    }
    check_quota(&client, addr, key.as_ref(), profile, &models).await?;
    for model in &models {
        probe_model(&client, addr, key.as_ref(), profile, model)
            .await
            .map_err(|error| {
                format!(
                    "The pinned Meridian seat could not verify {}. {error}",
                    shown_id(model)
                )
            })?;
    }
    check_quota(&client, addr, key.as_ref(), profile, &models).await?;
    Ok(Verified {
        destination: destination.into(),
        connection: connection.clone(),
        models,
        replacements: replacements(draft, destination),
        checked_at: Instant::now(),
        accept_fresh_sessions: false,
    })
}

async fn check_quota(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
    pin: &str,
    models: &BTreeSet<String>,
) -> Result<()> {
    let profiles = meridian::usage(client, addr, key).await?;
    let mut seats = profiles
        .iter()
        .filter(|seat| seat.id == pin && seat.chatgpt);
    let seat = seats
        .next()
        .ok_or("The pinned ChatGPT seat did not report quota.")?;
    if seats.next().is_some() || !seat_usable(seat, models, SystemTime::now()) {
        return Err("The pinned ChatGPT seat needs fresh included quota. Set its purchased-credit policy to Never for verification.".into());
    }
    Ok(())
}

fn seat_usable(seat: &ProfileUsage, models: &BTreeSet<String>, now: SystemTime) -> bool {
    seat.problem.is_none()
        && seat.credits == CreditsPolicy::Never
        && models.iter().all(|model| {
            !seat.used_up(now, Some(model))
                && seat.snapshot(model, now).is_some_and(|reading| {
                    reading.freshness == Freshness::Fresh
                        && reading
                            .buckets
                            .iter()
                            .any(|window| window.remaining_percent.is_some_and(|pct| pct > 0.0))
                })
        })
}

async fn probe_model(
    client: &HttpClient,
    addr: SocketAddr,
    key: Option<&HeaderValue>,
    pin: &str,
    model: &str,
) -> Result<()> {
    let mut request = Request::post(format!("http://{addr}/v1/responses"))
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-meridian-profile", HeaderValue::from_str(pin)?);
    if let Some(key) = key {
        request = request.header("x-api-key", key);
    }
    let body = json!({"model":model,"input":"Reply with OK.","stream":true,"store":false,"max_output_tokens":128});
    let request = request.body(Body::from(body.to_string()))?;
    tokio::time::timeout(Duration::from_secs(45), async {
        let response = client
            .request(request)
            .await
            .map_err(|_| "Meridian did not answer.")?;
        if !response.status().is_success()
            || response
                .headers()
                .get("x-meridian-served-profile")
                .is_some_and(|served| served.as_bytes() != pin.as_bytes())
        {
            return Err("Meridian refused the request or returned a different seat.".into());
        }
        let bytes = to_bytes(Body::new(response.into_body()), 512 * 1024)
            .await
            .map_err(|_| "Meridian returned an incomplete response.")?;
        if !completed(&bytes, model) {
            return Err("The requested model did not return a completed response.".into());
        }
        Ok(())
    })
    .await
    .map_err(|_| "Timed out verifying model access.")?
}

fn completed(bytes: &[u8], model: &str) -> bool {
    let Some(text) = std::str::from_utf8(bytes).ok() else {
        return false;
    };
    let matches = |response: &Value| {
        response.get("model").and_then(Value::as_str) == Some(model)
            && response.get("status").and_then(Value::as_str) == Some("completed")
    };
    serde_json::from_str::<Value>(text)
        .ok()
        .is_some_and(|response| matches(&response))
        || text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim_start()).ok())
            .any(|event| event["type"] == "response.completed" && matches(&event["response"]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{RouteMode, RouteTarget};

    #[test]
    fn cutover_keeps_target_order_effort_saving_and_ids() {
        let mut settings = Settings::default();
        settings
            .connections
            .insert("gpt".into(), Connection::new(ConnectionProvider::Chatgpt));
        let mut seat = Connection::new(ConnectionProvider::Meridian);
        seat.model_provider = Some(ModelProvider::Chatgpt);
        seat.profile = Some("seat".into());
        settings.connections.insert("seat".into(), seat.clone());
        let target = RouteTarget {
            effort: Some("high".into()),
            weight: 5,
            ..RouteTarget::new("gpt", "gpt-6.2-sol")
        };
        let route = settings.routes.get_mut("smart").unwrap();
        route.mode = Some(RouteMode::Intelligent);
        route.targets = vec![target.clone()];
        route.saving = Some(vec![target]);
        let verified = Verified {
            destination: "seat".into(),
            connection: seat,
            models: ["gpt-6.2-sol".into()].into(),
            replacements: replacements(&settings, "seat"),
            checked_at: Instant::now(),
            accept_fresh_sessions: false,
        };
        verified.apply(&mut settings).unwrap();
        assert!(legacy_targets(&settings).is_empty());
        let route = &settings.routes["smart"];
        assert_eq!(route.mode, Some(RouteMode::Intelligent));
        assert_eq!(route.targets, *route.saving.as_ref().unwrap());
        assert_eq!(route.targets[0].effort.as_deref(), Some("high"));
        assert_eq!(route.targets[0].weight, 5);
        assert!(settings.connections.contains_key("gpt"));
    }

    #[test]
    fn model_probe_checks_completion_and_exact_model() {
        assert!(completed(
            br#"{"model":"gpt-6.2-sol","status":"completed"}"#,
            "gpt-6.2-sol"
        ));
        let event = br#"data: {"type":"response.completed","response":{"model":"gpt-6.2-sol","status":"completed"}}"#;
        assert!(completed(event, "gpt-6.2-sol"));
        assert!(!completed(event, "gpt-6.3-astra"));
        assert!(!completed(
            br#"data: {"type":"response.created"}"#,
            "gpt-6.2-sol"
        ));
    }
}
