use crate::{
    Proxy, api_error,
    hosted::{HostedError, HostedProvider, Protocol},
    meridian_usage::{credits, spent},
    openrouter::{MONTHLY_BUDGET, NO_BUDGET},
    portability,
    provider_runtime::{
        HostedContext, NativeTransport, NativeUsage, SEVERAL_PROFILES, Unread, meridian_account,
        unavailable,
    },
    quota::{Freshness, QuotaAccountKey, QuotaBucket, QuotaSnapshot, Units},
    route_policy::{
        self, BillingEligibility, Candidate, Classification, RouteDecision, resolved::Effective,
    },
    session_routes::{
        Binding, Identity, Reservation, RouteError, SessionKey, SessionRoutes, SessionState,
        StartGuard, Target,
    },
    settings::{
        Connection, ConnectionProvider, RouteConfig, RouteMode, RouteTarget, Settings,
        SwitchTrigger,
    },
    status::labels::reasons::DecisionCause,
};
use axum::{
    Json,
    body::Body,
    extract::State,
    http::{HeaderMap, StatusCode, Uri},
    response::{IntoResponse, Response},
};
use futures_util::StreamExt;
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

enum Transport {
    Hosted {
        context: Arc<HostedContext>,
        monthly_budget: Option<f64>,
    },
    Native {
        provider: crate::settings::Provider,
        /// The connection, with the Meridian profile that must serve the request. Usage
        /// is judged by the same profile.
        connection: Box<Connection>,
    },
    MeridianFixture {
        profile: String,
        generation: String,
    },
    ChatgptFixture(Box<rig_core::providers::openai::OpenAIConfig>),
}
struct OptionTarget {
    /// Position in the route's target list, which `spread` counts turns by.
    index: usize,
    /// The `x-rproxy-route` value of a native target.
    branch: &'static str,
    /// Route and original connection that authorized paid or included-only use.
    consent: Option<(String, Connection)>,
    spec: RouteTarget,
    provider: ConnectionProvider,
    transport: Transport,
    candidate: Candidate,
    snapshot: QuotaSnapshot,
    /// Why usage is unknown, for the user.
    note: Option<&'static str>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn error(status: StatusCode, message: &str) -> Response {
    api_error(status, "api_error", message)
}
fn no_eligible_route() -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "No eligible route is available. Retry after usage refreshes or check rproxy route explain for the reason.",
    )
}
fn lost_binding() -> Response {
    error(
        StatusCode::CONFLICT,
        "Session route is unavailable; start a new session.",
    )
}
fn not_saved() -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "Could not save session route.",
    )
}
fn target_not_ready() -> Response {
    error(
        StatusCode::SERVICE_UNAVAILABLE,
        "The provider of this session is not available right now. Retry, or start a new session.",
    )
}
fn mode_name(mode: RouteMode) -> &'static str {
    match mode {
        RouteMode::Default => "default",
        RouteMode::Pinned => "pinned",
        RouteMode::Intelligent => "intelligent",
        RouteMode::Saving => "saving",
        RouteMode::Spread => "spread",
    }
}
pub(crate) fn mode_from(name: &str) -> Option<RouteMode> {
    match name {
        "default" => Some(RouteMode::Default),
        "pinned" => Some(RouteMode::Pinned),
        "intelligent" => Some(RouteMode::Intelligent),
        "saving" => Some(RouteMode::Saving),
        "spread" => Some(RouteMode::Spread),
        _ => None,
    }
}
fn grants(item: &OptionTarget) -> Vec<Reservation> {
    item.snapshot
        .buckets
        .iter()
        .filter(|b| route_policy::applicable(&b.scope, &item.spec.model))
        .filter_map(|b| {
            let allowance = route_policy::allowance(&item.candidate.policy, b.window)?;
            Some(Reservation {
                bucket: b.id.clone(),
                allowance,
                reset_at: b
                    .reset_at
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs()),
            })
        })
        .collect()
}
fn target(item: &OptionTarget, alias: &str, mode: RouteMode) -> Target {
    Target::new(
        &item.spec.connection,
        &item.candidate.reservation_account,
        &item.spec.model,
        item.spec.effort.as_deref().unwrap_or(""),
        mode_name(mode),
        alias,
    )
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CreditRisk {
    Included,
    Unverified,
    Spent,
}

/// The latest cached usage of a target at this time, and whether a request may cost
/// credits.
fn current(
    proxy: &Proxy,
    item: &OptionTarget,
    model: &str,
    now: SystemTime,
) -> (QuotaSnapshot, CreditRisk) {
    let mut usage = match &item.transport {
        Transport::Hosted {
            context,
            monthly_budget,
        } => {
            let usage = context.usage(&proxy.quota, *monthly_budget, now);
            (usage.0, CreditRisk::Included)
        }
        Transport::Native { connection, .. } => {
            let usage = (proxy.providers).native_usage(connection, model, now);
            native_reading(&item.candidate.account, usage, now)
        }
        Transport::MeridianFixture { .. } | Transport::ChatgptFixture(_) => {
            (item.snapshot.clone(), CreditRisk::Included)
        }
    };
    settle(&mut usage.0, now);
    usage
}
/// Count a reading that came in after `now` was taken as one made at that time.
/// Otherwise the policy would not see that it leaves nothing.
fn settle(snapshot: &mut QuotaSnapshot, now: SystemTime) {
    for bucket in &mut snapshot.buckets {
        bucket.observed_at = bucket.observed_at.min(now);
    }
}
/// The usage of a native account, and whether a request may cost credits.
pub(crate) fn native_reading(
    account: &QuotaAccountKey,
    usage: NativeUsage,
    now: SystemTime,
) -> (QuotaSnapshot, CreditRisk) {
    let (mut snapshot, spends, verified) = match usage {
        NativeUsage::Known {
            snapshot, spends, ..
        } if snapshot.account != *account => (unavailable(account.clone(), 0), spends, false),
        NativeUsage::Known {
            snapshot,
            spends,
            no_credits,
            ..
        } => {
            // A fresh reading only authorizes the profile that will actually
            // receive this request. A pool can include unreported seats.
            let verified = snapshot.account == *account
                && (no_credits
                    || (snapshot.freshness == Freshness::Fresh
                        && snapshot.buckets.iter().all(|b| {
                            b.freshness == Freshness::Fresh
                                && b.remaining_percent.is_some_and(|p| p > 0.0)
                        })));
            (snapshot, spends, verified)
        }
        NativeUsage::Unknown { spends, .. } | NativeUsage::ProfileRequired { spends } => {
            (unavailable(account.clone(), 0), spends, false)
        }
    };
    // What the plan has used up may be known although no window shows it now.
    if spends && !spent(&snapshot.buckets) {
        snapshot.buckets.push(credits(now));
    }
    let risk = if spends {
        CreditRisk::Spent
    } else if verified {
        CreditRisk::Included
    } else {
        CreditRisk::Unverified
    };
    (snapshot, risk)
}
pub(crate) enum Spending {
    Hosted { budget: bool },
    Native { risk: CreditRisk, meridian: bool },
}

pub(crate) enum Refusal {
    /// Nothing is left that the user allowed to use.
    Spent,
    /// Only a current reading would show that something is left. Holds the reason.
    Unread(&'static str),
}
/// Whether a request may go to the target now, by the latest cached usage. Every path
/// that sends asks this, as the provider would serve a request that costs money.
fn permitted(proxy: &Proxy, item: &OptionTarget) -> Result<(), Refusal> {
    let now = SystemTime::now();
    permits(item, &current(proxy, item, &item.spec.model, now), now)
}
/// The same by a reading that `current` made for this time.
fn permits(
    item: &OptionTarget,
    (snapshot, risk): &(QuotaSnapshot, CreditRisk),
    now: SystemTime,
) -> Result<(), Refusal> {
    let spending = match &item.transport {
        Transport::Hosted { monthly_budget, .. } => Spending::Hosted {
            budget: monthly_budget.is_some(),
        },
        Transport::Native { connection, .. } => Spending::Native {
            risk: if connection.profile.is_none() && *risk != CreditRisk::Spent {
                CreditRisk::Unverified
            } else {
                *risk
            },
            meridian: connection.provider == ConnectionProvider::Meridian,
        },
        _ => Spending::Native {
            risk: *risk,
            meridian: false,
        },
    };
    check_spending(&item.candidate, snapshot, spending, now)
}

/// The cached spending check used by both sends and status. This does not select a route.
pub(crate) fn check_spending(
    candidate: &Candidate,
    snapshot: &QuotaSnapshot,
    spending: Spending,
    now: SystemTime,
) -> Result<(), Refusal> {
    let paid = candidate.billing == BillingEligibility::PaidAllowed;
    let budget = match spending {
        Spending::Hosted { budget } => budget,
        Spending::Native {
            risk: CreditRisk::Spent,
            ..
        } if !paid => return Err(Refusal::Spent),
        Spending::Native {
            risk: CreditRisk::Unverified,
            meridian: true,
        } if !paid && crate::settings::is_gpt(&candidate.model) => {
            return Err(Refusal::Unread("allowance_unverified"));
        }
        // Otherwise the provider has its own limits, and unknown usage is no reason.
        Spending::Native { .. } => return Ok(()),
    };
    // A budget holds whatever the user pays for. Consent covers everything else.
    let used_up = |b: &QuotaBucket| {
        b.id == MONTHLY_BUDGET
            && b.freshness == Freshness::Fresh
            && b.remaining_percent == Some(0.0)
    };
    if budget && snapshot.buckets.iter().any(used_up) {
        return Err(Refusal::Spent);
    }
    if !paid {
        let mode = RouteMode::Default;
        let counts = Default::default();
        let state = route_policy::assess(candidate, Some(snapshot), &counts, mode, now);
        if state.class == Classification::Exhausted {
            return Err(Refusal::Spent);
        }
    }
    match snapshot.freshness {
        Freshness::Fresh => Ok(()),
        _ if budget => Err(Refusal::Unread("budget_unverified")),
        _ if !paid => Err(Refusal::Unread("allowance_unverified")),
        _ => Ok(()),
    }
}
/// The targets with their latest cached usage, paired by position. Two connections may
/// share an account and still differ, by their budgets. The policy has to assess them at
/// the returned time: then a target that `permits` calls spent is exhausted there too.
fn assessable(
    proxy: &Proxy,
    items: &[OptionTarget],
    effective: Option<&Effective>,
) -> (Vec<Candidate>, Vec<QuotaSnapshot>, SystemTime) {
    let now = SystemTime::now();
    let (candidates, snapshots) = items
        .iter()
        .enumerate()
        .map(|(i, item)| {
            let usage = current(proxy, item, &item.spec.model, now);
            let mut candidate = item.candidate.clone();
            let refusal = permits(item, &usage, now);
            let mut snapshot = usage.0;
            if let Err(Refusal::Unread(_)) = refusal {
                candidate.billing = BillingEligibility::Excluded;
            }
            if effective.is_some() {
                mark_stale_native_quota(proxy, item, &item.spec.model, &mut snapshot, now);
            }
            candidate.account.workspace = Some(i.to_string());
            snapshot.account = candidate.account.clone();
            (candidate, snapshot)
        })
        .unzip();
    (candidates, snapshots, now)
}

fn mark_stale_native_quota(
    proxy: &Proxy,
    item: &OptionTarget,
    model: &str,
    snapshot: &mut QuotaSnapshot,
    now: SystemTime,
) {
    if snapshot.freshness == Freshness::Unavailable
        && let Transport::Native { connection, .. } = &item.transport
        && connection.provider == ConnectionProvider::Meridian
        && connection.profile.is_some()
        && proxy
            .providers
            .native_windows(connection, crate::settings::is_gpt(model), now)
            .is_ok_and(|(reading, _)| reading.freshness == Freshness::Stale)
    {
        // A stale reading can affect eligibility but never authorize spending.
        snapshot.freshness = Freshness::Stale;
    }
}
/// Whether this item asks for the same as one of `tried`.
fn repeats(items: &[OptionTarget], tried: &[usize], item: &OptionTarget) -> bool {
    tried.iter().any(|&t| {
        items[t].candidate.reservation_account == item.candidate.reservation_account
            && items[t].spec.model == item.spec.model
    })
}
/// Assess the targets against the latest cached usage, and choose among those that
/// `may` get the request.
fn decide(
    proxy: &Proxy,
    items: &[OptionTarget],
    mode: RouteMode,
    counts: &crate::session_routes::Counts,
    may: impl FnMut(&OptionTarget) -> bool,
) -> RouteDecision {
    decide_effective(proxy, items, mode, counts, None, may)
}

fn decide_effective(
    proxy: &Proxy,
    items: &[OptionTarget],
    mode: RouteMode,
    counts: &crate::session_routes::Counts,
    effective: Option<&Effective>,
    mut may: impl FnMut(&OptionTarget) -> bool,
) -> RouteDecision {
    let (mut candidates, snapshots, at) = assessable(proxy, items, effective);
    for (item, candidate) in items.iter().zip(&mut candidates) {
        if !may(item) {
            candidate.billing = BillingEligibility::Excluded;
        }
    }
    select(mode, items, &candidates, &snapshots, counts, at, effective)
}

fn select(
    mode: RouteMode,
    items: &[OptionTarget],
    candidates: &[Candidate],
    snapshots: &[QuotaSnapshot],
    counts: &crate::session_routes::Counts,
    at: SystemTime,
    effective: Option<&Effective>,
) -> RouteDecision {
    match effective {
        Some(policy) => route_policy::select_effective(
            policy,
            candidates,
            snapshots,
            items.iter().map(|item| item.index),
            counts,
            at,
        ),
        None => route_policy::select_route(mode, candidates, snapshots, counts, at),
    }
}
/// The target whose turn it is in `spread` mode, else the decision's choice.
fn spread_choice(
    items: &[OptionTarget],
    decision: &RouteDecision,
    spread: impl FnOnce(&[(usize, u32)]) -> Option<usize>,
) -> Option<usize> {
    let pool: Vec<_> = decision
        .pool
        .iter()
        .map(|&(i, weight)| (items[i].index, weight))
        .collect();
    if pool.is_empty() {
        return decision.selected;
    }
    let index = spread(&pool)?;
    items.iter().position(|item| item.index == index)
}
/// The `YYYY-MM-DDTHH:MM:SSZ` form of a Unix time.
pub(crate) fn utc(seconds: u64) -> String {
    let (days, rest) = (seconds / 86400, seconds % 86400);
    let (year, month, day) = crate::hosted::civil(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3600,
        rest % 3600 / 60,
        rest % 60
    )
}
/// The limit error for a route on which all `able` targets, those that can carry the
/// request, are exhausted. `None` when one is usable, or is out for another reason.
fn exhausted(
    proxy: &Proxy,
    items: &[OptionTarget],
    mode: RouteMode,
    able: usize,
) -> Option<Response> {
    let assessments = decide(proxy, items, mode, &Default::default(), |_| true).assessments;
    if items.len() != able
        || assessments
            .iter()
            .any(|a| a.class != Classification::Exhausted)
    {
        return None;
    }
    let now = SystemTime::now();
    let reset = assessments
        .iter()
        .filter_map(|a| a.reset_at)
        .filter(|&at| at > now)
        .min();
    let mut message = "Every target that can take this request is exhausted.".to_owned();
    // Without a profile, Meridian may pick a seat that spends although another need not.
    if items.iter().any(|item| {
        matches!(&item.transport, Transport::Native { connection, .. } if connection.profile.is_none())
            && permitted(proxy, item).is_err()
    }) {
        message = "Every target that can take this request is exhausted or would spend purchased credits. Set a `profile` with usage left on the connection, or allow paid use on the connection and the route.".to_owned();
    }
    if let Some(at) = reset.and_then(|at| at.duration_since(UNIX_EPOCH).ok()) {
        message = format!("{message} The earliest reset is {}.", utc(at.as_secs()));
    }
    let mut response = api_error(StatusCode::TOO_MANY_REQUESTS, "rate_limit_error", &message);
    retry_after(&mut response, reset, now);
    Some(response)
}
/// Tell the client when to retry, in whole seconds, if that is known and still to come.
fn retry_after(response: &mut Response, at: Option<SystemTime>, now: SystemTime) {
    if let Some(wait) = at.and_then(|at| at.duration_since(now).ok())
        && !wait.is_zero()
    {
        let seconds = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
        response.headers_mut().insert("retry-after", seconds.into());
    }
}
#[derive(Clone, Copy)]
struct Requirements<'a> {
    protocol: Protocol,
    tools: bool,
    binding: Option<&'a Target>,
    /// The request, if there is one, to leave out targets that cannot carry it.
    body: Option<&'a Value>,
}

struct Prepared<'a> {
    items: Vec<OptionTarget>,
    excluded: Vec<(usize, &'a RouteTarget, &'static str)>,
    /// Why each target that cannot carry the request refuses it, for the client.
    refused: Vec<&'static str>,
    policy: Option<Effective>,
}

