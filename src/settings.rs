use crate::settings_shape::{self, looks_like_key, shown};
use crate::settings_v0;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

mod policy;
pub use policy::{
    AllowancePolicy, ModelProvider, Preset, ReserveBehavior, ReserveRule, ReserveWindow,
    RoutingProfile, SelectionPatch, Strategy, SwitchTrigger, Uncertainty,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Provider {
    Meridian,
    Chatgpt,
}

impl fmt::Display for Provider {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.write_str(match self {
            Self::Meridian => "meridian",
            Self::Chatgpt => "chatgpt",
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub provider: Provider,
    pub model: String,
}

impl Target {
    pub fn parse(input: &str) -> io::Result<Self> {
        let (provider, model) = input
            .split_once('/')
            .ok_or_else(|| invalid("Use provider/model"))?;
        let provider = match provider {
            "meridian" => Provider::Meridian,
            "chatgpt" => Provider::Chatgpt,
            _ => {
                return Err(invalid(
                    "Provider must be meridian, chatgpt or the name of a connection",
                ));
            }
        };
        Ok(Self {
            provider,
            model: model.into(),
        })
    }
}

impl fmt::Display for Target {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}/{}", self.provider, self.model)
    }
}

/// A replacement for a target of a route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetEdit {
    /// The user named the connection.
    Connection { name: String, model: String },
    /// Only the provider is known. The route keeps its connection if that fits.
    Provider(Target),
}

impl TargetEdit {
    pub fn model(&self) -> &str {
        match self {
            Self::Connection { model, .. } => model,
            Self::Provider(target) => &target.model,
        }
    }
}

impl From<Target> for TargetEdit {
    fn from(target: Target) -> Self {
        Self::Provider(target)
    }
}

