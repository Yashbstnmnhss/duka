//! Kao (project) discovery and manifest handling for duka
//!
//! In default, `kao.toml` is the manifest file for a kao (project), See examples/

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use duka_shared::effects::EffectSet;
use duka_shared::features::FeatureSet;
use duka_shared::{config::DukaParsingConfig, constants::SOURCE_SUFFIX};
use serde::{Deserialize, Serialize};

use crate::semver::VersionReq;

pub const KAO_FILE: &str = "kao.toml";
/// The language edition a new project starts on. It is not the package
/// version: an edition names the language a file is read with.
pub const DEFAULT_EDITION: &str = "0.1";
pub const KAO_LOCK_FILE: &str = "kao.lock.toml";
pub const DEFAULT_SRC: &str = "src";
pub const DEFAULT_ENTRY: &str = "main.duka";
pub const DEFAULT_OUT_DIR: &str = "build";
pub const DEFAULT_MODULES_DIR: &str = "modules";
pub const DEFAULT_TESTS_DIR: &str = "tests";

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct KaoManifest {
    #[serde(rename = "kao", default)]
    pub meta: KaoMeta,
    #[serde(rename = "build", default)]
    pub build: BuildConfig,
    #[serde(rename = "dependencies", default)]
    pub dependencies: HashMap<String, Dependency>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct KaoMeta {
    pub name: Option<String>,
    pub version: Option<String>,
    pub edition: Option<String>,
    pub description: Option<String>,
    pub authors: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct BuildConfig {
    pub entry: Option<String>,
    pub out_dir: Option<String>,
    pub src_dir: Option<String>,
    pub modules_dir: Option<String>,
    pub features: Option<Vec<String>>,
    pub effects: Option<EffectSet>,
    pub config: Option<DukaParsingConfig>,
}

#[derive(Debug, Clone)]
pub enum DependencySource {
    Git {
        url: String,
        tag: Option<String>,
        branch: Option<String>,
        rev: Option<String>,
        /// Semver requirement resolved against the repository's tags
        version: Option<String>,
    },
    Path(String),
}

#[derive(Debug, Clone)]
pub struct Dependency {
    pub source: DependencySource,
}

impl Dependency {
    /// Identity used to detect the same dependency reached through two routes.
    pub fn fingerprint(&self, base: &Path) -> String {
        match &self.source {
            DependencySource::Path(p) => {
                let abs = base.join(p);
                format!("path:{}", duka_shared::module::normalize(&abs).display())
            }
            DependencySource::Git {
                url,
                tag,
                branch,
                rev,
                version,
            } => format!(
                "git:{url}#{}",
                rev.as_deref()
                    .or(tag.as_deref())
                    .or(branch.as_deref())
                    .or(version.as_deref())
                    .unwrap_or("")
            ),
        }
    }
}

/// Package names become directory names under the modules dir, so anything a
/// path could act on is rejected -- `add` used to validate alone, an install
/// from a hand-written manifest went through unchecked.
pub fn validate_dep_name(name: &str) -> Result<(), String> {
    if name.is_empty() || name == "." || name == ".." {
        return Err(format!("invalid package name '{name}'"));
    }
    for c in name.chars() {
        if !(c.is_alphanumeric() || c == '_' || c == '-' || c == '.') {
            return Err(format!("invalid character '{c}' in package name"));
        }
    }
    Ok(())
}

/// The dependency key on a `key = value` manifest line, quoted or bare.
pub fn dep_line_name(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if t.starts_with('#') || t.starts_with('[') {
        return None;
    }
    let eq = t.find('=')?;
    Some(t[..eq].trim_end().trim_matches(['"', '\'']))
}

impl<'de> Deserialize<'de> for Dependency {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Raw {
            git: Option<String>,
            tag: Option<String>,
            branch: Option<String>,
            path: Option<String>,
            version: Option<String>,
        }
        let raw = Raw::deserialize(d)?;
        if let Some(url) = raw.git {
            if let Some(v) = &raw.version {
                // tags are what a requirement resolves against, so a fixed tag
                // alongside it would be ambiguous
                if raw.tag.is_some() || raw.branch.is_some() {
                    return Err(serde::de::Error::custom(
                        "`version` cannot be combined with `tag` or `branch`",
                    ));
                }
                VersionReq::parse(v).map_err(serde::de::Error::custom)?;
            }
            Ok(Dependency {
                source: DependencySource::Git {
                    url,
                    tag: raw.tag,
                    branch: raw.branch,
                    rev: None,
                    version: raw.version,
                },
            })
        } else if let Some(path) = raw.path {
            if raw.version.is_some() {
                return Err(serde::de::Error::custom("`version` requires `git`"));
            }
            Ok(Dependency {
                source: DependencySource::Path(path),
            })
        } else {
            Err(serde::de::Error::custom(
                "dependency must have either `git` or `path`",
            ))
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LockEntry {
    pub name: String,
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LockFile {
    #[serde(rename = "package", default)]
    pub packages: Vec<LockEntry>,
}

/// A resolved duka project (kao)
#[derive(Debug, Clone)]
pub struct Kao {
    root: PathBuf,
    manifest: Option<KaoManifest>,
}

impl Kao {
    /// Project root directory
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn manifest(&self) -> Option<&KaoManifest> {
        self.manifest.as_ref()
    }

    pub fn name(&self) -> Option<&str> {
        self.manifest.as_ref().and_then(|m| m.meta.name.as_deref())
    }

    /// Entry script, default `main.duka`, can be modified in kao.toml
    pub fn entry(&self) -> PathBuf {
        self.manifest
            .as_ref()
            .and_then(|m| m.build.entry.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_SRC).join(DEFAULT_ENTRY))
    }
    /// Output directory for build artifacts, default `build`
    pub fn out_dir(&self) -> PathBuf {
        self.manifest
            .as_ref()
            .and_then(|m| m.build.out_dir.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_OUT_DIR))
    }

    pub fn tests_dir(&self) -> PathBuf {
        PathBuf::from(DEFAULT_TESTS_DIR)
    }

    /// Source directory for the kao, default `src`
    pub fn src_dir(&self) -> PathBuf {
        self.manifest
            .as_ref()
            .and_then(|m| m.build.src_dir.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_SRC))
    }

    /// Directory holding `require()`-able modules, default `modules`
    pub fn modules_dir(&self) -> PathBuf {
        self.manifest
            .as_ref()
            .and_then(|m| m.build.modules_dir.as_deref())
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(DEFAULT_MODULES_DIR))
    }
}

/// Looking for kao from start path
pub fn find_kao(start: &Path) -> Result<Kao, String> {
    let start = if start.is_file() {
        start.parent().unwrap_or(Path::new("."))
    } else {
        start
    };
    let mut dir = Some(start);
    while let Some(cur) = dir {
        let manifest_path = cur.join(KAO_FILE);
        if manifest_path.is_file() {
            let content = std::fs::read_to_string(&manifest_path).map_err(|e| e.to_string())?;
            let manifest: KaoManifest = toml::from_str(&content).map_err(|e| e.to_string())?;
            return Ok(Kao {
                root: cur.to_path_buf(),
                manifest: Some(manifest),
            });
        }
        dir = cur.parent();
    }
    Ok(Kao {
        root: start.to_path_buf(),
        manifest: None,
    })
}

/// Recursively collect duka source files for project kao under dir
pub fn collect_sources(
    kao: &Kao,
    dir: &Path,
    only_src: bool,
    no_res: bool,
) -> Result<Vec<PathBuf>, String> {
    let tests_dir = kao.root().join(kao.tests_dir());
    let modules_dir = kao.root().join(kao.modules_dir());
    let out_dir = kao.root().join(kao.out_dir());
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let entries = std::fs::read_dir(&cur).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            let path = entry.path();

            if path.is_dir() {
                if path == out_dir || path.starts_with(&out_dir) {
                    continue;
                }

                if only_src
                    && (path == tests_dir
                        || path.starts_with(&tests_dir)
                        || path == modules_dir
                        || path.starts_with(&modules_dir))
                {
                    continue;
                }

                stack.push(path);
            } else {
                let is_source = path.extension().and_then(|e| e.to_str()) == Some(SOURCE_SUFFIX);
                let is_resource = super::module::is_resource(&path);
                if is_source || (is_resource && !no_res) {
                    out.push(path);
                }
            }
        }
    }
    out.sort();
    Ok(out)
}

/// The config a project is read with: its `[build] config` plus the edition and
/// features the manifest names.
pub fn project_config(manifest: &KaoManifest) -> DukaParsingConfig {
    let mut config = manifest.build.config.clone().unwrap_or_default();
    config.analyzer.edition = manifest.meta.edition.clone();
    config.analyzer.features = manifest
        .build
        .features
        .clone()
        .map(|i| FeatureSet::new(i.into_iter()));
    config.analyzer.effects = manifest.build.effects;
    config
}