fn prepare<'a>(
    proxy: &Proxy,
    settings: &'a Settings,
    name: &str,
    mode: RouteMode,
    requirements: Requirements<'_>,
) -> Prepared<'a> {
    let mut prepared = Prepared {
        items: vec![],
        excluded: vec![],
        refused: vec![],
        policy: Effective::resolve(settings, name, mode),
    };
    let Some(route) = settings.routes.get(name) else {
        return prepared;
    };
    let targets = route.for_mode(mode);
    for (index, spec) in targets.iter().enumerate() {
        let eligible = if mode == RouteMode::Pinned && targets.len() != 1 {
            Err("invalid_pin")
        } else if requirements.protocol == Protocol::Messages && !settings.speaks_messages(name) {
            Err("protocol_unsupported")
        } else {
            prepare_target(proxy, settings, name, spec, mode, requirements).map(|item| {
                OptionTarget {
                    index,
                    branch: branch(settings, name, index),
                    ..item
                }
            })
        };
        let eligible = eligible.and_then(|item| {
            let Some(body) = requirements.body else {
                return Ok(item);
            };
            accepts(&item, requirements.protocol, body).map_err(|message| {
                prepared.refused.push(message);
                "content_unsupported"
            })?;
            Ok(item)
        });
        match eligible {
            Ok(item) => prepared.items.push(item),
            Err(reason) => prepared.excluded.push((index, spec, reason)),
        }
    }
    prepared
}

impl DecisionCause {
    fn selected(
        mode: RouteMode,
        decision: &RouteDecision,
        i: usize,
        skipped_content: bool,
    ) -> Self {
        // Excluded covers several unrelated checks, including history and duplicate
        // suppression. Only name a skip when we have specific evidence.
        match mode {
            // List position does not explain a weighted turn.
            RouteMode::Spread => Self::Weighted,
            _ if skipped_content => Self::Content,
            _ if decision.assessments[..i]
                .iter()
                .any(|a| a.reason == "reserve_protected") =>
            {
                Self::ReserveProtected
            }
            _ if decision.assessments[..i]
                .iter()
                .any(|a| a.class == Classification::Exhausted) =>
            {
                Self::Exhausted
            }
            RouteMode::Default => Self::Ordered,
            RouteMode::Pinned => Self::Pinned,
            RouteMode::Saving => Self::Saving,
            RouteMode::Intelligent => match decision.assessments[i].class {
                Classification::Healthy => Self::Healthy,
                Classification::Tight => Self::Tight,
                Classification::Unknown => Self::Unknown,
                Classification::Paid => Self::Paid,
                Classification::Excluded | Classification::Exhausted => {
                    unreachable!("not eligible")
                }
            },
        }
    }

    fn retry(response: &Response) -> Self {
        match response.status() {
            StatusCode::TOO_MANY_REQUESTS => Self::RateLimit,
            _ => Self::Failure,
        }
    }

    fn record(
        self,
        proxy: &Proxy,
        name: &str,
        item: &OptionTarget,
        attempts: &HashMap<String, Vec<String>>,
    ) {
        // Dispatch resolves Meridian's "auto" before checking and sending the model.
        let model = if item.provider == ConnectionProvider::Meridian {
            attempts
                .get(&item.candidate.reservation_account)
                .and_then(|sent| sent.last())
                .unwrap_or(&item.spec.model)
        } else {
            &item.spec.model
        };
        proxy
            .status
            .record(name, item.provider, model, self.label());
    }
}

/// The `x-rproxy-route` value of a native target.
fn branch(settings: &Settings, name: &str, index: usize) -> &'static str {
    match index {
        _ if !settings.is_v0_alias(name) => "named",
        0 => "primary",
        _ => "fallback",
    }
}
/// Whether a target is left out only until something is read, not by the settings or
/// by what the request holds.
fn temporary(reason: &str) -> bool {
    matches!(
        reason,
        "budget_unverified"
            | "allowance_unverified"
            | "catalog_pending"
            | "catalog_stale"
            | "catalog_unavailable"
            | "usage_unreadable"
            | "account_unverified"
    )
}

