//! Shared JVM (Java & Kotlin) source scanner, comment stripper, and classpath verifier
//! supporting Spring Boot, Quarkus, Micronaut, Ktor, Vert.x, Netty, and standard JVM entrypoints.

use anyhow::{Context, Result};
use regex::Regex;
use std::{
    collections::BTreeSet,
    fs,
    path::{Component, Path, PathBuf},
    sync::LazyLock,
};

static PACKAGE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*package\s+([A-Za-z_`][\w.`]*)\s*;?").unwrap()
});

/// Matches standard Java `public static void main(String[] args)`, `static public void main(String... args)`,
/// and Java 21+ `static void main(String[] args)` (requires a `String` array/varargs parameter so regular
/// zero-arg helper methods named `main()` are not misidentified).
static JAVA_MAIN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"\b(?:public\s+static|static\s+public|static)\s+void\s+main\s*\(\s*(?:final\s+)?(?:java\.lang\.)?String\s*(?:\[\s*\]|\.\.\.)",
    )
    .unwrap()
});

/// Java 21+ JEP 445/463/477 compact `void main()` when paired with a framework entrypoint annotation.
static JAVA_FRAMEWORK_ANNOT_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"@(?:[\w.]+\.)?(?:SpringBootApplication|QuarkusMain|MicronautApplication)\b")
        .unwrap()
});
static JAVA_COMPACT_MAIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bvoid\s+main\s*\(\s*\)").unwrap());

static KT_FILE_JVM_NAME_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"@file\s*:\s*JvmName\s*\(\s*"([\w$]+)"\s*\)"#).unwrap());

static KT_FUN_MAIN_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bfun\s+main\s*\(").unwrap());

static KT_COMPANION_DECL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?:(?:public|internal|private|protected)\s+)*companion\s+object\b").unwrap()
});

static KT_OBJECT_DECL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:public|internal|private|protected|actual|data)\s+)*object\s+([A-Za-z_][\w$]*)\b",
    )
    .unwrap()
});

static KT_CLASS_DECL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:public|internal|private|protected|open|abstract|final|sealed|data|inner|value|inline|actual|enum)\s+)*class\s+([A-Za-z_][\w$]*)\b",
    )
    .unwrap()
});

static KT_OTHER_DECL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?:(?:public|internal|private|protected|open|abstract|final|sealed|fun|inline|suspend|operator|infix|tailrec|external|override|lateinit|const|actual|expect)\s+)*(?:interface|annotation\s+class|fun|val|var|typealias)\b",
    )
    .unwrap()
});

