use crate::{
    cargo,
    catalog::{Target, local_manifest},
    env::{EnvResolver, ProjectEnvIssue},
    gradle, maven, node,
    service::Launch,
    store::{self, Config, ProjectPrereqs},
};
use anyhow::Result;
use std::{
    cell::LazyCell,
    collections::{BTreeMap, HashSet},
    path::Path,
};

/// Metadata describing a registered language / project adapter.
#[derive(Clone, Copy, Debug)]
pub struct AdapterMetadata {
    pub kind: &'static str,
    pub display_name: &'static str,
    pub manifest_name: &'static str,
    pub supports_jvm_args: bool,
    pub has_build_step: bool,
}

/// Environment requirement declared by a language adapter.
#[derive(Clone, Copy, Debug)]
pub struct EnvRequirement {
    pub env_id: &'static str,
    pub required: bool,
}

pub struct ProjectChecks<'a> {
    pub missing: HashSet<&'a str>,
    pub(crate) maven: LazyCell<Result<maven::MavenSettings>>,
}

/// Extensible trait for language/framework project discovery, preflight checks, and launches.
pub trait ProjectAdapter: Send + Sync {
    fn metadata(&self) -> AdapterMetadata;
    fn discover(&self, dir: &Path, recursive: bool, env: &EnvResolver) -> Result<Vec<Target>>;
    fn env_requirements(&self, cfg: Option<&Config>) -> Vec<EnvRequirement>;
    fn check_prereqs(
        &self,
        cfg: &ProjectPrereqs,
        checks: &ProjectChecks<'_>,
    ) -> Vec<ProjectEnvIssue>;
    fn prepare_launch(
        &self,
        cfg: &Config,
        logs: &Path,
        env: &EnvResolver,
        extra_env: &BTreeMap<String, String>,
    ) -> Result<Launch>;
}

pub struct MavenAdapter;

impl ProjectAdapter for MavenAdapter {
    fn metadata(&self) -> AdapterMetadata {
        AdapterMetadata {
            kind: "maven",
            display_name: "Maven",
            manifest_name: "pom.xml",
            supports_jvm_args: true,
            has_build_step: true,
        }
    }

    fn discover(&self, dir: &Path, recursive: bool, _env: &EnvResolver) -> Result<Vec<Target>> {
        if local_manifest(dir, "pom.xml")? {
            maven::discover(dir, !recursive)
        } else {
            Ok(Vec::new())
        }
    }

    fn env_requirements(&self, cfg: Option<&Config>) -> Vec<EnvRequirement> {
        let tool = cfg.map_or(Some("maven"), |cfg| {
            let root = Path::new(&cfg.root);
            let module = Path::new(&cfg.manifest).parent().unwrap_or(root);
            maven::MavenSettings::load()
                .unwrap_or_default()
                .required_tool(module, root)
        });
        vec![
            EnvRequirement {
                env_id: "jdk",
                required: true,
            },
            EnvRequirement {
                env_id: tool.unwrap_or("maven"),
                required: tool.is_some(),
            },
        ]
    }

    fn check_prereqs(
        &self,
        cfg: &ProjectPrereqs,
        checks: &ProjectChecks<'_>,
    ) -> Vec<ProjectEnvIssue> {
        let mut issues = Vec::new();
        let module = cfg.module_dir();
        let settings = match checks.maven.as_ref() {
            Ok(settings) => settings,
            Err(error) => {
                return vec![ProjectEnvIssue {
                    project_id: cfg.project_id.clone(),
                    project_name: cfg.package.clone(),
                    kind: cfg.kind.clone(),
                    env_id: None,
                    message: error.to_string(),
                }];
            }
        };
        if checks.missing.contains("jdk") && !settings.has_java_home(module) {
            issues.push(ProjectEnvIssue {
                project_id: cfg.project_id.clone(),
                project_name: cfg.package.clone(),
                kind: cfg.kind.clone(),
                env_id: Some("jdk".into()),
                message: format!("Maven 项目 {} 缺少可用的 JDK（JAVA_HOME）", cfg.package),
            });
        }
        if let Some(tool) = settings.required_tool(module, Path::new(&cfg.root))
            && checks.missing.contains(tool)
        {
            issues.push(ProjectEnvIssue {
                project_id: cfg.project_id.clone(),
                project_name: cfg.package.clone(),
                kind: cfg.kind.clone(),
                env_id: Some(tool.into()),
                message: if tool == "mvnd" {
                    format!(
                        "Maven 项目 {} 已选择 mvnd，但未检测到可用的 Maven Daemon",
                        cfg.package
                    )
                } else {
                    format!("Maven 项目 {} 未包含 mvnw，且未检测到可用 mvn", cfg.package)
                },
            });
        }
        issues
    }

