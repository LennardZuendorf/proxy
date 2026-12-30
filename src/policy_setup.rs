use crate::{
    menu::prompt,
    settings::{
        self, AllowancePolicy, Connection, ConnectionProvider, ModelProvider, Preset, RouteMode,
        RouteTarget, Settings, Snapshot,
    },
    settings_shape::{shown, shown_id},
};
use serde::de::DeserializeOwned;
use std::{error::Error, ffi::OsString, io, path::Path};

mod cutover;

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const USAGE: &str = "Usage: rproxy policy setup [--dry-run]";

pub(crate) async fn command(args: impl Iterator<Item = OsString>) -> Result<()> {
    let args: Vec<_> = args.collect();
    match args.as_slice() {
        [help] if help == "--help" || help == "-h" => {
            println!("{USAGE}");
            Ok(())
        }
        [action] if action == "setup" => wizard(false).await,
        [action, flag] if action == "setup" && flag == "--dry-run" => wizard(true).await,
        _ => Err(USAGE.into()),
    }
}

fn name(label: &str) -> Result<String> {
    let value = prompt(label)?;
    if shown(&value) != value {
        return Err("Enter a name using letters, digits, dot, hyphen or underscore.".into());
    }
    Ok(value)
}

fn word<T: DeserializeOwned>(input: &str, error: &'static str) -> Result<T> {
    serde_json::from_value(serde_json::Value::String(input.to_owned())).map_err(|_| error.into())
}

