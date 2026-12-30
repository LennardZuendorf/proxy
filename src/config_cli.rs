//! Commands that edit connections, routes, targets and modes. They change the same
//! file a user can write by hand, through the same validation.
use crate::{
    hosted::{HostedConnection, HostedError, HostedProvider, ModelCapabilities, Protocol},
    menu::prompt,
    say,
    settings::{
        self, Connection, ConnectionProvider, PolicyValues, RouteConfig, RouteMode, RouteTarget,
        Settings, Snapshot, invalid, valid_key_env,
    },
    settings_shape::{looks_like_key, redact_targets, shown, shown_id},
};
use serde::{Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    error::Error,
    io::{self, IsTerminal},
    path::PathBuf,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

const CONNECTION: &str = "Usage: rproxy connection list [--json]
       rproxy connection add NAME PROVIDER [FLAGS] [--dry-run]
       rproxy connection set NAME FLAGS [--dry-run]
       rproxy connection remove NAME [--dry-run]

PROVIDER is meridian, chatgpt, ollama-cloud, opencode-go or openrouter.

  --profile ID                 Meridian profile
  --key-env NAME               Environment variable that holds the key, never the key itself
  --quota-group NAME           Label for connections that share an allowance
  --monthly-budget-usd AMOUNT  Soft cap for OpenRouter
  --included-only-confirmed    The account cannot bill beyond its included allowance
  --allow-paid                 Allow requests that cost money. Asks first, or needs --confirm-paid

The value none removes a setting. --no-allow-paid and --no-included-only-confirmed turn one off.
Confirm paid use separately on the connection and route. An OpenRouter budget is a local soft cap.
Missing or stale spending data blocks a budgeted request. The key limit is the hard cap.";

const ROUTE: &str = "Usage: rproxy route list [--json]
       rproxy route show NAME [--json]
       rproxy route set NAME FLAGS [--dry-run]
       rproxy route remove NAME [--dry-run]
       rproxy route target add ROUTE CONNECTION/MODEL [--weight N] [--reserve P] [--effort E] [--at N] [--saving] [--dry-run]
       rproxy route target set ROUTE N [--weight N] [--reserve P] [--effort E] [--saving] [--dry-run]
       rproxy route target remove ROUTE N [--saving] [--dry-run]
       rproxy route target move ROUTE N POSITION [--saving] [--dry-run]
       rproxy route explain ROUTE [--mode MODE] [--protocol messages|responses] [--tools] [--json]
       rproxy route sessions [--json]

  --target CONNECTION/MODEL    First targets of a new or unmapped route. Repeat it for more
  --mode MODE                  default, intelligent, spread, saving, pinned, or inherit for the global mode
  --allow-paid                 Allow requests that cost money. Asks first, or needs --confirm-paid
  --intelligent-reserve P, --saving-reserve P
                               Percentage to keep free
  --five-hour P, --weekly P, --monthly P, --budget P, --other P
                               Percentage of such a window that one session is expected to use

Targets and positions count from 1, as route show prints them. --saving selects the list for the
saving mode. Target set changes only the flags supplied. Use weight 1 to 100 (default 1), reserve
0 to 100 percent, or an effort such as high. Use --reserve none or --effort none to clear an override.
The value none returns a percentage to its default. --no-allow-paid turns paid use off.
Confirm paid use separately on the connection and route. Even in saving mode, OpenRouter can cost
money, bound sessions can use credits and requests without a session follow the main target order.";

const MODE: &str = "Usage: rproxy mode [--json]
       rproxy mode default|intelligent|spread [--all] [--dry-run]

Without a mode, show the global mode and the mode of every route. Routes with their own mode keep
it, unless --all makes them follow the global mode. rproxy route set NAME --mode sets one route.";

const VALIDATE: &str = "Usage: rproxy settings validate [FILE] [--json]";

const CONSENT: &str = "Paid use requires separate confirmation on the connection and route.";
const HARD_CAP: &str = "OpenRouter bills every request. monthly_budget_usd is a local soft cap. Concurrent requests can overshoot it. A configured budget blocks requests when spent or when usage is missing or stale. The key limit at OpenRouter is the hard cap.";
const SAVING: &str = "In saving mode, new sessions skip subscriptions with no included allowance left. OpenRouter can still qualify with enough budget. Bound sessions can use credits. Requests without a session follow the main target order and can spend too.";

/// `args` starts with the command: connection, route, mode or settings.
pub async fn command(args: Vec<String>) -> Result<()> {
    let (command, args) = args.split_first().ok_or("Missing command")?;
    let usage = match command.as_str() {
        "connection" => CONNECTION,
        "route" => ROUTE,
        "mode" => MODE,
        _ => VALIDATE,
    };
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        say(usage);
        return Ok(());
    }
    let action = args.first().map_or("", String::as_str);
    let rest = args.get(1..).unwrap_or_default();
    match (command.as_str(), action) {
        ("connection", "list") => connection_list(&Args::parse(rest, &["--json"])?),
        ("connection", "add") => connection_add(rest).await,
        ("connection", "set") => connection_set(rest).await,
        ("connection", "remove") => connection_remove(rest).await,
        ("route", "list") => route_list(&Args::parse(rest, &["--json"])?),
        ("route", "show") => route_show(&Args::parse(rest, &["--json"])?),
        ("route", "set") => route_set(rest).await,
        ("route", "remove") => route_remove(rest).await,
        ("route", "target") => route_target(rest).await,
        ("mode", _) => mode(args).await,
        ("settings", "validate") => validate(&Args::parse(rest, &["--json"])?),
        _ => Err(usage.into()),
    }
}