    fn prepare_launch(
        &self,
        cfg: &Config,
        logs: &Path,
        env: &EnvResolver,
        extra_env: &BTreeMap<String, String>,
    ) -> Result<Launch> {
        maven::build(cfg, logs, env, extra_env)
    }
}

pub struct GradleAdapter;

impl ProjectAdapter for GradleAdapter {
    fn metadata(&self) -> AdapterMetadata {
        AdapterMetadata {
            kind: "gradle",
            display_name: "Gradle",
            manifest_name: "build.gradle.kts",
            supports_jvm_args: true,
            has_build_step: true,
        }
    }

    fn discover(&self, dir: &Path, recursive: bool, _env: &EnvResolver) -> Result<Vec<Target>> {
        if gradle::has_gradle_files(dir, !recursive) {
            gradle::discover(dir, !recursive)
        } else {
            Ok(Vec::new())
        }
    }

    fn env_requirements(&self, cfg: Option<&Config>) -> Vec<EnvRequirement> {
        let tool = cfg.map_or(Some("gradle"), |cfg| gradle::required_tool(Path::new(&cfg.root)));
        vec![
            EnvRequirement {
                env_id: "jdk",
                required: true,
            },
            EnvRequirement {
                env_id: tool.unwrap_or("gradle"),
                required: tool.is_some(),
            },
        ]
    }

    fn check_prereqs(
        &self,
        cfg: &ProjectPrereqs,
        checks: &ProjectChecks<'_>,
    ) -> Vec<ProjectEnvIssue> {
        let mut issues = Vec::new();
        let has_global_java = checks
            .maven
            .as_ref()
            .ok()
            .and_then(|s| s.view(None).global.java_home)
            .is_some();
        if checks.missing.contains("jdk") && !has_global_java {
            issues.push(ProjectEnvIssue {
                project_id: cfg.project_id.clone(),
                project_name: cfg.package.clone(),
                kind: cfg.kind.clone(),
                env_id: Some("jdk".into()),
                message: format!("Gradle 项目 {} 缺少可用的 JDK（JAVA_HOME）", cfg.package),
            });
        }
        if let Some(tool) = gradle::required_tool(Path::new(&cfg.root))
            && checks.missing.contains(tool)
        {
            issues.push(ProjectEnvIssue {
                project_id: cfg.project_id.clone(),
                project_name: cfg.package.clone(),
                kind: cfg.kind.clone(),
                env_id: Some(tool.into()),
                message: format!("Gradle 项目 {} 未包含 gradlew，且未检测到可用 gradle", cfg.package),
            });
        }
        issues
    }

    fn prepare_launch(
        &self,
        cfg: &Config,
        logs: &Path,
        env: &EnvResolver,
        extra_env: &BTreeMap<String, String>,
    ) -> Result<Launch> {
        gradle::build(cfg, logs, env, extra_env)
    }
}

pub struct CargoAdapter;

impl ProjectAdapter for CargoAdapter {
    fn metadata(&self) -> AdapterMetadata {
        AdapterMetadata {
            kind: "cargo",
            display_name: "Cargo",
            manifest_name: "Cargo.toml",
            supports_jvm_args: false,
            has_build_step: true,
        }
    }

    fn discover(&self, dir: &Path, _recursive: bool, env: &EnvResolver) -> Result<Vec<Target>> {
        if !local_manifest(dir, "Cargo.toml")? {
            return Ok(Vec::new());
        }
        cargo::discover_with_env(dir, Some(env))
    }

    fn env_requirements(&self, _cfg: Option<&Config>) -> Vec<EnvRequirement> {
        vec![EnvRequirement {
            env_id: "rust",
            required: true,
        }]
    }

    fn check_prereqs(
        &self,
        cfg: &ProjectPrereqs,
        checks: &ProjectChecks<'_>,
    ) -> Vec<ProjectEnvIssue> {
        let mut issues = Vec::new();
        if checks.missing.contains("rust") {
            issues.push(ProjectEnvIssue {
                project_id: cfg.project_id.clone(),
                project_name: cfg.package.clone(),
                kind: cfg.kind.clone(),
                env_id: Some("rust".into()),
                message: format!("Cargo 项目 {} 缺少 Rust / Cargo 工具链", cfg.package),
            });
        }
        issues
    }

    fn prepare_launch(
        &self,
        cfg: &Config,
        logs: &Path,
        env: &EnvResolver,
        extra_env: &BTreeMap<String, String>,
    ) -> Result<Launch> {
        let exe = cargo::build(cfg, &logs.join("build"), env)?;
        let mut plan = Launch::module(cfg, exe, Vec::new())?;
        plan.env.extend(store::env_entries_to_map(&cfg.env));
        plan.env.extend(extra_env.clone());
        Ok(plan)
    }
}

pub struct NodeAdapter;

impl ProjectAdapter for NodeAdapter {
    fn metadata(&self) -> AdapterMetadata {
        AdapterMetadata {
            kind: "node",
            display_name: "Node",
            manifest_name: "package.json",
            supports_jvm_args: false,
            has_build_step: false,
        }
    }