fn prepare_target(
    proxy: &Proxy,
    settings: &Settings,
    name: &str,
    spec: &RouteTarget,
    mode: RouteMode,
    requirements: Requirements<'_>,
) -> Result<OptionTarget, &'static str> {
    let route = settings.routes.get(name).ok_or("route_missing")?;
    let connection = settings
        .connections
        .get(&spec.connection)
        .ok_or("connection_missing")?;
    let now = SystemTime::now();
    let paid = connection.allow_paid && route.allow_paid;
    let billing = if paid {
        BillingEligibility::PaidAllowed
    } else {
        BillingEligibility::Included
    };
    let fixture = proxy.providers.native_fixture(connection);
    let mut note = None;
    let (transport, snapshot) = match connection.provider {
        ConnectionProvider::Ollama
        | ConnectionProvider::OpencodeGo
        | ConnectionProvider::Openrouter => {
            let context = proxy.providers.hosted(connection, paid)?;
            let identity = &context.account.account;
            let bound = requirements.binding.is_some_and(|target| {
                target.connection == spec.connection
                    && target.account == *identity
                    && target.model == spec.model
                    && target.effort == spec.effort.as_deref().unwrap_or("")
            });
            context.compatible(
                &spec.model,
                requirements.protocol,
                requirements.tools,
                spec.effort.as_deref(),
                bound,
                Instant::now(),
            )?;
            let monthly_budget = connection.monthly_budget_usd;
            let (snapshot, reason) = context.usage(&proxy.quota, monthly_budget, now);
            note = reason;
            let transport = Transport::Hosted {
                context,
                monthly_budget,
            };
            (transport, snapshot)
        }
        _ if mode != RouteMode::Default && fixture.is_some() => {
            let native = fixture.expect("checked above")?;
            let snapshot = native.quota(now);
            let transport = match native.transport {
                NativeTransport::Meridian {
                    profile,
                    generation,
                } => Transport::MeridianFixture {
                    profile,
                    generation,
                },
                NativeTransport::Chatgpt(config) => Transport::ChatgptFixture(config),
            };
            (transport, snapshot)
        }
        provider => {
            let native = native_account(proxy, connection, spec, mode, requirements.binding)?;
            note = native.note;
            let provider = match provider {
                ConnectionProvider::Meridian => crate::settings::Provider::Meridian,
                _ => crate::settings::Provider::Chatgpt,
            };
            let transport = Transport::Native {
                provider,
                connection: Box::new(native.connection),
            };
            (transport, native.snapshot)
        }
    };
    let item = OptionTarget {
        index: 0,
        branch: "named",
        consent: (paid || matches!(transport, Transport::Hosted { .. }))
            .then(|| (name.to_owned(), connection.clone())),
        spec: spec.clone(),
        provider: connection.provider,
        transport,
        candidate: Candidate {
            account: snapshot.account.clone(),
            reservation_account: snapshot.account.account.clone(),
            model: spec.model.clone(),
            billing,
            policy: route.policy.clone(),
            weight: spec.weight,
            reserve: spec.reserve,
        },
        snapshot,
        note,
    };
    match permitted(proxy, &item) {
        Err(Refusal::Unread(reason)) => Err(reason),
        // A used-up target stays, to say so and when it resets.
        Ok(()) | Err(Refusal::Spent) => Ok(item),
    }
}

struct NativeAccount {
    connection: Connection,
    snapshot: QuotaSnapshot,
    note: Option<&'static str>,
}
/// The account that serves a native target. Without a profile that is whichever one
/// the provider picks, known only by the connection.
fn native_account(
    proxy: &Proxy,
    connection: &Connection,
    spec: &RouteTarget,
    mode: RouteMode,
    binding: Option<&Target>,
) -> Result<NativeAccount, &'static str> {
    let mut connection = connection.clone();
    // A session that began without a known profile goes on, and takes the only one.
    let untied = binding.is_some_and(|target| target.account == spec.connection);
    if connection.provider == ConnectionProvider::Meridian
        && connection.profile.is_none()
        && !untied
        && let Some(target) = binding
    {
        let profile = (proxy.providers).meridian_profile(&target.account, &spec.model)?;
        connection.profile = Some(profile);
    }
    let now = SystemTime::now();
    let usage = (proxy.providers).native_usage(&connection, &spec.model, now);
    let note = match &usage {
        NativeUsage::Known { profile, .. } => {
            connection.profile = Some(profile.clone());
            None
        }
        NativeUsage::Unknown { note, .. } => Some(*note),
        NativeUsage::ProfileRequired { .. } if mode == RouteMode::Default || untied => {
            Some(SEVERAL_PROFILES)
        }
        NativeUsage::ProfileRequired { .. } => return Err("profile_required"),
    };
    let account = match &connection.profile {
        Some(profile) => meridian_account(profile),
        None => QuotaAccountKey {
            provider: format!("{:?}", connection.provider),
            account: spec.connection.clone(),
            workspace: None,
        },
    };
    Ok(NativeAccount {
        snapshot: native_reading(&account, usage, now).0,
        connection,
        note,
    })
}

pub(crate) fn retry_status(status: u16) -> bool {
    matches!(status, 429 | 500 | 502 | 503 | 504 | 529)
}
#[derive(Clone)]
struct ConfirmedExhaustion;

/// The choice stopped being eligible before it was sent. Initial eligibility
/// rules govern re-selection, rather than retry triggers for upstream errors.
#[derive(Clone)]
struct FreshPolicyRejection {
    reserve: bool,
}

fn upstream_error(err: HostedError) -> Response {
    // Credential, configuration and unreadable-response failures must not move
    // the request, even where they are reported to the client as a 502.
    let no_fallback = matches!(
        err,
        HostedError::Unauthorized | HostedError::Forbidden | HostedError::InvalidResponse
    );
    let retry_at = match err {
        HostedError::Throttled { retry_at }
        | HostedError::Exhausted { retry_at }
        | HostedError::Server { retry_at, .. } => retry_at,
        _ => None,
    };
    let (status, message) = match err {
        HostedError::InvalidRequest => (StatusCode::BAD_REQUEST, "Upstream rejected the request."),
        HostedError::Unauthorized | HostedError::Forbidden => {
            (StatusCode::BAD_GATEWAY, "Upstream authorization failed.")
        }
        HostedError::Payment => (
            StatusCode::PAYMENT_REQUIRED,
            "Upstream payment is required.",
        ),
        HostedError::Throttled { .. } | HostedError::Exhausted { .. } => (
            StatusCode::TOO_MANY_REQUESTS,
            "Upstream quota is exhausted.",
        ),
        HostedError::Server { status, .. } => (
            StatusCode::from_u16(status).unwrap_or(StatusCode::BAD_GATEWAY),
            "Upstream request failed.",
        ),
        _ => (StatusCode::BAD_GATEWAY, "Upstream request failed."),
    };
    let mut response = error(status, message);
    retry_after(&mut response, retry_at, SystemTime::now());
    if matches!(err, HostedError::Exhausted { .. }) {
        response.extensions_mut().insert(ConfirmedExhaustion);
    }
    if no_fallback {
        response.extensions_mut().insert(crate::routing::NoFallback);
    }
    response
}

fn can_switch(
    proxy: &Proxy,
    item: &OptionTarget,
    response: &Response,
    policy: Option<&Effective>,
) -> bool {
    if response
        .extensions()
        .get::<FreshPolicyRejection>()
        .is_some()
    {
        return true;
    }
    if !crate::routing::retryable(response) {
        return false;
    }
    let Some(policy) = policy else {
        return true;
    };
    let trigger = if response.status() == StatusCode::TOO_MANY_REQUESTS {
        let now = SystemTime::now();
        let usage = current(proxy, item, &item.spec.model, now);
        if response.extensions().get::<ConfirmedExhaustion>().is_some()
            || matches!(permits(item, &usage, now), Err(Refusal::Spent))
            || route_policy::assess(
                &item.candidate,
                Some(&usage.0),
                &Default::default(),
                RouteMode::Default,
                now,
            )
            .class
                == Classification::Exhausted
        {
            SwitchTrigger::ConfirmedExhaustion
        } else {
            SwitchTrigger::RateLimited
        }
    } else {
        SwitchTrigger::RetryableOutage
    };
    policy.selection.switch_on.value.contains(&trigger)
}
fn session_identity(headers: &HeaderMap) -> Result<SessionKey, ()> {
    if headers.get_all("x-rproxy-session").iter().count() != 1
        || headers.get_all("x-rproxy-client").iter().count() > 1
    {
        return Err(());
    }
    let id = headers
        .get("x-rproxy-session")
        .ok_or(())?
        .to_str()
        .map_err(|_| ())?;
    let client = match headers.get("x-rproxy-client") {
        Some(header) => header.to_str().map_err(|_| ())?,
        None => "client",
    };
    if id.is_empty() || id.len() > 256 || client.is_empty() || client.len() > 64 {
        return Err(());
    }
    Ok(SessionKey::new(client, id))
}

/// The session a request on this route may bind. A client with a session ID but no
/// state has none, except Claude Code and Pi, which never send a state.
fn identify(headers: &HeaderMap, route: &str) -> Result<Option<Identity>, ()> {
    if let Some(state) = headers.get("x-rproxy-session-state") {
        if headers.get_all("x-rproxy-session-state").iter().count() != 1 {
            return Err(());
        }
        let state = match state.to_str().map_err(|_| ())? {
            "continue" => SessionState::Continue,
            "new" => SessionState::New,
            _ => return Err(()),
        };
        return Ok(Some(Identity {
            key: session_identity(headers)?,
            state,
        }));
    }
    let key = if headers.contains_key("x-rproxy-session") {
        session_identity(headers)
            .ok()
            .filter(|key| key.namespace == "pi")
    } else if headers
        .get("x-meridian-agent")
        .is_some_and(|agent| agent == "pi")
        || headers
            .get("user-agent")
            .is_some_and(|agent| agent.as_bytes().starts_with(b"omp/"))
    {
        // OMP also sends the Claude compatibility header during compaction.
        // Its plugin only identifies agent-loop requests as session turns.
        None
    } else {
        let mut ids = headers.get_all("x-claude-code-session-id").iter();
        match (ids.next().and_then(|id| id.to_str().ok()), ids.next()) {
            (Some(id), None) if !id.is_empty() && id.len() <= 256 => {
                Some(SessionKey::new("claude-code", id))
            }
            _ => None,
        }
    };
    Ok(key.map(|key| Identity {
        key: key.on_route(route),
        state: SessionState::Implicit,
    }))
}
/// The key under which a session is looked up or observed, with or without a state.
fn session_key(headers: &HeaderMap, route: &str) -> Option<SessionKey> {
    match identify(headers, route) {
        Ok(Some(identity)) => Some(identity.key),
        _ => session_identity(headers).ok(),
    }
}

/// The session ID of a coding client, which OpenCode Go needs with every request.
fn coding_session(headers: &HeaderMap) -> Option<&str> {
    [
        "x-opencode-session",
        "session-id",
        "session_id",
        "x-session-affinity",
        "x-rproxy-session",
        "x-claude-code-session-id",
    ]
    .iter()
    .filter_map(|name| headers.get(*name)?.to_str().ok())
    .find(|id| !id.is_empty() && id.len() <= 256)
}