/// Words and flags. A message repeats a word only as `shown` allows, and never a wrong
/// value, because either may be a key.
struct Args {
    words: Vec<String>,
    flags: Vec<(&'static str, String)>,
}

impl Args {
    /// A known flag that ends with `=` takes the next argument as its value.
    fn parse(args: &[String], known: &[&'static str]) -> Result<Self> {
        let (mut words, mut flags) = (vec![], vec![]);
        let mut args = args.iter();
        while let Some(arg) = args.next() {
            if !arg.starts_with('-') || arg.parse::<f64>().is_ok() {
                words.push(arg.clone());
                continue;
            }
            let flag = known.iter().find(|flag| flag.trim_end_matches('=') == arg);
            let Some(flag) = flag else {
                let name = arg.split('=').next().unwrap_or_default();
                let (dashes, name) = name.split_at(name.len() - name.trim_start_matches('-').len());
                let name = shown(name);
                return Err(format!("Unknown flag {dashes}{name}. --help lists the flags.").into());
            };
            let name = flag.trim_end_matches('=');
            if name != "--target" && flags.iter().any(|(seen, _)| *seen == name) {
                return Err(format!("{name} is given twice.").into());
            }
            let value = if flag.ends_with('=') {
                args.next()
                    .filter(|value| !value.starts_with("--"))
                    .ok_or_else(|| format!("{name} needs a value."))?
                    .clone()
            } else {
                String::new()
            };
            flags.push((name, value));
        }
        Ok(Self { words, flags })
    }
    fn words<const N: usize>(&self, usage: &str) -> Result<[&str; N]> {
        let words: Vec<_> = self.words.iter().map(String::as_str).collect();
        words.try_into().map_err(|_| usage.into())
    }
    fn has(&self, name: &str) -> bool {
        self.value(name).is_some()
    }
    fn value(&self, name: &str) -> Option<&str> {
        self.flags
            .iter()
            .find(|(flag, _)| *flag == name)
            .map(|(_, value)| value.as_str())
    }
    fn number<T: std::str::FromStr>(&self, name: &str) -> Result<Option<T>> {
        let parse = |value: &str| {
            value
                .parse()
                .map_err(|_| format!("{name} needs a number.").into())
        };
        self.value(name).map(parse).transpose()
    }
    /// The new value of a setting that `none` removes. `None` leaves it alone.
    fn removable(&self, name: &str) -> Option<Option<String>> {
        let value = self.value(name)?;
        Some((value != "none").then(|| value.to_owned()))
    }
    fn removable_number(&self, name: &str) -> Result<Option<Option<f64>>> {
        if self.value(name) == Some("none") {
            return Ok(Some(None));
        }
        Ok(self.number(name)?.map(Some))
    }
    fn switch(&self, on: &str, off: &str) -> Result<Option<bool>> {
        match (self.has(on), self.has(off)) {
            (true, true) => Err(format!("{on} and {off} exclude each other.").into()),
            (false, false) => Ok(None),
            (on, _) => Ok(Some(on)),
        }
    }
    /// Whether anything is to be edited.
    fn check_edit(&self) -> Result<()> {
        if self.has("--confirm-paid") && !self.has("--allow-paid") {
            return Err("--confirm-paid only goes with --allow-paid.".into());
        }
        if (self.flags.iter()).all(|(name, _)| ["--dry-run", "--confirm-paid"].contains(name)) {
            return Err("Nothing to edit: give at least one flag. --help lists the flags.".into());
        }
        Ok(())
    }
}

/// The name a value has in the settings file.
fn word(value: impl Serialize) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(word)) => word,
        _ => String::new(),
    }
}
fn from_word<T: DeserializeOwned>(word: &str) -> Option<T> {
    serde_json::from_value(word.into()).ok()
}

fn unknown_connection(name: &str) -> Box<dyn Error> {
    format!(
        "Unknown connection {}. See rproxy connection list.",
        shown(name)
    )
    .into()
}
fn unknown_route(name: &str) -> Box<dyn Error> {
    format!("Unknown route {}. See rproxy route list.", shown(name)).into()
}

/// An edit of the settings file, from reading it to the guarded save.
struct Edit {
    snapshot: Snapshot,
    before: Settings,
    dry_run: bool,
    confirmed: bool,
}

impl Edit {
    fn open(args: &Args) -> Result<Self> {
        let snapshot = Snapshot::read(settings::path()?)?;
        snapshot.check_writable()?;
        Ok(Self {
            before: snapshot.settings.clone(),
            snapshot,
            dry_run: args.has("--dry-run"),
            confirmed: args.has("--confirm-paid"),
        })
    }
    fn route(&mut self, name: &str) -> Result<&mut RouteConfig> {
        let route = self.snapshot.settings.routes.get_mut(name);
        route.ok_or_else(|| unknown_route(name))
    }

