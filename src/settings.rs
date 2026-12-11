use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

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

impl fmt::Display for Target {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}/{}", self.provider, self.model)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Alias {
    pub primary: Target,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<Target>,
}

impl Alias {
    pub fn messages(&self) -> bool {
        self.primary.provider == Provider::Meridian
            && self
                .fallback
                .as_ref()
                .is_none_or(|f| f.provider == Provider::Meridian)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub aliases: BTreeMap<String, Alias>,
}

impl Default for Settings {
    fn default() -> Self {
        let routes = [
            ("genius", Provider::Meridian, "GENIUS_MODEL", "auto"),
            (
                "chatgpt",
                Provider::Chatgpt,
                "CHATGPT_MODEL",
                rig_core::providers::chatgpt::DEFAULT_MODEL,
            ),
        ];
        Self {
            aliases: routes
                .into_iter()
                .map(|(name, provider, var, default)| {
                    let model = std::env::var(var).unwrap_or_else(|_| default.into());
                    (
                        name.into(),
                        Alias {
                            primary: Target { provider, model },
                            fallback: None,
                        },
                    )
                })
                .collect(),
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

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

impl Settings {
    fn validate(&self) -> io::Result<()> {
        for (name, alias) in &self.aliases {
            if name.is_empty()
                || name.len() > 128
                || !name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            {
                return Err(invalid(format!(
                    "Invalid alias {name:?}; use letters, digits, dot, hyphen or underscore"
                )));
            }
            for target in std::iter::once(&alias.primary).chain(alias.fallback.iter()) {
                if target.model.is_empty()
                    || target.model.len() > 256
                    || !target.model.bytes().all(|b| b.is_ascii_graphic())
                    || (target.model == "auto" && target.provider != Provider::Meridian)
                {
                    return Err(invalid(format!(
                        "Invalid model for {name} ({})",
                        target.provider
                    )));
                }
            }
            if alias.fallback.as_ref() == Some(&alias.primary) {
                return Err(invalid(format!(
                    "{name}: primary and fallback are identical"
                )));
            }
        }
        Ok(())
    }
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
    bytes: Option<Vec<u8>>,
    path: PathBuf,
}

impl Snapshot {
    pub fn read(path: PathBuf) -> io::Result<Self> {
        let bytes = read_optional(&path)?;
        let settings: Settings = match &bytes {
            Some(data) => serde_json::from_slice(data)
                .map_err(|e| invalid(format!("{}: {e}", path.display())))?,
            None => Settings::default(),
        };
        settings.validate()?;
        Ok(Self {
            path,
            settings,
            bytes,
        })
    }

    pub fn save(&self) -> io::Result<()> {
        self.settings.validate()?;
        let mut bytes = serde_json::to_vec_pretty(&self.settings)?;
        bytes.push(b'\n');
        replace_if_unchanged(&self.path, self.bytes.as_deref(), &bytes)
    }

    pub fn initialize(&self) -> io::Result<()> {
        if self.bytes.is_none() {
            self.save()?;
        }
        Ok(())
    }
}

pub fn load() -> io::Result<Settings> {
    Ok(Snapshot::read(path()?)?.settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_routes_and_detects_concurrent_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        let s = Snapshot::read(path.clone()).unwrap();
        s.save().unwrap();
        assert!(s.save().is_err());
        let mut edit = Snapshot::read(path.clone()).unwrap();
        let alias = edit.settings.aliases.get_mut("genius").unwrap();
        alias.fallback = Some(alias.primary.clone());
        assert!(edit.save().is_err());
        fs::write(&path, "broken").unwrap();
        assert!(Snapshot::read(path).is_err());
    }
}
