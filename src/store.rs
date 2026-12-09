use std::{
    collections::{BTreeMap, HashSet},
    path::Path,
    sync::Mutex,
};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    ArgumentKind, Fault,
    catalog::{Target, utf8},
    invalid,
};

fn default_true() -> bool {
    true
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StackEnvVar {
    pub key: String,
    pub value: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StackItemInput {
    pub config_id: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StackItem {
    pub project_id: String,
    pub project_name: String,
    pub project_path: String,
    pub kind: String,
    pub config_id: String,
    pub target_name: String,
    pub enabled: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Stack {
    pub id: String,
    pub name: String,
    pub description: String,
    pub env: Vec<StackEnvVar>,
    pub env_fingerprint: String,
    pub items: Vec<StackItem>,
}

pub fn validate_env_key(key: &str) -> Result<&str> {
    let trimmed = key.trim();
    anyhow::ensure!(
        !trimmed.is_empty()
            && !trimmed.contains(['=', '\0', '\r', '\n'])
            && !trimmed.chars().any(char::is_whitespace),
        invalid(format!("无效的环境变量名：{key}"))
    );
    Ok(trimmed)
}

pub fn validate_env_entry(entry: &str) -> Result<(&str, &str)> {
    let (key, value) = entry
        .split_once('=')
        .ok_or_else(|| invalid(format!("环境变量格式应为 KEY=VALUE：{entry}")))?;
    let key = validate_env_key(key)?;
    anyhow::ensure!(!value.contains('\0'), invalid("环境变量值包含 NUL"));
    Ok((key, value))
}

pub fn validate_stack_env(entries: &[StackEnvVar]) -> Result<Vec<StackEnvVar>> {
    let mut normalized = Vec::with_capacity(entries.len());
    for entry in entries {
        let key = validate_env_key(&entry.key)?.to_owned();
        anyhow::ensure!(!entry.value.contains('\0'), invalid("环境变量值包含 NUL"));
        normalized.push(StackEnvVar {
            key,
            value: entry.value.clone(),
            enabled: entry.enabled,
        });
    }
    Ok(normalized)
}

pub fn stack_env_fingerprint(entries: &[StackEnvVar]) -> String {
    let mut active = BTreeMap::new();
    for entry in entries {
        if entry.enabled {
            let key = entry.key.trim();
            if !key.is_empty() {
                active.insert(key, entry.value.as_str());
            }
        }
    }
    let mut hasher = Sha256::new();
    for (k, v) in active {
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
        hasher.update(b"\0");
    }
    format!("{:x}", hasher.finalize())
}

pub fn env_entries_to_map(entries: &[String]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for entry in entries {
        if let Some((key, value)) = entry.split_once('=') {
            let key = key.trim();
            if !key.is_empty() {
                map.insert(key.to_owned(), value.to_owned());
            }
        }
    }
    map
}

pub fn stack_env_to_map(entries: &[StackEnvVar]) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for entry in entries {
        if entry.enabled {
            let key = entry.key.trim();
            if !key.is_empty() {
                map.insert(key.to_owned(), entry.value.clone());
            }
        }
    }
    map
}

fn merge_env_layers(layers: &[Option<&str>]) -> Result<Vec<String>> {
    let mut order: Vec<String> = Vec::new();
    let mut values: BTreeMap<String, String> = BTreeMap::new();
    for raw in layers.iter().flatten() {
        let entries: Vec<String> = serde_json::from_str(raw)?;
        for entry in entries {
            if let Some((key, value)) = entry.split_once('=') {
                let key = key.trim().to_owned();
                if !key.is_empty() {
                    if !values.contains_key(&key) {
                        order.push(key.clone());
                    }
                    values.insert(key, value.to_owned());
                }
            }
        }
    }
    Ok(order
        .into_iter()
        .filter_map(|key| values.remove(&key).map(|value| format!("{key}={value}")))
        .collect())
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Run {
    pub id: String,
    pub config_id: String,
    pub status: String,
    pub detail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stack_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_fingerprint: Option<String>,
    #[serde(skip)]
    pub invocation: Option<String>,
}

#[derive(Serialize)]
pub struct Config {
    pub id: String,
    pub name: String,
    pub project_id: String,
    pub kind: String,
    pub args_source: String,
    pub root: String,
    pub package: String,
    pub bin: String,
    pub args: Vec<String>,
    pub jvm_args: Vec<String>,
    pub jvm_args_source: String,
    pub env: Vec<String>,
    pub env_source: String,
    pub current_run: Option<Run>,
    #[serde(skip)]
    pub manifest: String,
}

pub struct ProjectPrereqs {
    pub project_id: String,
    pub kind: String,
    pub root: String,
    pub package: String,
    pub manifest: String,
}

impl ProjectPrereqs {
    pub fn module_dir(&self) -> &Path {
        Path::new(&self.manifest).parent().unwrap_or(Path::new(&self.root))
    }
}

pub struct Store(Mutex<Connection>);

impl ArgumentKind {
    fn column(self) -> &'static str {
        match self {
            Self::App => "args",
            Self::Jvm => "jvm_args",
            Self::Env => "env",
        }
    }
}

fn id() -> String {
    Uuid::new_v4().to_string()
}

fn read_run(row: &Row<'_>) -> rusqlite::Result<Run> {
    Ok(Run {
        id: row.get(0)?,
        config_id: row.get(1)?,
        status: row.get(2)?,
        detail: row.get(3)?,
        invocation: row.get(4)?,
        stack_id: row.get(5)?,
        stack_name: row.get(6)?,
        env_fingerprint: row.get(7)?,
    })
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let mut db = Connection::open(path)?;
        db.execute_batch("PRAGMA foreign_keys=ON")?;
        let tx = db.transaction()?;
        let version: u32 = tx.query_row("PRAGMA user_version", [], |r| r.get(0))?;
        anyhow::ensure!(version <= 3, "数据库版本 {version} 超出当前程序支持范围");
        if version == 0 {
            let existing: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='configs')",
                [],
                |r| r.get(0),
            )?;
            if existing {
                tx.execute_batch(
                    "ALTER TABLE configs RENAME TO old_configs;
                    ALTER TABLE runs RENAME TO old_runs; DROP INDEX IF EXISTS active_run;",
                )?;
            }
            tx.execute_batch(include_str!("schema.sql"))?;
            if existing {
                // Migrate from saved manifests even when the source directory is offline.
                let mut q = tx.prepare(
                    "SELECT id, root, package, bin, manifest, args FROM old_configs ORDER BY rowid",
                )?;
                let mut rows = q.query([])?;
                while let Some(row) = rows.next()? {
                    let target = Target {
                        kind: "cargo",
                        root: row.get(1)?,
                        package: row.get(2)?,
                        bin: row.get(3)?,
                        manifest: row.get(4)?,
                    };
                    let config_id: String = row.get(0)?;
                    let args: String = row.get(5)?;
                    register(
                        &tx,
                        &target,
                        &config_id,
                        (args != "[]").then_some(args.as_str()),
                    )?;
                }
                drop(rows);
                drop(q);
                tx.execute_batch(
                    "INSERT INTO runs SELECT id,config_id,status,detail,invocation FROM old_runs;
                    DROP TABLE old_runs; DROP TABLE old_configs;",
                )?;
            }
        }
        if version < 2 {
            tx.execute_batch(
                "ALTER TABLE projects ADD COLUMN jvm_args TEXT;
                 ALTER TABLE configs ADD COLUMN jvm_args TEXT;
                 PRAGMA user_version=2",
            )?;
        }
        if version < 3 {
            tx.execute_batch(
                "ALTER TABLE projects ADD COLUMN env TEXT;
                 ALTER TABLE configs ADD COLUMN env TEXT;
                 ALTER TABLE runs ADD COLUMN stack_id TEXT;
                 ALTER TABLE runs ADD COLUMN stack_name TEXT;
                 ALTER TABLE runs ADD COLUMN env_fingerprint TEXT;
                 CREATE TABLE stacks (
                     id TEXT PRIMARY KEY,
                     name TEXT NOT NULL,
                     description TEXT NOT NULL DEFAULT '',
                     env TEXT NOT NULL DEFAULT '[]',
                     sort_order INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE stack_items (
                     id TEXT PRIMARY KEY,
                     stack_id TEXT NOT NULL REFERENCES stacks(id),
                     project_id TEXT NOT NULL REFERENCES projects(id),
                     config_id TEXT NOT NULL REFERENCES configs(id),
                     enabled INTEGER NOT NULL DEFAULT 1,
                     sort_order INTEGER NOT NULL DEFAULT 0,
                     UNIQUE(stack_id, config_id)
                 );
                 CREATE INDEX idx_stack_items_stack ON stack_items(stack_id, sort_order);
                 CREATE INDEX idx_stack_items_project ON stack_items(project_id);
                 PRAGMA user_version=3",
            )?;
        }
        tx.execute("UPDATE runs SET status='failed',detail='后台在构建期间退出，未启动应用' WHERE status='building'", [])?;
        tx.commit()?;
        Ok(Self(Mutex::new(db)))
    }

    pub fn import(
        &self,
        targets: &[Target],
        group_root: Option<&Path>,
    ) -> Result<(Vec<String>, Option<String>)> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        let group = if let Some(path) = group_root {
            let root = utf8(path)?;
            let name = path.file_name().and_then(|s| s.to_str()).unwrap_or(root);
            Some(tx.query_row("INSERT INTO groups(id,name,root) VALUES(?,?,?) ON CONFLICT(root) DO UPDATE SET root=excluded.root RETURNING id",
                params![id(), name, root], |r| r.get::<_,String>(0))?)
        } else {
            None
        };
        let mut ids = Vec::new();
        for t in targets {
            let (project, config) = register(&tx, t, &id(), None)?;
            if let Some(group) = &group {
                tx.execute(
                    "INSERT INTO members(group_id,project_id) VALUES(?,?) ON CONFLICT DO NOTHING",
                    params![group, project],
                )?;
            }
            ids.push(config);
        }
        tx.commit()?;
        Ok((ids, group))
    }

    pub fn maven_module(&self, id: &str) -> Result<std::path::PathBuf> {
        let db = self.0.lock().unwrap();
        let path: String = db.query_row(
            "SELECT path FROM projects WHERE id=? AND kind='maven'", [id], |row| row.get(0),
        ).optional()?.ok_or_else(|| Fault("NOT_FOUND", "Maven 模块不存在".into()))?;
        Ok(path.into())
    }

    pub fn project_prereqs(&self) -> Result<Vec<ProjectPrereqs>> {
        let db = self.0.lock().unwrap();
        let mut query = db.prepare(
            "SELECT DISTINCT c.project_id, p.kind, c.root, c.package, c.manifest
             FROM configs c JOIN projects p ON p.id = c.project_id
             ORDER BY c.manifest, c.root, c.package",
        )?;
        Ok(query.query_map([], |row| {
            Ok(ProjectPrereqs {
                project_id: row.get(0)?,
                kind: row.get(1)?,
                root: row.get(2)?,
                package: row.get(3)?,
                manifest: row.get(4)?,
            })
        })?.collect::<rusqlite::Result<_>>()?)
    }

    pub fn ids(&self) -> Result<Vec<String>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT id FROM configs ORDER BY manifest,bin")?;
        Ok(q.query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn active_config_ids(&self) -> Result<Vec<String>> {
        let db = self.0.lock().unwrap();
        let mut query = db.prepare(
            "SELECT c.id FROM configs c JOIN runs r ON r.config_id=c.id
             WHERE r.status NOT IN ('exited','failed') ORDER BY c.manifest,c.bin",
        )?;
        Ok(query
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn config(&self, id: &str) -> Result<Config> {
        let db = self.0.lock().unwrap();
        let (
            root,
            package,
            bin,
            manifest,
            project_id,
            kind,
            args,
            args_source,
            jvm_args,
            jvm_args_source,
            type_env,
            project_env,
            target_env,
        ): (
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            String,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = db
            .query_row(
                "SELECT c.root,c.package,c.bin,c.manifest,p.id,p.kind,COALESCE(c.args,p.args,d.args,'[]'),
                    CASE WHEN c.args IS NOT NULL THEN 'target' WHEN p.args IS NOT NULL THEN 'project'
                         WHEN d.args IS NOT NULL THEN 'type' ELSE 'default' END,
                    COALESCE(c.jvm_args,p.jvm_args,j.args,'[]'),
                    CASE WHEN c.jvm_args IS NOT NULL THEN 'target' WHEN p.jvm_args IS NOT NULL THEN 'project'
                         WHEN j.args IS NOT NULL THEN 'type' ELSE 'default' END,
                    e.args, p.env, c.env
                 FROM configs c JOIN projects p ON p.id=c.project_id
                 LEFT JOIN defaults d ON d.kind=p.kind
                 LEFT JOIN defaults j ON p.kind='maven' AND j.kind='maven:jvm'
                 LEFT JOIN defaults e ON e.kind=(p.kind || ':env') WHERE c.id=?",
                [id],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get(4)?,
                        r.get(5)?,
                        r.get(6)?,
                        r.get(7)?,
                        r.get(8)?,
                        r.get(9)?,
                        r.get(10)?,
                        r.get(11)?,
                        r.get(12)?,
                    ))
                },
            )
            .optional()?
            .ok_or(Fault("NOT_FOUND", "配置不存在".into()))?;
        let env_source = if target_env.is_some() {
            "target"
        } else if project_env.is_some() {
            "project"
        } else if type_env.is_some() {
            "type"
        } else {
            "default"
        }
        .to_owned();
        let env = merge_env_layers(&[
            type_env.as_deref(),
            project_env.as_deref(),
            target_env.as_deref(),
        ])?;
        let current_run = db
            .query_row(
                "SELECT id,config_id,status,detail,invocation,stack_id,stack_name,env_fingerprint FROM runs
            WHERE config_id=? AND status NOT IN ('exited','failed')",
                [id],
                read_run,
            )
            .optional()?;
        Ok(Config {
            id: id.into(),
            name: format!("{package} / {bin}"),
            root,
            package,
            bin,
            manifest,
            project_id,
            kind,
            args_source,
            args: serde_json::from_str(&args)?,
            jvm_args_source,
            jvm_args: serde_json::from_str(&jvm_args)?,
            env,
            env_source,
            current_run,
        })
    }

    pub fn configure(&self, id: &str, kind: ArgumentKind, args: Option<&[String]>) -> Result<()> {
        let db = self.0.lock().unwrap();
        if kind == ArgumentKind::Jvm {
            let project_kind: String = db
                .query_row(
                    "SELECT p.kind FROM configs c JOIN projects p ON p.id=c.project_id WHERE c.id=?",
                    [id],
                    |r| r.get(0),
                )
                .optional()?
                .ok_or(Fault("NOT_FOUND", "配置不存在".into()))?;
            kind.check_project_kind(&project_kind)?;
        }
        if db.execute(
            &format!("UPDATE configs SET {}=? WHERE id=?", kind.column()),
            params![args.map(serde_json::to_string).transpose()?, id],
        )? == 0
        {
            return Err(Fault("NOT_FOUND", "配置不存在".into()).into());
        }
        Ok(())
    }

    pub fn create_run(
        &self,
        config_id: &str,
        stack_id: Option<&str>,
        stack_name: Option<&str>,
        env_fingerprint: Option<&str>,
    ) -> Result<Run> {
        let run = Run {
            id: id(),
            config_id: config_id.into(),
            status: "building".into(),
            detail: String::new(),
            stack_id: stack_id.map(str::to_owned),
            stack_name: stack_name.map(str::to_owned),
            env_fingerprint: env_fingerprint.map(str::to_owned),
            invocation: None,
        };
        self.0.lock().unwrap().execute(
            "INSERT INTO runs(id,config_id,status,stack_id,stack_name,env_fingerprint) VALUES(?,?,'building',?,?,?)",
            params![run.id, run.config_id, run.stack_id, run.stack_name, run.env_fingerprint],
        )?;
        Ok(run)
    }

    pub fn set(&self, id: &str, status: &str, detail: &str) -> Result<()> {
        self.0.lock().unwrap().execute(
            "UPDATE runs SET status=?,detail=? WHERE id=?",
            params![status, detail, id],
        )?;
        Ok(())
    }

    pub fn bind_invocation(&self, id: &str, invocation: &str) -> Result<()> {
        self.0.lock().unwrap().execute(
            "UPDATE runs SET invocation=? WHERE id=? AND invocation IS NULL",
            params![invocation, id],
        )?;
        Ok(())
    }

    pub fn run(&self, id: &str) -> Result<Run> {
        Ok(self
            .find_run(id)?
            .ok_or(Fault("NOT_FOUND", "运行记录不存在".into()))?)
    }

    pub fn find_run(&self, id: &str) -> Result<Option<Run>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT id,config_id,status,detail,invocation,stack_id,stack_name,env_fingerprint FROM runs WHERE id=?",
                [id],
                read_run,
            )
            .optional()?)
    }

    pub fn delete_runs(
        &self,
        config_id: &str,
        run_ids: &[String],
        stage_logs: impl FnOnce(&[String]) -> Result<()>,
    ) -> Result<Vec<String>> {
        let selection = serde_json::to_string(run_ids)?;
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM configs WHERE id=?)",
            [config_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(exists, Fault("NOT_FOUND", "配置不存在".into()));
        // IN matches each stored ID once and ignores records already deleted.
        let mut ids = Vec::new();
        {
            let mut query = tx.prepare(
                "SELECT id,config_id,status FROM runs WHERE id IN (SELECT value FROM json_each(?))",
            )?;
            let mut rows = query.query([&selection])?;
            while let Some(row) = rows.next()? {
                anyhow::ensure!(
                    row.get::<_, String>(1)? == config_id,
                    Fault("NOT_FOUND", "此启动入口下没有该运行记录".into())
                );
                anyhow::ensure!(
                    matches!(row.get::<_, String>(2)?.as_str(), "exited" | "failed"),
                    Fault("BUSY", "只可删除已结束或失败的运行记录".into())
                );
                ids.push(row.get(0)?);
            }
        }
        let deleted = tx.execute(
            "DELETE FROM runs WHERE config_id=? AND status IN ('exited','failed')
             AND id IN (SELECT value FROM json_each(?))",
            params![config_id, selection],
        )?;
        anyhow::ensure!(
            deleted == ids.len(),
            Fault("STALE_RUN", "运行记录已变更，请刷新后重试".into())
        );
        stage_logs(&ids)?;
        tx.commit()?;
        Ok(ids)
    }

    pub fn history(&self, config_id: &str) -> Result<Vec<Run>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare(
            "SELECT id,config_id,status,detail,invocation,stack_id,stack_name,env_fingerprint FROM runs WHERE config_id=? ORDER BY rowid DESC",
        )?;
        Ok(q.query_map([config_id], read_run)?
            .collect::<rusqlite::Result<_>>()?)
    }
}