/// Strips `//` line comments and `/* ... */` block comments while preserving string/char literals
/// (including Kotlin `"""..."""` raw strings) so commented-out `main` methods are ignored.
pub fn strip_jvm_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0;
    while i < bytes.len() {
        // Kotlin / Java text block `"""..."""`
        if bytes[i..].starts_with(b"\"\"\"") {
            out.push_str("\"\"\"");
            i += 3;
            while i < bytes.len() {
                if bytes[i..].starts_with(b"\"\"\"") {
                    out.push_str("\"\"\"");
                    i += 3;
                    break;
                }
                let ch = src[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
            }
            continue;
        }
        // Double-quoted or single-quoted literal
        if bytes[i] == b'"' || bytes[i] == b'\'' {
            let quote = bytes[i] as char;
            out.push(quote);
            i += 1;
            while i < bytes.len() {
                let ch = src[i..].chars().next().unwrap();
                out.push(ch);
                i += ch.len_utf8();
                if ch == '\\' && i < bytes.len() {
                    let next = src[i..].chars().next().unwrap();
                    out.push(next);
                    i += next.len_utf8();
                } else if ch == quote || ch == '\n' {
                    break;
                }
            }
            continue;
        }
        // Line comment `// ...`
        if bytes[i..].starts_with(b"//") {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        // Block comment `/* ... */`
        if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i < bytes.len() && !bytes[i..].starts_with(b"*/") {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            if i < bytes.len() {
                i += 2;
            }
            out.push(' ');
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn is_valid_jvm_class_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('.').all(|part| {
            !part.is_empty()
                && part
                    .chars()
                    .all(|c| c.is_alphanumeric() || matches!(c, '_' | '$'))
        })
}

fn clean_package(raw: &str) -> String {
    raw.replace('`', "").trim().to_owned()
}

fn qualify(pkg: Option<&str>, class_name: &str) -> String {
    match pkg.filter(|p| !p.is_empty()) {
        Some(p) => format!("{p}.{class_name}"),
        None => class_name.to_owned(),
    }
}

#[derive(Clone, Debug)]
enum KtScope {
    Class(String),
    Object(String),
    Companion(String),
    Other,
}

impl KtScope {
    fn enclosing_binary_prefix(&self) -> Option<&str> {
        match self {
            Self::Class(name) | Self::Object(name) => Some(name.as_str()),
            Self::Companion(_) | Self::Other => None,
        }
    }

    fn jvm_static_target(&self) -> Option<&str> {
        match self {
            Self::Object(name) | Self::Companion(name) => Some(name.as_str()),
            Self::Class(_) | Self::Other => None,
        }
    }
}

/// Scans a Kotlin source file (already stripped of comments) for runnable JVM main classes:
/// - Top-level `fun main(...)` -> `<package>.<@file:JvmName or FileStem + "Kt">`
/// - `@JvmStatic fun main(...)` inside `object Foo` or `class Foo { companion object { ... } }` -> `<package>.Foo`
/// - `@JvmStatic fun main(...)` inside nested `class Foo { object Nested { ... } }` -> `<package>.Foo$Nested`
fn extract_kotlin_mains(cleaned: &str, stem: &str, pkg: Option<&str>) -> Vec<String> {
    let mut found = Vec::new();
    let file_class = KT_FILE_JVM_NAME_RE
        .captures(cleaned)
        .map(|m| m[1].to_owned())
        .unwrap_or_else(|| format!("{stem}Kt"));

    let mut scopes: Vec<KtScope> = Vec::new();
    let mut pending_scope: Option<KtScope> = None;
    let mut paren_depth = 0i32;
    let mut saw_jvm_static = false;

    for line in cleaned.lines() {
        let trimmed = line.trim();
        if paren_depth == 0 {
            if KT_COMPANION_DECL_RE.is_match(trimmed) {
                pending_scope = match scopes.last() {
                    Some(KtScope::Class(enclosing)) => Some(KtScope::Companion(enclosing.clone())),
                    _ => Some(KtScope::Other),
                };
            } else if let Some(caps) = KT_OBJECT_DECL_RE.captures(trimmed) {
                let name = &caps[1];
                let binary = match scopes.last().and_then(KtScope::enclosing_binary_prefix) {
                    Some(prefix) => format!("{prefix}${name}"),
                    None => name.to_owned(),
                };
                pending_scope = Some(KtScope::Object(binary));
            } else if let Some(caps) = KT_CLASS_DECL_RE.captures(trimmed) {
                let name = &caps[1];
                let binary = match scopes.last().and_then(KtScope::enclosing_binary_prefix) {
                    Some(prefix) => format!("{prefix}${name}"),
                    None => name.to_owned(),
                };
                pending_scope = Some(KtScope::Class(binary));
            } else if KT_OTHER_DECL_RE.is_match(trimmed) {
                // Clear any brace-less `data class Dto(...)` header that never opened `{`.
                pending_scope = None;
            }
        }

        if KT_FUN_MAIN_RE.is_match(trimmed) {
            if scopes.is_empty() {
                found.push(qualify(pkg, &file_class));
            } else if (saw_jvm_static || trimmed.contains("@JvmStatic"))
                && let Some(target) = scopes.last().and_then(KtScope::jvm_static_target)
            {
                found.push(qualify(pkg, target));
            }
            saw_jvm_static = false;
        } else if trimmed.contains("@JvmStatic") {
            saw_jvm_static = true;
        } else if !trimmed.is_empty() && !trimmed.starts_with('@') {
            saw_jvm_static = false;
        }

        // Update paren and brace scopes while skipping string literals on the line.
        let mut in_quote: Option<char> = None;
        let mut prev_backslash = false;
        for ch in line.chars() {
            if let Some(q) = in_quote {
                if prev_backslash {
                    prev_backslash = false;
                } else if ch == '\\' {
                    prev_backslash = true;
                } else if ch == q {
                    in_quote = None;
                }
                continue;
            }
            match ch {
                '"' | '\'' => in_quote = Some(ch),
                '(' => paren_depth += 1,
                ')' => paren_depth = (paren_depth - 1).max(0),
                '{' => {
                    let next_scope = pending_scope.take().unwrap_or(KtScope::Other);
                    scopes.push(next_scope);
                }
                '}' => {
                    scopes.pop();
                    pending_scope = None;
                }
                _ => {}
            }
        }
    }

    found
}

/// Scans `src/main/java` and `src/main/kotlin` under `module` for runnable JVM main classes.
pub fn discover_jvm_source_mains(module: &Path) -> Result<BTreeSet<String>> {
    let mut classes = BTreeSet::new();
    for (folder, extension) in [("java", "java"), ("kotlin", "kt")] {
        let source = module.join("src/main").join(folder);
        if !source.is_dir() || crate::platform::canonicalize(&source)? != source {
            continue;
        }
        let mut stack = vec![source];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(dir)? {
                let entry = entry?;
                let path = entry.path();
                let ty = entry.file_type()?;
                if ty.is_dir() {
                    stack.push(path);
                    continue;
                }
                if !ty.is_file() || path.extension().and_then(|e| e.to_str()) != Some(extension) {
                    continue;
                }
                let Ok(raw) = fs::read_to_string(&path) else {
                    continue;
                };
                if !raw.contains("main") {
                    continue;
                }
                let cleaned = strip_jvm_comments(&raw);
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .context("无效源码文件名")?;
                let pkg = PACKAGE_RE
                    .captures(&cleaned)
                    .map(|m| clean_package(&m[1]));

                if extension == "java" {
                    let has_main = JAVA_MAIN_RE.is_match(&cleaned)
                        || (JAVA_FRAMEWORK_ANNOT_RE.is_match(&cleaned)
                            && JAVA_COMPACT_MAIN_RE.is_match(&cleaned));
                    if has_main {
                        let fqcn = qualify(pkg.as_deref(), stem);
                        if is_valid_jvm_class_name(&fqcn) {
                            classes.insert(fqcn);
                        }
                    }
                } else {
                    for fqcn in extract_kotlin_mains(&cleaned, stem, pkg.as_deref()) {
                        if is_valid_jvm_class_name(&fqcn) {
                            classes.insert(fqcn);
                        }
                    }
                }
            }
        }
    }

    // Ktor HOCON / YAML `application.conf` / `application.yaml` fallback when no source `main` exists
    // and Ktor module configuration is present: look for EngineMain in resources only if declared explicitly
    // in build scripts (handled by Maven/Gradle manifest mainClass parsers).
    Ok(classes)
}

/// Checks whether `class_name` (e.g. `com.example.App` or `io.ktor.server.netty.EngineMain`) exists
/// as a compiled `.class` file inside any directory or `.jar` entry on `classpath_entries`.
pub fn class_exists_in_classpath(class_name: &str, classpath_entries: &[PathBuf]) -> bool {
    if !is_valid_jvm_class_name(class_name) {
        return false;
    }
    let rel_str = format!("{}.class", class_name.replace('.', "/"));
    let rel_path = Path::new(&rel_str);
    if !rel_path
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return false;
    }

    // Fast path: check compiled classes directories first (`target/classes`, `build/classes/{java,kotlin}/main`).
    for entry in classpath_entries {
        if entry.is_dir() && entry.join(rel_path).is_file() {
            return true;
        }
    }

    // Fallback path: check dependency JARs (e.g. Ktor's `io.ktor.server.netty.EngineMain`).
    for entry in classpath_entries {
        if entry
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("jar"))
            && let Ok(file) = fs::File::open(entry)
            && let Ok(mut archive) = zip::ZipArchive::new(file)
            && archive.by_name(&rel_str).is_ok()
        {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn discovers_spring_quarkus_micronaut_ktor_and_ignores_commented_mains() {
        let raw_dir = std::env::temp_dir().join(format!("quaker-jvm-test-{}", Uuid::new_v4()));
        fs::create_dir_all(&raw_dir).unwrap();
        let dir = crate::platform::canonicalize(&raw_dir).unwrap();
        let java_dir = dir.join("src/main/java/com/example");
        let kt_dir = dir.join("src/main/kotlin/com/example");
        fs::create_dir_all(&java_dir).unwrap();
        fs::create_dir_all(&kt_dir).unwrap();

        // 1. Micronaut Java main
        fs::write(
            java_dir.join("MicronautApp.java"),
            "package com.example;\nimport io.micronaut.runtime.Micronaut;\npublic class MicronautApp {\n    public static void main(String[] args) { Micronaut.run(MicronautApp.class, args); }\n}\n",
        )
        .unwrap();

        // 2. Commented-out main + zero-arg helper main() -> must NOT be discovered
        fs::write(
            java_dir.join("NotAnEntry.java"),
            "package com.example;\npublic class NotAnEntry {\n    // public static void main(String[] args) {}\n    /* public static void main(String... args) {} */\n    public void main() {}\n}\n",
        )
        .unwrap();

        // 3. Ktor top-level fun main (no @SpringBootApplication needed!)
        fs::write(
            kt_dir.join("KtorServer.kt"),
            "package com.example\nfun main() {\n    println(\"embeddedServer\")\n}\n",
        )
        .unwrap();

        // 4. Kotlin companion object @JvmStatic fun main (Quarkus / Spring Boot pattern)
        fs::write(
            kt_dir.join("QuarkusCompanion.kt"),
            "package com.example\nimport io.quarkus.runtime.annotations.QuarkusMain\n@QuarkusMain\nclass QuarkusCompanion {\n    companion object {\n        @JvmStatic\n        fun main(args: Array<String>) {}\n    }\n}\n",
        )
        .unwrap();

        // 5. Kotlin object @JvmStatic fun main
        fs::write(
            kt_dir.join("NettyBootstrap.kt"),
            "package com.example\nobject NettyBootstrap {\n    @JvmStatic fun main(args: Array<String>) {}\n}\n",
        )
        .unwrap();

        // 6. Brace-less data class before interface + nested non-companion object inside class
        fs::write(
            kt_dir.join("EdgeCases.kt"),
            "package com.example\ndata class Dto(\n    val id: Long,\n)\ninterface ApiContract {\n    fun main(args: Array<String>) {}\n}\nclass OuterHost {\n    object NestedRunner {\n        @JvmStatic\n        fun main(args: Array<String>) {}\n    }\n}\n",
        )
        .unwrap();

        let mains = discover_jvm_source_mains(&dir).unwrap();
        let list: Vec<&str> = mains.iter().map(String::as_str).collect();
        assert_eq!(
            list,
            vec![
                "com.example.KtorServerKt",
                "com.example.MicronautApp",
                "com.example.NettyBootstrap",
                "com.example.OuterHost$NestedRunner",
                "com.example.QuarkusCompanion",
            ]
        );

        let _ = fs::remove_dir_all(&dir);
    }
}