pub(crate) fn explicit_continuation(headers: &HeaderMap) -> bool {
    matches!(
        identify(headers, ""),
        Ok(Some(Identity {
            state: SessionState::Continue,
            ..
        }))
    )
}
/// The configured target an entry stands for, if the route still lists it.
fn listed<'a>(route: &'a RouteConfig, target: &Target) -> Option<&'a RouteTarget> {
    route.all_targets().find(|spec| stands_for(target, spec))
}
fn stands_for(target: &Target, spec: &RouteTarget) -> bool {
    spec.connection == target.connection
        && spec.model == target.model
        && spec.effort.as_deref().unwrap_or("") == target.effort
}

fn bound(mut response: Response) -> Response {
    response.headers_mut().insert(
        "x-rproxy-session-bound",
        axum::http::HeaderValue::from_static("1"),
    );
    response
}
/// Ask for this effort where the API reads it, and leave the other fields alone.
pub(crate) fn set_effort(protocol: Protocol, payload: &mut Map<String, Value>, effort: &str) {
    let name = match protocol {
        Protocol::Responses => "reasoning",
        Protocol::Messages => "output_config",
    };
    let field = payload.entry(name).or_insert(Value::Null);
    if !field.is_object() {
        *field = json!({});
    }
    field["effort"] = effort.into();
}
fn protocol(uri: &Uri) -> Protocol {
    if uri.path() == "/v1/messages" {
        Protocol::Messages
    } else {
        Protocol::Responses
    }
}
/// The body this target is sent.
fn outgoing(
    item: &OptionTarget,
    protocol: Protocol,
    mut payload: Map<String, Value>,
) -> Map<String, Value> {
    payload.insert("model".into(), Value::String(item.spec.model.clone()));
    if let Some(effort) = &item.spec.effort {
        set_effort(protocol, &mut payload, effort);
    }
    payload
}
/// Whether this target can carry the body, or what is wrong with it for the client.
fn accepts(item: &OptionTarget, protocol: Protocol, body: &Value) -> Result<(), &'static str> {
    match &item.transport {
        Transport::Hosted { context, .. } => context.accepts(&item.spec.model, protocol, body),
        Transport::ChatgptFixture(_)
        | Transport::Native {
            provider: crate::settings::Provider::Chatgpt,
            ..
        } => crate::chatgpt::accepts(body),
        Transport::Native { .. } | Transport::MeridianFixture { .. } => Ok(()),
    }
}
fn content_unsupported(message: &str) -> Response {
    api_error(StatusCode::BAD_REQUEST, "invalid_request_error", message)
}
/// The answer when no target can carry the request, whose `refused` reasons may differ.
fn none_carries(refused: &[&'static str]) -> Response {
    content_unsupported(match refused {
        [first, rest @ ..] if rest.iter().all(|reason| reason == first) => first,
        _ => {
            "No target on this route can carry this request. Check its images, reasoning items, custom tools, stored responses and stream setting."
        }
    })
}
/// The request headers with this Meridian profile, whichever one the client named.
fn pin(headers: &HeaderMap, profile: &str) -> Option<HeaderMap> {
    let mut pinned = headers.clone();
    // A `Connection` header must not be able to strip the profile later.
    crate::strip_hop_headers(&mut pinned);
    let value = axum::http::HeaderValue::from_str(profile).ok()?;
    pinned.insert("x-meridian-profile", value);
    Some(pinned)
}
async fn send(
    proxy: &Proxy,
    item: &OptionTarget,
    model: &str,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
) -> Result<Response, HostedError> {
    let protocol = protocol(uri);
    let payload = outgoing(item, protocol, payload);
    let fixture_response = match &item.transport {
        Transport::MeridianFixture {
            profile,
            generation,
        } => {
            let pinned = pin(headers, profile).ok_or(HostedError::InvalidResponse)?;
            let target = crate::settings::Target {
                provider: crate::settings::Provider::Meridian,
                model: model.to_owned(),
            };
            let response =
                crate::routing::attempt(proxy, &target, "named", uri, &pinned, payload.clone())
                    .await;
            if (response.status().is_success()
                || response.status() == StatusCode::TOO_MANY_REQUESTS)
                && !crate::meridian::fixture_profile_matches(
                    response.headers(),
                    profile,
                    generation,
                )
            {
                return Err(HostedError::InvalidResponse);
            }
            Some(response)
        }
        Transport::ChatgptFixture(config) => Some(
            crate::chatgpt::fixture_responses_with_config(
                &item.spec.model,
                headers,
                payload.clone(),
                config.as_ref().clone(),
            )
            .await,
        ),
        _ => None,
    };
    if let Some(mut response) = fixture_response {
        response.headers_mut().remove("x-rproxy-session-bound");
        response.headers_mut().remove("x-meridian-served-profile");
        response
            .headers_mut()
            .remove("x-meridian-credential-generation");
        return match response.status() {
            StatusCode::TOO_MANY_REQUESTS
                if response
                    .extensions()
                    .get::<crate::routing::NoFallback>()
                    .is_none() =>
            {
                Err(HostedError::Throttled { retry_at: None })
            }
            StatusCode::UNAUTHORIZED => Err(HostedError::Unauthorized),
            StatusCode::FORBIDDEN => Err(HostedError::Forbidden),
            StatusCode::PAYMENT_REQUIRED => Err(HostedError::Payment),
            status if status.is_success() => Ok(response),
            status if status.is_client_error() && status != StatusCode::TOO_MANY_REQUESTS => {
                Err(HostedError::InvalidRequest)
            }
            status
                if status.is_server_error()
                    && response
                        .extensions()
                        .get::<crate::routing::NoFallback>()
                        .is_none() =>
            {
                Err(HostedError::Server {
                    status: status.as_u16(),
                    retry_at: None,
                })
            }
            _ => Err(HostedError::InvalidResponse),
        };
    }
    let Transport::Hosted { context, .. } = &item.transport else {
        unreachable!()
    };
    let transport = &context.transport;
    let response = match transport
        .inference(
            protocol,
            Value::Object(payload),
            coding_session(headers),
            headers,
        )
        .await
    {
        Ok(response) => response,
        Err(err) => {
            if let HostedError::Exhausted { retry_at } = &err {
                proxy.quota.block(
                    &item.candidate.account,
                    item.snapshot.generation,
                    None,
                    *retry_at,
                    SystemTime::now(),
                );
            }
            return Err(err);
        }
    };
    let status = response.status();
    let content_type = response.headers().get("content-type").cloned();
    let mut observer = crate::hosted::PaidObserver::default();
    let observe_paid = transport.provider() == HostedProvider::Go
        && item.candidate.billing == BillingEligibility::Included;
    let account = item.candidate.account.clone();
    let providers = proxy.providers.clone();
    let stream = response.bytes_stream().inspect(move |chunk| {
        if observe_paid && chunk.as_ref().is_ok_and(|bytes| observer.observe(bytes)) {
            providers.record_paid_go(account.clone());
        }
    });
    let mut result = Response::new(Body::from_stream(stream));
    *result.status_mut() = status;
    result.headers_mut().insert(
        "x-rproxy-route",
        axum::http::HeaderValue::from_static("named"),
    );
    result.headers_mut().insert(
        "x-rproxy-provider",
        axum::http::HeaderValue::from_static(match transport.provider() {
            HostedProvider::Go => "opencode-go",
            HostedProvider::Ollama => "ollama-cloud",
            HostedProvider::Openrouter => "openrouter",
        }),
    );
    if let Ok(model) = axum::http::HeaderValue::from_str(&item.spec.model) {
        result.headers_mut().insert("x-rproxy-model", model);
    }
    if let Some(value) = content_type {
        result.headers_mut().insert("content-type", value);
    }
    Ok(result)
}
/// A rejection after which the upstream is certainly not working on the request.
fn definitive(err: &HostedError) -> bool {
    matches!(
        err,
        HostedError::InvalidRequest
            | HostedError::Unauthorized
            | HostedError::Forbidden
            | HostedError::Payment
            | HostedError::Throttled { .. }
            | HostedError::Exhausted { .. }
    )
}
/// Whether a native target certainly is not working on the request: it rejected the
/// request, or rproxy had no usable credential to send it with.
fn native_rejection(response: &Response) -> bool {
    response.status().is_client_error()
        || response
            .extensions()
            .get::<crate::routing::NoFallback>()
            .is_some()
}

#[derive(Clone, Copy)]
enum FirstSend<'a> {
    Legacy,
    Saving,
    Intelligent {
        policy: &'a Effective,
        sessions: &'a SessionRoutes,
        key: &'a SessionKey,
    },
}

