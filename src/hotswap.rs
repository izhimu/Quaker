//! JVM bytecode HotSwap (`java.lang.instrument.Instrumentation#redefineClasses`) and
//! Spring Boot DevTools co-existence engine for Maven and Gradle targets.

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{SystemTime, UNIX_EPOCH},
};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const HOTSWAP_BASELINE_FILENAME: &str = "hotswap-baseline.json";
const HOTSWAP_AGENT_DIRNAME: &str = "hotswap-agent-v1";
const HOTSWAP_AGENT_CLASS_NAME: &str = "quaker.hotswap.QuakerHotSwapAgent";
const HOTSWAP_AGENT_JAR_NAME: &str = "quaker-hotswap-agent.jar";

const HOTSWAP_AGENT_JAVA_SOURCE: &str = r#"package quaker.hotswap;

import java.io.BufferedReader;
import java.io.BufferedWriter;
import java.lang.instrument.ClassDefinition;
import java.lang.instrument.Instrumentation;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.nio.file.Paths;
import java.util.ArrayList;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

public final class QuakerHotSwapAgent {
    private QuakerHotSwapAgent() {}

    public static void agentmain(String agentArgs, Instrumentation inst) {
        if (agentArgs == null || agentArgs.trim().isEmpty()) {
            return;
        }
        String[] parts = agentArgs.split("\t", 2);
        if (parts.length != 2) {
            return;
        }
        Path reqPath = Paths.get(parts[0]);
        Path respPath = Paths.get(parts[1]);
        try {
            if (!inst.isRedefineClassesSupported()) {
                writeResponse(respPath, "UNSUPPORTED", "当前 JVM 不支持运行期类重定义 (Can-Redefine-Classes=false)", null, null);
                return;
            }
            List<String[]> requested = new ArrayList<String[]>();
            try (BufferedReader reader = Files.newBufferedReader(reqPath, StandardCharsets.UTF_8)) {
                String line;
                while ((line = reader.readLine()) != null) {
                    String trimmed = line.trim();
                    if (trimmed.isEmpty()) {
                        continue;
                    }
                    int tab = trimmed.indexOf('\t');
                    if (tab <= 0 || tab + 1 >= trimmed.length()) {
                        continue;
                    }
                    requested.add(new String[] { trimmed.substring(0, tab), trimmed.substring(tab + 1) });
                }
            }

            Map<String, List<Class<?>>> loadedByName = new HashMap<String, List<Class<?>>>();
            for (Class<?> cls : inst.getAllLoadedClasses()) {
                if (cls == null || cls.isArray() || cls.isPrimitive()) {
                    continue;
                }
                String name = cls.getName();
                List<Class<?>> bucket = loadedByName.get(name);
                if (bucket == null) {
                    bucket = new ArrayList<Class<?>>(1);
                    loadedByName.put(name, bucket);
                }
                bucket.add(cls);
            }

            List<ClassDefinition> defs = new ArrayList<ClassDefinition>();
            List<String> updated = new ArrayList<String>();
            List<String> pending = new ArrayList<String>();

            for (String[] entry : requested) {
                String binaryName = entry[0];
                Path classFile = Paths.get(entry[1]);
                byte[] bytecode = Files.readAllBytes(classFile);
                List<Class<?>> classes = loadedByName.get(binaryName);
                if (classes == null || classes.isEmpty()) {
                    pending.add(binaryName);
                    continue;
                }
                boolean added = false;
                for (Class<?> cls : classes) {
                    if (inst.isModifiableClass(cls)) {
                        defs.add(new ClassDefinition(cls, bytecode));
                        added = true;
                    }
                }
                if (added) {
                    updated.add(binaryName);
                } else {
                    pending.add(binaryName);
                }
            }

            if (!defs.isEmpty()) {
                inst.redefineClasses(defs.toArray(new ClassDefinition[0]));
            }
            writeResponse(respPath, "OK", "redefined=" + defs.size(), updated, pending);
        } catch (UnsupportedOperationException e) {
            writeResponse(respPath, "STRUCTURAL_CHANGE", sanitize(e.getClass().getSimpleName() + ": " + e.getMessage()), null, null);
        } catch (Throwable t) {
            String msg = sanitize(t.getClass().getName() + ": " + t.getMessage());
            String code = (t instanceof VerifyError || t instanceof ClassFormatError || t instanceof NoClassDefFoundError || t instanceof LinkageError)
                ? "BYTECODE_ERROR"
                : "ERROR";
            writeResponse(respPath, code, msg, null, null);
        }
    }