fn register(
    db: &Connection,
    t: &Target,
    config_id: &str,
    args: Option<&str>,
) -> Result<(String, String)> {
    let project: String = db.query_row(
        "INSERT INTO projects(id,path,name,kind) VALUES(?,?,?,?)
        ON CONFLICT(path,kind) DO UPDATE SET name=excluded.name RETURNING id",
        params![id(), utf8(t.directory())?, t.package, t.kind],
        |r| r.get(0),
    )?;
    let config = db.query_row("INSERT INTO configs(id,project_id,root,package,bin,manifest,args) VALUES(?,?,?,?,?,?,?)
        ON CONFLICT(project_id,root,package,bin) DO UPDATE SET manifest=excluded.manifest RETURNING id",
        params![config_id, project, t.root, t.package, t.bin, t.manifest, args], |r| r.get(0))?;
    Ok((project, config))
}

#[derive(Serialize)]
pub struct Project {
    pub id: String,
    pub path: String,
    pub name: String,
    pub kind: String,
    targets: Vec<Entry>,
}

#[derive(Serialize)]
struct Entry {
    config_id: String,
    name: String,
}

#[derive(Serialize)]
pub struct Group {
    id: String,
    name: String,
    root: Option<String>,
    projects: Vec<Project>,
}

fn projects(db: &Connection, group: Option<&str>, path: Option<&str>) -> Result<Vec<Project>> {
    let mut query = db.prepare(
        "SELECT p.id,p.path,p.name,p.kind,c.id,c.bin FROM projects p JOIN configs c ON c.project_id=p.id
         WHERE (?1 IS NULL OR p.id IN (SELECT project_id FROM members WHERE group_id=?1))
         AND (?2 IS NULL OR p.path=?2) ORDER BY p.path,p.kind,c.bin"
    )?;
    let mut rows = query.query(params![group, path])?;
    let mut result: Vec<Project> = Vec::new();
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        if result.last().is_none_or(|p| p.id != id) {
            result.push(Project {
                id,
                path: row.get(1)?,
                name: row.get(2)?,
                kind: row.get(3)?,
                targets: Vec::new(),
            });
        }
        result.last_mut().unwrap().targets.push(Entry {
            config_id: row.get(4)?,
            name: row.get(5)?,
        });
    }
    Ok(result)
}