    async fn finish_route(self, name: &str) -> Result<()> {
        let after = &self.snapshot.settings.routes;
        let mut notes = vec![];
        let entry = after.get(name).map(|route| json!(route));
        if let Some(route) = after.get(name) {
            notes.extend(waiting(&self.snapshot.settings, name, route));
        }
        self.finish(&format!("route {name}"), entry, notes, Some(name))
            .await
    }

    async fn finish_connection(self, name: &str) -> Result<()> {
        let after = &self.snapshot.settings;
        let entry = after.connections.get(name).map(|c| json!(c));
        let notes = (after.routes.iter())
            .filter(|(_, route)| route.all_targets().any(|t| t.connection == name))
            .flat_map(|(route_name, route)| waiting(after, route_name, route))
            .filter(|note| note.starts_with(&waiting_start(name)))
            .collect();
        self.finish(&format!("connection {name}"), entry, notes, None)
            .await
    }

    /// Validate, ask for consent to spend, and save. Consent is found by comparing the
    /// settings, so no command can turn it on without asking.
    async fn finish(
        self,
        subject: &str,
        entry: Option<Value>,
        notes: Vec<String>,
        route: Option<&str>,
    ) -> Result<()> {
        let after = &self.snapshot.settings;
        after.validate()?;
        if *after == self.before {
            say("No changes.");
            return Ok(());
        }
        if let Some(note) = applies(&self.before, after) {
            say(note);
        }
        if let Some(name) = route
            && let Some(old) = self.before.routes.get(name)
            && let Some(new) = after.routes.get(name)
            && old
                .all_targets()
                .any(|target| !contains_target(new, target))
        {
            say(
                "Removing a target or changing its effort can require a new session for clients bound to it.",
            );
        }
        let paid = newly_paid(&self.before, after);
        let changed_openrouter = after.connections.iter().any(|(name, c)| {
            c.provider == ConnectionProvider::Openrouter
                && self.before.connections.get(name) != Some(c)
        });
        spending_notes(after, route, changed_openrouter, !paid.is_empty());
        if !paid.is_empty() {
            say(format!(
                "This allows {} to spend money.",
                paid.join(" and ")
            ));
            if self.dry_run {
                say("Saving it needs a confirmation, or --confirm-paid in a script.");
            } else if !self.confirmed {
                if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
                    return Err("Nothing was changed. Without a terminal, confirm paid use with --confirm-paid.".into());
                }
                let answer = prompt("Allow paid use? [y/N]")?.to_lowercase();
                if !matches!(answer.as_str(), "y" | "yes") {
                    say("Cancelled.");
                    return Ok(());
                }
            }
        }
        if self.dry_run {
            match entry {
                Some(mut entry) => {
                    redact_targets(&mut entry);
                    say(format!(
                        "Would save {subject}: {}",
                        serde_json::to_string_pretty(&entry)?
                    ));
                }
                None => say(format!("Would remove {subject}.")),
            }
            say("Dry run: nothing was changed.");
        } else {
            self.snapshot.save()?;
            let verb = if entry.is_some() { "Saved" } else { "Removed" };
            say(format!("{verb} {subject}."));
        }
        notes.iter().for_each(say);
        if let Some(name) = route {
            for note in catalog_notes(&self.before, after, name).await {
                say(note);
            }
        }
        Ok(())
    }
}

/// When the change takes effect on the routes it touches. A `default` route chooses anew
/// for every request, and the others keep a session on its target.
fn applies(before: &Settings, after: &Settings) -> Option<&'static str> {
    let (mut each, mut bound) = (false, false);
    for name in before.routes.keys().chain(after.routes.keys()) {
        let (old, new) = (before.routes.get(name), after.routes.get(name));
        let mode = after.effective_mode(name, None);
        let same = old == new
            && mode == before.effective_mode(name, None)
            && (new.into_iter())
                .flat_map(RouteConfig::all_targets)
                .all(|t| {
                    before.connections.get(&t.connection) == after.connections.get(&t.connection)
                });
        if same {
            continue;
        }
        if new.is_none() {
            return Some(
                "Sessions on a removed route cannot continue. Start a new session on another route.",
            );
        }
        if mode == RouteMode::Default {
            each = true;
        } else {
            bound = true;
        }
    }
    match (each, bound) {
        (true, true) => Some(
            "Changes apply on the next request of unbound `default` sessions and to new sessions on other routes.",
        ),
        (true, false) => Some(
            "Changes apply on the next request of unbound `default` sessions. Bound sessions keep their target if it remains available.",
        ),
        (false, true) => Some("Changes apply to new sessions."),
        (false, false) => None,
    }
}

fn spending_notes(settings: &Settings, name: Option<&str>, changed_openrouter: bool, paid: bool) {
    let saving = name.is_some_and(|name| settings.effective_mode(name, None) == RouteMode::Saving);
    let billed: Vec<_> = name
        .and_then(|name| settings.routes.get(name))
        .into_iter()
        .flat_map(RouteConfig::all_targets)
        .filter(|t| settings.connections[&t.connection].provider == ConnectionProvider::Openrouter)
        .map(shown_target)
        .collect();
    if paid || changed_openrouter || !billed.is_empty() || saving {
        say(CONSENT);
    }
    if !billed.is_empty() {
        say(format!("Paid targets: {}", billed.join(", ")));
    }
    if changed_openrouter || !billed.is_empty() {
        say(HARD_CAP);
    }
    if saving {
        say(SAVING);
    }
}