    private static String sanitize(String s) {
        if (s == null) {
            return "";
        }
        return s.replace('\r', ' ').replace('\n', ' ').trim();
    }

    private static void writeResponse(Path respPath, String status, String message, List<String> updated, List<String> pending) {
        try (BufferedWriter writer = Files.newBufferedWriter(respPath, StandardCharsets.UTF_8)) {
            writer.write("STATUS=" + status);
            writer.newLine();
            writer.write("MESSAGE=" + sanitize(message));
            writer.newLine();
            if (updated != null) {
                for (String name : updated) {
                    writer.write("UPDATED=" + name);
                    writer.newLine();
                }
            }
            if (pending != null) {
                for (String name : pending) {
                    writer.write("PENDING=" + name);
                    writer.newLine();
                }
            }
        } catch (Throwable ignored) {
        }
    }
}
"#;

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct HotswapBaseline {
    pub kind: String,
    pub java_executable: PathBuf,
    pub classes_dirs: Vec<PathBuf>,
    pub has_spring_devtools: bool,
    pub is_packaged_jar: bool,
    /// Map of `"<dir_index>:<relative_class_path>"` -> hex SHA-256 digest.
    pub class_hashes: BTreeMap<String, String>,
    pub captured_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HotswapReport {
    pub config_id: String,
    pub run_id: String,
    pub pid: u32,
    /// `"redefined"` | `"devtools_triggered"` | `"no_changes"`
    pub mode: String,
    pub updated_classes: Vec<String>,
    pub pending_load_classes: Vec<String>,
    pub removed_classes: Vec<String>,
    pub message: String,
}

pub fn now_epoch_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

pub fn classpath_has_spring_devtools(entries: &[PathBuf]) -> bool {
    entries.iter().any(|entry| {
        entry
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with("spring-boot-devtools"))
    })
}

pub fn extract_classes_dirs(entries: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    for entry in entries {
        if entry.is_dir() && !dirs.contains(entry) {
            dirs.push(entry.clone());
        }
    }
    dirs
}

pub fn write_baseline(
    run_logs_dir: &Path,
    kind: &str,
    java_executable: &Path,
    entries: &[PathBuf],
    is_packaged_jar: bool,
) -> Result<HotswapBaseline> {
    let classes_dirs = if is_packaged_jar {
        Vec::new()
    } else {
        extract_classes_dirs(entries)
    };
    let has_spring_devtools = classpath_has_spring_devtools(entries);
    let class_hashes = snapshot_class_hashes(&classes_dirs)?;
    let baseline = HotswapBaseline {
        kind: kind.to_owned(),
        java_executable: java_executable.to_path_buf(),
        classes_dirs,
        has_spring_devtools,
        is_packaged_jar,
        class_hashes,
        captured_at_ms: now_epoch_ms(),
    };
    save_baseline(run_logs_dir, &baseline)?;
    Ok(baseline)
}

pub fn load_baseline(run_logs_dir: &Path) -> Result<HotswapBaseline> {
    let path = run_logs_dir.join(HOTSWAP_BASELINE_FILENAME);
    let raw = fs::read_to_string(&path).with_context(|| {
        format!(
            "未找到当前运行实例的热更新基线（{}），请重启该 JVM 服务后再执行热更新",
            path.display()
        )
    })?;
    serde_json::from_str(&raw).context("解析 JVM 热更新基线文件失败")
}

pub fn save_baseline(run_logs_dir: &Path, baseline: &HotswapBaseline) -> Result<()> {
    let path = run_logs_dir.join(HOTSWAP_BASELINE_FILENAME);
    let data = serde_json::to_vec_pretty(baseline)?;
    let mut tmp = tempfile::NamedTempFile::new_in(run_logs_dir)?;
    tmp.write_all(&data)?;
    tmp.persist(&path)?;
    Ok(())
}