/// The response for the client, and whether it is a definitive rejection. `None`
/// when a native target resolves to a model already tried on this account.
async fn dispatch(
    proxy: &Proxy,
    item: &OptionTarget,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
    attempts: &mut HashMap<String, Vec<String>>,
    first_send: FirstSend<'_>,
) -> Option<(Response, bool)> {
    let account = &item.candidate.reservation_account;
    let mut model = item.spec.model.clone();
    // A probe after a 502 can outlast an allowance window. Finish it before
    // checking the cached balance for the actual send.
    if item.provider == ConnectionProvider::Meridian {
        let tried = |model: &String| {
            attempts
                .get(account)
                .is_some_and(|sent| sent.contains(model))
        };
        // A known duplicate needs no probe, even after a 502 invalidated readiness.
        if tried(&model) {
            return None;
        }
        if let Err(status) = proxy.ready_meridian().await {
            return Some((
                api_error(
                    status,
                    "api_error",
                    "Meridian is unavailable. Check its address and credentials.",
                ),
                true,
            ));
        }
        if model == "auto" {
            model = match crate::meridian::probe(
                &proxy.client,
                proxy.meridian,
                proxy.api_key.as_ref(),
                None,
            )
            .await
            {
                Ok(resolved) => resolved,
                Err(err) => {
                    return Some((
                        api_error(
                            crate::meridian::catalog_status(&err),
                            "api_error",
                            "Could not resolve a Meridian Opus model. Check the upstream catalog and credentials.",
                        ),
                        true,
                    ));
                }
            };
            if tried(&model) {
                return None;
            }
        }
    }
    // A previous attempt can take long enough for the user to revoke consent
    // or change the account or budget. Never reuse that permission.
    if let Some((name, original)) = &item.consent {
        let paid = item.candidate.billing == BillingEligibility::PaidAllowed;
        let authorized = crate::settings::load().is_ok_and(|settings| {
            settings.connections.get(&item.spec.connection) == Some(original)
                && settings.routes.get(name).is_some_and(|route| {
                    (!paid || route.allow_paid)
                        && route.all_targets().any(|target| target == &item.spec)
                })
        });
        if !authorized {
            return Some((target_not_ready(), true));
        }
        // The account may have been retired and recreated, or Go may have
        // reported a paid response since this target was selected.
        if let Transport::Hosted { context, .. } = &item.transport
            && !proxy
                .providers
                .hosted(original, paid)
                .is_ok_and(|active| Arc::ptr_eq(&active, context))
        {
            return Some((target_not_ready(), true));
        }
    }
    let now = SystemTime::now();
    let mut usage = current(proxy, item, &model, now);
    if let Err(refusal) = permits(item, &usage, now) {
        let mut response = refused_by(proxy, item, RouteMode::Default, refusal);
        if matches!(first_send, FirstSend::Intelligent { .. }) {
            response
                .extensions_mut()
                .insert(FreshPolicyRejection { reserve: false });
        }
        return Some((response, true));
    }
    // Readiness and auto-model resolution may have outlasted the quota sample.
    // The chosen target already holds a reservation. Exclude its own grant
    // because the assessor estimates this session's usage separately.
    match first_send {
        FirstSend::Legacy => {}
        FirstSend::Saving => {
            let mut candidate = item.candidate.clone();
            candidate.model.clone_from(&model);
            let state = route_policy::assess(
                &candidate,
                Some(&usage.0),
                &Default::default(),
                RouteMode::Saving,
                now,
            );
            if state.class != Classification::Healthy {
                return Some((target_not_ready(), true));
            }
        }
        FirstSend::Intelligent {
            policy,
            sessions,
            key,
        } => {
            mark_stale_native_quota(proxy, item, &model, &mut usage.0, now);
            let mut candidate = item.candidate.clone();
            candidate.model.clone_from(&model);
            let at = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
            let state = sessions.preview_start(key, at, |counts| {
                route_policy::assess_configured(
                    policy, item.index, &candidate, &usage.0, counts, now,
                )
            });
            if matches!(
                state.class,
                Classification::Excluded | Classification::Exhausted
            ) {
                let mut response = if state.class == Classification::Exhausted {
                    refused_by(proxy, item, RouteMode::Intelligent, Refusal::Spent)
                } else {
                    no_eligible_route()
                };
                response.extensions_mut().insert(FreshPolicyRejection {
                    reserve: state.reason == "reserve_protected",
                });
                return Some((response, true));
            }
        }
    }
    if item.provider == ConnectionProvider::Meridian {
        attempts
            .entry(account.clone())
            .or_default()
            .push(model.clone());
    }
    if let Transport::Native {
        provider,
        connection,
    } = &item.transport
    {
        let pinned = connection
            .profile
            .as_ref()
            .map(|profile| pin(headers, profile).expect("profile names fit a header"));
        let target = crate::settings::Target {
            provider: *provider,
            model,
        };
        let payload = outgoing(item, protocol(uri), payload);
        let response = crate::routing::attempt(
            proxy,
            &target,
            item.branch,
            uri,
            pinned.as_ref().unwrap_or(headers),
            payload,
        )
        .await;
        let rejected = native_rejection(&response);
        return Some((response, rejected));
    }
    Some(
        match send(proxy, item, &model, uri, headers, payload).await {
            Ok(response) => (response, false),
            Err(err) => {
                let definitive = definitive(&err);
                (upstream_error(err), definitive)
            }
        },
    )
}
/// The next untried eligible target in the mode's order that `may` get the request.
fn next_target(
    proxy: &Proxy,
    items: &[OptionTarget],
    mode: RouteMode,
    counts: &crate::session_routes::Counts,
    tried: &[usize],
    effective: Option<&Effective>,
    may: impl Fn(&OptionTarget) -> bool,
) -> Option<usize> {
    let left = |item: &OptionTarget| !repeats(items, tried, item) && may(item);
    decide_effective(proxy, items, mode, counts, effective, left).selected
}
/// Where the history of an unbound request may be sent.
struct History<'a> {
    payload: &'a Map<String, Value>,
    /// The provider that made it. `None` if that is no longer known.
    home: Option<ConnectionProvider>,
    /// The position in the route of the target that last answered the session. It made
    /// the history, so it can read it even when no other target can.
    remembered: Option<usize>,
}
impl History<'_> {
    fn fits(&self, item: &OptionTarget) -> bool {
        self.remembered == Some(item.index)
            || portability::portable(self.payload, self.home == Some(item.provider))
    }
}
/// What a `default` route remembers of a session: the provider that last answered, if
/// it is still known, and its target, if that passes every check for this request.
fn remembered(
    proxy: &Proxy,
    settings: &Settings,
    name: &str,
    headers: &HeaderMap,
    requirements: Requirements<'_>,
) -> Option<(Option<ConnectionProvider>, Option<OptionTarget>)> {
    let key = session_key(headers, name)?;
    let entry = proxy.sessions.as_deref()?.get_at(&key, now())?;
    if entry.held || entry.target.alias != name {
        return None;
    }
    let connection = settings.connections.get(&entry.target.connection);
    let targets = settings.routes.get(name)?.for_mode(RouteMode::Default);
    let target = targets
        .iter()
        .position(|spec| stands_for(&entry.target, spec))
        .and_then(|index| {
            let (_, item) = bound_target(proxy, settings, name, &entry, requirements).ok()?;
            let body = requirements.body?;
            accepts(&item, requirements.protocol, body).ok()?;
            Some(OptionTarget {
                index,
                branch: branch(settings, name, index),
                ..item
            })
        });
    Some((connection.map(|c| c.provider), target))
}
/// A session that binds on this request or already has a binding.
struct Session<'a> {
    store: &'a SessionRoutes,
    identity: Identity,
    guard: StartGuard<'a>,
    entry: Option<Binding>,
}
/// `None` when the request routes without a session. That includes a session on a
/// default route, which only remembers its last target, unless a binding from
/// another mode still holds it.
async fn open_session<'a>(
    proxy: &'a Proxy,
    identity: Identity,
    name: &str,
    default_mode: bool,
    protocol: &str,
) -> Result<Option<Session<'a>>, Response> {
    let continuation = identity.state == SessionState::Continue;
    let Some(store) = proxy.sessions.as_deref() else {
        return match identity.state {
            SessionState::Continue => Err(lost_binding()),
            SessionState::New if !default_mode => Err(error(
                StatusCode::SERVICE_UNAVAILABLE,
                "Session routing is unavailable.",
            )),
            _ => Ok(None),
        };
    };
    let mut guard = None;
    let (guard, entry) = loop {
        let entry = store.get_at(&identity.key, now());
        // A binding that no target answered does not hold the session, once no other
        // request is working on it.
        let holds =
            |b: &Binding| b.held && (b.committed || b.target.alias != name || guard.is_none());
        if default_mode && !entry.as_ref().is_some_and(holds) {
            let known = entry.is_some_and(|b| b.target.alias == name);
            return if continuation && !known {
                Err(lost_binding())
            } else {
                Ok(None)
            };
        }
        if let Some(guard) = guard.take() {
            break (guard, entry);
        }
        guard = Some(store.acquire_start(&identity.key).await);
    };
    let seen = |b: &Binding| b.held || b.target.alias == name;
    if continuation && !entry.as_ref().is_some_and(seen) {
        return Err(lost_binding());
    }
    if entry.as_ref().is_some_and(|b| {
        b.held
            && (b.target.alias != name || b.target.protocol.as_ref().is_some_and(|p| p != protocol))
    }) {
        return Err(error(
            StatusCode::CONFLICT,
            "Session route changed; start a new session.",
        ));
    }
    Ok(Some(Session {
        store,
        identity,
        guard,
        // Without an answer the session has no target yet, so it chooses again.
        entry: entry.filter(|b| !b.held || b.committed),
    }))
}
/// The answer for a session or a history that has only this target.
fn refused_by(proxy: &Proxy, item: &OptionTarget, mode: RouteMode, refusal: Refusal) -> Response {
    match refusal {
        Refusal::Spent => {
            exhausted(proxy, std::slice::from_ref(item), mode, 1).unwrap_or_else(no_eligible_route)
        }
        Refusal::Unread(_) => target_not_ready(),
    }
}
enum Unfit {
    /// The route no longer has or allows the target, or its credential changed.
    Gone,
    /// The daemon does not have a current catalog for the target yet.
    NotReady,
    /// The account or usage of the target is not known right now. A new session would
    /// not get further, so even an explicit one waits.
    Unread,
    /// The model cannot take what the request holds.
    Content(&'static str),
}
/// The target an entry stands for, prepared for the mode the session runs in.
fn bound_target(
    proxy: &Proxy,
    settings: &Settings,
    name: &str,
    binding: &Binding,
    requirements: Requirements<'_>,
) -> Result<(RouteMode, OptionTarget), Unfit> {
    let route = settings.routes.get(name).ok_or(Unfit::Gone)?;
    if binding.target.alias != name {
        return Err(Unfit::Gone);
    }
    let spec = listed(route, &binding.target).ok_or(Unfit::Gone)?;
    let held_in = binding.held.then(|| mode_from(&binding.target.mode));
    let mode = settings.effective_mode(name, held_in.flatten());
    let requirements = Requirements {
        binding: Some(&binding.target),
        ..requirements
    };
    let item =
        prepare_target(proxy, settings, name, spec, mode, requirements).map_err(|reason| {
            match reason {
                "catalog_pending" | "catalog_stale" | "catalog_unavailable" => Unfit::NotReady,
                "account_unverified" => Unfit::Unread,
                // Another target may do for a session that is not held to this one.
                "budget_unverified" | "allowance_unverified" | "usage_unreadable"
                    if binding.held =>
                {
                    Unfit::Unread
                }
                "tools_unverified" if binding.held => {
                    Unfit::Content("This model takes no function tools.")
                }
                _ => Unfit::Gone,
            }
        })?;
    if binding.covers(&target(&item, name, mode)) {
        Ok((mode, item))
    } else {
        Err(Unfit::Gone)
    }
}
pub async fn inference(
    proxy: &Proxy,
    settings: &Settings,
    name: &str,
    uri: &Uri,
    headers: &HeaderMap,
    payload: Map<String, Value>,
) -> Response {
    let body = Value::Object(payload);
    let payload = body.as_object().expect("built from an object");
    // In 0.3.0 session headers meant nothing on an alias.
    let v0_alias = settings.is_v0_alias(name);
    let configured_mode = settings.effective_mode(name, None);
    let default_mode = v0_alias || configured_mode == RouteMode::Default;
    let protocol = uri.path().to_string();
    let mut session = match identify(headers, name) {
        Ok(Some(identity)) if !v0_alias => {
            match open_session(proxy, identity, name, default_mode, &protocol).await {
                Ok(session) => session,
                Err(response) => return response,
            }
        }
        Err(()) if !v0_alias => {
            return error(StatusCode::BAD_REQUEST, "Invalid session metadata.");
        }
        _ => None,
    };
    if uri.path() == "/v1/messages" && !settings.speaks_messages(name) {
        return api_error(
            StatusCode::BAD_REQUEST,
            "invalid_request_error",
            "This route requires the Responses API. Run Connect to update your client.",
        );
    }
    let requirements = Requirements {
        protocol: self::protocol(uri),
        tools: payload
            .get("tools")
            .and_then(Value::as_array)
            .is_some_and(|a| !a.is_empty()),
        binding: None,
        body: Some(&body),
    };
    let mut bound_to = None;
    if let Some(Session {
        store,
        identity,
        entry: Some(binding),
        ..
    }) = &session
    {
        // A bound session stays on its target, which answers for what it cannot
        // carry. One that is only remembered may go to another target.
        let found = match bound_target(proxy, settings, name, binding, requirements) {
            Ok((_, item)) if !binding.held && permitted(proxy, &item).is_err() => Err(Unfit::Gone),
            Ok(found) => match accepts(&found.1, requirements.protocol, &body) {
                Err(message) if binding.held => return content_unsupported(message),
                Err(_) => Err(Unfit::Gone),
                Ok(()) => Ok(found),
            },
            Err(unfit) => Err(unfit),
        };
        match found {
            Ok((mode, item)) => match permitted(proxy, &item) {
                Err(refusal) if binding.held => return refused_by(proxy, &item, mode, refusal),
                _ => bound_to = Some((mode, item)),
            },
            Err(Unfit::Content(message)) => return content_unsupported(message),
            Err(Unfit::Unread) => return target_not_ready(),
            // The binding stays valid while its target cannot be checked.
            Err(Unfit::NotReady) => return target_not_ready(),
            Err(_) if binding.held && identity.state != SessionState::Implicit => {
                return lost_binding();
            }
            // The session binds afresh. An observed entry gives way by itself.
            Err(Unfit::Gone) => {
                if binding.held && store.forget(&identity.key, &binding.target).is_err() {
                    return not_saved();
                }
                if default_mode {
                    session = None;
                }
            }
        }
    }
    let holds = session
        .as_ref()
        .and_then(|session| session.entry.as_ref())
        .is_some_and(|binding| binding.held);
    // Items that only a session observed on them may use, not a new choice.
    let mut unlisted = vec![];
    let mut refused = vec![];
    let mut content_skip = None;
    // Targets left out only for now, as (position, provider).
    let mut waiting: Vec<(usize, ConnectionProvider)> = vec![];
    let (mode, mut items, effective) = match bound_to {
        Some((mode, item)) if holds => (mode, vec![item], None),
        observed => {
            let mode = if session.is_some() {
                configured_mode
            } else {
                RouteMode::Default
            };
            let prepared = prepare(proxy, settings, name, mode, requirements);
            let mut items = prepared.items;
            refused = prepared.refused;
            content_skip = prepared.excluded.iter().find_map(|&(index, _, reason)| {
                matches!(
                    reason,
                    "content_unsupported" | "tools_unverified" | "text_unsupported"
                )
                .then_some(index)
            });
            waiting = (prepared.excluded.iter())
                .filter(|(_, _, reason)| temporary(reason))
                .filter_map(|(index, spec, _)| {
                    let connection = settings.connections.get(&spec.connection)?;
                    Some((*index, connection.provider))
                })
                .collect();
            if let Some((_, item)) = observed {
                let observed = target(&item, name, mode);
                if !items.iter().any(|x| target(x, name, mode) == observed) {
                    unlisted.push(items.len());
                    items.push(item);
                }
            }
            (mode, items, prepared.policy)
        }
    };
    let configured = settings
        .routes
        .get(name)
        .map_or(0, |route| route.for_mode(mode).len());
    let able = configured - refused.len();
    if coding_session(headers).is_none() {
        items.retain(|item| item.provider != ConnectionProvider::OpencodeGo);
        waiting.retain(|(_, provider)| *provider != ConnectionProvider::OpencodeGo);
    }
    if items.is_empty() {
        if able == 0 && !refused.is_empty() {
            return none_carries(&refused);
        }
        return no_eligible_route();
    }
    let chosen = |decision: &RouteDecision, i, item: &OptionTarget| {
        let skipped = content_skip.is_some_and(|index| index < item.index);
        let cause = DecisionCause::selected(mode, decision, i, skipped);
        if matches!(
            cause,
            DecisionCause::Healthy | DecisionCause::Tight | DecisionCause::Unknown
        ) && effective.as_ref().is_some_and(|policy| {
            policy.selection.strategy.value == crate::settings::Strategy::Ordered
        }) {
            DecisionCause::Ordered
        } else {
            cause
        }
    };
    let mut attempts = HashMap::new();
    let Some(session) = session else {
        // The first target that could take the request, if nothing were in the way now.
        let first = (items.iter().map(|item| (item.index, item.provider)))
            .chain(waiting)
            .min_by_key(|(index, _)| *index);
        let mut history = History {
            payload,
            home: first.map(|(_, provider)| provider),
            remembered: None,
        };
        if default_mode
            && !portability::portable(payload, false)
            && let Some((home, target)) = remembered(proxy, settings, name, headers, requirements)
        {
            history.home = home;
            if let Some(target) = target {
                history.remembered = Some(target.index);
                // It keeps the account that made the history. The first target gets
                // its requests as always.
                let at = items.partition_point(|item| item.index < target.index);
                if items.get(at).is_none_or(|item| item.index != target.index) {
                    items.insert(at, target);
                } else if first.is_some_and(|(index, _)| index != target.index) {
                    items[at] = target;
                }
            }
        }
        let may = |item: &OptionTarget| history.fits(item);
        let none = Default::default();
        let mode = RouteMode::Default;
        let any = decide(proxy, &items, mode, &none, |_| true);
        let first = first.map(|(index, _)| index);
        // Skipping a first target that is used up or not readable now is a move, which
        // skips the targets that the history cannot move to. Targets that cannot carry
        // the request at all are not among the items.
        let Some(mut i) = any.selected else {
            return exhausted(proxy, &items, mode, able).unwrap_or_else(no_eligible_route);
        };
        let mut cause = chosen(&any, i, &items[i]);
        if Some(items[i].index) != first {
            let mut constrained = false;
            let fitting = decide(proxy, &items, mode, &none, |item| {
                let fits = may(item);
                constrained |= !fits && item.index == items[i].index;
                fits
            });
            match fitting.selected {
                Some(next) => {
                    if history.remembered == Some(items[next].index) {
                        cause = DecisionCause::Remembered;
                    } else if constrained {
                        cause = DecisionCause::Portability;
                    } else if next != i {
                        cause = chosen(&fitting, next, &items[next]);
                    }
                    i = next;
                }
                // History that cannot move goes to the first target, which answers
                // with its own limit error.
                None if Some(items[0].index) == first => {
                    if let Err(refusal) = permitted(proxy, &items[0]) {
                        return refused_by(proxy, &items[0], mode, refusal);
                    }
                    i = 0;
                    cause = if constrained {
                        DecisionCause::Portability
                    } else {
                        DecisionCause::Ordered
                    };
                }
                None => return target_not_ready(),
            }
        }
        // Without session headers a pinned route is dispatched in default order.
        let pinned = settings.effective_mode(name, None) == RouteMode::Pinned;
        let mut tried = vec![i];
        let (mut response, _) = dispatch(
            proxy,
            &items[i],
            uri,
            headers,
            payload.clone(),
            &mut attempts,
            FirstSend::Legacy,
        )
        .await
        .expect("first attempt");
        while !pinned && crate::routing::retryable(&response) {
            let Some(next) = next_target(proxy, &items, mode, &none, &tried, None, may) else {
                break;
            };
            tried.push(next);
            if let Some((reply, _)) = dispatch(
                proxy,
                &items[next],
                uri,
                headers,
                payload.clone(),
                &mut attempts,
                FirstSend::Legacy,
            )
            .await
            {
                cause = DecisionCause::retry(&response);
                (i, response) = (next, reply);
            }
        }
        if default_mode
            && response.status().is_success()
            && let (Some(sessions), Some(key)) = (&proxy.sessions, session_key(headers, name))
            && let Err(err) =
                sessions.observe(&key, target(&items[i], name, RouteMode::Default), now())
        {
            eprintln!(
                "Could not remember the target of a session: {}.",
                err.kind()
            );
        }
        if response.status().is_success() {
            cause.record(proxy, name, &items[i], &attempts);
        }
        return response;
    };
    let Session {
        store: sessions,
        identity: Identity { key, state },
        guard,
        ..
    } = session;
    let implicit = state == SessionState::Implicit;
    let session_target = |item: &OptionTarget| {
        let mut t = target(item, name, mode);
        // An implicit session may use both protocols.
        t.protocol = (!implicit).then(|| protocol.clone());
        t
    };
    let mut picked = None;
    let mut created = false;
    let mut none_usable = false;
    let binding = sessions.begin_or_resume(
        &key,
        name,
        mode_name(mode),
        state == SessionState::Continue,
        now(),
        |counts, old| {
            if let Some(old) = old {
                let previous = items
                    .iter()
                    .position(|x| old.covers(&target(x, name, mode)));
                if old.held && old.committed {
                    let i = previous?;
                    picked = Some((i, DecisionCause::Bound));
                    let item = &items[i];
                    let mut target = old.target.clone();
                    // A session that began without a known account keeps the one it gets.
                    target
                        .account
                        .clone_from(&item.candidate.reservation_account);
                    return Some((target, grants(item)));
                }
                if let Some(i) =
                    previous.filter(|&i| !old.held && permitted(proxy, &items[i]).is_ok())
                {
                    picked = Some((i, DecisionCause::Remembered));
                    return Some((session_target(&items[i]), grants(&items[i])));
                }
                // No target answered the session yet, or a request from `default` mode
                // changed the entry just now.
            }
            created = true;
            let listed = |item: &OptionTarget| !repeats(&items, &unlisted, item);
            let decision =
                decide_effective(proxy, &items, mode, counts, effective.as_ref(), listed);
            let i = spread_choice(&items, &decision, |pool| proxy.spread.pick(name, pool));
            none_usable = i.is_none();
            let i = i?;
            picked = Some((i, chosen(&decision, i, &items[i])));
            Some((session_target(&items[i]), grants(&items[i])))
        },
    );
    let (binding, mut i, mut cause) = match (binding, picked) {
        (Ok(binding), Some((i, cause))) => (binding, i, cause),
        _ if none_usable => {
            return exhausted(proxy, &items, mode, able).unwrap_or_else(no_eligible_route);
        }
        (Err(RouteError::Persistence(_)), _) => return not_saved(),
        // An implicit session never sees a conflict, which it could not act on.
        _ if implicit => return target_not_ready(),
        _ => return lost_binding(),
    };
    // Once the binding is saved, requests of one session need not wait for each
    // other. From here on this request no longer writes to it.
    let _guard = (!binding.committed).then_some(guard);
    let mut tried = unlisted;
    tried.push(i);
    let first_send = if !created {
        FirstSend::Legacy
    } else if let Some(policy) = effective.as_ref() {
        FirstSend::Intelligent {
            policy,
            sessions,
            key: &key,
        }
    } else if mode == RouteMode::Saving {
        FirstSend::Saving
    } else {
        FirstSend::Legacy
    };
    let (mut response, mut rejected) = dispatch(
        proxy,
        &items[i],
        uri,
        headers,
        payload.clone(),
        &mut attempts,
        first_send,
    )
    .await
    .expect("first attempt");
    // Only the request that created the binding may move it, and only before
    // any output reaches the client.
    while created
        && mode != RouteMode::Pinned
        && can_switch(proxy, &items[i], &response, effective.as_ref())
    {
        let mut next = None;
        let replaced = sessions.replace_failed_start(&key, now(), |counts| {
            let may = |item: &OptionTarget| {
                portability::portable(payload, item.provider == items[i].provider)
            };
            let n = next_target(proxy, &items, mode, counts, &tried, effective.as_ref(), may)?;
            next = Some(n);
            Some((session_target(&items[n]), grants(&items[n])))
        });
        let (Ok(_), Some(next)) = (replaced, next) else {
            break;
        };
        tried.push(next);
        if let Some(reply) = dispatch(
            proxy,
            &items[next],
            uri,
            headers,
            payload.clone(),
            &mut attempts,
            first_send,
        )
        .await
        {
            cause = if response
                .extensions()
                .get::<FreshPolicyRejection>()
                .is_some_and(|r| r.reserve)
            {
                DecisionCause::ReserveProtected
            } else {
                DecisionCause::retry(&response)
            };
            i = next;
            (response, rejected) = reply;
        } else {
            // No provider is working on the provisional reservation.
            rejected = true;
        }
    }
    if response.status().is_success() {
        if !binding.committed && sessions.commit(&key, now()).is_err() {
            return not_saved();
        }
        cause.record(proxy, name, &items[i], &attempts);
        return bound(response);
    }
    // An ambiguous failure keeps its reservation: the upstream may still be working.
    // It does not hold the session, whose next request chooses again.
    if !binding.committed && rejected {
        let _ = sessions.release_failed_start_reservations(&key);
    }
    response
}
pub async fn binding(State(proxy): State<Proxy>, uri: Uri, headers: HeaderMap) -> Response {
    if session_key(&headers, "").is_none() {
        return error(StatusCode::BAD_REQUEST, "Invalid session identity.");
    }
    let Ok(query) = rig_reqwest::reqwest::Url::parse(&format!(
        "http://localhost/?{}",
        uri.query().unwrap_or_default()
    )) else {
        return error(StatusCode::BAD_REQUEST, "Invalid binding query.");
    };
    let mut alias = None;
    let mut protocol = None;
    for (name, value) in query.query_pairs() {
        match (name.as_ref(), value.as_ref()) {
            ("alias", value) if alias.is_none() && !value.is_empty() => {
                alias = Some(value.to_owned());
            }
            ("protocol", "messages") if protocol.is_none() => protocol = Some("/v1/messages"),
            ("protocol", "responses") if protocol.is_none() => protocol = Some("/v1/responses"),
            _ => return error(StatusCode::BAD_REQUEST, "Invalid binding query."),
        }
    }
    let (Some(alias), Some(protocol)) = (alias, protocol) else {
        return error(
            StatusCode::BAD_REQUEST,
            "A route alias and protocol are required.",
        );
    };
    let Some(sessions) = &proxy.sessions else {
        return error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Session routing is unavailable.",
        );
    };
    let Ok(settings) = crate::settings::load() else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Invalid rproxy settings.",
        );
    };
    let route = settings
        .resolve(&alias)
        .map(|(name, _)| name)
        .filter(|name| !settings.is_v0_alias(name));
    let binds = route.is_some_and(|name| settings.effective_mode(name, None) != RouteMode::Default);
    let entry = session_key(&headers, route.unwrap_or(&alias))
        .and_then(|key| sessions.get_at(&key, now()))
        // An observed target counts once its route binds, if it is still there.
        .filter(|b| {
            b.held
                || (binds
                    && route == Some(&b.target.alias)
                    && settings
                        .routes
                        .get(&b.target.alias)
                        .is_some_and(|route| listed(route, &b.target).is_some()))
        });
    let state = match entry {
        Some(binding)
            if route != Some(&binding.target.alias)
                || binding
                    .target
                    .protocol
                    .as_deref()
                    .is_some_and(|p| p != protocol) =>
        {
            "conflict"
        }
        Some(binding) if binding.committed => "bound",
        Some(_) => "pending",
        None if binds => "unbound",
        None => "unmanaged",
    };
    (
        [(axum::http::header::CACHE_CONTROL, "no-store")],
        Json(json!({ "state": state })),
    )
        .into_response()
}