/// What may spend money now and could not before.
fn newly_paid(before: &Settings, after: &Settings) -> Vec<String> {
    let mut names = vec![];
    for (name, connection) in &after.connections {
        let old = before.connections.get(name);
        if connection.allow_paid && !old.is_some_and(|c| c.allow_paid) {
            names.push(format!("connection {name}"));
        }
    }
    for (name, route) in &after.routes {
        let old = before.routes.get(name);
        if route.allow_paid && !old.is_some_and(|r| r.allow_paid) {
            names.push(format!("route {name}"));
        }
    }
    names
}

fn waiting_start(connection: &str) -> String {
    format!("Connection {connection} is not used until ")
}
/// One note for each connection of the route that lacks consent, with what to run.
fn waiting(settings: &Settings, name: &str, route: &RouteConfig) -> Vec<String> {
    let mut notes = vec![];
    for target in route.all_targets() {
        let Some(connection) = settings.connections.get(&target.connection) else {
            continue;
        };
        let included = match connection.provider {
            ConnectionProvider::Meridian | ConnectionProvider::Chatgpt => continue,
            ConnectionProvider::Openrouter => None,
            ConnectionProvider::Ollama | ConnectionProvider::OpencodeGo => {
                Some(connection.included_only_confirmed)
            }
        };
        if included == Some(true) || (connection.allow_paid && route.allow_paid) {
            continue;
        }
        let id = &target.connection;
        let mut commands = vec![];
        if !connection.allow_paid {
            commands.push(format!("rproxy connection set {id} --allow-paid"));
        }
        if !route.allow_paid {
            commands.push(format!("rproxy route set {name} --allow-paid"));
        }
        let mut note = format!(
            "{}paid use is allowed for route {name}. Run {}.",
            waiting_start(id),
            commands.join(" and ")
        );
        if included.is_some() {
            note += &format!(
                " If the account cannot bill beyond its included allowance, run rproxy connection set {id} --included-only-confirmed instead."
            );
        }
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    notes
}

/// OpenRouter's model list, or why this shell cannot read it.
async fn openrouter_models(
    connection: &Connection,
) -> std::result::Result<HashMap<String, ModelCapabilities>, String> {
    let variable = connection.key_env().unwrap_or_default();
    let key = std::env::var(variable).unwrap_or_default();
    if key.is_empty() {
        return Err(format!("{variable} is not set in this shell."));
    }
    let fixture = std::env::var("RPROXY_QUOTA_TEST_BASE_URL").ok();
    let hosted = HostedConnection::new(HostedProvider::Openrouter, &key, fixture.as_deref())
        .map_err(|_| format!("{variable} does not hold a usable key."))?;
    hosted.catalog().await.map_err(|error| match error {
        HostedError::Unauthorized | HostedError::Forbidden => {
            format!("OpenRouter refused the key in {variable}.")
        }
        HostedError::Unavailable => "OpenRouter could not be reached.".into(),
        _ => "OpenRouter did not return its model list.".into(),
    })
}

// Effort is part of a session binding. Weight and reserve only influence selection.
fn contains_target(route: &RouteConfig, target: &RouteTarget) -> bool {
    route.all_targets().any(|t| {
        (&t.connection, &t.model, &t.effort) == (&target.connection, &target.model, &target.effort)
    })
}

/// Warnings about new OpenRouter targets that its model list rules out, as the server
/// would skip them. Reads the list only, and only with a key in this shell.
async fn catalog_notes(before: &Settings, after: &Settings, name: &str) -> Vec<String> {
    let Some(route) = after.routes.get(name) else {
        return vec![];
    };
    let known = |target: &RouteTarget| {
        let old = before.routes.get(name);
        old.is_some_and(|route| contains_target(route, target))
    };
    let protocols: &[_] = if after.speaks_messages(name) {
        &[
            ("Messages", Protocol::Messages),
            ("Responses", Protocol::Responses),
        ]
    } else {
        &[("Responses", Protocol::Responses)]
    };
    let mut notes = vec![];
    // One read serves every target on a connection.
    let mut lists = HashMap::new();
    for target in route.all_targets().filter(|target| !known(target)) {
        let Some(connection) = after.connections.get(&target.connection) else {
            continue;
        };
        if connection.provider != ConnectionProvider::Openrouter {
            continue;
        }
        if !lists.contains_key(&target.connection) {
            let models = openrouter_models(connection).await;
            if let Err(problem) = &models {
                notes.push(format!(
                    "The models of connection {} were not checked: {problem}",
                    target.connection
                ));
            }
            lists.insert(&target.connection, models);
        }
        let Some(Ok(models)) = lists.get(&target.connection) else {
            continue;
        };
        for (api, protocol) in protocols {
            let result = models.get(&target.model).ok_or("model_not_found");
            let result = result.and_then(|model| {
                model.compatible(
                    HostedProvider::Openrouter,
                    *protocol,
                    false,
                    target.effort.as_deref(),
                )
            });
            if let Err(reason) = result {
                notes.push(format!(
                    "Warning: OpenRouter's model list rules out {} for {api} requests ({reason}), so the server will skip it.",
                    shown_target(target)
                ));
            }
        }
    }
    notes
}

const CONNECTION_FLAGS: [&str; 10] = [
    "--profile=",
    "--key-env=",
    "--quota-group=",
    "--monthly-budget-usd=",
    "--included-only-confirmed",
    "--no-included-only-confirmed",
    "--allow-paid",
    "--no-allow-paid",
    "--confirm-paid",
    "--dry-run",
];

fn apply_connection(connection: &mut Connection, args: &Args) -> Result<()> {
    if let Some(name) = args.removable("--key-env") {
        if (name.as_ref()).is_some_and(|name| !valid_key_env(name) || looks_like_key(name)) {
            return Err("--key-env expects the name of an environment variable, such as OPENROUTER_API_KEY. The key itself is never stored.".into());
        }
        connection.key_env = name;
    }
    for flag in ["--profile", "--quota-group"] {
        if args.value(flag).is_some_and(looks_like_key) {
            return Err(format!("The value of {flag} looks like an API key. A key goes in an environment variable, and --key-env names that.").into());
        }
    }
    if let Some(profile) = args.removable("--profile") {
        connection.profile = profile;
    }
    if let Some(group) = args.removable("--quota-group") {
        connection.quota_group = group;
    }
    if let Some(budget) = args.removable_number("--monthly-budget-usd")? {
        connection.monthly_budget_usd = budget;
    }
    if let Some(on) = args.switch("--included-only-confirmed", "--no-included-only-confirmed")? {
        connection.included_only_confirmed = on;
    }
    if let Some(on) = args.switch("--allow-paid", "--no-allow-paid")? {
        connection.allow_paid = on;
    }
    Ok(())
}

async fn connection_add(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &CONNECTION_FLAGS)?;
    let [name, provider] = args.words(CONNECTION)?;
    if args.has("--confirm-paid") {
        args.check_edit()?;
    }
    let provider = from_word(provider).ok_or(
        "Unknown provider. Use meridian, chatgpt, ollama-cloud, opencode-go or openrouter.",
    )?;
    let mut edit = Edit::open(&args)?;
    let connections = &mut edit.snapshot.settings.connections;
    if connections.contains_key(name) {
        return Err(format!(
            "Connection {name} exists. Change it with rproxy connection set {name}."
        )
        .into());
    }
    let mut connection = Connection::new(provider);
    apply_connection(&mut connection, &args)?;
    connections.insert(name.into(), connection);
    edit.finish_connection(name).await
}