/// Scans `classes_dirs` for `*.class` files and returns `"<dir_idx>:<rel_slash_path>" -> sha256_hex`.
pub fn snapshot_class_hashes(classes_dirs: &[PathBuf]) -> Result<BTreeMap<String, String>> {
    let mut map = BTreeMap::new();
    for (idx, root) in classes_dirs.iter().enumerate() {
        if !root.is_dir() {
            continue;
        }
        collect_class_hashes_in_dir(idx, root, root, &mut map)?;
    }
    Ok(map)
}

fn collect_class_hashes_in_dir(
    dir_idx: usize,
    root: &Path,
    current: &Path,
    out: &mut BTreeMap<String, String>,
) -> Result<()> {
    let entries = match fs::read_dir(current) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            continue;
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_class_hashes_in_dir(dir_idx, root, &path, out)?;
        } else if file_type.is_file()
            && path.extension().and_then(|e| e.to_str()) == Some("class")
            && path.file_name().and_then(|n| n.to_str()) != Some("module-info.class")
            && path.file_name().and_then(|n| n.to_str()) != Some("package-info.class")
        {
            let rel = path
                .strip_prefix(root)
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let bytes = fs::read(&path)?;
            let digest = format!("{:x}", Sha256::digest(&bytes));
            out.insert(format!("{dir_idx}:{rel}"), digest);
        }
    }
    Ok(())
}

#[derive(Debug, Default)]
pub struct ClassDiff {
    /// `(binary_class_name, absolute_class_file_path)`
    pub changed_or_added: Vec<(String, PathBuf)>,
    pub removed: Vec<String>,
    pub next_hashes: BTreeMap<String, String>,
}

pub fn diff_classes(baseline: &HotswapBaseline) -> Result<ClassDiff> {
    let next_hashes = snapshot_class_hashes(&baseline.classes_dirs)?;
    let mut changed_by_class: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut removed = Vec::new();

    for (key, hash) in &next_hashes {
        if baseline.class_hashes.get(key) != Some(hash)
            && let Some((binary_name, file_path)) = resolve_class_key(key, &baseline.classes_dirs)
        {
            // Earlier classpath entries take precedence in JVM class loading; `iter()` visits
            // `dir_idx` in ascending order, so keep the first winning entry on collision.
            changed_by_class.entry(binary_name).or_insert(file_path);
        }
    }

    for key in baseline.class_hashes.keys() {
        if !next_hashes.contains_key(key)
            && let Some((binary_name, _)) = resolve_class_key(key, &baseline.classes_dirs)
            && !changed_by_class.contains_key(&binary_name)
            && !removed.contains(&binary_name)
        {
            removed.push(binary_name);
        }
    }

    Ok(ClassDiff {
        changed_or_added: changed_by_class.into_iter().collect(),
        removed,
        next_hashes,
    })
}

fn resolve_class_key(key: &str, classes_dirs: &[PathBuf]) -> Option<(String, PathBuf)> {
    let (idx_str, rel) = key.split_once(':')?;
    let idx: usize = idx_str.parse().ok()?;
    let dir = classes_dirs.get(idx)?;
    let stem = rel.strip_suffix(".class")?;
    if stem.is_empty() {
        return None;
    }
    let binary_name = stem.replace('/', ".");
    let file_path = dir.join(rel);
    Some((binary_name, file_path))
}

