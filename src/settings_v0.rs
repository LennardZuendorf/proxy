//! The settings format of rproxy 0.3.0. It is read and converted into routes in
//! memory, so a server keeps serving an old file. Nothing here writes it.
use crate::settings::{
    self, MODE, POLICY, PolicyValues, Provider, RouteMode, RouteTarget, Shape, Target, field,
    invalid, percentage, plain_connection, required, safe_name, valid_key_env, valid_model,
};
use crate::settings_shape::{self, shown};
use serde::Deserialize;
use std::{collections::BTreeMap, io};

pub const DEFAULT_ALIASES: [(&str, &str); 4] = [
    ("ultra", "Ultra"),
    ("genius", "Genius"),
    ("responsive", "Responsive"),
    ("efficient", "Efficient"),
];

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Alias {
    pub primary: Option<Target>,
    pub fallback: Option<Target>,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConnectionProvider {
    Meridian,
    Chatgpt,
    #[serde(rename = "ollama-cloud")]
    Ollama,
    OpencodeGo,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub provider: ConnectionProvider,
    pub key_env: Option<String>,
    pub quota_group: Option<String>,
    #[serde(default)]
    pub allow_paid: bool,
    #[serde(default)]
    pub included_only_confirmed: bool,
    pub profile: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NamedTarget {
    pub connection: String,
    pub model: String,
    pub effort: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RouteConfig {
    pub preferred: Vec<NamedTarget>,
    pub saving: Option<Vec<NamedTarget>>,
    pub mode: Option<RouteMode>,
    #[serde(default)]
    pub policy: PolicyValues,
    #[serde(default)]
    pub allow_paid: bool,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    #[serde(default = "default_aliases")]
    pub aliases: BTreeMap<String, Alias>,
    #[serde(default)]
    pub connections: BTreeMap<String, Connection>,
    #[serde(default)]
    pub routes: BTreeMap<String, RouteConfig>,
    #[serde(default)]
    pub mode: RouteMode,
}
fn default_aliases() -> BTreeMap<String, Alias> {
    DEFAULT_ALIASES
        .iter()
        .map(|(name, _)| ((*name).into(), Alias::default()))
        .collect()
}

const TARGETS: Shape = Shape::List(&Shape::Fields(&[
    required("connection", Shape::Text),
    required("model", Shape::Text),
    field("effort", Shape::Optional(&Shape::Text)),
]));
const ALIAS_TARGET: Shape = Shape::Optional(&Shape::Fields(&[
    required("provider", Shape::Word(&["meridian", "chatgpt"])),
    required("model", Shape::Text),
]));
const SHAPE: Shape = Shape::Fields(&[
    field(
        "aliases",
        Shape::Entries(&Shape::Fields(&[
            field("primary", ALIAS_TARGET),
            field("fallback", ALIAS_TARGET),
        ])),
    ),
    field(
        "connections",
        Shape::Entries(&Shape::Fields(&[
            required(
                "provider",
                Shape::Word(&["meridian", "chatgpt", "ollama-cloud", "opencode-go"]),
            ),
            field("key_env", Shape::Optional(&Shape::Text)),
            field("quota_group", Shape::Optional(&Shape::Text)),
            field("allow_paid", Shape::Flag),
            field("included_only_confirmed", Shape::Flag),
            field("profile", Shape::Optional(&Shape::Text)),
        ])),
    ),
    field(
        "routes",
        Shape::Entries(&Shape::Fields(&[
            required("preferred", TARGETS),
            field("saving", Shape::Optional(&TARGETS)),
            field("mode", Shape::Optional(&MODE)),
            field("policy", POLICY),
            field("allow_paid", Shape::Flag),
        ])),
    ),
    field("mode", MODE),
]);

pub(crate) fn parse(data: &[u8]) -> io::Result<Settings> {
    let settings: Settings = settings_shape::read(data, &SHAPE)?;
    settings.validate()?;
    Ok(settings)
}

fn check_name(path: &str, name: &str) -> io::Result<()> {
    if safe_name(name) {
        return Ok(());
    }
    Err(invalid(format!(
        "{path}: invalid name; use letters, digits, dot, hyphen or underscore"
    )))
}

impl Settings {
    /// Every error starts with the JSON path of the value to correct, and repeats
    /// neither a value nor a name that may be a key. What 0.3.0 accepted stays valid.
    fn validate(&self) -> io::Result<()> {
        for (name, c) in &self.connections {
            check_name("connections", name)?;
            c.check().map_err(|(field, problem)| {
                invalid(format!("connections.{}.{field}: {problem}", shown(name)))
            })?;
        }
        for (name, route) in &self.routes {
            check_name("routes", name)?;
            let path = format!("routes.{}", shown(name));
            self.check_targets(&format!("{path}.preferred"), &route.preferred)?;
            if let Some(saving) = &route.saving {
                self.check_targets(&format!("{path}.saving"), saving)?;
            }
            for (field, value) in route.policy.fields() {
                if value.is_some_and(|v| !percentage(v)) {
                    return Err(invalid(format!(
                        "{path}.policy.{field}: must be from 0 to 100"
                    )));
                }
            }
        }
        for (name, alias) in &self.aliases {
            check_name("aliases", name)?;
            let fail = |field: &str, problem: &str| {
                let name = shown(name);
                Err(invalid(format!("aliases.{name}.{field}: {problem}")))
            };
            if alias.primary.is_none() && alias.fallback.is_some() {
                return fail("fallback", "a fallback requires a primary");
            }
            for (field, target) in [
                ("primary.model", &alias.primary),
                ("fallback.model", &alias.fallback),
            ] {
                let Some(target) = target else { continue };
                if !valid_model(&target.model) {
                    return fail(field, "expected a model ID without spaces");
                }
                if target.model == "auto" && target.provider != Provider::Meridian {
                    return fail(field, "auto works only on meridian");
                }
            }
            if alias.primary.is_some() && alias.fallback == alias.primary {
                return fail("fallback", "is the same as the primary");
            }
        }
        Ok(())
    }
    fn check_targets(&self, path: &str, targets: &[NamedTarget]) -> io::Result<()> {
        if targets.is_empty() {
            return Err(invalid(format!("{path}: needs at least one target")));
        }
        for (i, target) in targets.iter().enumerate() {
            let problem = if !self.connections.contains_key(&target.connection) {
                ".connection: unknown connection"
            } else if !valid_model(&target.model) {
                ".model: expected a model ID without spaces"
            } else if (target.effort.as_ref())
                .is_some_and(|e| e.is_empty() || !e.bytes().all(|b| b.is_ascii_graphic()))
            {
                ".effort: expected a word such as high"
            } else if targets[..i].contains(target) {
                ": duplicate target"
            } else {
                continue;
            };
            return Err(invalid(format!("{path}[{i}]{problem}")));
        }
        Ok(())
    }
}

impl Connection {
    /// The first invalid field and what is wrong with it.
    fn check(&self) -> Result<(), (&'static str, &'static str)> {
        use ConnectionProvider::{Chatgpt, Meridian};
        if let Some(name) = &self.key_env {
            if matches!(self.provider, Meridian | Chatgpt) {
                return Err(("key_env", "only cloud connections read a key"));
            }
            if !valid_key_env(name) {
                return Err(("key_env", "expected an environment variable name"));
            }
        }
        if let Some(profile) = &self.profile {
            if self.provider != Meridian {
                return Err(("profile", "only meridian connections have a profile"));
            }
            if !safe_name(profile) {
                return Err(("profile", "expected a profile name"));
            }
        }
        if self.quota_group.as_ref().is_some_and(|g| !safe_name(g)) {
            return Err(("quota_group", "expected a group name"));
        }
        Ok(())
    }
}

impl From<&Connection> for settings::Connection {
    fn from(old: &Connection) -> Self {
        Self {
            key_env: old.key_env.clone(),
            quota_group: old.quota_group.clone(),
            allow_paid: old.allow_paid,
            included_only_confirmed: old.included_only_confirmed,
            profile: old.profile.clone(),
            ..Self::new(match old.provider {
                ConnectionProvider::Meridian => settings::ConnectionProvider::Meridian,
                ConnectionProvider::Chatgpt => settings::ConnectionProvider::Chatgpt,
                ConnectionProvider::Ollama => settings::ConnectionProvider::Ollama,
                ConnectionProvider::OpencodeGo => settings::ConnectionProvider::OpencodeGo,
            })
        }
    }
}
impl From<&NamedTarget> for RouteTarget {
    fn from(old: &NamedTarget) -> Self {
        Self {
            effort: old.effort.clone(),
            ..Self::new(&old.connection, &old.model)
        }
    }
}

/// The same setup as routes, under its old names. The result keeps the 0.3.0
/// protocol rule and may hold unmapped names that a version 1 file may not.
pub fn to_engine(old: &Settings) -> settings::Settings {
    let list = |targets: &[NamedTarget]| targets.iter().map(RouteTarget::from).collect();
    let mut connections: BTreeMap<_, _> = old
        .connections
        .iter()
        .map(|(name, c)| (name.clone(), c.into()))
        .collect();
    let mut routes: BTreeMap<_, _> = old
        .routes
        .iter()
        .map(|(name, route)| {
            let route = settings::RouteConfig {
                targets: list(&route.preferred),
                saving: route.saving.as_deref().map(list),
                mode: route.mode,
                policy: route.policy.clone(),
                allow_paid: route.allow_paid,
                ..Default::default()
            };
            (name.clone(), route)
        })
        .collect();
    let mut aliases = std::collections::BTreeSet::new();
    for (name, alias) in &old.aliases {
        // A named route hides an alias of the same name.
        if old.routes.contains_key(name) {
            continue;
        }
        let targets = alias
            .primary
            .iter()
            .chain(&alias.fallback)
            .map(|target| {
                let connection = plain_connection(&mut connections, target.provider);
                RouteTarget::new(connection, &target.model)
            })
            .collect();
        let route = settings::RouteConfig {
            targets,
            // Aliases never followed the saved global mode.
            mode: Some(RouteMode::Default),
            ..Default::default()
        };
        routes.insert(name.clone(), route);
        aliases.insert(name.clone());
    }
    settings::Settings {
        mode: old.mode,
        connections,
        routes,
        v0_aliases: Some(aliases),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn engine(value: Value) -> settings::Settings {
        to_engine(&parse(&serde_json::to_vec(&value).unwrap()).unwrap())
    }

    #[test]
    fn alias_becomes_ordered_route() {
        for mode in ["default", "saving"] {
            let settings = engine(json!({"mode": mode, "aliases": {"genius": {
                "primary": {"provider": "meridian", "model": "auto"},
                "fallback": {"provider": "chatgpt", "model": "gpt"}}}}));
            let route = &settings.routes["genius"];
            assert_eq!(
                route.targets,
                [
                    RouteTarget::new("meridian", "auto"),
                    RouteTarget::new("chatgpt", "gpt")
                ]
            );
            assert_eq!(route.mode, Some(RouteMode::Default));
            assert_eq!(settings.effective_mode("genius", None), RouteMode::Default);
            assert!(settings.is_v0_alias("genius"));
        }
    }

    #[test]
    fn named_route_wins_and_saving_survives() {
        let settings = engine(json!({
            "mode": "intelligent",
            "aliases": {"genius": {"primary": {"provider": "chatgpt", "model": "gpt"}}, "ultra": {}},
            "connections": {"cloud": {"provider": "ollama-cloud", "allow_paid": true, "key_env": "MY_KEY"}},
            "routes": {"genius": {
                "preferred": [{"connection": "cloud", "model": "a", "effort": "high"}],
                "saving": [{"connection": "cloud", "model": "b"}],
                "policy": {"weekly": 7.0}, "allow_paid": true}},
        }));
        let route = &settings.routes["genius"];
        assert_eq!(route.targets[0].effort.as_deref(), Some("high"));
        assert_eq!(
            route.saving.as_deref(),
            Some(&[RouteTarget::new("cloud", "b")][..])
        );
        assert_eq!((route.policy.weekly, route.allow_paid), (7.0, true));
        assert_eq!(route.mode, None);
        assert_eq!(
            settings.effective_mode("genius", None),
            RouteMode::Intelligent
        );
        assert!(!settings.is_v0_alias("genius"));
        // The hidden alias leaves nothing behind.
        assert_eq!(settings.connections.len(), 1);
        assert!(settings.connections["cloud"].allow_paid);
        assert_eq!(settings.connections["cloud"].key_env(), Some("MY_KEY"));
        // In 0.3.0 `ultra` is a name of its own, mapped or not.
        assert_eq!(settings.resolve("ultra").unwrap().0, "ultra");
        assert!(engine(json!({"aliases": {}})).resolve("ultra").is_none());
    }

    #[test]
    fn generated_connection_names_avoid_conflicts() {
        let names = |connections: Value| {
            let settings = engine(json!({"connections": connections, "aliases": {"a": {
                "primary": {"provider": "meridian", "model": "opus"},
                "fallback": {"provider": "meridian", "model": "sonnet"}}}}));
            let targets = &settings.routes["a"].targets;
            assert_eq!(targets[0].connection, targets[1].connection);
            let name = targets[0].connection.clone();
            let connection = &settings.connections[&name];
            assert_eq!(
                *connection,
                settings::Connection::new(settings::ConnectionProvider::Meridian)
            );
            name
        };
        assert_eq!(names(json!({})), "meridian");
        assert_eq!(
            names(json!({"meridian": {"provider": "meridian"}})),
            "meridian"
        );
        assert_eq!(
            names(json!({"meridian": {"provider": "ollama-cloud"}})),
            "meridian-2"
        );
        // A profile would change the account an alias uses.
        assert_eq!(
            names(
                json!({"meridian": {"provider": "meridian", "profile": "work"},
                         "meridian-2": {"provider": "chatgpt"}})
            ),
            "meridian-3"
        );
    }

    #[test]
    fn keeps_the_old_protocol_rule() {
        let settings = engine(json!({
            "aliases": {
                "claude": {"primary": {"provider": "meridian", "model": "gpt-6"}},
                "mixed-alias": {"primary": {"provider": "meridian", "model": "opus"},
                                "fallback": {"provider": "chatgpt", "model": "gpt"}},
                "unmapped": {},
            },
            "connections": {"cloud": {"provider": "ollama-cloud"}, "go": {"provider": "opencode-go"}},
            "routes": {
                "same": {"preferred": [{"connection": "cloud", "model": "a"}]},
                "mixed": {"preferred": [{"connection": "cloud", "model": "a"}],
                          "saving": [{"connection": "go", "model": "b"}]},
            },
        }));
        let speaks: Vec<_> = settings
            .routes
            .keys()
            .filter(|name| settings.speaks_messages(name))
            .collect();
        assert_eq!(speaks, ["claude", "same"]);
        assert_eq!(settings.mapped().count(), 4);
    }

    #[test]
    fn errors_name_the_json_path() {
        let connection = |fields: Value| json!({"connections": {"c": fields}});
        let route = |fields: Value| json!({"connections": {"c": {"provider": "ollama-cloud"}}, "routes": {"r": fields}});
        let target = json!({"connection": "c", "model": "m"});
        let alias = |fields: Value| json!({"aliases": {"a": fields}});
        let opus = json!({"provider": "meridian", "model": "opus"});
        for (file, expected) in [
            (
                connection(json!({"provider": "openrouter"})),
                "connections.c.provider: expected one of meridian, chatgpt, ollama-cloud, opencode-go; found a different word",
            ),
            (
                connection(json!({"provider": "meridian", "key_env": "KEY"})),
                "connections.c.key_env: ",
            ),
            (
                connection(json!({"provider": "ollama-cloud", "key_env": "a b"})),
                "connections.c.key_env: ",
            ),
            (
                connection(json!({"provider": "chatgpt", "profile": "p"})),
                "connections.c.profile: ",
            ),
            (
                connection(json!({"provider": "meridian", "quota_group": "a b"})),
                "connections.c.quota_group: ",
            ),
            (route(json!({"preferred": []})), "routes.r.preferred: "),
            (
                route(json!({"preferred": [target], "saving": []})),
                "routes.r.saving: ",
            ),
            (
                route(json!({"preferred": [target], "policy": {"weekly": "5"}})),
                "routes.r.policy.weekly: expected a number, found a string",
            ),
            (
                route(json!({"preferred": [target], "policy": {"weekly": 101}})),
                "routes.r.policy.weekly: must be from 0 to 100",
            ),
            (
                route(json!({"preferred": [target, target]})),
                "routes.r.preferred[1]: ",
            ),
            (
                route(json!({"preferred": [{"connection": "x", "model": "m"}]})),
                "routes.r.preferred[0].connection: ",
            ),
            (
                route(
                    json!({"preferred": [target], "saving": [{"connection": "c", "model": "a b"}]}),
                ),
                "routes.r.saving[0].model: ",
            ),
            (alias(json!({"fallback": opus})), "aliases.a.fallback: "),
            (
                alias(json!({"primary": opus, "fallback": opus})),
                "aliases.a.fallback: ",
            ),
            (
                alias(json!({"primary": {"provider": "chatgpt", "model": "auto"}})),
                "aliases.a.primary.model: ",
            ),
            (json!({"alias": {}}), "unknown field `alias`"),
        ] {
            let error = parse(&serde_json::to_vec(&file).unwrap()).unwrap_err();
            assert!(error.to_string().starts_with(expected), "{error}");
        }
    }

    #[test]
    fn version_1_fields_are_unknown() {
        let target = |field: &str, value: Value| {
            json!({"connections": {"c": {"provider": "ollama-cloud"}},
                   "routes": {"r": {"preferred": [{"connection": "c", "model": "m", field: value}]}}})
        };
        for file in [
            target("weight", json!(2)),
            target("reserve", json!(20)),
            json!({"connections": {"c": {"provider": "openrouter"}}}),
            json!({"connections": {"c": {"provider": "ollama-cloud", "monthly_budget_usd": 5}}}),
            json!({"routes": {"smart": {"targets": []}}}),
        ] {
            assert!(
                parse(&serde_json::to_vec(&file).unwrap()).is_err(),
                "{file}"
            );
        }
    }
}