pub async fn sessions(State(proxy): State<Proxy>) -> impl IntoResponse {
    let Some(sessions) = &proxy.sessions else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error":"Session routing is unavailable"})),
        );
    };
    let entries: Vec<_> = sessions.list_at(now()).into_iter().filter(|(_, b)| b.held).map(|(_,b)| json!({"alias":b.target.alias,"connection":b.target.connection,"model":b.target.model,"effort":b.target.effort,"mode":b.target.mode,"last_activity":b.last_activity})).collect();
    (StatusCode::OK, Json(json!({"sessions":entries})))
}
pub async fn explain(State(proxy): State<Proxy>, uri: Uri) -> impl IntoResponse {
    let parsed = rig_reqwest::reqwest::Url::parse(&format!(
        "http://localhost/{}",
        uri.query().map(|q| format!("?{q}")).unwrap_or_default()
    ))
    .ok();
    let pairs: Vec<_> = parsed
        .as_ref()
        .map(|u| {
            u.query_pairs()
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let alias = pairs
        .iter()
        .find(|(k, _)| k == "alias")
        .map(|(_, v)| v.as_str())
        .unwrap_or("");
    let Ok(settings) = crate::settings::load() else {
        return Json(json!({"alias":alias,"decision":"unavailable","candidates":[]}));
    };
    let Some((alias, _)) = settings.resolve(alias) else {
        return Json(json!({"alias":alias,"decision":"unavailable","candidates":[]}));
    };
    let requested = pairs
        .iter()
        .find(|(k, _)| k == "mode")
        .and_then(|(_, v)| mode_from(v));
    let mode = settings.effective_mode(alias, requested);
    let protocol = match pairs
        .iter()
        .find(|(k, _)| k == "protocol")
        .map(|(_, v)| v.as_str())
    {
        Some("messages") => Protocol::Messages,
        Some("responses") => Protocol::Responses,
        None if settings.speaks_messages(alias) => Protocol::Messages,
        _ => Protocol::Responses,
    };
    let requirements = Requirements {
        protocol,
        tools: pairs
            .iter()
            .any(|(key, value)| key == "tools" && value == "true"),
        binding: None,
        body: None,
    };
    let Prepared {
        items,
        excluded,
        policy,
        ..
    } = prepare(&proxy, &settings, alias, mode, requirements);
    let (decision, selected, _) = preview_with_policy(&proxy, alias, mode, &items, policy.as_ref());
    let mut rows: Vec<_> = items.iter().zip(&decision.assessments).map(|(item, assessment)| {
        let freshness = if policy.is_some() {
            assessment.quota_freshness.unwrap_or(item.snapshot.freshness)
        } else {
            item.snapshot.freshness
        };
        let reason = if assessment.reason == "unknown_quota" && freshness == Freshness::Stale {
            "stale_quota"
        } else if assessment.reason == "unknown_quota" && item.note == Some(NO_BUDGET) {
            NO_BUDGET
        } else {
            assessment.reason
        };
        let mut row = json!({
            "connection": item.spec.connection, "model": item.spec.model, "effort": item.spec.effort,
            "classification": format!("{:?}", assessment.class).to_lowercase(), "reason": reason,
            "quota_freshness": format!("{freshness:?}").to_lowercase(),
            "limiting_buckets": assessment.limiting_buckets,
        });
        if let Some(note) = item.note.filter(|note| *note != NO_BUDGET) {
            row["usage"] = note.into();
        }
        if policy.is_some() {
            if let Some(connection) = settings.connections.get(&item.spec.connection) {
                row["model_provider"] = connection.logical_provider(&item.spec.model).as_str().into();
            }
            row["reserve_windows"] = json!(assessment.reserve_windows);
            if let Some(rule) = &assessment.uncertainty {
                row["uncertainty_policy"] = json!(rule);
            }
        }
        row
    }).collect();
    for (index, spec, reason) in excluded {
        let mut row = json!({
            "connection": spec.connection, "model": spec.model, "effort": spec.effort,
            "classification": "excluded", "reason": reason, "quota_freshness": "unavailable",
            "limiting_buckets": [],
        });
        if policy.is_some()
            && let Some(connection) = settings.connections.get(&spec.connection)
        {
            row["model_provider"] = connection.logical_provider(&spec.model).as_str().into();
        }
        rows.insert(index, row);
    }
    let mut result = json!({"alias":alias,"mode":mode_name(mode),"decision":selected.map(|i| json!({"connection":items[i].spec.connection,"model":items[i].spec.model})).unwrap_or(Value::Null),"candidates":rows});
    if let Some(policy) = policy {
        result["policy_context"] = json!(policy);
    }
    Json(result)
}

/// Predict a new coding session without reserving quota or taking a spread turn.
fn preview_with_policy(
    proxy: &Proxy,
    alias: &str,
    mode: RouteMode,
    items: &[OptionTarget],
    effective: Option<&Effective>,
) -> (RouteDecision, Option<usize>, bool) {
    let (candidates, snapshots, at) = assessable(proxy, items, effective);
    let decide = |counts: &crate::session_routes::Counts| {
        select(mode, items, &candidates, &snapshots, counts, at, effective)
    };
    let decision = if let Some(sessions) = &proxy.sessions {
        sessions.preview(
            at.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs(),
            decide,
        )
    } else {
        decide(&Default::default())
    };
    let selected = spread_choice(items, &decision, |pool| proxy.spread.peek(alias, pool));
    let stale = selected.is_some_and(|index| snapshots[index].freshness == Freshness::Stale);
    (decision, selected, stale)
}

mod dashboard_projection;
pub(crate) use dashboard_projection::dashboard;

/// The cached usage of every connection. Reads nothing from a provider, and names no account.
pub async fn quota(State(proxy): State<Proxy>) -> Response {
    let Ok(settings) = crate::settings::load() else {
        return api_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "configuration_error",
            "Invalid rproxy settings. Run rproxy settings validate.",
        );
    };
    let now = SystemTime::now();
    let rows: Vec<_> = (settings.connections.iter())
        .map(|(name, connection)| {
            let usage = connection_usage(&proxy, &settings, name, connection, now);
            let windows: Vec<_> = usage
                .buckets
                .iter()
                .map(|(b, serves)| window_json(b, *serves, now))
                .collect();
            json!({"connection": name, "provider": connection.provider, "state": usage.state,
                   "reason": usage.reason, "usage": usage.note,
                   "resets_at": usage.reset.map(|at| utc(at.as_secs())), "windows": windows})
        })
        .collect();
    Json(json!({"connections": rows})).into_response()
}

fn usage_state(freshness: Freshness) -> &'static str {
    match freshness {
        Freshness::Fresh | Freshness::Inapplicable => "fresh",
        Freshness::Stale => "stale",
        Freshness::Unavailable => "unknown",
    }
}