fn group(db: &Connection, id: &str) -> Result<Group> {
    let (name, root) = db
        .query_row("SELECT name,root FROM groups WHERE id=?", [id], |r| {
            Ok((r.get(0)?, r.get(1)?))
        })
        .optional()?
        .ok_or(Fault("NOT_FOUND", "项目组不存在".into()))?;
    Ok(Group {
        id: id.into(),
        name,
        root,
        projects: projects(db, Some(id), None)?,
    })
}

impl Store {
    pub fn projects(&self) -> Result<Vec<Project>> {
        projects(&self.0.lock().unwrap(), None, None)
    }

    pub fn project_config_ids(&self, project_id: &str) -> Result<Vec<String>> {
        let db = self.0.lock().unwrap();
        let exists: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id=?)",
            [project_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(exists, Fault("NOT_FOUND", "项目不存在".into()));
        let mut q = db.prepare("SELECT id FROM configs WHERE project_id=? ORDER BY id")?;
        Ok(q.query_map([project_id], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_project(
        &self,
        project_id: &str,
        expected_config_ids: &[String],
        stage_logs: impl FnOnce(&[String]) -> Result<()>,
    ) -> Result<(usize, Vec<String>)> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM projects WHERE id=?)",
            [project_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(exists, Fault("NOT_FOUND", "项目不存在".into()));
        let current_configs: Vec<String> = {
            let mut q = tx.prepare("SELECT id FROM configs WHERE project_id=? ORDER BY id")?;
            let rows = q.query_map([project_id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        anyhow::ensure!(
            current_configs == expected_config_ids,
            Fault("BUSY", "项目启动入口已变更，请刷新后重试".into())
        );
        let has_active_run: bool = tx.query_row(
            "SELECT EXISTS(
                SELECT 1 FROM runs r JOIN configs c ON c.id=r.config_id
                WHERE c.project_id=? AND r.status NOT IN ('exited','failed')
            )",
            [project_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(
            !has_active_run,
            Fault("BUSY", "该项目仍有正在运行或未结束的实例，请先停止后再删除".into())
        );
        let run_ids: Vec<String> = {
            let mut q = tx.prepare(
                "SELECT r.id FROM runs r JOIN configs c ON c.id=r.config_id
                 WHERE c.project_id=? ORDER BY r.rowid",
            )?;
            let rows = q.query_map([project_id], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        let deleted_runs = tx.execute(
            "DELETE FROM runs WHERE config_id IN (SELECT id FROM configs WHERE project_id=?)",
            [project_id],
        )?;
        anyhow::ensure!(
            deleted_runs == run_ids.len(),
            Fault("STALE_RUN", "运行记录已变更，请刷新后重试".into())
        );
        tx.execute("DELETE FROM stack_items WHERE project_id=?", [project_id])?;
        let deleted_configs =
            tx.execute("DELETE FROM configs WHERE project_id=?", [project_id])?;
        tx.execute("DELETE FROM members WHERE project_id=?", [project_id])?;
        let deleted_projects = tx.execute("DELETE FROM projects WHERE id=?", [project_id])?;
        anyhow::ensure!(
            deleted_projects == 1,
            Fault("NOT_FOUND", "项目不存在".into())
        );
        stage_logs(&run_ids)?;
        tx.commit()?;
        Ok((deleted_configs, run_ids))
    }

    pub fn groups(&self) -> Result<Vec<Group>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT id FROM groups ORDER BY name,id")?;
        q.query_map([], |r| r.get::<_, String>(0))?
            .map(|row| group(&db, &row?))
            .collect()
    }

    pub fn group(&self, id: &str) -> Result<Group> {
        group(&self.0.lock().unwrap(), id)
    }

    pub fn edit_group(
        &self,
        existing: Option<&str>,
        name: Option<&str>,
        ids: &[String],
        add: bool,
    ) -> Result<Group> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        let group_id = existing.map(str::to_owned).unwrap_or_else(id);
        if let Some(name) = name {
            let name = name.trim();
            anyhow::ensure!(!name.is_empty(), invalid("项目组名称为空"));
            tx.execute(
                "INSERT INTO groups(id,name) VALUES(?,?)",
                params![group_id, name],
            )?;
        }
        for project in ids {
            let exists: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM projects WHERE id=?)",
                [project],
                |r| r.get(0),
            )?;
            if !exists {
                return Err(Fault("NOT_FOUND", "项目不存在".into()).into());
            }
        }
        if !tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM groups WHERE id=?)",
            [&group_id],
            |r| r.get::<_, bool>(0),
        )? {
            return Err(Fault("NOT_FOUND", "项目组不存在".into()).into());
        }
        for project in ids {
            let sql = if add {
                "INSERT INTO members(group_id,project_id) VALUES(?,?) ON CONFLICT DO NOTHING"
            } else {
                "DELETE FROM members WHERE group_id=? AND project_id=?"
            };
            tx.execute(sql, params![group_id, project])?;
        }
        let result = group(&tx, &group_id)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn resolve(&self, path: &Path) -> Result<serde_json::Value> {
        anyhow::ensure!(path.is_absolute(), invalid("需要绝对路径"));
        let path = crate::platform::canonicalize(path).map_err(invalid)?;
        let db = self.0.lock().unwrap();
        for ancestor in path.ancestors() {
            let path = utf8(ancestor)?;
            let matched = projects(&db, None, Some(path))?;
            if matched.is_empty() {
                let id: Option<String> = db
                    .query_row("SELECT id FROM groups WHERE root=?", [path], |r| r.get(0))
                    .optional()?;
                if let Some(id) = id {
                    return Ok(serde_json::json!({"projects":[], "groups":[group(&db,&id)?]}));
                }
                continue;
            }
            let mut q = db.prepare(
                "SELECT DISTINCT g.id,g.name FROM groups g JOIN members m ON m.group_id=g.id
                JOIN projects p ON p.id=m.project_id WHERE p.path=? ORDER BY g.name,g.id",
            )?;
            let groups = q
                .query_map([path], |r| r.get::<_, String>(0))?
                .map(|row| group(&db, &row?))
                .collect::<Result<Vec<_>>>()?;
            return Ok(serde_json::json!({"projects":matched,"groups":groups}));
        }
        Err(Fault("NOT_FOUND", "路径不属于已登记的项目".into()).into())
    }

    pub fn project_args(&self, id: &str, kind: ArgumentKind) -> Result<Option<Vec<String>>> {
        let db = self.0.lock().unwrap();
        let (project_kind, value): (String, Option<String>) = db
            .query_row(
                &format!("SELECT kind,{} FROM projects WHERE id=?", kind.column()),
                [id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .ok_or(Fault("NOT_FOUND", "项目不存在".into()))?;
        kind.check_project_kind(&project_kind)?;
        Ok(value.as_deref().map(serde_json::from_str).transpose()?)
    }

    pub fn set_project_args(
        &self,
        id: &str,
        kind: ArgumentKind,
        args: Option<&[String]>,
    ) -> Result<()> {
        let args = args.map(serde_json::to_string).transpose()?;
        let db = self.0.lock().unwrap();
        if kind == ArgumentKind::Jvm {
            let project_kind: String = db
                .query_row("SELECT kind FROM projects WHERE id=?", [id], |r| r.get(0))
                .optional()?
                .ok_or(Fault("NOT_FOUND", "项目不存在".into()))?;
            kind.check_project_kind(&project_kind)?;
        }
        if db.execute(
            &format!("UPDATE projects SET {}=? WHERE id=?", kind.column()),
            params![args, id],
        )? == 0
        {
            return Err(Fault("NOT_FOUND", "项目不存在".into()).into());
        }
        Ok(())
    }

    pub fn type_args(&self, kind: &str) -> Result<Option<Vec<String>>> {
        let db = self.0.lock().unwrap();
        let value: Option<String> = db
            .query_row("SELECT args FROM defaults WHERE kind=?", [kind], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(value.as_deref().map(serde_json::from_str).transpose()?)
    }

    pub fn set_type_args(&self, kind: &str, args: Option<&[String]>) -> Result<()> {
        let db = self.0.lock().unwrap();
        match args {
            Some(args) => db.execute(
                "INSERT INTO defaults(kind,args) VALUES(?,?)
                    ON CONFLICT(kind) DO UPDATE SET args=excluded.args",
                params![kind, serde_json::to_string(args)?],
            )?,
            None => db.execute("DELETE FROM defaults WHERE kind=?", [kind])?,
        };
        Ok(())
    }

    pub fn stacks(&self) -> Result<Vec<Stack>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT id FROM stacks ORDER BY sort_order, name, id")?;
        q.query_map([], |r| r.get::<_, String>(0))?
            .map(|row| read_stack(&db, &row?))
            .collect()
    }

    pub fn stack(&self, id: &str) -> Result<Stack> {
        read_stack(&self.0.lock().unwrap(), id)
    }

    pub fn create_stack(
        &self,
        name: &str,
        description: &str,
        items: &[StackItemInput],
        env: &[StackEnvVar],
    ) -> Result<Stack> {
        let name = name.trim();
        anyhow::ensure!(!name.is_empty(), invalid("编排组名称不能为空"));
        let env = validate_stack_env(env)?;
        let env_json = serde_json::to_string(&env)?;
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let stack_id = id();
        let sort_order: i64 =
            tx.query_row("SELECT COALESCE(MAX(sort_order) + 1, 0) FROM stacks", [], |r| r.get(0))?;
        tx.execute(
            "INSERT INTO stacks(id,name,description,env,sort_order) VALUES(?,?,?,?,?)",
            params![stack_id, name, description.trim(), env_json, sort_order],
        )?;
        replace_stack_items(&tx, &stack_id, items)?;
        let result = read_stack(&tx, &stack_id)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn update_stack(
        &self,
        stack_id: &str,
        name: Option<&str>,
        description: Option<&str>,
        items: Option<&[StackItemInput]>,
        env: Option<&[StackEnvVar]>,
    ) -> Result<Stack> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM stacks WHERE id=?)",
            [stack_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(exists, Fault("NOT_FOUND", "编排组不存在".into()));
        if let Some(name) = name {
            let name = name.trim();
            anyhow::ensure!(!name.is_empty(), invalid("编排组名称不能为空"));
            tx.execute("UPDATE stacks SET name=? WHERE id=?", params![name, stack_id])?;
        }
        if let Some(description) = description {
            tx.execute(
                "UPDATE stacks SET description=? WHERE id=?",
                params![description.trim(), stack_id],
            )?;
        }
        if let Some(env) = env {
            let env = validate_stack_env(env)?;
            tx.execute(
                "UPDATE stacks SET env=? WHERE id=?",
                params![serde_json::to_string(&env)?, stack_id],
            )?;
        }
        if let Some(items) = items {
            replace_stack_items(&tx, stack_id, items)?;
        }
        let result = read_stack(&tx, stack_id)?;
        tx.commit()?;
        Ok(result)
    }

    pub fn delete_stack(&self, stack_id: &str) -> Result<()> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let exists: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM stacks WHERE id=?)",
            [stack_id],
            |r| r.get(0),
        )?;
        anyhow::ensure!(exists, Fault("NOT_FOUND", "编排组不存在".into()));
        tx.execute("UPDATE runs SET stack_id=NULL WHERE stack_id=?", [stack_id])?;
        tx.execute("DELETE FROM stack_items WHERE stack_id=?", [stack_id])?;
        tx.execute("DELETE FROM stacks WHERE id=?", [stack_id])?;
        tx.commit()?;
        Ok(())
    }
}

fn replace_stack_items(tx: &Connection, stack_id: &str, items: &[StackItemInput]) -> Result<()> {
    tx.execute("DELETE FROM stack_items WHERE stack_id=?", [stack_id])?;
    let mut seen = HashSet::new();
    let mut order: i64 = 0;
    for item in items {
        if !seen.insert(item.config_id.as_str()) {
            continue;
        }
        let project_id: String = tx
            .query_row(
                "SELECT project_id FROM configs WHERE id=?",
                [&item.config_id],
                |r| r.get(0),
            )
            .optional()?
            .ok_or_else(|| Fault("NOT_FOUND", "配置不存在".into()))?;
        tx.execute(
            "INSERT INTO stack_items(id,stack_id,project_id,config_id,enabled,sort_order) VALUES(?,?,?,?,?,?)",
            params![
                id(),
                stack_id,
                project_id,
                item.config_id,
                i32::from(item.enabled),
                order,
            ],
        )?;
        order += 1;
    }
    Ok(())
}

fn read_stack(db: &Connection, stack_id: &str) -> Result<Stack> {
    let (name, description, env_json): (String, String, String) = db
        .query_row(
            "SELECT name,description,env FROM stacks WHERE id=?",
            [stack_id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()?
        .ok_or_else(|| Fault("NOT_FOUND", "编排组不存在".into()))?;
    let env: Vec<StackEnvVar> = serde_json::from_str(&env_json)?;
    let env_fingerprint = stack_env_fingerprint(&env);
    let mut q = db.prepare(
        "SELECT p.id, p.name, p.path, p.kind, c.id, c.bin, si.enabled
         FROM stack_items si
         JOIN configs c ON c.id = si.config_id
         JOIN projects p ON p.id = c.project_id
         WHERE si.stack_id = ?
         ORDER BY si.sort_order, si.rowid",
    )?;
    let items = q
        .query_map([stack_id], |r| {
            Ok(StackItem {
                project_id: r.get(0)?,
                project_name: r.get(1)?,
                project_path: r.get(2)?,
                kind: r.get(3)?,
                config_id: r.get(4)?,
                target_name: r.get(5)?,
                enabled: r.get::<_, i32>(6)? != 0,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(Stack {
        id: stack_id.to_owned(),
        name,
        description,
        env,
        env_fingerprint,
        items,
    })
}