/// The four tiers, strongest first. Only these may have no targets.
pub const TIERS: [(&str, &str); 4] = [
    ("genius", "Genius"),
    ("smart", "Smart"),
    ("responsive", "Responsive"),
    ("efficient", "Efficient"),
];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RouteMode {
    #[default]
    Default,
    Pinned,
    Intelligent,
    Saving,
    Spread,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConnectionProvider {
    Meridian,
    Chatgpt,
    #[serde(rename = "ollama-cloud")]
    Ollama,
    OpencodeGo,
    Openrouter,
}

impl From<Provider> for ConnectionProvider {
    fn from(provider: Provider) -> Self {
        match provider {
            Provider::Meridian => Self::Meridian,
            Provider::Chatgpt => Self::Chatgpt,
        }
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub provider: ConnectionProvider,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_env: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_group: Option<String>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub allow_paid: bool,
    #[serde(default, skip_serializing_if = "is_default")]
    pub included_only_confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    /// A soft cap on what an OpenRouter connection may spend in a month.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monthly_budget_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_provider: Option<ModelProvider>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub quota_policy: AllowancePolicy,
}
impl Connection {
    pub fn new(provider: ConnectionProvider) -> Self {
        Self {
            provider,
            key_env: None,
            quota_group: None,
            allow_paid: false,
            included_only_confirmed: false,
            profile: None,
            monthly_budget_usd: None,
            model_provider: None,
            quota_policy: AllowancePolicy::default(),
        }
    }
    pub fn logical_provider(&self, model: &str) -> ModelProvider {
        match self.provider {
            ConnectionProvider::Meridian if is_gpt(model) => ModelProvider::Chatgpt,
            ConnectionProvider::Meridian => ModelProvider::Claude,
            ConnectionProvider::Chatgpt => ModelProvider::Chatgpt,
            ConnectionProvider::Ollama => ModelProvider::OllamaCloud,
            ConnectionProvider::OpencodeGo => ModelProvider::OpencodeGo,
            ConnectionProvider::Openrouter => ModelProvider::Openrouter,
        }
    }

    pub fn key_env(&self) -> Option<&str> {
        self.key_env.as_deref().or(match self.provider {
            ConnectionProvider::Ollama => Some("OLLAMA_API_KEY"),
            ConnectionProvider::OpencodeGo => Some("OPENCODE_API_KEY"),
            ConnectionProvider::Openrouter => Some("OPENROUTER_API_KEY"),
            ConnectionProvider::Meridian | ConnectionProvider::Chatgpt => None,
        })
    }
}

/// The connection that stands for a bare provider name. It has no options of its
/// own, so a connection the user configured is never picked up by accident.
pub(crate) fn plain_connection(
    connections: &mut BTreeMap<String, Connection>,
    provider: Provider,
) -> String {
    let plain = Connection::new(provider.into());
    let mut name = provider.to_string();
    let mut number = 1;
    while connections.get(&name).is_some_and(|c| *c != plain) {
        number += 1;
        name = format!("{provider}-{number}");
    }
    connections.entry(name.clone()).or_insert(plain);
    name
}

fn one() -> u32 {
    1
}
fn is_one(weight: &u32) -> bool {
    *weight == 1
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RouteTarget {
    pub connection: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// Share of the turns in `spread` mode.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub weight: u32,
    /// Percentage that replaces the route's reserve for this target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reserve: Option<f64>,
}
impl RouteTarget {
    pub fn new(connection: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            connection: connection.into(),
            model: model.into(),
            effort: None,
            weight: 1,
            reserve: None,
        }
    }
}
impl fmt::Display for RouteTarget {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}/{}", self.connection, self.model)
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct PolicyValues {
    pub five_hour: f64,
    pub weekly: f64,
    pub monthly: f64,
    pub budget: f64,
    pub intelligent_reserve: f64,
    pub saving_reserve: f64,
    pub other: Option<f64>,
}
impl Default for PolicyValues {
    fn default() -> Self {
        Self {
            five_hour: 10.0,
            weekly: 5.0,
            monthly: 5.0,
            budget: 1.0,
            intelligent_reserve: 5.0,
            saving_reserve: 15.0,
            other: None,
        }
    }
}
impl PolicyValues {
    pub(crate) fn fields(&self) -> [(&'static str, Option<f64>); 7] {
        [
            ("five_hour", Some(self.five_hour)),
            ("weekly", Some(self.weekly)),
            ("monthly", Some(self.monthly)),
            ("budget", Some(self.budget)),
            ("intelligent_reserve", Some(self.intelligent_reserve)),
            ("saving_reserve", Some(self.saving_reserve)),
            ("other", self.other),
        ]
    }
}
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    /// In the user's order. Empty means unmapped.
    pub targets: Vec<RouteTarget>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saving: Option<Vec<RouteTarget>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<RouteMode>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub policy: PolicyValues,
    #[serde(default, skip_serializing_if = "is_default")]
    pub allow_paid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub routing_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<Preset>,
    #[serde(default, skip_serializing_if = "is_default")]
    pub selection: SelectionPatch,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_overrides: BTreeMap<ModelProvider, AllowancePolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub connection_overrides: BTreeMap<String, AllowancePolicy>,
}
impl RouteConfig {
    pub fn for_mode(&self, mode: RouteMode) -> &[RouteTarget] {
        if mode == RouteMode::Saving {
            self.saving.as_deref().unwrap_or(&self.targets)
        } else {
            &self.targets
        }
    }
    pub fn all_targets(&self) -> impl Iterator<Item = &RouteTarget> {
        self.targets.iter().chain(self.saving.iter().flatten())
    }
}
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub version: u32,
    #[serde(default)]
    pub mode: RouteMode,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub connections: BTreeMap<String, Connection>,
    #[serde(default = "unmapped_tiers")]
    pub routes: BTreeMap<String, RouteConfig>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub provider_policies: BTreeMap<ModelProvider, AllowancePolicy>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub routing_profiles: BTreeMap<String, RoutingProfile>,
    /// Set only by `settings_v0::to_engine`: the routes that were aliases in the
    /// 0.3.0 file. While it is set, the 0.3.0 rules for protocols, session
    /// headers and labels stay in force.
    #[serde(skip)]
    pub(crate) v0_aliases: Option<BTreeSet<String>>,
}

/// What a JSON value may be. `settings_shape` checks a file that serde refuses.
pub(crate) enum Shape {
    Word(&'static [&'static str]),
    Text,
    Flag,
    Number,
    /// A `u32`.
    Whole,
    /// Also `null`.
    Optional(&'static Shape),
    Fields(&'static [Field]),
    /// A v2 object with extra fields in addition to the v1 fields.
    ExtendedFields(&'static [Field], &'static [Field]),
    Tagged(&'static str, &'static [(&'static str, Shape)]),
    /// An object with names of the user's own.
    Entries(&'static Shape),
    NamedEntries(&'static [&'static str], &'static Shape),
    List(&'static Shape),
}
pub(crate) struct Field {
    pub name: &'static str,
    pub shape: Shape,
    pub required: bool,
}
pub(crate) const fn required(name: &'static str, shape: Shape) -> Field {
    Field {
        name,
        shape,
        required: true,
    }
}
pub(crate) const fn field(name: &'static str, shape: Shape) -> Field {
    Field {
        name,
        shape,
        required: false,
    }
}

// These describe the types above. `the_shapes_follow_the_types` keeps them in step.
pub(crate) const MODE: Shape =
    Shape::Word(&["default", "pinned", "intelligent", "saving", "spread"]);
pub(crate) const POLICY: Shape = Shape::Fields(&[
    field("five_hour", Shape::Number),
    field("weekly", Shape::Number),
    field("monthly", Shape::Number),
    field("budget", Shape::Number),
    field("intelligent_reserve", Shape::Number),
    field("saving_reserve", Shape::Number),
    field("other", Shape::Optional(&Shape::Number)),
]);
const TARGETS: Shape = Shape::List(&Shape::Fields(&[
    required("connection", Shape::Text),
    required("model", Shape::Text),
    field("effort", Shape::Optional(&Shape::Text)),
    field("weight", Shape::Whole),
    field("reserve", Shape::Optional(&Shape::Number)),
]));
const CONNECTION_FIELDS: &[Field] = &[
    required(
        "provider",
        Shape::Word(&[
            "meridian",
            "chatgpt",
            "ollama-cloud",
            "opencode-go",
            "openrouter",
        ]),
    ),
    field("key_env", Shape::Optional(&Shape::Text)),
    field("quota_group", Shape::Optional(&Shape::Text)),
    field("allow_paid", Shape::Flag),
    field("included_only_confirmed", Shape::Flag),
    field("profile", Shape::Optional(&Shape::Text)),
    field("monthly_budget_usd", Shape::Optional(&Shape::Number)),
];
const ROUTE_FIELDS: &[Field] = &[
    required("targets", TARGETS),
    field("saving", Shape::Optional(&TARGETS)),
    field("mode", Shape::Optional(&MODE)),
    field("policy", POLICY),
    field("allow_paid", Shape::Flag),
];
const BASE_FIELDS: &[Field] = &[required("version", Shape::Whole), field("mode", MODE)];
const SHAPE: Shape = Shape::ExtendedFields(
    BASE_FIELDS,
    &[
        field(
            "connections",
            Shape::Entries(&Shape::Fields(CONNECTION_FIELDS)),
        ),
        field("routes", Shape::Entries(&Shape::Fields(ROUTE_FIELDS))),
    ],
);
const RESERVE_RULE: Shape = Shape::Tagged(
    "kind",
    &[
        (
            "fixed",
            Shape::Fields(&[
                required("kind", Shape::Word(&["fixed"])),
                required("percent", Shape::Number),
            ]),
        ),
        (
            "per_day_remaining",
            Shape::Fields(&[
                required("kind", Shape::Word(&["per_day_remaining"])),
                required("percent_per_day", Shape::Number),
                field("min_percent", Shape::Number),
                field("max_percent", Shape::Number),
            ]),
        ),
    ],
);
const ALLOWANCE: Shape = Shape::Fields(&[
    field(
        "reserves",
        Shape::NamedEntries(ReserveWindow::WORDS, &RESERVE_RULE),
    ),
    field("unknown_quota", Shape::Word(Uncertainty::WORDS)),
    field("stale_quota", Shape::Word(Uncertainty::WORDS)),
]);
const SELECTION: Shape = Shape::Fields(&[
    field("strategy", Shape::Word(Strategy::WORDS)),
    field("reserve_behavior", Shape::Word(ReserveBehavior::WORDS)),
    field("switch_on", Shape::List(&Shape::Word(SwitchTrigger::WORDS))),
]);
const PROFILE_FIELDS: &[Field] = &[
    field("preset", Shape::Word(Preset::WORDS)),
    field("selection", SELECTION),
    field(
        "provider_overrides",
        Shape::NamedEntries(ModelProvider::WORDS, &ALLOWANCE),
    ),
    field("connection_overrides", Shape::Entries(&ALLOWANCE)),
];
const SHAPE_V2: Shape = Shape::ExtendedFields(
    BASE_FIELDS,
    &[
        field(
            "connections",
            Shape::Entries(&Shape::ExtendedFields(
                CONNECTION_FIELDS,
                &[
                    field("model_provider", Shape::Word(ModelProvider::WORDS)),
                    field("quota_policy", ALLOWANCE),
                ],
            )),
        ),
        field(
            "routes",
            Shape::Entries(&Shape::ExtendedFields(
                ROUTE_FIELDS,
                &[
                    field("routing_profile", Shape::Text),
                    field("preset", Shape::Word(Preset::WORDS)),
                    field("selection", SELECTION),
                    field(
                        "provider_overrides",
                        Shape::NamedEntries(ModelProvider::WORDS, &ALLOWANCE),
                    ),
                    field("connection_overrides", Shape::Entries(&ALLOWANCE)),
                ],
            )),
        ),
        field(
            "provider_policies",
            Shape::NamedEntries(ModelProvider::WORDS, &ALLOWANCE),
        ),
        field(
            "routing_profiles",
            Shape::Entries(&Shape::Fields(PROFILE_FIELDS)),
        ),
    ],
);

fn unmapped_tiers() -> BTreeMap<String, RouteConfig> {
    TIERS
        .iter()
        .map(|(name, _)| ((*name).into(), RouteConfig::default()))
        .collect()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: 1,
            mode: RouteMode::Default,
            connections: BTreeMap::new(),
            routes: unmapped_tiers(),
            provider_policies: BTreeMap::new(),
            routing_profiles: BTreeMap::new(),
            v0_aliases: None,
        }
    }
}

pub fn path() -> io::Result<PathBuf> {
    let dir = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .ok_or_else(|| io::Error::other("Set HOME or XDG_CONFIG_HOME"))?;
    Ok(dir.join("rproxy/settings.json"))
}

pub(crate) fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// Letters, digits, dot, hyphen and underscore: safe in URLs, headers and configs.
pub(crate) fn safe_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
}
pub(crate) fn valid_key_env(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .enumerate()
            .all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
}
pub(crate) fn valid_model(model: &str) -> bool {
    !model.is_empty() && model.len() <= 256 && model.bytes().all(|b| b.is_ascii_graphic())
}
pub(crate) fn percentage(value: f64) -> bool {
    (0.0..=100.0).contains(&value)
}

/// Whether Meridian serves this model from a ChatGPT seat instead of a Claude profile.
pub fn is_gpt(model: &str) -> bool {
    ["gpt-", "chatgpt-", "codex"]
        .iter()
        .any(|prefix| model.starts_with(prefix))
        || model
            .strip_prefix('o')
            .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit()))
}

/// ChatGPT models speak only the Responses API, whichever connection serves them.
pub fn responses_only(connection: &Connection, model: &str) -> bool {
    match connection.provider {
        ConnectionProvider::Chatgpt => true,
        ConnectionProvider::Meridian => is_gpt(model),
        ConnectionProvider::Ollama
        | ConnectionProvider::OpencodeGo
        | ConnectionProvider::Openrouter => false,
    }
}

impl Settings {
    /// The route a model name stands for. `ultra` is a hidden name for `genius`.
    pub fn resolve(&self, name: &str) -> Option<(&str, &RouteConfig)> {
        let find = |name: &str| {
            self.routes
                .get_key_value(name)
                .map(|(name, route)| (name.as_str(), route))
        };
        find(name).or_else(|| {
            (name == "ultra" && self.v0_aliases.is_none())
                .then(|| find("genius"))
                .flatten()
        })
    }
    /// The names clients may select.
    pub fn mapped(&self) -> impl Iterator<Item = &str> {
        self.routes
            .iter()
            .filter(|(_, route)| !route.targets.is_empty())
            .map(|(name, _)| name.as_str())
    }
    /// Whether the name is an alias from a 0.3.0 file.
    pub fn is_v0_alias(&self, name: &str) -> bool {
        self.v0_aliases
            .as_ref()
            .is_some_and(|names| names.contains(name))
    }
    /// Whether every target of the route speaks Messages.
    pub fn speaks_messages(&self, name: &str) -> bool {
        let Some((_, route)) = self.resolve(name) else {
            return false;
        };
        let mut targets = route.all_targets().filter_map(|target| {
            let connection = self.connections.get(&target.connection)?;
            Some((connection, target.model.as_str()))
        });
        if self.v0_aliases.is_some() {
            // In 0.3.0 mixed providers always meant Responses.
            let mut providers = targets.map(|(connection, _)| connection.provider);
            return providers.next().is_some_and(|first| {
                first != ConnectionProvider::Chatgpt && providers.all(|p| p == first)
            });
        }
        !route.targets.is_empty() && targets.all(|(c, model)| !responses_only(c, model))
    }
    /// The PROVIDER/MODEL form of a target. A profile or an effort has none.
    pub fn shorthand(&self, target: &RouteTarget) -> Option<Target> {
        let connection = self.connections.get(&target.connection)?;
        if connection.profile.is_some() || target.effort.is_some() {
            return None;
        }
        let provider = match connection.provider {
            ConnectionProvider::Meridian => Provider::Meridian,
            ConnectionProvider::Chatgpt => Provider::Chatgpt,
            _ => return None,
        };
        Some(Target {
            provider,
            model: target.model.clone(),
        })
    }
    /// The first two targets of a route, for the commands that edit only those.
    pub fn pair(&self, name: &str) -> io::Result<[Option<RouteTarget>; 2]> {
        let targets = self
            .routes
            .get(name)
            .map_or(&[][..], |route| route.targets.as_slice());
        if targets.len() > 2 {
            return Err(invalid(format!(
                "routes.{name} has {} targets. This command edits routes with at most two. Use rproxy route target add, remove or move instead.",
                targets.len()
            )));
        }
        Ok([targets.first().cloned(), targets.get(1).cloned()])
    }
    /// Read PROVIDER/MODEL or CONNECTION/MODEL. The name of a connection wins.
    pub fn parse_target(&self, input: &str) -> io::Result<TargetEdit> {
        match input.split_once('/') {
            Some((name, model)) if self.connections.contains_key(name) => {
                Ok(TargetEdit::Connection {
                    name: name.into(),
                    model: model.into(),
                })
            }
            _ => Target::parse(input).map(TargetEdit::Provider),
        }
    }
    /// Replace the first two targets. `None` keeps a target and `Some(None)`
    /// clears it. Nothing changes on an error.
    pub fn edit_pair(
        &mut self,
        name: &str,
        edits: [Option<Option<TargetEdit>>; 2],
    ) -> io::Result<()> {
        let mut candidate = self.clone();
        let mut pair = self.pair(name)?;
        for (slot, edit) in pair.iter_mut().zip(edits) {
            let Some(edit) = edit else { continue };
            let new = edit.map(|edit| match edit {
                TargetEdit::Connection { name, model } => RouteTarget::new(name, model),
                TargetEdit::Provider(Target { provider, model }) => {
                    let connections = &mut candidate.connections;
                    // Another connection can be another account.
                    let current = slot.as_ref().map(|old| &old.connection).filter(|name| {
                        connections
                            .get(*name)
                            .is_some_and(|c| c.provider == provider.into())
                    });
                    let connection = match current {
                        Some(name) => name.clone(),
                        None => plain_connection(connections, provider),
                    };
                    RouteTarget::new(connection, model)
                }
            });
            // Naming the current target again keeps its other fields.
            if let (Some(old), Some(new)) = (&*slot, &new)
                && (&old.connection, &old.model) == (&new.connection, &new.model)
            {
                continue;
            }
            *slot = new;
        }
        if pair[0].is_none() && pair[1].is_some() {
            return Err(invalid(format!(
                "{}: fallback requires a primary",
                shown(name)
            )));
        }
        candidate.routes.entry(name.into()).or_default().targets =
            pair.into_iter().flatten().collect();
        candidate.validate()?;
        *self = candidate;
        Ok(())
    }
    pub fn add_missing_tiers(&mut self) -> Vec<(&'static str, bool)> {
        TIERS
            .into_iter()
            .map(|(name, _)| {
                let added = !self.routes.contains_key(name);
                self.routes.entry(name.into()).or_default();
                (name, added)
            })
            .collect()
    }
    pub fn effective_mode(&self, route: &str, session: Option<RouteMode>) -> RouteMode {
        session
            .or_else(|| self.routes.get(route).and_then(|r| r.mode))
            .unwrap_or(self.mode)
    }
    pub fn validate_policy_selection(path: &str, selection: &SelectionPatch) -> io::Result<()> {
        if let Some(triggers) = &selection.switch_on {
            let mut seen = BTreeSet::new();
            for (index, trigger) in triggers.iter().enumerate() {
                if !seen.insert(trigger) {
                    return Err(invalid(format!(
                        "{path}.switch_on[{index}]: duplicate trigger"
                    )));
                }
            }
        }
        Ok(())
    }

    fn validate_overrides(
        &self,
        path: &str,
        providers: &BTreeMap<ModelProvider, AllowancePolicy>,
        connections: &BTreeMap<String, AllowancePolicy>,
    ) -> io::Result<()> {
        for (provider, policy) in providers {
            policy.validate(&format!("{path}.provider_overrides.{}", provider.as_str()))?;
        }
        for (name, policy) in connections {
            check_name(&format!("{path}.connection_overrides"), name)?;
            let path = format!("{path}.connection_overrides.{name}");
            if !self.connections.contains_key(name) {
                return Err(invalid(format!("{path}: unknown connection")));
            }
            policy.validate(&path)?;
        }
        Ok(())
    }

    /// Every error starts with the JSON path of the value to correct.
    pub fn validate(&self) -> io::Result<()> {
        for (provider, policy) in &self.provider_policies {
            policy.validate(&format!("provider_policies.{}", provider.as_str()))?;
        }
        for (name, connection) in &self.connections {
            check_name("connections", name)?;
            connection.check().map_err(|(field, problem)| {
                invalid(format!("connections.{name}.{field}: {problem}"))
            })?;
            connection
                .quota_policy
                .validate(&format!("connections.{name}.quota_policy"))?;
        }
        for (name, profile) in &self.routing_profiles {
            check_name("routing_profiles", name)?;
            let path = format!("routing_profiles.{name}");
            Self::validate_policy_selection(&format!("{path}.selection"), &profile.selection)?;
            self.validate_overrides(
                &path,
                &profile.provider_overrides,
                &profile.connection_overrides,
            )?;
        }
        for (name, route) in &self.routes {
            check_name("routes", name)?;
            let path = format!("routes.{name}");
            if let Some(profile) = &route.routing_profile {
                let field = format!("{path}.routing_profile");
                check_name(&field, profile)?;
                if !self.routing_profiles.contains_key(profile) {
                    return Err(invalid(format!("{field}: unknown routing profile")));
                }
            }
            Self::validate_policy_selection(&format!("{path}.selection"), &route.selection)?;
            self.validate_overrides(
                &path,
                &route.provider_overrides,
                &route.connection_overrides,
            )?;
            if route.targets.is_empty() && !TIERS.iter().any(|(tier, _)| tier == name) {
                return Err(invalid(format!(
                    "{path}.targets: a custom route needs at least one target"
                )));
            }
            if route.targets.len() > 1 && route.mode.unwrap_or(self.mode) == RouteMode::Pinned {
                return Err(invalid(if route.mode.is_some() {
                    format!("{path}.mode: pinned needs exactly one target")
                } else {
                    format!("{path}.targets: mode pinned needs exactly one target")
                }));
            }
            if let Some(saving) = &route.saving
                && (saving.is_empty() || route.targets.is_empty())
            {
                return Err(invalid(format!(
                    "{path}.saving: needs at least one target here and in targets"
                )));
            }
            for (field, value) in route.policy.fields() {
                if value.is_some_and(|v| !percentage(v)) {
                    return Err(invalid(format!(
                        "{path}.policy.{field}: must be from 0 to 100"
                    )));
                }
            }
            self.check_targets(&format!("{path}.targets"), &route.targets)?;
            if let Some(saving) = &route.saving {
                self.check_targets(&format!("{path}.saving"), saving)?;
            }
        }
        Ok(())
    }
    fn check_targets(&self, path: &str, targets: &[RouteTarget]) -> io::Result<()> {
        for (i, target) in targets.iter().enumerate() {
            let fail = |field: &str, problem: String| {
                Err(invalid(format!("{path}[{i}]{field}: {problem}")))
            };
            let Some(connection) = self.connections.get(&target.connection) else {
                return fail(".connection", "unknown connection".into());
            };
            if !valid_model(&target.model) {
                return fail(".model", "expected a model ID without spaces".into());
            }
            if connection
                .model_provider
                .is_some_and(|provider| provider != connection.logical_provider(&target.model))
            {
                return fail(
                    ".model",
                    "does not match the connection's model provider".into(),
                );
            }
            if target.model == "auto" && connection.provider == ConnectionProvider::Chatgpt {
                return fail(".model", "auto works only on meridian".into());
            }
            if target
                .effort
                .as_ref()
                .is_some_and(|e| e.is_empty() || !e.bytes().all(|b| b.is_ascii_graphic()))
            {
                return fail(".effort", "expected a word such as high".into());
            }
            if !(1..=100).contains(&target.weight) {
                return fail(".weight", "must be from 1 to 100".into());
            }
            if target.reserve.is_some_and(|r| !percentage(r)) {
                return fail(".reserve", "must be from 0 to 100".into());
            }
            if let Some(first) = targets[..i].iter().position(|other| {
                (&other.connection, &other.model, &other.effort)
                    == (&target.connection, &target.model, &target.effort)
            }) {
                let list = path.rsplit('.').next().unwrap_or(path);
                return fail("", format!("duplicate of {list}[{first}]"));
            }
        }
        Ok(())
    }
}

fn check_name(path: &str, name: &str) -> io::Result<()> {
    if !safe_name(name) {
        return Err(invalid(format!(
            "{path}: invalid name; use letters, digits, dot, hyphen or underscore"
        )));
    }
    if looks_like_key(name) {
        return Err(invalid(format!(
            "{path}: a name looks like an API key; choose another name"
        )));
    }
    Ok(())
}

const LIKE_KEY: &str = "looks like an API key; choose another name";
const LIKE_KEY_ENV: &str =
    "looks like an API key; put the key in an environment variable and its name here";

impl Connection {
    /// The first invalid field and what is wrong with it.
    fn check(&self) -> Result<(), (&'static str, &'static str)> {
        use ConnectionProvider::{Chatgpt, Meridian, Openrouter};
        if let Some(model_provider) = self.model_provider {
            let matches = if self.provider == Meridian {
                matches!(
                    model_provider,
                    ModelProvider::Claude | ModelProvider::Chatgpt
                )
            } else {
                model_provider == self.logical_provider("")
            };
            if !matches {
                return Err((
                    "model_provider",
                    "does not match the connection's transport",
                ));
            }
        }
        if let Some(name) = &self.key_env {
            if matches!(self.provider, Meridian | Chatgpt) {
                return Err(("key_env", "only cloud connections read a key"));
            }
            if looks_like_key(name) {
                return Err(("key_env", LIKE_KEY_ENV));
            }
            if !valid_key_env(name) {
                return Err(("key_env", "expected an environment variable name"));
            }
        }
        if let Some(profile) = &self.profile {
            if self.provider != Meridian {
                return Err(("profile", "only meridian connections have a profile"));
            }
            if looks_like_key(profile) {
                return Err(("profile", LIKE_KEY));
            }
            if !safe_name(profile) {
                return Err(("profile", "expected a profile name"));
            }
        }
        if let Some(group) = &self.quota_group {
            if looks_like_key(group) {
                return Err(("quota_group", LIKE_KEY));
            }
            if !safe_name(group) {
                return Err(("quota_group", "expected a group name"));
            }
        }
        if let Some(budget) = self.monthly_budget_usd {
            if self.provider != Openrouter {
                return Err((
                    "monthly_budget_usd",
                    "only openrouter connections have a budget",
                ));
            }
            if !budget.is_finite() || budget <= 0.0 {
                return Err(("monthly_budget_usd", "must be greater than 0"));
            }
        }
        Ok(())
    }
}

/// Settings from a file, and the 0.3.0 file they came from if it is one. No error
/// repeats a value from the file.
fn parse(data: &[u8]) -> io::Result<(Settings, Option<settings_v0::Settings>)> {
    let file = settings_shape::value(data)?;
    // `null` counts as no version, as it does for serde.
    let Some(version) = file.get("version").filter(|version| !version.is_null()) else {
        let old = settings_v0::parse(data)?;
        return Ok((settings_v0::to_engine(&old), Some(old)));
    };
    let settings: Settings = match version.as_u64() {
        Some(1) => {
            // Let serde report duplicate fields from the original bytes before
            // the diagnostic shape sees only their last value.
            let settings = settings_shape::read_shaped(data, &SHAPE, &file)?;
            // The shared types also know v2 fields, which are forbidden in v1.
            if let Some(problem) = SHAPE.problem("", &file) {
                return Err(invalid(problem));
            }
            settings
        }
        Some(2) => {
            settings_shape::reject_duplicate_keys(data)?;
            if let Some(problem) = SHAPE_V2.problem("", &file) {
                return Err(invalid(problem));
            }
            serde_json::from_value(file).map_err(|_| invalid("invalid version 2 settings"))?
        }
        Some(newer) if newer > 2 => {
            return Err(invalid(
                "This file was written by a newer rproxy. Upgrade rproxy to read it.",
            ));
        }
        _ => return Err(invalid("version: expected 1 or 2")),
    };
    settings.validate()?;
    Ok((settings, None))
}

fn read_optional(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Compare and replace while holding a per-file lock shared by rproxy writers.
// Keep the temporary file on the same filesystem for atomic publication.
pub fn replace_if_unchanged(path: &Path, expected: Option<&[u8]>, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("Missing parent directory"))?;
    fs::create_dir_all(parent)?;
    let base = path.file_name().unwrap_or_default().to_string_lossy();
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(parent.join(format!(".{base}.rproxy-lock")))?;
    lock.lock()?;
    if read_optional(path)?.as_deref() != expected {
        return Err(io::Error::other(
            "File changed since it was read. Reopen it and try again.",
        ));
    }
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    if let Ok(meta) = path.metadata() {
        temp.as_file().set_permissions(meta.permissions())?;
    }
    temp.write_all(bytes)?;
    temp.as_file().sync_all()?;
    temp.persist(path)?;
    File::open(parent)?.sync_all()
}

pub struct Snapshot {
    pub settings: Settings,
    /// The file as read, if it is in the 0.3.0 format.
    pub legacy: Option<settings_v0::Settings>,
    bytes: Option<Vec<u8>>,
    path: PathBuf,
}

impl Snapshot {
    pub fn read(path: PathBuf) -> io::Result<Self> {
        let bytes = read_optional(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let (settings, legacy) = match &bytes {
            Some(data) => parse(data).map_err(|e| invalid(format!("{}: {e}", path.display())))?,
            None => (Settings::default(), None),
        };
        Ok(Self {
            path,
            settings,
            legacy,
            bytes,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The file as read. `None` if there was none.
    pub fn bytes(&self) -> Option<&[u8]> {
        self.bytes.as_deref()
    }

    /// Whether the file still is what was read. `save` checks this again.
    pub fn unchanged(&self) -> io::Result<bool> {
        Ok(read_optional(&self.path)?.as_deref() == self.bytes())
    }

    /// Fails for a 0.3.0 file, which only the migration may replace.
    pub fn check_writable(&self) -> io::Result<()> {
        if self.legacy.is_none() {
            return Ok(());
        }
        Err(invalid(format!(
            "{} is in the 0.3.0 format. Run rproxy settings migrate, then try again.",
            self.path.display()
        )))
    }

    pub fn save(&self) -> io::Result<()> {
        self.check_writable()?;
        self.settings.validate()?;
        let mut bytes = serde_json::to_vec_pretty(&self.settings)?;
        if self.settings.version == 1
            && let Some(problem) = SHAPE.problem("", &settings_shape::value(&bytes)?)
        {
            return Err(invalid(problem));
        }
        bytes.push(b'\n');
        replace_if_unchanged(&self.path, self.bytes(), &bytes)
    }
}

pub fn load() -> io::Result<Settings> {
    Ok(Snapshot::read(path()?)?.settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn read(value: Value) -> io::Result<Settings> {
        Ok(parse(&serde_json::to_vec(&value).unwrap())?.0)
    }
    fn target(provider: Provider, model: &str) -> Option<Target> {
        Some(Target {
            provider,
            model: model.into(),
        })
    }
    fn edit(provider: Provider, model: &str) -> Option<TargetEdit> {
        target(provider, model).map(Into::into)
    }

    #[test]
    fn fresh_settings_have_four_unmapped_tiers() {
        let value = serde_json::to_value(Settings::default()).unwrap();
        assert_eq!(value["version"], 1);
        let routes = value["routes"].as_object().unwrap();
        assert_eq!(routes.len(), 4);
        for name in ["genius", "smart", "responsive", "efficient"] {
            assert_eq!(routes[name], json!({"targets": []}));
        }
        assert_eq!(Settings::default().mapped().count(), 0);
        assert_eq!(read(value).unwrap(), Settings::default());
        assert_eq!(read(json!({"version": 1})).unwrap(), Settings::default());
        assert!(
            read(json!({"version": 1, "routes": {}}))
                .unwrap()
                .routes
                .is_empty()
        );
    }

    #[test]
    fn newer_version_is_explained() {
        // Fields this version does not know must not hide the reason.
        for file in [json!({"version": 3}), json!({"version": 3, "future": true})] {
            assert_eq!(
                read(file).unwrap_err().to_string(),
                "This file was written by a newer rproxy. Upgrade rproxy to read it."
            );
        }
        for version in [json!(0), json!("1"), json!(1.5)] {
            let error = read(json!({"version": version})).unwrap_err().to_string();
            assert_eq!(error, "version: expected 1 or 2");
        }
    }

    #[test]
    fn version_two_round_trips_policy_scopes_with_original_routes() {
        let config = json!({
            "version": 2,
            "mode": "intelligent",
            "provider_policies": {"claude": {"reserves": {
                "weekly": {"kind": "per_day_remaining", "percent_per_day": 10, "max_percent": 60}
            }}},
            "connections": {
                "claude-work": {"provider": "meridian", "model_provider": "claude", "profile": "personal",
                    "quota_policy": {"stale_quota": "exclude"}},
                "gpt-seat": {"provider": "meridian", "model_provider": "chatgpt", "profile": "coding"}
            },
            "routing_profiles": {"mixed": {
                "preset": "pace_allowance",
                "provider_overrides": {"chatgpt": {"unknown_quota": "fallback_only"}}
            }},
            "routes": {"smart": {
                "routing_profile": "mixed",
                "selection": {"switch_on": []},
                "connection_overrides": {"claude-work": {"reserves": {"weekly": {"kind": "fixed", "percent": 0}}}},
                "targets": [{"connection": "claude-work", "model": "claude-opus-5-5", "effort": "high"},
                    {"connection": "gpt-seat", "model": "gpt-6.2-sol", "effort": "medium"}]
            }}
        });
        let saved = read(config.clone()).unwrap();
        assert_eq!(saved.routes["smart"].selection.switch_on, Some(vec![]));
        let encoded = serde_json::to_value(&saved).unwrap();
        assert_eq!(read(encoded).unwrap(), saved);

        let mut old = config.clone();
        old["version"] = json!(1);
        assert!(read(old).unwrap_err().to_string().contains("unknown field"));
    }

    #[test]
    fn version_two_rejects_bad_policy_values_and_redacts_duplicates() {
        for (file, path) in [
            (
                json!({"version": 2, "routes": {"smart": {"targets": [], "routing_profile": "missing"}}}),
                "routes.smart.routing_profile: unknown routing profile",
            ),
            (
                json!({"version": 2, "routing_profiles": {"mixed": {
                    "selection": {"switch_on": ["rate_limited", "rate_limited"]}
                }}}),
                "routing_profiles.mixed.selection.switch_on[1]: duplicate trigger",
            ),
            (
                json!({"version": 2, "provider_policies": {"private": {}}}),
                "provider_policies.private: unknown key",
            ),
            (
                json!({"version": 2, "provider_policies": {"claude": {
                    "reserves": {"weekly": {"kind": "per_day_remaining", "percent_per_day": 10,
                        "min_percent": 70, "max_percent": 50}}
                }}}),
                "provider_policies.claude.reserves.weekly.min_percent: must not exceed max_percent",
            ),
            (
                json!({"version": 2, "connections": {"chatgpt": {"provider": "chatgpt", "model_provider": "claude"}}}),
                "connections.chatgpt.model_provider: does not match the connection's transport",
            ),
            (
                json!({"version": 2, "connections": {"claude": {"provider": "meridian", "model_provider": "claude"}},
                "routes": {"smart": {"targets": [{"connection": "claude", "model": "gpt-6.2-sol"}]}}}),
                "routes.smart.targets[0].model: does not match the connection's model provider",
            ),
        ] {
            let error = read(file).unwrap_err().to_string();
            assert!(error.contains(path), "{error}");
        }

        let error = parse(
            br#"{"version":2,"routing_profiles":{
            "sk-SYNTHETIC":{},"sk-SYNTHETIC":{}
        }}"#,
        )
        .unwrap_err()
        .to_string();
        assert!(
            error.contains("routing_profiles.(name not shown): duplicate key"),
            "{error}"
        );
        assert!(!error.contains("SYNTHETIC"));
    }

    #[test]
    fn errors_name_the_json_path() {
        let opus = json!({"connection": "claude", "model": "opus"});
        let haiku = json!({"connection": "claude", "model": "haiku"});
        let genius = |targets: Value| {
            json!({"version": 1, "connections": {"claude": {"provider": "meridian"}},
                   "routes": {"genius": {"targets": targets}}})
        };
        let with = |extra: Value| {
            let mut second = json!({"connection": "claude", "model": "sonnet"});
            second
                .as_object_mut()
                .unwrap()
                .extend(extra.as_object().unwrap().clone());
            genius(json!([opus, second]))
        };
        let connection = |value: Value| json!({"version": 1, "connections": {"c": value}});
        for (file, expected) in [
            (
                with(json!({"connection": "router"})),
                "routes.genius.targets[1].connection: unknown connection",
            ),
            (
                genius(json!([opus, opus])),
                "routes.genius.targets[1]: duplicate of targets[0]",
            ),
            (
                json!({"version": 1, "connections": {"claude": {"provider": "meridian"}},
                       "routes": {"smart": {"targets": [opus], "saving": [opus, opus]}}}),
                "routes.smart.saving[1]: duplicate of saving[0]",
            ),
            (
                with(json!({"weight": 0})),
                "routes.genius.targets[1].weight: must be from 1 to 100",
            ),
            (
                with(json!({"weight": 101})),
                "routes.genius.targets[1].weight: must be from 1 to 100",
            ),
            (
                with(json!({"reserve": 101})),
                "routes.genius.targets[1].reserve: must be from 0 to 100",
            ),
            (
                with(json!({"model": ""})),
                "routes.genius.targets[1].model: expected a model ID without spaces",
            ),
            (
                connection(json!({"provider": "openrouter", "monthly_budget_usd": 0})),
                "connections.c.monthly_budget_usd: must be greater than 0",
            ),
            (
                connection(json!({"provider": "ollama-cloud", "monthly_budget_usd": 5})),
                "connections.c.monthly_budget_usd: only openrouter connections have a budget",
            ),
            (
                json!({"version": 1, "routes": {"custom": {"targets": []}}}),
                "routes.custom.targets: a custom route needs at least one target",
            ),
            (
                json!({"version": 1, "routes": {"smart": {"targets": [], "policy": {"weekly": 101}}}}),
                "routes.smart.policy.weekly: must be from 0 to 100",
            ),
            (
                json!({"version": 1, "connections": {"claude": {"provider": "meridian"}},
                       "routes": {"smart": {"mode": "pinned", "targets": [opus, haiku]}}}),
                "routes.smart.mode: pinned needs exactly one target",
            ),
            (
                json!({"version": 1, "mode": "pinned",
                       "connections": {"claude": {"provider": "meridian"}},
                       "routes": {"smart": {"targets": [opus, haiku]}}}),
                "routes.smart.targets: mode pinned needs exactly one target",
            ),
        ] {
            assert_eq!(read(file).unwrap_err().to_string(), expected);
        }
        // Misspelled fields and wrong types name the entry they are in.
        for (file, expected) in [
            (
                json!({"version": 1, "mode": "fast"}),
                "mode: expected one of default, pinned, intelligent, saving, spread; found a different word",
            ),
            (
                json!({"version": 1, "mode": 3}),
                "mode: expected one of default, pinned, intelligent, saving, spread; found a number",
            ),
            (
                json!({"version": 1, "connections": []}),
                "connections: expected an object, found an array",
            ),
            (
                json!({"version": 1, "routes": null}),
                "routes: expected an object, found null",
            ),
            (
                with(json!({"wieght": 2})),
                "routes.genius.targets[1]: unknown field `wieght`",
            ),
            (
                with(json!({"weight": "2"})),
                "routes.genius.targets[1].weight: expected a whole number, found a string",
            ),
            (
                with(json!({"weight": -1})),
                "routes.genius.targets[1].weight: expected a whole number, found another number",
            ),
            (
                with(json!({"weight": 2.5})),
                "routes.genius.targets[1].weight: expected a whole number, found another number",
            ),
            (
                json!({"version": 1, "routes": {"smart": {"targets": [], "policy": {"weekly": "5"}}}}),
                "routes.smart.policy.weekly: expected a number, found a string",
            ),
            (
                json!({"version": 1, "routes": {"smart": {"mode": "default"}}}),
                "routes.smart: missing field `targets`",
            ),
            (
                connection(json!({"provider": "meridian", "allow_paid": null})),
                "connections.c.allow_paid: expected true or false, found null",
            ),
            (
                connection(json!({"provider": "claude"})),
                "connections.c.provider: expected one of meridian, chatgpt, ollama-cloud, opencode-go, openrouter; found a different word",
            ),
            (
                json!({"version": 1, "routes": {"smart": {"preferred": []}}}),
                "routes.smart: unknown field `preferred`",
            ),
            (
                json!({"version": 1, "aliases": {}}),
                "unknown field `aliases`",
            ),
        ] {
            let error = read(file).unwrap_err().to_string();
            assert!(error.starts_with(expected), "{error}");
        }
    }

    /// Every field a type writes is in its shape, and the shape fits what the type reads.
    #[test]
    fn the_shapes_follow_the_types() {
        let target =
            json!({"connection": "c", "model": "m", "effort": "high", "weight": 2, "reserve": 1});
        for mode in ["default", "pinned", "intelligent", "saving", "spread"] {
            for provider in [
                "meridian",
                "chatgpt",
                "ollama-cloud",
                "opencode-go",
                "openrouter",
            ] {
                let file = json!({"version": 1, "mode": mode,
                    "connections": {"c": {"provider": provider, "key_env": "K", "quota_group": "g",
                        "allow_paid": true, "included_only_confirmed": true, "profile": "p",
                        "monthly_budget_usd": 1}},
                    "routes": {"r": {"targets": [target], "saving": [target], "mode": mode,
                        "policy": {"other": 3, "weekly": 2.5, "five_hour": 1}, "allow_paid": true}}});
                let settings: Settings = serde_json::from_value(file.clone()).unwrap();
                assert_eq!(SHAPE.problem("", &file), None);
                let written = serde_json::to_value(&settings).unwrap();
                assert_eq!(SHAPE.problem("", &written), None);
                for (list, name) in [("connections", "c"), ("routes", "r")] {
                    let count = |file: &Value| file[list][name].as_object().unwrap().len();
                    assert_eq!(count(&written), count(&file));
                }
            }
        }
        let policy = serde_json::to_value(PolicyValues::default()).unwrap();
        assert_eq!(POLICY.problem("", &policy), None);
    }

    #[test]
    fn messages_support() {
        let speaks = |targets: Value| {
            read(json!({"version": 1, "connections": {
                "claude": {"provider": "meridian"}, "gpt": {"provider": "chatgpt"},
                "router": {"provider": "openrouter"}, "cloud": {"provider": "ollama-cloud"},
                "go": {"provider": "opencode-go"},
            }, "routes": {"genius": {"targets": targets}}}))
            .unwrap()
            .speaks_messages("genius")
        };
        let on = |connection: &str, model: &str| json!({"connection": connection, "model": model});
        assert!(speaks(json!([
            on("claude", "opus"),
            on("router", "vendor/gpt-9")
        ])));
        assert!(speaks(json!([on("cloud", "gpt-oss"), on("go", "m")])));
        assert!(!speaks(json!([])));
        assert!(!speaks(json!([on("claude", "opus"), on("gpt", "m")])));
        for model in [
            "gpt-6",
            "chatgpt-latest",
            "codex",
            "codex-mini",
            "o3",
            "o4-mini",
        ] {
            assert!(!speaks(json!([on("claude", model)])), "{model}");
        }
        for model in ["opus", "claude-opus-5", "auto"] {
            assert!(speaks(json!([on("claude", model)])), "{model}");
        }
    }

    #[test]
    fn ultra_is_a_hidden_name_for_genius() {
        let mut settings = Settings::default();
        settings
            .edit_pair("genius", [Some(edit(Provider::Meridian, "opus")), None])
            .unwrap();
        assert_eq!(settings.resolve("ultra").unwrap().0, "genius");
        assert!(settings.speaks_messages("ultra"));
        assert_eq!(settings.mapped().collect::<Vec<_>>(), ["genius"]);
        settings
            .edit_pair("ultra", [Some(edit(Provider::Chatgpt, "gpt")), None])
            .unwrap();
        assert_eq!(settings.resolve("ultra").unwrap().0, "ultra");
        assert!(settings.resolve("other").is_none());
    }

    #[test]
    fn edits_keep_the_account_of_a_route() {
        let file = json!({"version": 1, "connections": {
            "meridian": {"provider": "meridian", "profile": "work"},
            "home": {"provider": "meridian", "profile": "home"},
            "cloud": {"provider": "ollama-cloud"}},
        "routes": {
            "genius": {"targets": [
                {"connection": "meridian", "model": "opus", "weight": 3, "effort": "high"}]},
            "smart": {"targets": [
                {"connection": "home", "model": "opus", "reserve": 9, "effort": "high"}]},
        }});
        let provider = |model: &str| target(Provider::Meridian, model).unwrap();
        // Typed text, and a provider and model from a menu.
        for (route, typed, connection, model) in [
            ("genius", "meridian/opus", "meridian", "opus"),
            ("genius", "meridian/sonnet", "meridian", "sonnet"),
            ("genius", "home/opus", "home", "opus"),
            ("genius", "cloud/opus", "cloud", "opus"),
            ("smart", "home/opus", "home", "opus"),
            ("smart", "meridian/opus", "meridian", "opus"),
            ("genius", "", "meridian", "sonnet"),
            ("smart", "", "home", "opus"),
            ("smart", "", "home", "sonnet"),
        ] {
            let mut settings = read(file.clone()).unwrap();
            let old = settings.routes[route].targets[0].clone();
            let before = settings.connections.clone();
            let edit = if typed.is_empty() {
                provider(model).into()
            } else {
                settings.parse_target(typed).unwrap()
            };
            settings.edit_pair(route, [Some(Some(edit)), None]).unwrap();
            let same = old.connection == connection && old.model == model;
            let expected = if same {
                old
            } else {
                RouteTarget::new(connection, model)
            };
            assert_eq!(
                settings.routes[route].targets,
                [expected],
                "{route} {typed}"
            );
            assert_eq!(settings.connections, before);
        }
        // Without a connection of that name, the provider keeps the route's one.
        let mut settings = read(json!({"version": 1,
            "connections": {"office": {"provider": "meridian", "profile": "work"}},
            "routes": {"genius": {"targets": [{"connection": "office", "model": "opus"}]}}}))
        .unwrap();
        let edit = settings.parse_target("meridian/sonnet").unwrap();
        settings
            .edit_pair("genius", [Some(Some(edit)), None])
            .unwrap();
        assert_eq!(
            settings.routes["genius"].targets,
            [RouteTarget::new("office", "sonnet")]
        );
        assert!(settings.parse_target("wrok/opus").is_err());
        assert!(settings.parse_target("opus").is_err());
    }

    #[test]
    fn pair_edits_are_atomic_and_keep_the_rest_of_the_route() {
        let mut settings = read(json!({"version": 1,
        "connections": {"meridian": {"provider": "meridian", "profile": "work"},
                        "cloud": {"provider": "ollama-cloud"}},
        "routes": {
            "genius": {"mode": "spread", "targets": [
                {"connection": "cloud", "model": "m", "weight": 3, "effort": "high"}]},
            "three": {"targets": [
                {"connection": "cloud", "model": "a"}, {"connection": "cloud", "model": "b"},
                {"connection": "cloud", "model": "c"}]},
        }}))
        .unwrap();
        let first = settings.routes["genius"].targets[0].clone();
        settings
            .edit_pair("genius", [None, Some(edit(Provider::Meridian, "opus"))])
            .unwrap();
        let genius = &settings.routes["genius"];
        assert_eq!(genius.mode, Some(RouteMode::Spread));
        // A connection with a profile is a different account from plain meridian.
        assert_eq!(
            genius.targets,
            [first.clone(), RouteTarget::new("meridian-2", "opus")]
        );
        settings.routes.get_mut("genius").unwrap().targets[1].weight = 5;
        settings
            .edit_pair("genius", [None, Some(edit(Provider::Meridian, "opus"))])
            .unwrap();
        assert_eq!(settings.routes["genius"].targets[1].weight, 5);

        let before = settings.clone();
        for (name, edits) in [
            ("genius", [Some(None), None]),
            ("bad name", [Some(edit(Provider::Meridian, "opus")), None]),
            ("new", [None, Some(None)]),
            ("new", [None, Some(edit(Provider::Meridian, "opus"))]),
            ("genius", [Some(edit(Provider::Meridian, "opus")), None]),
            ("genius", [Some(edit(Provider::Chatgpt, "auto")), None]),
        ] {
            assert!(settings.edit_pair(name, edits).is_err(), "{name}");
        }
        let error = settings.edit_pair("three", [None, Some(None)]).unwrap_err();
        assert!(error.to_string().contains("3 targets"), "{error}");
        assert_eq!(settings, before);

        settings.edit_pair("genius", [None, Some(None)]).unwrap();
        assert_eq!(settings.routes["genius"].targets, [first]);
        settings.edit_pair("genius", [Some(None), None]).unwrap();
        assert!(settings.routes["genius"].targets.is_empty());
        let added = settings.add_missing_tiers();
        assert!(added.contains(&("genius", false)) && added.contains(&("smart", true)));
    }

    #[test]
    fn legacy_files_load_but_are_never_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        for text in [
            "{}",
            r#"{"aliases":{"x":{"primary":null}}}"#,
            r#"{"aliases":{"genius":{"primary":{"provider":"meridian","model":"opus"}}}}"#,
        ] {
            fs::write(&path, text).unwrap();
            let snapshot = Snapshot::read(path.clone()).unwrap();
            assert!(snapshot.legacy.is_some());
            let error = snapshot.save().unwrap_err().to_string();
            assert!(error.contains("rproxy settings migrate"), "{error}");
            assert_eq!(fs::read_to_string(&path).unwrap(), text);
        }
    }

    #[test]
    fn concurrent_snapshots_preserve_winning_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let first = Snapshot::read(path.clone()).unwrap();
        assert!(first.legacy.is_none());
        let mut second = Snapshot::read(path.clone()).unwrap();
        second.settings.routes.clear();
        first.save().unwrap();
        let bytes = fs::read(&path).unwrap();
        assert!(second.save().is_err());
        assert_eq!(fs::read(path).unwrap(), bytes);
    }

    #[test]
    fn validates_routes_and_detects_concurrent_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let s = Snapshot::read(path.clone()).unwrap();
        s.save().unwrap();
        assert!(s.save().is_err());
        let mut edit = Snapshot::read(path.clone()).unwrap();
        edit.settings
            .routes
            .insert("custom".into(), RouteConfig::default());
        assert!(edit.save().is_err());
        fs::write(&path, "broken").unwrap();
        assert!(Snapshot::read(path).is_err());
    }

    #[test]
    fn route_defaults_and_validation() {
        let mut settings = read(json!({"version": 1,
            "connections": {"cloud": {"provider": "ollama-cloud"}, "router": {"provider": "openrouter"}},
            "routes": {"new": {"targets": [{"connection": "cloud", "model": "m"}]}}}))
        .unwrap();
        assert_eq!(
            settings.connections["cloud"].key_env(),
            Some("OLLAMA_API_KEY")
        );
        assert_eq!(
            settings.connections["router"].key_env(),
            Some("OPENROUTER_API_KEY")
        );
        let route = &settings.routes["new"];
        assert!(!settings.connections["cloud"].allow_paid && !route.allow_paid);
        assert_eq!(
            (route.targets[0].weight, route.targets[0].reserve),
            (1, None)
        );
        assert_eq!(route.for_mode(RouteMode::Saving), route.targets);
        assert_eq!(
            settings.effective_mode("new", Some(RouteMode::Pinned)),
            RouteMode::Pinned
        );
        settings.routes.get_mut("new").unwrap().policy.weekly = f64::NAN;
        assert!(settings.validate().is_err());
    }
}