struct ConnectionUsage {
    state: &'static str,
    reason: Option<&'static str>,
    note: Option<&'static str>,
    reset: Option<std::time::Duration>,
    buckets: Vec<(QuotaBucket, Option<&'static str>)>,
}

fn connection_usage(
    proxy: &Proxy,
    settings: &Settings,
    name: &str,
    connection: &Connection,
    now: SystemTime,
) -> ConnectionUsage {
    let uses: Vec<_> = (settings.routes.values())
        .flat_map(|route| route.all_targets().map(move |target| (route, target)))
        .filter(|(_, target)| target.connection == name)
        .collect();
    let mut states = vec![];
    let mut buckets = vec![];
    let mut unread: Option<Unread> = None;
    let mut block = None;
    let mut add = |windows: Vec<QuotaBucket>, freshness, serves| {
        states.push(usage_state(freshness));
        buckets.extend(windows.into_iter().map(|b| (b, serves)));
    };
    match connection.provider {
        _ if uses.is_empty() => {
            let usage = "No route uses this connection, so its usage is not read.";
            unread = Some(("unknown_quota", Some(usage)));
        }
        ConnectionProvider::Meridian | ConnectionProvider::Chatgpt => {
            let kinds: Vec<_> = [false, true]
                .into_iter()
                .filter(|&chatgpt| {
                    (uses.iter()).any(|(_, t)| crate::settings::is_gpt(&t.model) == chatgpt)
                })
                .collect();
            for &chatgpt in &kinds {
                let kind = if chatgpt { "chatgpt" } else { "claude" };
                let serves = (kinds.len() > 1).then_some(kind);
                match (proxy.providers).native_windows(connection, chatgpt, now) {
                    Ok((seen, problem)) => {
                        add(seen.buckets, seen.freshness, serves);
                        if seen.freshness != Freshness::Fresh && problem.is_some() {
                            unread = unread.or(Some(("unknown_quota", problem)));
                        }
                    }
                    Err(reason) => {
                        add(Vec::new(), Freshness::Unavailable, serves);
                        unread = Some(reason);
                    }
                }
            }
        }
        ConnectionProvider::Ollama
        | ConnectionProvider::OpencodeGo
        | ConnectionProvider::Openrouter => {
            let paid = connection.allow_paid && uses.iter().any(|(route, _)| route.allow_paid);
            match proxy.providers.hosted(connection, paid) {
                Ok(context) => {
                    let budget = connection.monthly_budget_usd;
                    let (seen, reason) = context.usage(&proxy.quota, budget, now);
                    add(seen.buckets, seen.freshness, None);
                    block = (seen.blocks.into_iter())
                        .filter(|block| block.until > now)
                        .max_by_key(|block| block.until);
                    unread = reason.map(|reason| (reason, None));
                }
                Err(reason) => unread = Some((reason, None)),
            }
        }
    }
    let state = if block.is_some() {
        "exhausted"
    } else if states.is_empty() || states.contains(&"unknown") {
        "unknown"
    } else if states.contains(&"stale") {
        "stale"
    } else {
        "fresh"
    };
    let (reason, usage) = unread.unzip();
    let reason = match state {
        "exhausted" => Some("exhausted"),
        "stale" => Some("stale_quota"),
        "unknown" => reason.or(Some("unknown_quota")),
        _ => None,
    };
    // When an exhausted connection works again, if the provider said so.
    let reset = block
        .filter(|block| block.until_known)
        .and_then(|block| block.until.duration_since(UNIX_EPOCH).ok());
    ConnectionUsage {
        state,
        reason,
        note: usage.flatten(),
        reset,
        buckets,
    }
}

fn window_json(bucket: &QuotaBucket, serves: Option<&str>, now: SystemTime) -> Value {
    let reset = bucket
        .reset_at
        .and_then(|at| at.duration_since(UNIX_EPOCH).ok());
    let age = now.duration_since(bucket.observed_at).unwrap_or_default();
    let mut row = json!({
        "id": bucket.id, "state": usage_state(bucket.freshness),
        "remaining_percent": bucket.remaining_percent.filter(|_| bucket.units == Units::Percent),
        "resets_at": reset.map(|at| utc(at.as_secs())), "age_seconds": age.as_secs(),
    });
    if let Some(serves) = serves {
        row["serves"] = serves.into();
    }
    row
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reasons_use_assessments_and_the_actual_pick() {
        use Classification::*;
        let chosen = |mode, classes: &[Classification], skipped| {
            let decision = RouteDecision {
                selected: Some(0), // The policy's preview may differ from the actual turn.
                pool: vec![],
                assessments: classes
                    .iter()
                    .map(|&class| route_policy::Assessment {
                        class,
                        reason: "fixture",
                        limiting_buckets: vec![],
                        reset_at: None,
                        fallback_only: false,
                        reserve_windows: vec![],
                        uncertainty: None,
                        quota_freshness: None,
                    })
                    .collect(),
            };
            DecisionCause::selected(mode, &decision, 1, skipped).label()
        };
        use RouteMode::*;
        assert_eq!(
            chosen(Default, &[Excluded, Healthy], false),
            "First eligible target in order"
        );
        assert_eq!(
            chosen(Default, &[Exhausted, Healthy], false),
            "Skipped an exhausted target"
        );
        assert_eq!(
            chosen(Default, &[Excluded, Healthy], true),
            "Skipped a target that cannot carry this request"
        );
        assert_eq!(chosen(Spread, &[Healthy, Unknown], false), "Weighted turn");
        assert_eq!(
            chosen(Spread, &[Exhausted, Healthy], false),
            "Weighted turn"
        );
        for (class, label) in [
            (Healthy, "Preferred healthy target"),
            (Tight, "Best available target has low allowance"),
            (Unknown, "Best available target has unknown usage"),
            (Paid, "Best available target may use credits"),
        ] {
            assert_eq!(chosen(Intelligent, &[Excluded, class], false), label);
        }
    }

    #[test]
    fn native_rejections_are_definitive() {
        let answer = |status: u16| error(StatusCode::from_u16(status).unwrap(), "fixture");
        for status in [400, 401, 403, 404, 429] {
            assert!(native_rejection(&answer(status)), "{status}");
        }
        for status in [200, 500, 502, 503, 529] {
            assert!(!native_rejection(&answer(status)), "{status}");
        }
        let mut no_credential = answer(502);
        no_credential
            .extensions_mut()
            .insert(crate::routing::NoFallback);
        assert!(native_rejection(&no_credential));
    }
    #[test]
    fn a_spent_target_is_exhausted_at_the_same_time() {
        let now = SystemTime::now();
        let account = meridian_account("fixture");
        let item = OptionTarget {
            index: 0,
            branch: "named",
            consent: None,
            spec: serde_json::from_value(json!({"connection": "gpt", "model": "gpt-6"})).unwrap(),
            provider: ConnectionProvider::Meridian,
            transport: Transport::Native {
                provider: crate::settings::Provider::Meridian,
                connection: Box::new(Connection::new(ConnectionProvider::Meridian)),
            },
            candidate: Candidate {
                account: account.clone(),
                reservation_account: account.account.clone(),
                model: "gpt-6".into(),
                billing: BillingEligibility::Included,
                policy: Default::default(),
                weight: 1,
                reserve: None,
            },
            snapshot: unavailable(account.clone(), 0),
            note: None,
        };
        let window = |observed_at, freshness| QuotaSnapshot {
            buckets: vec![QuotaBucket {
                observed_at,
                freshness,
                ..credits(now)
            }],
            freshness,
            ..unavailable(account.clone(), 0)
        };
        let known = |snapshot| NativeUsage::Known {
            profile: "fixture".into(),
            no_credits: false,
            observed_at: now,
            snapshot,
            spends: true,
        };
        let second = std::time::Duration::from_secs(1);
        for usage in [
            NativeUsage::ProfileRequired { spends: true },
            NativeUsage::Unknown {
                note: "fixture",
                spends: true,
            },
            known(unavailable(account.clone(), 0)),
            known(window(now - 120 * second, Freshness::Fresh)),
            known(window(now - 121 * second, Freshness::Stale)),
            // A read that ended after `now` was taken.
            known(window(now + second, Freshness::Fresh)),
        ] {
            let mut usage = native_reading(&account, usage, now);
            settle(&mut usage.0, now);
            assert!(matches!(permits(&item, &usage, now), Err(Refusal::Spent)));
            let counts = Default::default();
            let mode = RouteMode::Default;
            let state = route_policy::assess(&item.candidate, Some(&usage.0), &counts, mode, now);
            assert_eq!(state.class, Classification::Exhausted, "{usage:?}");
        }
    }
    #[test]
    fn only_claude_code_and_pi_are_implicit() {
        let identity = |pairs: &[(&'static str, &str)]| {
            let headers = pairs
                .iter()
                .map(|(name, value)| (name.parse().unwrap(), value.parse().unwrap()));
            identify(&HeaderMap::from_iter(headers), "tier").map(|found| {
                found.map(|Identity { key, state }| (key.namespace, key.route.is_some(), state))
            })
        };
        const CLAUDE: (&str, &str) = ("x-claude-code-session-id", "a");
        const SESSION: (&str, &str) = ("x-rproxy-session", "b");
        let found = |client: &str, by_route, state| Ok(Some((client.to_owned(), by_route, state)));
        let implicit = SessionState::Implicit;
        assert_eq!(identity(&[CLAUDE]), found("claude-code", true, implicit));
        let pi = ("x-rproxy-client", "pi");
        assert_eq!(
            identity(&[CLAUDE, pi, SESSION]),
            found("pi", true, implicit)
        );
        assert_eq!(identity(&[CLAUDE, ("user-agent", "omp/19.6.1")]), Ok(None));
        let omp = ("x-rproxy-client", "omp");
        assert_eq!(identity(&[CLAUDE, omp, SESSION]), Ok(None));
        let state = ("x-rproxy-session-state", "new");
        assert_eq!(
            identity(&[CLAUDE, omp, SESSION, state]),
            found("omp", false, SessionState::New)
        );
        assert_eq!(identity(&[CLAUDE, state]), Err(()));
        assert_eq!(identity(&[]), Ok(None));
    }
}