fn input_closed(error: &(dyn Error + 'static)) -> bool {
    error
        .downcast_ref::<io::Error>()
        .is_some_and(|e| e.kind() == io::ErrorKind::UnexpectedEof)
}

pub(crate) async fn wizard(dry_run: bool) -> Result<()> {
    match run(dry_run).await {
        Err(error) if input_closed(error.as_ref()) => {
            println!("Cancelled. No settings changed.");
            Ok(())
        }
        result => result,
    }
}

async fn run(dry_run: bool) -> Result<()> {
    let mut snapshot = Snapshot::read(settings::path()?)?;
    snapshot.check_writable()?;
    let path = snapshot.path().to_owned();
    let before = snapshot.settings.clone();
    let toolkit_used = !cutover::legacy_targets(&before).is_empty();
    let draft = &mut snapshot.settings;

    println!("Routing policies");
    for id in draft.routing_profiles.keys() {
        println!("  Profile: {}", shown(id));
    }
    let input = prompt("Routing profile name (Enter for mixed):")?;
    let profile = if input.is_empty() {
        "mixed".into()
    } else {
        input
    };
    if shown(&profile) != profile {
        return Err("Invalid routing profile name.".into());
    }
    let entry = draft.routing_profiles.entry(profile.clone()).or_default();
    let preset = prompt(
        "Preset (balanced, pace_allowance, exhaust_in_order; Enter keeps it or uses pace_allowance):",
    )?;
    if preset.is_empty() {
        entry.preset.get_or_insert(Preset::PaceAllowance);
    } else {
        entry.preset = Some(word(&preset, "Unknown preset.")?);
    }
    draft.version = 2;
    let mut verified_cutover = None;

    loop {
        println!(
            "[c] Meridian connections  [d] Discover models and quota  [t] Tier targets  [a] Advanced  [m] Move ChatGPT to Meridian  [r] Review  [q] Cancel"
        );
        let result = match prompt(">")?.as_str() {
            "c" => connection(draft),
            "d" if !dry_run => discover(draft).await,
            "d" => Err("Dry run keeps provider checks offline.".into()),
            "t" => tier(draft, &profile),
            "a" => advanced(draft, &profile),
            "m" => match stage_cutover(&before, draft, &path, dry_run).await {
                Ok(Some(verified)) => {
                    verified_cutover = Some(verified);
                    Ok(())
                }
                Ok(None) => Ok(()),
                Err(error) => Err(error),
            },
            "r" => break,
            "q" => {
                println!("Cancelled. No settings changed.");
                return Ok(());
            }
            _ => Err("Choose c, d, t, a, m, r or q.".into()),
        };
        if let Err(error) = result {
            if input_closed(error.as_ref()) {
                return Err(error);
            }
            println!("{error}");
        }
    }

    draft.validate()?;
    preview(&before, draft, &profile);
    if dry_run {
        println!("Dry run. No settings changed.");
        return Ok(());
    }
    if *draft == before {
        println!("No settings changed.");
        return Ok(());
    }
    if !cutover::legacy_targets(draft).is_empty() {
        return Err(
            "ChatGPT still uses the built-in login. Choose Move ChatGPT to Meridian before saving."
                .into(),
        );
    }
    if toolkit_used && verified_cutover.is_none() {
        return Err(
            "Verify the Meridian ChatGPT cutover before replacing existing ChatGPT targets.".into(),
        );
    }
    if adds_paid_target(&before, draft)
        && !prompt("New targets on paid-enabled routes may spend credits. Type paid to confirm:")?
            .eq_ignore_ascii_case("paid")
    {
        println!("Cancelled. No settings changed.");
        return Ok(());
    }
    if !prompt("Apply routing policy changes? [y/N]:")?.eq_ignore_ascii_case("y") {
        println!("Cancelled. No settings changed.");
        return Ok(());
    }
    let backup = if let Some(verified) = verified_cutover {
        verified.check(draft)?;
        if cutover::check_bindings(&before, &path)? && !verified.accept_fresh_sessions {
            return Err(
                "ChatGPT sessions have appeared since verification. Review the cutover again."
                    .into(),
            );
        }
        crate::migrate::save_v2_cutover(&snapshot).await?
    } else {
        crate::migrate::save_v2(&snapshot).await?
    };
    if let Some(path) = backup {
        println!("Previous settings saved to {}", path.display());
    }
    println!("Saved routing profile {}.", shown(&profile));
    Ok(())
}

fn connection(draft: &mut Settings) -> Result<()> {
    for (id, connection) in &draft.connections {
        println!("  {} · {:?}", shown(id), connection.provider);
    }
    let id = name("New Meridian connection name:")?;
    if draft.connections.contains_key(&id) {
        return Err("Connection already exists. Select it when editing a tier.".into());
    }
    let provider = match prompt("Provider [claude/chatgpt]:")?.as_str() {
        "claude" => ModelProvider::Claude,
        "chatgpt" => ModelProvider::Chatgpt,
        _ => return Err("Choose Claude or ChatGPT.".into()),
    };
    println!(
        "Use an existing Meridian seat. For ChatGPT sign-in, run rproxy login meridian --chatgpt [PROFILE]."
    );
    let profile = name("Existing Meridian seat name:")?;
    let mut value = Connection::new(ConnectionProvider::Meridian);
    value.model_provider = Some(provider);
    value.profile = Some(profile);
    draft.connections.insert(id, value);
    Ok(())
}

async fn discover(draft: &Settings) -> Result<()> {
    let id = connection_id(draft)?;
    let connection = &draft.connections[&id];
    if connection.provider != ConnectionProvider::Meridian {
        return Err("Choose a Meridian connection.".into());
    }
    let pin = connection
        .profile
        .as_deref()
        .ok_or("Pin the connection to a Meridian seat first.")?;
    let addr = crate::address("MERIDIAN_ADDR", crate::MERIDIAN_ADDR)?;
    let key = crate::meridian_key()?;
    let client = crate::http_client();
    let rows = crate::meridian::usage(&client, addr, key.as_ref()).await?;
    let seat = rows
        .iter()
        .find(|row| row.id == pin)
        .ok_or("Meridian did not report this seat.")?;
    let reading = seat.windows(std::time::SystemTime::now(), |_| true);
    println!("Quota for {}: {:?}", shown(&id), reading.freshness);
    for window in &reading.buckets {
        if let Some(percent) = window.remaining_percent {
            println!("  {} · {percent:.1}% remaining", shown_id(&window.id));
        }
    }
    let models = crate::meridian::catalog(&client, addr, key.as_ref())
        .await
        .map_err(|_| "Could not read the Meridian model catalog.")?;
    for model in models.iter().filter(|model| seat.serves(model)) {
        println!("  {}", shown_id(model).escape_default());
    }
    println!(
        "The catalog lists candidates. Cutover verification checks model access on the pinned seat."
    );
    Ok(())
}

fn tier(draft: &mut Settings, profile: &str) -> Result<()> {
    println!(
        "Tier route IDs can be genius, smart, responsive or efficient, with an optional profile prefix."
    );
    for (id, route) in &draft.routes {
        if !route.targets.is_empty() {
            println!("  {} · {} target(s)", shown(id), route.targets.len());
        }
    }
    let id = name("Existing route ID or new tier route ID:")?;
    let effective = draft.effective_mode(&id, None);
    let mut route = draft.routes.get(&id).cloned().unwrap_or_default();
    let keep = !route.targets.is_empty()
        && !prompt("Keep the existing target list? [Y/n]:")?.eq_ignore_ascii_case("n");
    if !keep {
        println!("Enter targets in order as connection/model. Leave blank after the last target.");
        for id in draft.connections.keys() {
            println!("  {}", shown(id));
        }
        route.targets.clear();
        loop {
            let input = prompt("Target:")?;
            if input.is_empty() {
                break;
            }
            let (connection, model) = input.split_once('/').ok_or("Expected connection/model.")?;
            if !draft.connections.contains_key(connection) {
                return Err("Unknown connection.".into());
            }
            let mut target = RouteTarget::new(connection, model);
            let effort = prompt("Effort (Enter for provider default):")?;
            target.effort = (!effort.is_empty()).then_some(effort);
            route.targets.push(target);
        }
        if route.targets.is_empty() {
            return Err("Enter at least one target.".into());
        }
    }
    route.routing_profile = Some(profile.into());
    if effective != RouteMode::Intelligent {
        if prompt("Use Intelligent for this route? [y/N]:")?.eq_ignore_ascii_case("y") {
            route.mode = Some(RouteMode::Intelligent);
        } else {
            println!("Intelligent rules stay inactive on this route.");
        }
    }
    draft.routes.insert(id, route);
    Ok(())
}

fn advanced(draft: &mut Settings, profile: &str) -> Result<()> {
    println!(
        "Scopes: provider, connection, profile-provider, profile-connection, route-provider, route-connection, profile-selection, route-selection"
    );
    let scope = prompt("Scope:")?;
    let route = if scope.starts_with("route-") {
        let id = name("Route ID:")?;
        if draft
            .routes
            .get(&id)
            .and_then(|route| route.routing_profile.as_deref())
            != Some(profile)
        {
            return Err("Choose a route in this profile.".into());
        }
        Some(id)
    } else {
        None
    };
    if matches!(scope.as_str(), "profile-selection" | "route-selection") {
        let (preset, selection) = if let Some(id) = route.as_ref() {
            let settings = draft.routes.get_mut(id).expect("checked route");
            (&mut settings.preset, &mut settings.selection)
        } else {
            let settings = draft
                .routing_profiles
                .get_mut(profile)
                .expect("profile exists");
            (&mut settings.preset, &mut settings.selection)
        };
        let chosen = prompt(
            "Preset (balanced, pace_allowance, exhaust_in_order, inherit, or Enter to keep):",
        )?;
        let next = match chosen.as_str() {
            "" => *preset,
            "inherit" => None,
            _ => Some(word(&chosen, "Unknown preset.")?),
        };
        println!(
            "Current explicit selection overrides: {}",
            serde_json::to_string(selection)?
        );
        if let Some(patch) = edit_json(
            "Selection JSON fields: strategy, reserve_behavior, switch_on",
            selection,
        )? {
            *selection = patch;
        }
        *preset = next;
        return Ok(());
    }
    let policy = match scope.as_str() {
        "provider" => draft.provider_policies.entry(provider()?).or_default(),
        "connection" => {
            let id = connection_id(draft)?;
            &mut draft
                .connections
                .get_mut(&id)
                .expect("checked connection")
                .quota_policy
        }
        "profile-provider" => draft
            .routing_profiles
            .get_mut(profile)
            .expect("profile exists")
            .provider_overrides
            .entry(provider()?)
            .or_default(),
        "profile-connection" => {
            let id = connection_id(draft)?;
            draft
                .routing_profiles
                .get_mut(profile)
                .expect("profile exists")
                .connection_overrides
                .entry(id)
                .or_default()
        }
        "route-provider" => draft
            .routes
            .get_mut(route.as_ref().expect("checked route"))
            .expect("checked route")
            .provider_overrides
            .entry(provider()?)
            .or_default(),
        "route-connection" => {
            let id = connection_id(draft)?;
            draft
                .routes
                .get_mut(route.as_ref().expect("checked route"))
                .expect("checked route")
                .connection_overrides
                .entry(id)
                .or_default()
        }
        _ => return Err("Unknown settings scope.".into()),
    };
    update_allowance(policy)
}

fn provider() -> Result<ModelProvider> {
    word(
        &prompt("Provider (claude, chatgpt, ollama-cloud, opencode-go, openrouter):")?,
        "Unknown provider.",
    )
}

fn connection_id(draft: &Settings) -> Result<String> {
    let id = name("Connection:")?;
    draft
        .connections
        .contains_key(&id)
        .then_some(id)
        .ok_or_else(|| "Unknown connection.".into())
}

fn edit_json<T: DeserializeOwned + serde::Serialize>(
    label: &str,
    current: &T,
) -> Result<Option<T>> {
    println!("Current override: {}", serde_json::to_string(current)?);
    let input = prompt(&format!("{label} ({{}} to inherit all, Enter to keep):"))?;
    (!input.is_empty())
        .then(|| serde_json::from_str(&input).map_err(|_| "Invalid policy fields.".into()))
        .transpose()
}

fn update_allowance(policy: &mut AllowancePolicy) -> Result<()> {
    use settings::ReserveRule;
    println!(
        "Current allowance override: {}",
        serde_json::to_string(policy)?
    );
    match prompt("Edit [r]eserve, [u]nknown quota, [s]tale quota, or [j]son:")?.as_str() {
        "r" => {
            let window = word(
                &prompt("Window (five_hour, weekly, weekly_family, monthly, budget, other):")?,
                "Unknown quota window.",
            )?;
            let rule = match prompt("Reserve rule (fixed, per_day_remaining, inherit):")?.as_str() {
                "inherit" => None,
                "fixed" => Some(ReserveRule::Fixed {
                    percent: optional_percent("Percentage points to keep:")?
                        .ok_or("Enter percentage points from 0 to 100.")?,
                }),
                "per_day_remaining" => {
                    let percent_per_day = optional_percent("Percentage points per day remaining:")?
                        .ok_or("Enter percentage points from 0 to 100.")?;
                    let min_percent = optional_percent("Minimum (Enter for none):")?;
                    let max_percent = optional_percent("Maximum (Enter for none):")?;
                    if min_percent
                        .zip(max_percent)
                        .is_some_and(|(min, max)| min > max)
                    {
                        return Err("Minimum cannot exceed maximum.".into());
                    }
                    Some(ReserveRule::PerDayRemaining {
                        percent_per_day,
                        min_percent,
                        max_percent,
                    })
                }
                _ => return Err("Unknown reserve rule.".into()),
            };
            if let Some(rule) = rule {
                policy.reserves.insert(window, rule);
            } else {
                policy.reserves.remove(&window);
            }
        }
        "u" => policy.unknown_quota = uncertainty()?,
        "s" => policy.stale_quota = uncertainty()?,
        "j" => {
            if let Some(patch) = edit_json(
                "Allowance JSON fields: reserves, unknown_quota, stale_quota",
                policy,
            )? {
                *policy = patch;
            }
        }
        _ => return Err("Unknown allowance field.".into()),
    }
    Ok(())
}

fn uncertainty() -> Result<Option<settings::Uncertainty>> {
    let value = prompt("Rule (allow, fallback_only, exclude, inherit):")?;
    (value != "inherit")
        .then(|| word(&value, "Unknown quota rule."))
        .transpose()
}

fn optional_percent(label: &str) -> Result<Option<f64>> {
    let value = prompt(label)?;
    (!value.is_empty())
        .then(|| {
            value
                .parse::<f64>()
                .ok()
                .filter(|value| (0.0..=100.0).contains(value))
                .ok_or_else(|| "Enter percentage points from 0 to 100.".into())
        })
        .transpose()
}

async fn stage_cutover(
    before: &Settings,
    draft: &mut Settings,
    path: &Path,
    dry_run: bool,
) -> Result<Option<cutover::Verified>> {
    cutover::check_source(before, draft)?;
    let targets = cutover::legacy_targets(draft);
    if targets.is_empty() {
        println!("No routes use the built-in ChatGPT login.");
        return Ok(None);
    }
    for (name, target) in targets {
        println!("  {} · {}", shown(name), shown_id(&target.model));
    }
    for (id, connection) in &draft.connections {
        if cutover::chatgpt_seat(connection) {
            println!("  Pinned ChatGPT connection: {}", shown(id));
        }
    }
    let destination = name("Pinned Meridian ChatGPT connection:")?;
    let connection = draft
        .connections
        .get(&destination)
        .ok_or("Unknown connection.")?;
    if !cutover::chatgpt_seat(connection) {
        return Err("Choose or add a connection pinned to a Meridian ChatGPT seat.".into());
    }
    if dry_run {
        println!(
            "Would replace these ChatGPT targets with {} after verification.",
            shown(&destination)
        );
        return Ok(None);
    }
    if !prompt("Verify model access with a short inference on each model? [y/N]:")?
        .eq_ignore_ascii_case("y")
    {
        println!("Verification skipped. The ChatGPT routes were kept.");
        return Ok(None);
    }
    let accept_fresh_sessions = cutover::check_bindings(draft, path)?;
    if accept_fresh_sessions
        && !prompt("Old ChatGPT sessions need to start fresh. Continue with the cutover? [y/N]:")?
            .eq_ignore_ascii_case("y")
    {
        return Ok(None);
    }
    let mut verified = cutover::verify(draft, &destination).await?;
    verified.accept_fresh_sessions = accept_fresh_sessions;
    verified.apply(draft)?;
    println!("Verified the account, quota and models. Route replacements are staged.");
    Ok(Some(verified))
}

fn preview(before: &Settings, after: &Settings, profile: &str) {
    println!("Review routing profile {}", shown(profile));
    if before.version != after.version {
        println!("  Upgrade settings to v2 and save a backup.");
    }
    if let Some(preset) = after
        .routing_profiles
        .get(profile)
        .and_then(|profile| profile.preset)
    {
        println!("  Preset: {}", preset.as_str());
    }
    let profile_changed =
        before.routing_profiles.get(profile) != after.routing_profiles.get(profile);
    for (id, route) in &after.routes {
        let policy_changed = (profile_changed && route.routing_profile.as_deref() == Some(profile))
            || route.all_targets().any(|target| {
                let connection_changed = before.connections.get(&target.connection)
                    != after.connections.get(&target.connection);
                let defaults_changed =
                    after
                        .connections
                        .get(&target.connection)
                        .is_some_and(|connection| {
                            let provider = connection.logical_provider(&target.model);
                            before.provider_policies.get(&provider)
                                != after.provider_policies.get(&provider)
                        });
                connection_changed || defaults_changed
            });
        if before.routes.get(id) != Some(route) || policy_changed {
            let mode = after.effective_mode(id, None);
            println!("  {} · {:?}", shown(id), mode);
            let effective = crate::route_policy::resolved::Effective::resolve(after, id, mode);
            if let Some(policy) = &effective {
                println!(
                    "    Preset {} [{}]",
                    policy.preset.as_str(),
                    policy.preset_source.path
                );
                println!(
                    "    Strategy {} [{}], reserve {} [{}]",
                    policy.selection.strategy.value.as_str(),
                    policy.selection.strategy.source.path,
                    policy.selection.reserve_behavior.value.as_str(),
                    policy.selection.reserve_behavior.source.path,
                );
                println!(
                    "    Switch on {} [{}]",
                    policy
                        .selection
                        .switch_on
                        .value
                        .iter()
                        .map(|trigger| trigger.as_str())
                        .collect::<Vec<_>>()
                        .join(", "),
                    policy.selection.switch_on.source.path,
                );
            }
            for (index, target) in route.targets.iter().enumerate() {
                println!(
                    "    {}/{}",
                    shown(&target.connection),
                    shown_id(&target.model)
                );
                if let Some(rules) = effective
                    .as_ref()
                    .and_then(|policy| policy.targets.get(index))
                {
                    for (window, reserve) in &rules.reserves {
                        println!(
                            "      {} {:?} [{}]",
                            window.as_str(),
                            reserve.value,
                            reserve.source.path
                        );
                    }
                    println!(
                        "      Unknown {} [{}] · stale {} [{}]",
                        rules.unknown.value.as_str(),
                        rules.unknown.source.path,
                        rules.stale.value.as_str(),
                        rules.stale.source.path
                    );
                }
            }
            if before.speaks_messages(id) != after.speaks_messages(id) {
                println!("    Client protocol changes.");
            }
        }
    }
}

fn adds_paid_target(before: &Settings, after: &Settings) -> bool {
    after.routes.iter().any(|(id, route)| {
        route.allow_paid
            && route.all_targets().any(|target| {
                after
                    .connections
                    .get(&target.connection)
                    .is_some_and(|connection| connection.allow_paid)
                    && !before.routes.get(id).is_some_and(|old| {
                        old.allow_paid
                            && old.all_targets().any(|previous| {
                                previous.connection == target.connection
                                    && previous.model == target.model
                            })
                    })
            })
    })
}
