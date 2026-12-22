//! Zero-downtime source-watch auto-reload ("build before swap / 编译失败不断服")
//! and frontend / backend HMR & reload telemetry.

use crate::store::Config;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap},
    fs,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{Condvar, Mutex, LazyLock},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(450);
const WATCH_DEBOUNCE_WINDOW: Duration = Duration::from_millis(350);
const LOG_TAIL_WINDOW_BYTES: u64 = 48 * 1024;
const MAX_WATCHED_FILES_PER_TARGET: usize = 25_000;

static ANSI_ESCAPE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[[0-9;]*[A-Za-z]").unwrap());

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReloadCapability {
    /// `"native_hmr"` | `"framework_reload"` | `"hotswap"` | `"source_watch"`
    pub mode: String,
    /// Concise badge label, e.g. `"Vue HMR (Vite)"`, `"React Fast Refresh"`, `"Spring DevTools"`.
    pub label: String,
    pub supports_watch: bool,
    pub supports_hotswap: bool,
    pub native_hmr: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReloadStateView {
    pub config_id: String,
    pub watch_enabled: bool,
    /// `"idle"` | `"watching"` | `"rebuilding"` | `"reloaded"` | `"build_failed"`
    pub watch_phase: String,
    pub reload_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_changed_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_reload_at_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hmr_last_event: Option<String>,
    pub hmr_update_count: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_hotswap_summary: Option<String>,
    pub capability: ReloadCapability,
}

#[derive(Clone, Debug, Default)]
struct WatchRuntimeRecord {
    watch_phase: String,
    reload_count: u64,
    last_changed_file: Option<String>,
    last_reload_at_ms: Option<u64>,
    last_error: Option<String>,
    last_hotswap_summary: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct LogTelemetryCache {
    run_id: String,
    stdout_len: u64,
    stderr_len: u64,
    hmr_last_event: Option<String>,
    hmr_update_count: u64,
}

#[derive(Default)]
struct WatchHubInner {
    records: HashMap<String, WatchRuntimeRecord>,
    telemetry: HashMap<String, LogTelemetryCache>,
    capabilities: HashMap<String, (u64, ReloadCapability)>,
    wake_generation: u64,
}

#[derive(Default)]
pub struct WatchHub {
    inner: Mutex<WatchHubInner>,
    cvar: Condvar,
}

impl WatchHub {
    pub fn notify_change(&self) {
        let mut guard = self.inner.lock().unwrap();
        guard.wake_generation = guard.wake_generation.wrapping_add(1);
        self.cvar.notify_all();
    }

    pub fn wait_or_timeout(&self, last_gen: u64, timeout: Option<Duration>) -> u64 {
        let mut guard = self.inner.lock().unwrap();
        if guard.wake_generation != last_gen {
            return guard.wake_generation;
        }
        match timeout {
            Some(dur) => {
                let (g, _) = self.cvar.wait_timeout(guard, dur).unwrap();
                g.wake_generation
            }
            None => {
                guard = self.cvar.wait(guard).unwrap();
                guard.wake_generation
            }
        }
    }

    pub fn generation(&self) -> u64 {
        self.inner.lock().unwrap().wake_generation
    }

    pub fn set_watch_phase(
        &self,
        config_id: &str,
        phase: &str,
        changed_file: Option<String>,
        error: Option<String>,
        increment_reload: bool,
    ) {
        let mut guard = self.inner.lock().unwrap();
        let entry = guard.records.entry(config_id.to_owned()).or_default();
        entry.watch_phase = phase.to_owned();
        if let Some(file) = changed_file {
            entry.last_changed_file = Some(file);
        }
        entry.last_error = error;
        if increment_reload {
            entry.reload_count = entry.reload_count.saturating_add(1);
            entry.last_reload_at_ms = Some(crate::hotswap::now_epoch_ms());
        }
    }

    pub fn clear_watch_error_on_manual_action(&self, config_id: &str) {
        let mut guard = self.inner.lock().unwrap();
        if let Some(entry) = guard.records.get_mut(config_id) {
            entry.last_error = None;
            if entry.watch_phase == "build_failed" {
                entry.watch_phase = "idle".into();
            }
        }
    }

    pub fn record_hotswap_summary(&self, config_id: &str, summary: String) {
        let mut guard = self.inner.lock().unwrap();
        let entry = guard.records.entry(config_id.to_owned()).or_default();
        entry.last_hotswap_summary = Some(summary);
        entry.last_reload_at_ms = Some(crate::hotswap::now_epoch_ms());
    }

    pub fn remove_configs(&self, config_ids: &[String]) {
        let mut guard = self.inner.lock().unwrap();
        for id in config_ids {
            guard.records.remove(id);
            guard.telemetry.remove(id);
            guard.capabilities.remove(id);
        }
    }

    pub fn snapshot_for_configs(
        &self,
        configs: &[Config],
        watched_ids: &std::collections::HashSet<String>,
        runs_dir: &Path,
    ) -> BTreeMap<String, ReloadStateView> {
        let mut out = BTreeMap::new();
        let mut guard = self.inner.lock().unwrap();
        for cfg in configs {
            let watch_enabled = watched_ids.contains(&cfg.id);
            let capability = resolve_cached_capability(&mut guard, cfg, runs_dir);
            let (hmr_last_event, hmr_update_count) =
                sample_run_hmr_telemetry(&mut guard, cfg, &capability, runs_dir);
            let rec = guard.records.get(&cfg.id).cloned().unwrap_or_default();
            let is_running = cfg
                .current_run
                .as_ref()
                .is_some_and(|r| r.status == "running");
            let watch_phase = if !watch_enabled {
                "idle".to_owned()
            } else if matches!(rec.watch_phase.as_str(), "rebuilding" | "build_failed" | "reloaded")
                && is_running
            {
                rec.watch_phase.clone()
            } else if is_running {
                "watching".to_owned()
            } else {
                "idle".to_owned()
            };

            out.insert(
                cfg.id.clone(),
                ReloadStateView {
                    config_id: cfg.id.clone(),
                    watch_enabled,
                    watch_phase,
                    reload_count: rec.reload_count,
                    last_changed_file: rec.last_changed_file,
                    last_reload_at_ms: rec.last_reload_at_ms,
                    last_error: if watch_enabled { rec.last_error } else { None },
                    hmr_last_event,
                    hmr_update_count,
                    last_hotswap_summary: rec.last_hotswap_summary,
                    capability,
                },
            );
        }
        out
    }
}

fn manifest_mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn resolve_cached_capability(
    inner: &mut WatchHubInner,
    cfg: &Config,
    runs_dir: &Path,
) -> ReloadCapability {
    let manifest_path = Path::new(&cfg.manifest);
    let stamp = manifest_mtime_secs(manifest_path);
    // For active JVM runs, check baseline file for exact runtime `spring-boot-devtools` presence.
    let devtools_in_run = cfg
        .current_run
        .as_ref()
        .and_then(|r| crate::hotswap::load_baseline(&runs_dir.join(&r.id)).ok())
        .is_some_and(|b| b.has_spring_devtools);

    if !devtools_in_run
        && let Some((cached_stamp, cap)) = inner.capabilities.get(&cfg.id)
        && *cached_stamp == stamp
    {
        return cap.clone();
    }

    let mut cap = detect_reload_capability(cfg);
    if devtools_in_run && matches!(cfg.kind.as_str(), "maven" | "gradle") {
        cap.mode = "framework_reload".into();
        cap.label = "Spring DevTools".into();
    }
    if !devtools_in_run {
        inner.capabilities.insert(cfg.id.clone(), (stamp, cap.clone()));
    }
    cap
}

pub fn detect_reload_capability(cfg: &Config) -> ReloadCapability {
    match cfg.kind.as_str() {
        "node" => detect_node_capability(Path::new(&cfg.manifest), &cfg.bin),
        "maven" | "gradle" => detect_jvm_capability(cfg),
        "cargo" => ReloadCapability {
            mode: "source_watch".into(),
            label: "Cargo 源码热重载".into(),
            supports_watch: true,
            supports_hotswap: false,
            native_hmr: false,
        },
        _ => ReloadCapability {
            mode: "source_watch".into(),
            label: "手动重启".into(),
            supports_watch: false,
            supports_hotswap: false,
            native_hmr: false,
        },
    }
}

fn detect_jvm_capability(cfg: &Config) -> ReloadCapability {
    let is_quarkus = cfg.bin == crate::gradle::QUARKUS_FAST_JAR_BIN;
    let manifest_raw = fs::read_to_string(&cfg.manifest).unwrap_or_default();
    let has_devtools = manifest_raw.contains("spring-boot-devtools");
    if is_quarkus {
        ReloadCapability {
            mode: "source_watch".into(),
            label: "Quarkus 源码重载".into(),
            supports_watch: true,
            supports_hotswap: false,
            native_hmr: false,
        }
    } else if has_devtools {
        ReloadCapability {
            mode: "framework_reload".into(),
            label: "Spring DevTools".into(),
            supports_watch: true,
            supports_hotswap: true,
            native_hmr: false,
        }
    } else {
        ReloadCapability {
            mode: "hotswap".into(),
            label: "JVM HotSwap".into(),
            supports_watch: true,
            supports_hotswap: true,
            native_hmr: false,
        }
    }
}

fn detect_node_capability(manifest_path: &Path, bin: &str) -> ReloadCapability {
    let Ok(raw) = fs::read_to_string(manifest_path) else {
        return ReloadCapability {
            mode: "native_hmr".into(),
            label: "Node 服务".into(),
            supports_watch: false,
            supports_hotswap: false,
            native_hmr: false,
        };
    };
    let Ok(pkg) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return ReloadCapability {
            mode: "native_hmr".into(),
            label: "Node 服务".into(),
            supports_watch: false,
            supports_hotswap: false,
            native_hmr: false,
        };
    };

    let script_cmd = pkg["scripts"][bin].as_str().unwrap_or("").trim();
    let has_dep = |name: &str| -> bool {
        pkg["dependencies"].get(name).is_some() || pkg["devDependencies"].get(name).is_some()
    };

    let lower_cmd = script_cmd.to_ascii_lowercase();
    let (label, native_hmr) = if lower_cmd.contains("next dev")
        || (lower_cmd.contains("next ") && bin.contains("dev"))
    {
        ("Next.js Fast Refresh", true)
    } else if lower_cmd.contains("nuxt dev") || lower_cmd.contains("nuxi dev") {
        ("Nuxt HMR", true)
    } else if lower_cmd.contains("svelte-kit dev")
        || (lower_cmd.contains("vite") && has_dep("@sveltejs/kit"))
    {
        ("SvelteKit HMR", true)
    } else if lower_cmd.contains("astro dev") {
        ("Astro HMR", true)
    } else if lower_cmd.contains("vitepress dev") {
        ("VitePress HMR", true)
    } else if lower_cmd.contains("rsbuild dev") || lower_cmd.contains("rspack dev") {
        ("Rspack HMR", true)
    } else if lower_cmd.contains("vite") && !lower_cmd.contains("vite preview") && !lower_cmd.contains("vite build") {
        if has_dep("vue") || has_dep("@vitejs/plugin-vue") {
            ("Vue HMR (Vite)", true)
        } else if has_dep("react")
            || has_dep("@vitejs/plugin-react")
            || has_dep("@vitejs/plugin-react-swc")
        {
            ("React Fast Refresh", true)
        } else if has_dep("svelte") || has_dep("@sveltejs/vite-plugin-svelte") {
            ("Svelte HMR (Vite)", true)
        } else if has_dep("solid-js") {
            ("Solid HMR (Vite)", true)
        } else {
            ("Vite HMR", true)
        }
    } else if lower_cmd.contains("webpack") && lower_cmd.contains("serve")
        || lower_cmd.contains("vue-cli-service serve")
        || lower_cmd.contains("react-scripts start")
    {
        ("Webpack HMR", true)
    } else if lower_cmd.contains("nest start") && lower_cmd.contains("--watch") {
        ("NestJS Watch", true)
    } else if lower_cmd.contains("bun ") && lower_cmd.contains("--hot") {
        ("Bun --hot", true)
    } else if (lower_cmd.contains("bun ") && lower_cmd.contains("--watch"))
        || lower_cmd.contains("tsx watch")
        || lower_cmd.contains("ts-node-dev")
        || lower_cmd.contains("nodemon")
        || lower_cmd.contains("node --watch")
    {
        ("Node Watch", true)
    } else if lower_cmd.contains("wrangler ") && lower_cmd.contains("dev") {
        ("Wrangler Live Reload", true)
    } else {
        ("常驻脚本", false)
    };

    ReloadCapability {
        mode: if native_hmr {
            "native_hmr".into()
        } else {
            "source_watch".into()
        },
        label: label.into(),
        // Enable Quaker zero-downtime file watch for non-HMR Node/Bun servers too (`node server.js`, `bun start`).
        supports_watch: !native_hmr,
        supports_hotswap: false,
        native_hmr,
    }
}

/// Parses live stdout/stderr tail lines to extract HMR update events and counts.
pub fn parse_hmr_events(text: &str) -> (usize, Option<String>) {
    let cleaned = ANSI_ESCAPE_RE.replace_all(text, "");
    let mut count = 0usize;
    let mut latest: Option<String> = None;

    for raw_line in cleaned.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        // Vite / Vue / React / SvelteKit / Astro HMR lines
        if let Some(pos) = lower.find("hmr update ") {
            count += 1;
            let target = line[pos + "hmr update ".len()..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches(',');
            latest = Some(if target.is_empty() {
                "HMR 模块已热更新".into()
            } else {
                format!("HMR 更新 {target}")
            });
        } else if let Some(pos) = lower.find("page reload ") {
            count += 1;
            let target = line[pos + "page reload ".len()..]
                .split_whitespace()
                .next()
                .unwrap_or("");
            latest = Some(if target.is_empty() {
                "页面已自动重载".into()
            } else {
                format!("页面重载 {target}")
            });
        } else if lower.contains("[fast refresh] done")
            || (lower.contains("fast refresh") && lower.contains("rebuilding"))
            || (lower.contains("✓ compiled") && (lower.contains("ms") || lower.contains("modules")))
            || (lower.contains("hmr") && (lower.contains("updated") || lower.contains("reloaded")))
            || lower.contains("restarting due to changes")
            || lower.contains("file change detected. starting incremental compilation")
            || lower.contains("reloading application context")
        {
            count += 1;
            latest = Some(truncate_event(line, 44));
        }
    }
    (count, latest)
}

fn truncate_event(s: &str, max_chars: usize) -> String {
    let mut out = String::new();
    for (idx, ch) in s.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn sample_run_hmr_telemetry(
    inner: &mut WatchHubInner,
    cfg: &Config,
    cap: &ReloadCapability,
    runs_dir: &Path,
) -> (Option<String>, u64) {
    if !cap.native_hmr && cap.mode != "framework_reload" {
        return (None, 0);
    }
    let Some(run) = cfg.current_run.as_ref() else {
        inner.telemetry.remove(&cfg.id);
        return (None, 0);
    };
    let run_dir = runs_dir.join(&run.id);
    let stdout_path = run_dir.join("stdout");
    let stderr_path = run_dir.join("stderr");
    let stdout_len = fs::metadata(&stdout_path).map(|m| m.len()).unwrap_or(0);
    let stderr_len = fs::metadata(&stderr_path).map(|m| m.len()).unwrap_or(0);

    if let Some(cached) = inner.telemetry.get(&cfg.id)
        && cached.run_id == run.id
        && cached.stdout_len == stdout_len
        && cached.stderr_len == stderr_len
    {
        return (cached.hmr_last_event.clone(), cached.hmr_update_count);
    }

    let mut combined = read_file_tail(&stdout_path, LOG_TAIL_WINDOW_BYTES);
    let err_tail = read_file_tail(&stderr_path, LOG_TAIL_WINDOW_BYTES / 2);
    if !err_tail.is_empty() {
        combined.push('\n');
        combined.push_str(&err_tail);
    }
    let (count, last_event) = parse_hmr_events(&combined);
    let prev_count = inner
        .telemetry
        .get(&cfg.id)
        .filter(|c| c.run_id == run.id)
        .map(|c| c.hmr_update_count)
        .unwrap_or(0);
    let hmr_update_count = prev_count.max(count as u64);
    let hmr_last_event = last_event.or_else(|| {
        inner
            .telemetry
            .get(&cfg.id)
            .filter(|c| c.run_id == run.id)
            .and_then(|c| c.hmr_last_event.clone())
    });

    inner.telemetry.insert(
        cfg.id.clone(),
        LogTelemetryCache {
            run_id: run.id.clone(),
            stdout_len,
            stderr_len,
            hmr_last_event: hmr_last_event.clone(),
            hmr_update_count,
        },
    );
    (hmr_last_event, hmr_update_count)
}

fn read_file_tail(path: &Path, max_bytes: u64) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return String::new();
    };
    let Ok(meta) = file.metadata() else {
        return String::new();
    };
    let len = meta.len();
    if len == 0 {
        return String::new();
    }
    let start = len.saturating_sub(max_bytes);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return String::new();
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    if file.take(len - start).read_to_end(&mut buf).is_err() {
        return String::new();
    }
    String::from_utf8_lossy(&buf).into_owned()
}

// ============================================================================
// Source Tree Fingerprint Scanner & Background Watch Loop
// ============================================================================

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SourceTreeSnapshot {
    pub files: BTreeMap<PathBuf, (u64, u128)>,
}

impl SourceTreeSnapshot {
    pub fn first_changed_relative(
        &self,
        newer: &SourceTreeSnapshot,
        root: &Path,
    ) -> Option<String> {
        for (path, meta) in &newer.files {
            if self.files.get(path) != Some(meta) {
                return Some(display_relative(path, root));
            }
        }
        for path in self.files.keys() {
            if !newer.files.contains_key(path) {
                return Some(display_relative(path, root));
            }
        }
        None
    }
}

fn display_relative(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .to_string_lossy()
        .replace('\\', "/")
}

pub fn scan_source_tree(cfg: &Config) -> SourceTreeSnapshot {
    let root = Path::new(&cfg.root);
    let module_dir = Path::new(&cfg.manifest).parent().unwrap_or(root);
    let mut files = BTreeMap::new();

    // Always watch both root and module manifests if distinct
    for dir in [root, module_dir] {
        if dir.is_dir() {
            walk_watched_dir(dir, &cfg.kind, &mut files);
        }
    }
    SourceTreeSnapshot { files }
}

fn is_ignored_dir_name(name: &str) -> bool {
    name.starts_with('.')
        || matches!(
            name,
            "target"
                | "build"
                | "out"
                | "node_modules"
                | "dist"
                | ".gradle"
                | ".mvn"
                | ".next"
                | ".nuxt"
                | ".output"
                | ".svelte-kit"
                | "coverage"
                | "__pycache__"
        )
}

fn is_watched_source_file(path: &Path, kind: &str) -> bool {
    let Some(file_name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if file_name.starts_with('.')
        || file_name.ends_with('~')
        || file_name.ends_with(".swp")
        || file_name.ends_with(".tmp")
    {
        return false;
    }
    if matches!(
        file_name,
        "Cargo.toml"
            | "Cargo.lock"
            | "build.rs"
            | "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "settings.gradle"
            | "settings.gradle.kts"
            | "gradle.properties"
            | "package.json"
            | "tsconfig.json"
    ) {
        return true;
    }
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    match kind {
        "cargo" => matches!(ext, "rs" | "toml" | "sql" | "proto"),
        "maven" | "gradle" => matches!(
            ext,
            "java" | "kt" | "kts" | "groovy" | "xml" | "yml" | "yaml" | "properties" | "sql" | "graphql" | "proto"
        ),
        "node" => matches!(
            ext,
            "js" | "mjs" | "cjs" | "ts" | "mts" | "cts" | "jsx" | "tsx" | "json" | "env"
        ),
        _ => false,
    }
}

fn walk_watched_dir(dir: &Path, kind: &str, out: &mut BTreeMap<PathBuf, (u64, u128)>) {
    if out.len() >= MAX_WATCHED_FILES_PER_TARGET {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        if out.len() >= MAX_WATCHED_FILES_PER_TARGET {
            break;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            if let Some(name) = path.file_name().and_then(|n| n.to_str())
                && !is_ignored_dir_name(name)
            {
                walk_watched_dir(&path, kind, out);
            }
        } else if ft.is_file()
            && is_watched_source_file(&path, kind)
            && let Ok(meta) = entry.metadata()
        {
            let mtime_ns = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            out.insert(path, (meta.len(), mtime_ns));
        }
    }
}

struct TargetWatchTracker {
    run_id: String,
    baseline: SourceTreeSnapshot,
    pending: Option<(SourceTreeSnapshot, SystemTime, String)>,
}

pub(crate) fn spawn_watch_worker(backend: std::sync::Arc<crate::Backend>) {
    let _ = std::thread::Builder::new()
        .name("quaker-source-watcher".into())
        .spawn(move || run_watch_loop(backend));
}

fn run_watch_loop(backend: std::sync::Arc<crate::Backend>) {
    let mut trackers: HashMap<String, TargetWatchTracker> = HashMap::new();
    let mut last_gen = backend.watch_hub.generation();

    loop {
        if backend.restart_reply.read().unwrap().is_none() {
            break;
        }

        let watched_ids = backend.db.watched_config_ids().unwrap_or_default();
        if watched_ids.is_empty() {
            trackers.clear();
            last_gen = backend.watch_hub.wait_or_timeout(last_gen, None);
            continue;
        }

        let mut active_watched = Vec::new();
        for config_id in &watched_ids {
            if let Ok(cfg) = backend.db.config(config_id)
                && let Some(run_id) = cfg
                    .current_run
                    .as_ref()
                    .filter(|r| r.status == "running")
                    .map(|r| r.id.clone())
            {
                active_watched.push((cfg, run_id));
            }
        }

        trackers.retain(|id, _| active_watched.iter().any(|(c, _)| &c.id == id));

        if active_watched.is_empty() {
            // Sleep quietly when watched configs exist but none are currently running;
            // `Backend::start` wakes `watch_hub` as soon as a service starts!
            last_gen = backend
                .watch_hub
                .wait_or_timeout(last_gen, Some(Duration::from_secs(3)));
            continue;
        }

        let now = SystemTime::now();
        for (cfg, run_id) in active_watched {
            let root = PathBuf::from(&cfg.root);
            let current_tree = scan_source_tree(&cfg);
            let Some(tracker) = trackers.get_mut(&cfg.id) else {
                trackers.insert(
                    cfg.id.clone(),
                    TargetWatchTracker {
                        run_id,
                        baseline: current_tree,
                        pending: None,
                    },
                );
                continue;
            };

            if tracker.run_id != run_id {
                tracker.run_id = run_id;
                tracker.baseline = current_tree;
                tracker.pending = None;
                continue;
            }

            if current_tree == tracker.baseline {
                tracker.pending = None;
                continue;
            }

            let changed_rel = tracker
                .baseline
                .first_changed_relative(&current_tree, &root)
                .unwrap_or_else(|| "源码变更".into());

            let ready_to_fire = match &mut tracker.pending {
                None => {
                    tracker.pending = Some((current_tree, now, changed_rel));
                    false
                }
                Some((pending_tree, first_seen, pending_rel)) => {
                    if *pending_tree != current_tree {
                        *pending_tree = current_tree;
                        *first_seen = now;
                        *pending_rel = changed_rel;
                        false
                    } else {
                        now.duration_since(*first_seen).unwrap_or_default() >= WATCH_DEBOUNCE_WINDOW
                    }
                }
            };

            if ready_to_fire {
                let (settled_tree, _, trigger_file) = tracker.pending.take().unwrap();
                match backend.reload_running_on_watch(&cfg.id, &tracker.run_id, &trigger_file) {
                    Ok(Some(new_run)) => {
                        tracker.run_id = new_run.id;
                        tracker.baseline = scan_source_tree(&cfg);
                    }
                    Ok(None) => {
                        // DevTools incremental compile succeeded in-place without changing run_id
                        tracker.baseline = settled_tree;
                    }
                    Err(err_msg) => {
                        // Advance baseline to `settled_tree` so we don't spin-loop recompiling the
                        // exact same syntax error every 450ms; the next file save will immediately
                        // trigger a fresh rebuild while the old service keeps running!
                        if err_msg != "__BUSY_RETRY__" {
                            tracker.baseline = settled_tree;
                        }
                    }
                }
            }
        }

        last_gen = backend
            .watch_hub
            .wait_or_timeout(last_gen, Some(WATCH_POLL_INTERVAL));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn detects_vue_react_nextjs_and_spring_devtools_capabilities() {
        let tmp = std::env::temp_dir().join(format!("quaker-reload-cap-{}", Uuid::new_v4()));
        fs::create_dir_all(&tmp).unwrap();

        let vue_pkg = tmp.join("package.json");
        fs::write(
            &vue_pkg,
            r#"{
                "name": "cma-web",
                "scripts": { "dev": "vite --host", "start": "node server.js" },
                "dependencies": { "vue": "^3.5.0" },
                "devDependencies": { "vite": "^6.0.0", "@vitejs/plugin-vue": "^5.0.0" }
            }"#,
        )
        .unwrap();

        let vue_cap = detect_node_capability(&vue_pkg, "dev");
        assert_eq!(vue_cap.label, "Vue HMR (Vite)");
        assert!(vue_cap.native_hmr);
        assert!(!vue_cap.supports_watch);

        let plain_node_cap = detect_node_capability(&vue_pkg, "start");
        assert_eq!(plain_node_cap.label, "常驻脚本");
        assert!(!plain_node_cap.native_hmr);
        assert!(plain_node_cap.supports_watch);

        let react_pkg = tmp.join("react-package.json");
        fs::write(
            &react_pkg,
            r#"{
                "scripts": { "dev": "vite" },
                "dependencies": { "react": "^19.0.0" }
            }"#,
        )
        .unwrap();
        let react_cap = detect_node_capability(&react_pkg, "dev");
        assert_eq!(react_cap.label, "React Fast Refresh");
        assert!(react_cap.native_hmr);

        let next_pkg = tmp.join("next-package.json");
        fs::write(
            &next_pkg,
            r#"{ "scripts": { "dev": "next dev --turbopack" } }"#,
        )
        .unwrap();
        let next_cap = detect_node_capability(&next_pkg, "dev");
        assert_eq!(next_cap.label, "Next.js Fast Refresh");
        assert!(next_cap.native_hmr);

        let _ = fs::remove_dir_all(&tmp);
    }

    #[test]
    fn parses_vite_hmr_and_nextjs_fast_refresh_log_events() {
        let log = "\u{1b}[32m10:15:02 AM\u{1b}[0m [vite] hmr update /src/App.vue\n\
                   10:15:09 AM [vite] hmr update /src/components/Header.vue, /src/style.css\n\
                   ✓ Compiled /dashboard in 42ms (318 modules)\n";
        let (count, latest) = parse_hmr_events(log);
        assert_eq!(count, 3);
        assert_eq!(
            latest.as_deref(),
            Some("✓ Compiled /dashboard in 42ms (318 modules)")
        );

        let vite_only = "10:15:02 [vite] hmr update /src/views/Home.vue (x2)\n";
        let (c2, l2) = parse_hmr_events(vite_only);
        assert_eq!(c2, 1);
        assert_eq!(l2.as_deref(), Some("HMR 更新 /src/views/Home.vue"));
    }
}