async fn connection_set(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &CONNECTION_FLAGS)?;
    let [name] = args.words(CONNECTION)?;
    args.check_edit()?;
    let mut edit = Edit::open(&args)?;
    let connection = edit.snapshot.settings.connections.get_mut(name);
    apply_connection(connection.ok_or_else(|| unknown_connection(name))?, &args)?;
    edit.finish_connection(name).await
}

/// The routes that name the connection in one of their lists.
fn users<'a>(settings: &'a Settings, connection: &str) -> Vec<&'a str> {
    let uses = |route: &RouteConfig| route.all_targets().any(|t| t.connection == connection);
    (settings.routes.iter())
        .filter(|(_, route)| uses(route))
        .map(|(name, _)| shown(name))
        .collect()
}

async fn connection_remove(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &["--dry-run"])?;
    let [name] = args.words(CONNECTION)?;
    let mut edit = Edit::open(&args)?;
    let settings = &mut edit.snapshot.settings;
    if !settings.connections.contains_key(name) {
        return Err(unknown_connection(name));
    }
    let users = users(settings, name);
    if !users.is_empty() {
        return Err(format!(
            "Connection {name} is in use by {}. Remove its targets there first.",
            users.join(", ")
        )
        .into());
    }
    settings.connections.remove(name);
    edit.finish_connection(name).await
}

fn connection_list(args: &Args) -> Result<()> {
    let [] = args.words(CONNECTION)?;
    let settings = settings::load()?;
    let connections = settings.connections.iter();
    if args.has("--json") {
        let rows: Vec<_> = connections
            .map(|(name, c)| {
                json!({
                    "name": shown(name), "provider": c.provider, "profile": c.profile.as_deref().map(shown),
                    "key_env": c.key_env().map(shown), "quota_group": c.quota_group.as_deref().map(shown), "allow_paid": c.allow_paid,
                    "included_only_confirmed": c.included_only_confirmed,
                    "monthly_budget_usd": c.monthly_budget_usd, "routes": users(&settings, name),
                })
            })
            .collect();
        say(json!({"schema_version": 1, "connections": rows}));
        return Ok(());
    }
    let mut rows = vec![["CONNECTION", "PROVIDER", "ROUTES", "SETTINGS"].map(String::from)];
    for (name, c) in connections {
        let details = [
            c.profile
                .as_deref()
                .map(|profile| format!("profile {}", shown(profile))),
            c.key_env().map(|key| format!("key from {}", shown(key))),
            c.quota_group
                .as_deref()
                .map(|group| format!("quota group {}", shown(group))),
            c.allow_paid.then(|| "paid use allowed".into()),
            c.included_only_confirmed.then(|| "included only".into()),
            c.monthly_budget_usd
                .map(|usd| format!("budget {usd} USD a month")),
        ];
        rows.push([
            shown(name).into(),
            word(c.provider),
            or_dash(users(&settings, name).join(", ")),
            or_dash(details.into_iter().flatten().collect::<Vec<_>>().join(", ")),
        ]);
    }
    table(&rows);
    Ok(())
}

