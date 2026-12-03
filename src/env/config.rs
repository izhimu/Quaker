use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn default_true() -> bool {
    true
}

/// Resolution priority when both system and Quaker-managed toolchains exist.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionPolicy {
    #[default]
    SystemFirst,
    ManagedFirst,
}

/// Download source preset for Quaker-managed toolchain installation.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MirrorPreset {
    #[default]
    Official,
    Cn,
    Custom,
}

/// Metadata for a toolchain installed and managed by Quaker.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ManagedToolchain {
    pub version: String,
    pub install_dir: PathBuf,
    pub executable: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home_dir: Option<PathBuf>,
}

/// Persistent user configuration for runtime environment checks and managed toolchains.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct EnvConfig {
    #[serde(default = "default_true")]
    pub auto_preflight_check: bool,
    #[serde(default = "default_true")]
    pub scan_user_managers: bool,
    pub policy: ResolutionPolicy,
    pub mirror: MirrorPreset,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_mirror_url: Option<String>,
    #[serde(default)]
    pub enabled_envs: BTreeMap<String, bool>,
    #[serde(default)]
    pub managed: BTreeMap<String, ManagedToolchain>,
}

impl Default for EnvConfig {
    fn default() -> Self {
        Self {
            auto_preflight_check: true,
            scan_user_managers: true,
            policy: ResolutionPolicy::SystemFirst,
            mirror: MirrorPreset::Official,
            custom_mirror_url: None,
            enabled_envs: BTreeMap::new(),
            managed: BTreeMap::new(),
        }
    }
}

impl EnvConfig {
    pub fn config_path() -> Result<PathBuf> {
        Ok(crate::platform::config_dir()?.join("toolchains.toml"))
    }

    pub fn load() -> Result<Self> {
        Self::load_from(&Self::config_path()?)
    }

    pub fn load_from(path: &Path) -> Result<Self> {
        let text = match fs::read_to_string(path) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            result => result.with_context(|| path.display().to_string())?,
        };
        let mut cfg: Self =
            toml::from_str(&text).with_context(|| format!("无法解析 {}", path.display()))?;
        cfg.normalize();
        Ok(cfg)
    }

    pub fn save(&self) -> Result<()> {
        self.save_to(&Self::config_path()?)
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let mut normalized = self.clone();
        normalized.normalize();
        normalized.validate()?;
        let parent = path.parent().context("无效的配置目录")?;
        fs::create_dir_all(parent)?;
        let content = toml::to_string_pretty(&normalized)?;
        let mut temp = NamedTempFile::new_in(parent)?;
        std::io::Write::write_all(&mut temp, content.as_bytes())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(temp.path(), fs::Permissions::from_mode(0o600));
        }
        temp.persist(path)?;
        Ok(())
    }

    pub fn is_enabled(&self, id: &str, default_enabled: bool) -> bool {
        self.enabled_envs
            .get(id)
            .copied()
            .unwrap_or(default_enabled)
    }

    pub fn normalize(&mut self) {
        self.custom_mirror_url = self
            .custom_mirror_url
            .take()
            .map(|url| url.trim().trim_end_matches('/').to_owned())
            .filter(|url| !url.is_empty());
    }

    pub fn validate(&self) -> Result<()> {
        if let Some(url) = &self.custom_mirror_url {
            ensure!(
                url.starts_with("https://"),
                "自定义镜像地址必须以 https:// 开头"
            );
        }
        if self.mirror == MirrorPreset::Custom {
            ensure!(
                self.custom_mirror_url.is_some(),
                "选择自定义下载源时请填写有效的 HTTPS 地址"
            );
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrips_env_config_and_validates_mirror_url() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("toolchains.toml");
        assert_eq!(EnvConfig::load_from(&path).unwrap(), EnvConfig::default());

        let mut cfg = EnvConfig {
            auto_preflight_check: false,
            scan_user_managers: true,
            policy: ResolutionPolicy::ManagedFirst,
            mirror: MirrorPreset::Custom,
            custom_mirror_url: Some(" https://mirrors.tuna.tsinghua.edu.cn/ ".into()),
            enabled_envs: BTreeMap::from([("yarn".into(), false), ("maven".into(), true)]),
            managed: BTreeMap::from([(
                "maven".into(),
                ManagedToolchain {
                    version: "3.9.9".into(),
                    install_dir: PathBuf::from("/tmp/maven"),
                    executable: PathBuf::from("/tmp/maven/bin/mvn"),
                    home_dir: None,
                },
            )]),
        };
        cfg.save_to(&path).unwrap();

        let loaded = EnvConfig::load_from(&path).unwrap();
        assert!(!loaded.auto_preflight_check);
        assert_eq!(loaded.policy, ResolutionPolicy::ManagedFirst);
        assert_eq!(loaded.mirror, MirrorPreset::Custom);
        assert_eq!(
            loaded.custom_mirror_url.as_deref(),
            Some("https://mirrors.tuna.tsinghua.edu.cn")
        );
        assert!(!loaded.is_enabled("yarn", true));
        assert!(loaded.is_enabled("maven", false));
        assert_eq!(loaded.managed["maven"].version, "3.9.9");

        cfg.custom_mirror_url = Some("http://insecure.example.com".into());
        assert!(cfg.save_to(&path).is_err());
    }
}