    fn discover(&self, dir: &Path, recursive: bool, _env: &EnvResolver) -> Result<Vec<Target>> {
        node::discover(dir, !recursive)
    }

    fn env_requirements(&self, cfg: Option<&Config>) -> Vec<EnvRequirement> {
        if let Some(cfg) = cfg
            && let Ok(manager) = node::detect_manager(Path::new(&cfg.root))
        {
            if manager == "bun" {
                return vec![EnvRequirement {
                    env_id: "bun",
                    required: true,
                }];
            }
            let mut reqs = vec![EnvRequirement {
                env_id: "node",
                required: true,
            }];
            if matches!(manager, "pnpm" | "yarn") {
                reqs.push(EnvRequirement {
                    env_id: manager,
                    required: true,
                });
            }
            return reqs;
        }
        vec![EnvRequirement {
            env_id: "node",
            required: true,
        }]
    }

    fn check_prereqs(
        &self,
        cfg: &ProjectPrereqs,
        checks: &ProjectChecks<'_>,
    ) -> Vec<ProjectEnvIssue> {
        let mut issues = Vec::new();
        let manager = node::detect_manager(Path::new(&cfg.root)).unwrap_or("npm");
        if manager == "bun" {
            if checks.missing.contains("bun") {
                issues.push(ProjectEnvIssue {
                    project_id: cfg.project_id.clone(),
                    project_name: cfg.package.clone(),
                    kind: cfg.kind.clone(),
                    env_id: Some("bun".into()),
                    message: format!("JS/TS 项目 {} 使用 Bun，但本地尚未安装", cfg.package),
                });
            }
        } else {
            if checks.missing.contains("node") {
                issues.push(ProjectEnvIssue {
                    project_id: cfg.project_id.clone(),
                    project_name: cfg.package.clone(),
                    kind: cfg.kind.clone(),
                    env_id: Some("node".into()),
                    message: format!("前端项目 {} 缺少 Node.js 运行环境", cfg.package),
                });
            }
            if matches!(manager, "pnpm" | "yarn") && checks.missing.contains(manager) {
                issues.push(ProjectEnvIssue {
                    project_id: cfg.project_id.clone(),
                    project_name: cfg.package.clone(),
                    kind: cfg.kind.clone(),
                    env_id: Some(manager.into()),
                    message: format!("前端项目 {} 使用 {}，但本地尚未安装", cfg.package, manager),
                });
            }
        }
        if !node::has_node_modules(Path::new(&cfg.root)) {
            issues.push(ProjectEnvIssue {
                project_id: cfg.project_id.clone(),
                project_name: cfg.package.clone(),
                kind: cfg.kind.clone(),
                env_id: None,
                message: format!(
                    "前端项目 {} 尚未检测到 node_modules，请先安装项目依赖",
                    cfg.package
                ),
            });
        }
        issues
    }

    fn prepare_launch(
        &self,
        cfg: &Config,
        _logs: &Path,
        env: &EnvResolver,
        extra_env: &BTreeMap<String, String>,
    ) -> Result<Launch> {
        node::command(cfg, env, extra_env)
    }
}

pub const BUILTIN_KINDS: &[&str] = &["maven", "gradle", "cargo", "node"];

#[inline]
pub fn supports_jvm_args(kind: &str) -> bool {
    matches!(kind, "maven" | "gradle")
}

/// Central registry of all project language adapters.
pub struct AdapterRegistry {
    adapters: Vec<Box<dyn ProjectAdapter>>,
}

impl AdapterRegistry {
    pub fn builtin() -> Self {
        Self {
            adapters: vec![
                Box::new(CargoAdapter),
                Box::new(MavenAdapter),
                Box::new(GradleAdapter),
                Box::new(NodeAdapter),
            ],
        }
    }

    pub fn get(&self, kind: &str) -> Option<&dyn ProjectAdapter> {
        self.adapters
            .iter()
            .find(|a| a.metadata().kind == kind)
            .map(|a| a.as_ref())
    }

    pub fn all(&self) -> &[Box<dyn ProjectAdapter>] {
        &self.adapters
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adapter_registry_exposes_metadata_uniformly() {
        let reg = AdapterRegistry::builtin();
        assert!(reg.get("maven").unwrap().metadata().supports_jvm_args);
        assert!(reg.get("gradle").unwrap().metadata().supports_jvm_args);
        assert!(!reg.get("cargo").unwrap().metadata().supports_jvm_args);
        assert!(!reg.get("node").unwrap().metadata().has_build_step);
        for &kind in BUILTIN_KINDS {
            assert_eq!(
                reg.get(kind).unwrap().metadata().supports_jvm_args,
                supports_jvm_args(kind)
            );
        }
    }
}