fn or_dash(text: String) -> String {
    if text.is_empty() { "—".into() } else { text }
}

/// Print rows with aligned columns.
pub(crate) fn table<const N: usize>(rows: &[[String; N]]) {
    let widths: [usize; N] = std::array::from_fn(|column| {
        let width = |row: &[String; N]| row[column].chars().count();
        rows.iter().map(width).max().unwrap_or(0)
    });
    for row in rows {
        let cells = row.iter().zip(widths);
        let line: String = cells
            .map(|(cell, width)| format!("{cell:<width$}  "))
            .collect();
        say(line.trim_end());
    }
}

/// The policy fields, by the flags that set them.
fn policy_fields(policy: &mut PolicyValues) -> [(&'static str, &mut f64); 6] {
    [
        ("--five-hour", &mut policy.five_hour),
        ("--weekly", &mut policy.weekly),
        ("--monthly", &mut policy.monthly),
        ("--budget", &mut policy.budget),
        ("--intelligent-reserve", &mut policy.intelligent_reserve),
        ("--saving-reserve", &mut policy.saving_reserve),
    ]
}

/// A target on a connection that exists.
fn parse_target(settings: &Settings, input: &str) -> Result<RouteTarget> {
    let (connection, model) = input
        .split_once('/')
        .ok_or("A target has the form CONNECTION/MODEL.")?;
    if looks_like_key(model) {
        return Err("The model looks like an API key. Give a model ID.".into());
    }
    if !settings.connections.contains_key(connection) {
        return Err(format!(
            "Unknown connection {}. Add it with rproxy connection add, or see rproxy connection list.",
            shown(connection)
        )
        .into());
    }
    Ok(RouteTarget::new(connection, model))
}

async fn route_set(args: &[String]) -> Result<()> {
    let args = Args::parse(
        args,
        &[
            "--target=",
            "--mode=",
            "--five-hour=",
            "--weekly=",
            "--monthly=",
            "--budget=",
            "--other=",
            "--intelligent-reserve=",
            "--saving-reserve=",
            "--allow-paid",
            "--no-allow-paid",
            "--confirm-paid",
            "--dry-run",
        ],
    )?;
    let [name] = args.words(ROUTE)?;
    args.check_edit()?;
    let mut edit = Edit::open(&args)?;
    let targets = (args.flags.iter())
        .filter(|(flag, _)| *flag == "--target")
        .map(|(_, value)| parse_target(&edit.snapshot.settings, value))
        .collect::<Result<Vec<_>>>()?;
    let routes = &mut edit.snapshot.settings.routes;
    if !routes.contains_key(name) && targets.is_empty() {
        return Err(format!(
            "Route {} does not exist. To create it, give it a target: --target CONNECTION/MODEL.",
            shown(name)
        )
        .into());
    }
    let route = routes.entry(name.into()).or_default();
    if !targets.is_empty() {
        if !route.targets.is_empty() {
            return Err(format!(
                "Route {name} has targets, and --target is for a route without any. Use rproxy route target add, set, remove or move."
            )
            .into());
        }
        route.targets = targets;
    }
    match args.value("--mode") {
        None => {}
        Some("inherit") => route.mode = None,
        Some(mode) => {
            let mode = from_word(mode).ok_or(
                "--mode is default, intelligent, spread, saving or pinned, or inherit for the global mode.",
            )?;
            route.mode = Some(mode);
        }
    }
    for (flag, field) in policy_fields(&mut route.policy) {
        if let Some(value) = args.removable_number(flag)? {
            let default = policy_fields(&mut PolicyValues::default())
                .into_iter()
                .find_map(|(name, value)| (name == flag).then_some(*value));
            *field = value.or(default).unwrap_or_default();
        }
    }
    if let Some(value) = args.removable_number("--other")? {
        route.policy.other = value;
    }
    if let Some(on) = args.switch("--allow-paid", "--no-allow-paid")? {
        route.allow_paid = on;
    }
    edit.finish_route(name).await
}

async fn route_remove(args: &[String]) -> Result<()> {
    let args = Args::parse(args, &["--dry-run"])?;
    let [name] = args.words(ROUTE)?;
    let mut edit = Edit::open(&args)?;
    edit.route(name)?;
    edit.snapshot.settings.routes.remove(name);
    edit.finish_route(name).await
}

/// The index of an entry the user counts from 1.
fn position(text: &str, last: usize) -> Result<usize> {
    let number = text.parse::<usize>().ok();
    number
        .filter(|number| (1..=last).contains(number))
        .map(|number| number - 1)
        .ok_or_else(|| match last {
            0 => "This list has no targets.".into(),
            _ => {
                format!("Give a number from 1 to {last}, as rproxy route show prints them.").into()
            }
        })
}

async fn route_target(args: &[String]) -> Result<()> {
    let (action, args) = args.split_first().ok_or(ROUTE)?;
    let known: &[_] = match action.as_str() {
        "add" => &[
            "--weight=",
            "--reserve=",
            "--effort=",
            "--at=",
            "--saving",
            "--dry-run",
        ],
        "set" => &[
            "--weight=",
            "--reserve=",
            "--effort=",
            "--saving",
            "--dry-run",
        ],
        _ => &["--saving", "--dry-run"],
    };
    let args = Args::parse(args, known)?;
    let name = args.words.first().ok_or(ROUTE)?;
    let saving = args.has("--saving");
    if args.value("--effort").is_some_and(looks_like_key) {
        return Err("--effort looks like an API key. Give an effort such as high.".into());
    }
    let mut edit = Edit::open(&args)?;
    if action == "add" && !edit.snapshot.settings.routes.contains_key(name) {
        let (seen, name) = match shown(name) {
            seen if seen == name => (seen, seen),
            seen => (seen, "NAME"),
        };
        return Err(format!(
            "Unknown route {seen}. Create it with rproxy route set {name} --target CONNECTION/MODEL."
        )
        .into());
    }
    let mut new = None;
    if action == "add" {
        let [_, target] = args.words(ROUTE)?;
        let mut target = parse_target(&edit.snapshot.settings, target)?;
        target.weight = args.number("--weight")?.unwrap_or(1);
        target.reserve = args.number("--reserve")?;
        target.effort = args.value("--effort").map(str::to_owned);
        new = Some(target);
    }
    let route = edit.route(name)?;
    let list = if saving {
        route.saving.get_or_insert_default()
    } else {
        &mut route.targets
    };
    match (action.as_str(), new) {
        ("add", Some(target)) => {
            let at = match args.value("--at") {
                Some(at) => position(at, list.len() + 1)?,
                None => list.len(),
            };
            list.insert(at, target);
        }
        ("set", _) => {
            let [_, number] = args.words(ROUTE)?;
            let index = position(number, list.len())?;
            if !["--weight", "--reserve", "--effort"]
                .iter()
                .any(|flag| args.has(flag))
            {
                return Err(
                    "Give at least one target flag: --weight, --reserve or --effort.".into(),
                );
            }
            let target = &mut list[index];
            if let Some(weight) = args.number("--weight")? {
                target.weight = weight;
            }
            if let Some(reserve) = args.removable_number("--reserve")? {
                target.reserve = reserve;
            }
            if let Some(effort) = args.removable("--effort") {
                target.effort = effort;
            }
        }
        ("remove", _) => {
            let [_, number] = args.words(ROUTE)?;
            let index = position(number, list.len())?;
            if list.len() == 1 && !saving {
                return Err(format!(
                    "This is the last target of route {name}. To remove the route, run rproxy route remove {name}."
                )
                .into());
            }
            list.remove(index);
        }
        ("move", _) => {
            let [_, from, to] = args.words(ROUTE)?;
            let (from, to) = (position(from, list.len())?, position(to, list.len())?);
            let target = list.remove(from);
            list.insert(to, target);
        }
        _ => return Err(ROUTE.into()),
    }
    // Without a saving list, the saving mode uses the targets.
    if list.is_empty() {
        route.saving = None;
    }
    edit.finish_route(name).await
}

fn mode_source(route: &RouteConfig) -> &'static str {
    if route.mode.is_some() {
        "route"
    } else {
        "global"
    }
}

