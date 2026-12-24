//! The settings format of rproxy 0.3.0. It is read and converted into routes in
//! memory, so a server keeps serving an old file. Nothing here writes it.
use crate::settings::{
    self, PolicyValues, Provider, RouteMode, RouteTarget, Target, invalid, plain_connection,
    safe_name, valid_key_env, valid_model,
};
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

pub(crate) fn parse(data: &[u8]) -> io::Result<Settings> {
    let settings: Settings = serde_json::from_slice(data)?;
    settings.validate()?;
    Ok(settings)
}

impl Settings {
    fn validate(&self) -> io::Result<()> {
        for (name, c) in &self.connections {
            if !safe_name(name)
                || c.profile.as_ref().is_some_and(|s| !safe_name(s))
                || (c.profile.is_some() && c.provider != ConnectionProvider::Meridian)
                || c.quota_group.as_ref().is_some_and(|s| !safe_name(s))
                || c.key_env.as_ref().is_some_and(|s| !valid_key_env(s))
            {
                return Err(invalid("Invalid connection or environment variable name"));
            }
            if c.key_env.is_some()
                && matches!(
                    c.provider,
                    ConnectionProvider::Meridian | ConnectionProvider::Chatgpt
                )
            {
                return Err(invalid(
                    "Credential environment is only supported for cloud connections",
                ));
            }
        }
        for (name, route) in &self.routes {
            if !safe_name(name)
                || route.preferred.is_empty()
                || route.saving.as_ref().is_some_and(Vec::is_empty)
            {
                return Err(invalid("Invalid route or empty target list"));
            }
            let p = &route.policy;
            if [
                Some(p.five_hour),
                Some(p.weekly),
                Some(p.monthly),
                Some(p.budget),
                Some(p.intelligent_reserve),
                Some(p.saving_reserve),
                p.other,
            ]
            .into_iter()
            .flatten()
            .any(|v| !(0.0..=100.0).contains(&v))
            {
                return Err(invalid("Invalid quota allowance or reserve"));
            }
            for list in std::iter::once(&route.preferred).chain(route.saving.iter()) {
                let mut seen = std::collections::HashSet::new();
                for t in list {
                    if !self.connections.contains_key(&t.connection)
                        || !valid_model(&t.model)
                        || t.effort.as_ref().is_some_and(|e| {
                            e.is_empty() || !e.bytes().all(|b| b.is_ascii_graphic())
                        })
                        || !seen.insert((&t.connection, &t.model, &t.effort))
                    {
                        return Err(invalid(format!("{name}: invalid or duplicate target")));
                    }
                }
            }
        }
        for (name, alias) in &self.aliases {
            if !safe_name(name) {
                return Err(invalid(format!(
                    "Invalid alias {name:?}; use letters, digits, dot, hyphen or underscore"
                )));
            }
            if alias.primary.is_none() && alias.fallback.is_some() {
                return Err(invalid(format!("{name}: fallback requires a primary")));
            }
            for target in alias.primary.iter().chain(alias.fallback.iter()) {
                if !valid_model(&target.model)
                    || (target.model == "auto" && target.provider != Provider::Meridian)
                {
                    return Err(invalid(format!(
                        "Invalid model for {name} ({})",
                        target.provider
                    )));
                }
            }
            if alias.primary.is_some() && alias.fallback == alias.primary {
                return Err(invalid(format!(
                    "{name}: primary and fallback are identical"
                )));
            }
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