fn jdk_tool(java_executable: &Path, tool_base: &str) -> Result<PathBuf> {
    let exe_name = if cfg!(windows) {
        format!("{tool_base}.exe")
    } else {
        tool_base.to_owned()
    };
    if let Some(bin_dir) = java_executable.parent() {
        let candidate = bin_dir.join(&exe_name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    if let Ok(canonical_java) = crate::platform::canonicalize(java_executable)
        && let Some(bin_dir) = canonical_java.parent()
    {
        let candidate = bin_dir.join(&exe_name);
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    bail!(
        "当前运行的是 JRE 而非完整 JDK（未在 {} 同目录找到 {}），无法执行字节码热更新",
        java_executable.display(),
        exe_name
    )
}

/// Ensures `quaker-hotswap-agent.jar` is compiled (targeting `--release 8` bytecode for
/// universal JDK 8..25 compatibility) and packaged with `Can-Redefine-Classes: true`.
pub fn ensure_agent_jar(state_dir: &Path, java_executable: &Path) -> Result<PathBuf> {
    let agent_dir = state_dir.join(HOTSWAP_AGENT_DIRNAME);
    crate::private_dir(&agent_dir)?;
    let jar_path = agent_dir.join(HOTSWAP_AGENT_JAR_NAME);
    let source_stamp = format!("{:x}", Sha256::digest(HOTSWAP_AGENT_JAVA_SOURCE.as_bytes()));
    let stamp_path = agent_dir.join("agent.sha256");
    if jar_path.is_file()
        && fs::read_to_string(&stamp_path)
            .ok()
            .is_some_and(|s| s.trim() == source_stamp)
    {
        return Ok(jar_path);
    }

    let lock_file = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(agent_dir.join("agent.lock"))?;
    lock_file.lock()?;

    if jar_path.is_file()
        && fs::read_to_string(&stamp_path)
            .ok()
            .is_some_and(|s| s.trim() == source_stamp)
    {
        return Ok(jar_path);
    }

    let javac = jdk_tool(java_executable, "javac")?;
    let build_tmp = tempfile::Builder::new()
        .prefix("agent-build-")
        .tempdir_in(&agent_dir)?;
    let pkg_dir = build_tmp.path().join("src/quaker/hotswap");
    let out_dir = build_tmp.path().join("classes");
    fs::create_dir_all(&pkg_dir)?;
    fs::create_dir_all(&out_dir)?;
    let java_src = pkg_dir.join("QuakerHotSwapAgent.java");
    fs::write(&java_src, HOTSWAP_AGENT_JAVA_SOURCE)?;

    // Try `--release 8` first (JDK 9+); fall back to `-source 1.8 -target 1.8` for JDK 8.
    let mut cmd = Command::new(&javac);
    crate::platform::configure_background_command(&mut cmd);
    let output = cmd
        .args(["--release", "8", "-encoding", "UTF-8", "-d"])
        .arg(&out_dir)
        .arg(&java_src)
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("调用 javac 失败：{}", javac.display()))?;
    if !output.status.success() {
        let mut fallback = Command::new(&javac);
        crate::platform::configure_background_command(&mut fallback);
        let fb_out = fallback
            .args([
                "-source",
                "1.8",
                "-target",
                "1.8",
                "-encoding",
                "UTF-8",
                "-d",
            ])
            .arg(&out_dir)
            .arg(&java_src)
            .stdin(Stdio::null())
            .output()
            .with_context(|| format!("调用 javac 失败：{}", javac.display()))?;
        ensure!(
            fb_out.status.success(),
            "编译内置 HotSwap Java Agent 失败：{}",
            String::from_utf8_lossy(&fb_out.stderr).trim()
        );
    }

    let compiled_class = out_dir.join("quaker/hotswap/QuakerHotSwapAgent.class");
    let class_bytes =
        fs::read(&compiled_class).context("未生成 QuakerHotSwapAgent.class 字节码")?;

    let manifest = format!(
        "Manifest-Version: 1.0\r\nAgent-Class: {HOTSWAP_AGENT_CLASS_NAME}\r\nCan-Redefine-Classes: true\r\nCan-Retransform-Classes: true\r\n\r\n"
    );

    let mut tmp_jar = tempfile::NamedTempFile::new_in(&agent_dir)?;
    {
        let mut zip = ZipWriter::new(&mut tmp_jar);
        let opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
        zip.start_file("META-INF/MANIFEST.MF", opts)?;
        zip.write_all(manifest.as_bytes())?;
        zip.start_file("quaker/hotswap/QuakerHotSwapAgent.class", opts)?;
        zip.write_all(&class_bytes)?;
        zip.finish()?;
    }
    tmp_jar.persist(&jar_path)?;
    fs::write(&stamp_path, &source_stamp)?;
    Ok(jar_path)
}

pub fn verify_target_jvm_pid(pid: u32) -> Result<()> {
    ensure!(pid > 0, "无效的 JVM 进程 PID");
    #[cfg(target_os = "linux")]
    {
        let status_path = PathBuf::from(format!("/proc/{pid}/status"));
        let status = fs::read_to_string(&status_path)
            .with_context(|| format!("目标 JVM 进程 {pid} 已退出或不可访问"))?;
        // SAFETY: `geteuid` has no preconditions and is thread-safe.
        let my_uid = unsafe { libc::geteuid() };
        if let Some(uid_line) = status.lines().find(|l| l.starts_with("Uid:"))
            && let Some(real_uid) = uid_line
                .split_whitespace()
                .nth(1)
                .and_then(|s| s.parse::<u32>().ok())
        {
            ensure!(
                real_uid == my_uid,
                "目标进程 PID {pid} 属于其他用户 (uid={real_uid})，已拒绝热更新注入"
            );
        }
        let comm = fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default();
        let trimmed = comm.trim();
        ensure!(
            trimmed.starts_with("java"),
            "目标进程 PID {pid} 不是标准 JVM 进程（comm={trimmed}）"
        );
    }
    Ok(())
}

#[derive(Debug)]
pub enum AgentOutcome {
    Redefined {
        updated: Vec<String>,
        pending: Vec<String>,
    },
    StructuralChange(String),
    Failed(String),
}

fn quote_jcmd_dcmd_arg(s: &str) -> String {
    // HotSpot's DiagnosticCommand DCmdParser splits unquoted whitespace inside the concatenated
    // `jcmd <pid> JVMTI.agent_load <jar> <options>` line! Wrapping each argument in double quotes
    // (escaping any embedded `\` or `"`) preserves paths containing spaces across all JDKs.
    let mut out = String::with_capacity(s.len() + 4);
    out.push('"');
    for ch in s.chars() {
        if ch == '\\' || ch == '"' {
            out.push('\\');
        }
        out.push(ch);
    }
    out.push('"');
    out
}

pub fn attach_and_redefine(
    state_dir: &Path,
    run_logs_dir: &Path,
    java_executable: &Path,
    pid: u32,
    changed_classes: &[(String, PathBuf)],
) -> Result<AgentOutcome> {
    verify_target_jvm_pid(pid)?;
    let jcmd = jdk_tool(java_executable, "jcmd")?;
    let agent_jar = ensure_agent_jar(state_dir, java_executable)?;

    let session_dir = tempfile::Builder::new()
        .prefix("hotswap-req-")
        .tempdir_in(run_logs_dir)?;
    let req_path = session_dir.path().join("request.tsv");
    let resp_path = session_dir.path().join("response.txt");

    let mut req_buf = String::new();
    for (binary_name, file_path) in changed_classes {
        let path_str = file_path.to_str().context("类文件路径包含非 UTF-8 字符")?;
        ensure!(
            !binary_name.contains(['\t', '\r', '\n']) && !path_str.contains(['\t', '\r', '\n']),
            "类文件路径包含非法控制字符"
        );
        req_buf.push_str(binary_name);
        req_buf.push('\t');
        req_buf.push_str(path_str);
        req_buf.push('\n');
    }
    fs::write(&req_path, req_buf.as_bytes())?;

    let agent_jar_str = agent_jar
        .to_str()
        .context("Agent JAR 路径包含非 UTF-8 字符")?;
    let agent_args = format!(
        "{}\t{}",
        req_path.to_str().context("请求路径非 UTF-8")?,
        resp_path.to_str().context("响应路径非 UTF-8")?
    );

    let mut cmd = Command::new(&jcmd);
    crate::platform::configure_background_command(&mut cmd);
    let output = cmd
        .arg(pid.to_string())
        .arg("JVMTI.agent_load")
        .arg(quote_jcmd_dcmd_arg(agent_jar_str))
        .arg(quote_jcmd_dcmd_arg(&agent_args))
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("调用 jcmd 动态挂载 Agent 失败：{}", jcmd.display()))?;

    if !resp_path.is_file() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = format!("{} {}", stdout.trim(), stderr.trim())
            .trim()
            .to_owned();
        bail!(
            "jcmd JVMTI.agent_load 未收到 JVM 响应（可能启用了 -XX:+DisableAttachMechanism）：{}",
            if detail.is_empty() {
                output.status.to_string()
            } else {
                detail
            }
        );
    }

    let raw_resp = fs::read_to_string(&resp_path)?;
    let mut status = "";
    let mut message = "";
    let mut updated = Vec::new();
    let mut pending = Vec::new();
    for line in raw_resp.lines() {
        if let Some(v) = line.strip_prefix("STATUS=") {
            status = v.trim();
        } else if let Some(v) = line.strip_prefix("MESSAGE=") {
            message = v.trim();
        } else if let Some(v) = line.strip_prefix("UPDATED=") {
            updated.push(v.trim().to_owned());
        } else if let Some(v) = line.strip_prefix("PENDING=") {
            pending.push(v.trim().to_owned());
        }
    }

    Ok(match status {
        "OK" => AgentOutcome::Redefined { updated, pending },
        "STRUCTURAL_CHANGE" => AgentOutcome::StructuralChange(if message.is_empty() {
            "JVM 拒绝结构性类变更（新增/删除方法或字段、修改父类/接口需完整重启服务）".into()
        } else {
            format!(
                "检测到 JVM 结构性类变更（{message}）；标准 HotSwap 仅支持方法体修改，请重启服务或启用源码监听自动重载"
            )
        }),
        other => AgentOutcome::Failed(format!(
            "JVM 类重定义失败 [{other}]：{}",
            if message.is_empty() { "未知错误" } else { message }
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;
    use std::time::Duration;
    use uuid::Uuid;

    #[test]
    fn detects_spring_devtools_and_diffs_class_files() {
        let tmp = std::env::temp_dir().join(format!("quaker-hs-diff-{}", Uuid::new_v4()));
        let classes = tmp.join("classes");
        fs::create_dir_all(classes.join("demo")).unwrap();
        fs::write(classes.join("demo/Greeter.class"), b"v1-bytes").unwrap();
        fs::write(classes.join("demo/Removed.class"), b"old-bytes").unwrap();

        let entries = vec![
            classes.clone(),
            PathBuf::from("/repo/spring-boot-devtools-3.4.1.jar"),
        ];
        assert!(classpath_has_spring_devtools(&entries));

        let baseline =
            write_baseline(&tmp, "maven", Path::new("/usr/bin/java"), &entries, false).unwrap();
        assert!(baseline.has_spring_devtools);
        assert_eq!(baseline.class_hashes.len(), 2);

        // Modify Greeter, add Helper, remove Removed
        fs::write(classes.join("demo/Greeter.class"), b"v2-bytes").unwrap();
        fs::write(classes.join("demo/Helper.class"), b"helper-bytes").unwrap();
        fs::remove_file(classes.join("demo/Removed.class")).unwrap();

        let diff = diff_classes(&baseline).unwrap();
        let changed_names: Vec<&str> = diff
            .changed_or_added
            .iter()
            .map(|(n, _)| n.as_str())
            .collect();
        assert_eq!(changed_names, vec!["demo.Greeter", "demo.Helper"]);
        assert_eq!(diff.removed, vec!["demo.Removed"]);

        let _ = fs::remove_dir_all(&tmp);
    }

    fn find_test_jdk_java() -> Option<PathBuf> {
        let resolver = crate::env::EnvResolver::load().ok()?;
        let java = resolver.resolve("jdk").ok()?.executable;
        jdk_tool(&java, "javac").ok()?;
        jdk_tool(&java, "jcmd").ok()?;
        Some(java)
    }

    #[test]
    fn live_jvm_hotswap_redefines_method_body_and_reports_structural_change() {
        let Some(java) = find_test_jdk_java() else {
            return;
        };
        let javac = jdk_tool(&java, "javac").unwrap();
        let tmp = std::env::temp_dir().join(format!("quaker-hs-live-{}", Uuid::new_v4()));
        let state_dir = tmp.join("state");
        let run_dir = tmp.join("run");
        let src_dir = tmp.join("src/demo");
        let classes_dir = tmp.join("classes");
        fs::create_dir_all(&state_dir).unwrap();
        fs::create_dir_all(&run_dir).unwrap();
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&classes_dir).unwrap();

        fs::write(
            src_dir.join("Greeter.java"),
            "package demo;\npublic class Greeter { public static String msg() { return \"V1\"; } }\n",
        )
        .unwrap();
        fs::write(
            src_dir.join("Main.java"),
            r#"package demo;
import java.io.BufferedReader;
import java.io.InputStreamReader;
public class Main {
    public static void main(String[] args) throws Exception {
        System.out.println("READY:" + Greeter.msg());
        System.out.flush();
        BufferedReader br = new BufferedReader(new InputStreamReader(System.in));
        String line;
        while ((line = br.readLine()) != null) {
            if ("PING".equals(line.trim())) {
                System.out.println("PONG:" + Greeter.msg());
                System.out.flush();
            } else if ("QUIT".equals(line.trim())) {
                break;
            }
        }
    }
}
"#,
        )
        .unwrap();

        let compile = |javac: &Path, src_dir: &Path, classes_dir: &Path| {
            let status = Command::new(javac)
                .arg("-d")
                .arg(classes_dir)
                .arg(src_dir.join("Greeter.java"))
                .arg(src_dir.join("Main.java"))
                .status()
                .unwrap();
            assert!(status.success());
        };
        compile(&javac, &src_dir, &classes_dir);

        let entries = vec![classes_dir.clone()];
        let mut baseline = write_baseline(&run_dir, "maven", &java, &entries, false).unwrap();

        let mut child = Command::new(&java)
            .arg("-cp")
            .arg(&classes_dir)
            .arg("demo.Main")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let pid = child.id();
        let mut child_stdin = child.stdin.take().unwrap();
        let mut child_stdout = std::io::BufReader::new(child.stdout.take().unwrap());

        let mut first_line = String::new();
        child_stdout.read_line(&mut first_line).unwrap();
        assert_eq!(first_line.trim(), "READY:V1");

        // 1) Method body modification -> HotSwap succeeds WITHOUT changing PID!
        fs::write(
            src_dir.join("Greeter.java"),
            "package demo;\npublic class Greeter { public static String msg() { return \"V2_HOTSWAPPED\"; } }\n",
        )
        .unwrap();
        compile(&javac, &src_dir, &classes_dir);
        let diff = diff_classes(&baseline).unwrap();
        assert_eq!(diff.changed_or_added.len(), 1);
        assert_eq!(diff.changed_or_added[0].0, "demo.Greeter");

        let outcome = attach_and_redefine(
            &state_dir,
            &run_dir,
            &java,
            pid,
            &diff.changed_or_added,
        )
        .unwrap();
        match outcome {
            AgentOutcome::Redefined { updated, pending } => {
                assert_eq!(updated, vec!["demo.Greeter"]);
                assert!(pending.is_empty());
            }
            other => panic!("expected Redefined, got {other:?}"),
        }
        baseline.class_hashes = diff.next_hashes;
        save_baseline(&run_dir, &baseline).unwrap();

        writeln!(child_stdin, "PING").unwrap();
        child_stdin.flush().unwrap();
        let mut pong = String::new();
        child_stdout.read_line(&mut pong).unwrap();
        assert_eq!(pong.trim(), "PONG:V2_HOTSWAPPED");
        assert_eq!(child.id(), pid);

        // 2) Structural modification (adding a new method) -> returns StructuralChange while JVM stays alive!
        fs::write(
            src_dir.join("Greeter.java"),
            "package demo;\npublic class Greeter { public static String msg() { return \"V3\"; } public static int extraMethod() { return 7; } }\n",
        )
        .unwrap();
        compile(&javac, &src_dir, &classes_dir);
        let diff2 = diff_classes(&baseline).unwrap();
        let outcome2 = attach_and_redefine(
            &state_dir,
            &run_dir,
            &java,
            pid,
            &diff2.changed_or_added,
        )
        .unwrap();
        assert!(
            matches!(outcome2, AgentOutcome::StructuralChange(_)),
            "expected StructuralChange, got {outcome2:?}"
        );

        // Verify the JVM is still healthy and serving V2_HOTSWAPPED
        writeln!(child_stdin, "PING").unwrap();
        child_stdin.flush().unwrap();
        pong.clear();
        child_stdout.read_line(&mut pong).unwrap();
        assert_eq!(pong.trim(), "PONG:V2_HOTSWAPPED");

        let _ = writeln!(child_stdin, "QUIT");
        let _ = child_stdin.flush();
        std::thread::sleep(Duration::from_millis(50));
        let _ = child.kill();
        let _ = child.wait();
        let _ = fs::remove_dir_all(&tmp);
    }
}