pub(crate) fn shown_target(target: &RouteTarget) -> String {
    format!("{}/{}", shown(&target.connection), shown_id(&target.model))
}

/// The JSON form of a route, with every field.
fn route_json(settings: &Settings, name: &str, route: &RouteConfig) -> Value {
    let list = |targets: &[RouteTarget]| -> Vec<Value> {
        (targets.iter())
            .map(|t| {
                json!({"connection": shown(&t.connection), "model": shown_id(&t.model), "effort": t.effort.as_deref().map(shown_id),
                       "weight": t.weight, "reserve": t.reserve})
            })
            .collect()
    };
    json!({
        "name": shown(name), "mode": settings.effective_mode(name, None), "mode_source": mode_source(route),
        "allow_paid": route.allow_paid, "policy": route.policy, "targets": list(&route.targets),
        "saving": route.saving.as_deref().map(list),
    })
}

fn route_list(args: &Args) -> Result<()> {
    let [] = args.words(ROUTE)?;
    let settings = settings::load()?;
    if args.has("--json") {
        let routes = settings.routes.iter();
        let rows: Vec<_> = routes.map(|(n, r)| route_json(&settings, n, r)).collect();
        say(json!({"schema_version": 1, "routes": rows}));
        return Ok(());
    }
    let mut rows = vec![["ROUTE", "MODE", "PAID USE", "TARGETS"].map(String::from)];
    for (name, route) in &settings.routes {
        let targets: Vec<_> = route.targets.iter().map(shown_target).collect();
        rows.push([
            shown(name).into(),
            word(settings.effective_mode(name, None)),
            if route.allow_paid { "allowed" } else { "no" }.into(),
            or_dash(targets.join(", ")),
        ]);
    }
    table(&rows);
    Ok(())
}

fn route_show(args: &Args) -> Result<()> {
    let [name] = args.words(ROUTE)?;
    let settings = settings::load()?;
    let route = settings.routes.get(name);
    let route = route.ok_or_else(|| unknown_route(name))?;
    if args.has("--json") {
        say(json!({"schema_version": 1, "route": route_json(&settings, name, route)}));
        return Ok(());
    }
    let p = &route.policy;
    say(format!("Route {}", shown(name)));
    let mode = word(settings.effective_mode(name, None));
    say(format!("  mode: {mode} ({})", mode_source(route)));
    let paid = if route.allow_paid { "allowed" } else { "no" };
    say(format!("  paid use: {paid}"));
    say(format!(
        "  reserve: intelligent {}%, saving {}%",
        p.intelligent_reserve, p.saving_reserve
    ));
    say(format!(
        "  expected per session: five-hour {}%, weekly {}%, monthly {}%, budget {}%, other {}",
        p.five_hour,
        p.weekly,
        p.monthly,
        p.budget,
        p.other
            .map_or("unknown".into(), |other| format!("{other}%"))
    ));
    let list = |title: &str, targets: &[RouteTarget]| {
        say(format!("  {title}:"));
        for (i, target) in targets.iter().enumerate() {
            let mut line = format!(
                "    {}. {}  weight {}",
                i + 1,
                shown_target(target),
                target.weight
            );
            if let Some(reserve) = target.reserve {
                line += &format!(", reserve {reserve}%");
            }
            if let Some(effort) = &target.effort {
                line += &format!(", effort {}", shown_id(effort));
            }
            say(line);
        }
    };
    if route.targets.is_empty() {
        say("  targets: none, so clients do not see this route");
    } else {
        list("targets", &route.targets);
    }
    if let Some(saving) = &route.saving {
        list("saving", saving);
    }
    spending_notes(&settings, Some(name), false, route.allow_paid);
    Ok(())
}

async fn mode(args: &[String]) -> Result<()> {
    if args.iter().all(|arg| arg == "--json") {
        return mode_show(&Args::parse(args, &["--json"])?);
    }
    let args = Args::parse(args, &["--all", "--dry-run"])?;
    let [mode] = args.words(MODE)?;
    let mode = match mode {
        "default" => RouteMode::Default,
        "intelligent" => RouteMode::Intelligent,
        "spread" => RouteMode::Spread,
        _ => return Err(MODE.into()),
    };
    let mut edit = Edit::open(&args)?;
    let settings = &mut edit.snapshot.settings;
    settings.mode = mode;
    let own: Vec<_> = (settings.routes.iter())
        .filter_map(|(name, route)| Some(format!("  {name}: {}", word(route.mode?))))
        .collect();
    let mut notes = vec![];
    if !own.is_empty() {
        say(format!("Routes with their own mode:\n{}", own.join("\n")));
        let ask = !args.has("--all")
            && !edit.dry_run
            && io::stdin().is_terminal()
            && io::stdout().is_terminal();
        let all = args.has("--all")
            || ask
                && matches!(
                    prompt("Let them follow the global mode too? [y/N]")?
                        .to_lowercase()
                        .as_str(),
                    "y" | "yes"
                );
        if all {
            for route in settings.routes.values_mut() {
                route.mode = None;
            }
            notes.push("Every route follows the global mode.".into());
        } else {
            notes.push("Routes with their own mode keep it. --all makes them follow the global mode, and rproxy route set NAME --mode inherit does that for one.".into());
        }
    }
    let name = word(mode);
    let subject = format!("global mode {name}");
    edit.finish(&subject, Some(name.into()), notes, None).await
}

fn mode_show(args: &Args) -> Result<()> {
    let settings = settings::load()?;
    if args.has("--json") {
        let rows: Vec<_> = (settings.routes.iter())
            .map(|(name, route)| {
                json!({"name": shown(name), "mode": settings.effective_mode(name, None),
                       "mode_source": mode_source(route)})
            })
            .collect();
        say(json!({"schema_version": 1, "mode": settings.mode, "routes": rows}));
        return Ok(());
    }
    say(format!("Global mode: {}", word(settings.mode)));
    let mut rows = vec![["ROUTE", "MODE", "FROM"].map(String::from)];
    for (name, route) in &settings.routes {
        let mode = word(settings.effective_mode(name, None));
        rows.push([shown(name).into(), mode, mode_source(route).into()]);
    }
    table(&rows);
    Ok(())
}

fn validate(args: &Args) -> Result<()> {
    let (path, named) = match args.words.as_slice() {
        [] => (settings::path()?, false),
        [file] => (PathBuf::from(file), true),
        _ => return Err(VALIDATE.into()),
    };
    let shown = path.display().to_string();
    let result = Snapshot::read(path).and_then(|snapshot| {
        if named && snapshot.bytes().is_none() {
            return Err(invalid(format!("{shown} does not exist")));
        }
        Ok(snapshot)
    });
    if args.has("--json") {
        let format = match &result {
            Ok(snapshot) if snapshot.legacy.is_some() => "0.3.0".into(),
            Ok(snapshot) => Value::from(snapshot.settings.version),
            Err(_) => Value::Null,
        };
        let error = result.as_ref().err().map(ToString::to_string);
        say(
            json!({"schema_version": 1, "path": shown, "valid": result.is_ok(),
                   "format": format, "error": error}),
        );
        result?;
        return Ok(());
    }
    let snapshot = result?;
    say(if snapshot.legacy.is_some() {
        format!(
            "{shown} is valid. It is in the old 0.3.0 format. To convert it, run rproxy settings migrate."
        )
    } else if snapshot.bytes().is_none() {
        format!("{shown} does not exist, so the default settings are in use.")
    } else {
        format!("{shown} is valid.")
    });
    Ok(())
}
