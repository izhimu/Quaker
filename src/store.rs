use std::{path::Path, sync::Mutex};

use anyhow::Result;
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::Serialize;
use uuid::Uuid;

use crate::{Fault, cargo::Target};

#[derive(Clone, Serialize)]
pub struct Run {
    pub id: String,
    pub config_id: String,
    pub status: String,
    pub detail: String,
    #[serde(skip)]
    pub invocation: Option<String>,
}

#[derive(Serialize)]
pub struct Config {
    pub id: String,
    pub name: String,
    pub root: String,
    pub package: String,
    pub bin: String,
    pub args: Vec<String>,
    pub current_run: Option<Run>,
    #[serde(skip)]
    pub manifest: String,
}

pub struct Store(Mutex<Connection>);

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
    })
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.execute_batch(
            "
            PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS configs (
                id TEXT PRIMARY KEY, root TEXT NOT NULL, package TEXT NOT NULL,
                bin TEXT NOT NULL, manifest TEXT NOT NULL, args TEXT NOT NULL DEFAULT '[]',
                UNIQUE(root,package,bin)
            );
            CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY, config_id TEXT NOT NULL REFERENCES configs(id),
                status TEXT NOT NULL, detail TEXT NOT NULL DEFAULT '', invocation TEXT
            );
            CREATE UNIQUE INDEX IF NOT EXISTS active_run ON runs(config_id)
                WHERE status NOT IN ('exited','failed');
            UPDATE runs SET status='failed',detail='后台在构建期间退出，未启动应用'
                WHERE status='building';
        ",
        )?;
        Ok(Self(Mutex::new(db)))
    }

    pub fn import(&self, targets: &[Target]) -> Result<Vec<String>> {
        let mut db = self.0.lock().unwrap();
        let tx = db.transaction()?;
        let mut ids = Vec::new();
        for t in targets {
            ids.push(tx.query_row("INSERT INTO configs(id,root,package,bin,manifest) VALUES(?,?,?,?,?)
                ON CONFLICT(root,package,bin) DO UPDATE SET manifest=excluded.manifest RETURNING id",
                params![id(), t.root, t.package, t.bin, t.manifest], |r| r.get(0))?);
        }
        tx.commit()?;
        Ok(ids)
    }

    pub fn ids(&self) -> Result<Vec<String>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare("SELECT id FROM configs ORDER BY root,package,bin")?;
        Ok(q.query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn config(&self, id: &str) -> Result<Config> {
        let db = self.0.lock().unwrap();
        let (root, package, bin, manifest, args): (String, String, String, String, String) = db
            .query_row(
                "SELECT root,package,bin,manifest,args FROM configs WHERE id=?",
                [id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .optional()?
            .ok_or(Fault("NOT_FOUND", "配置不存在".into()))?;
        let current_run = db
            .query_row(
                "SELECT id,config_id,status,detail,invocation FROM runs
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
            args: serde_json::from_str(&args)?,
            current_run,
        })
    }

    pub fn configure(&self, id: &str, args: &[String]) -> Result<()> {
        if self.0.lock().unwrap().execute(
            "UPDATE configs SET args=? WHERE id=?",
            params![serde_json::to_string(args)?, id],
        )? == 0
        {
            return Err(Fault("NOT_FOUND", "配置不存在".into()).into());
        }
        Ok(())
    }

    pub fn create_run(&self, config_id: &str) -> Result<Run> {
        let run = Run {
            id: id(),
            config_id: config_id.into(),
            status: "building".into(),
            detail: String::new(),
            invocation: None,
        };
        self.0.lock().unwrap().execute(
            "INSERT INTO runs(id,config_id,status) VALUES(?,?,'building')",
            params![run.id, run.config_id],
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
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT id,config_id,status,detail,invocation FROM runs WHERE id=?",
                [id],
                read_run,
            )
            .optional()?
            .ok_or(Fault("NOT_FOUND", "运行记录不存在".into()))?)
    }

    pub fn history(&self, config_id: &str) -> Result<Vec<Run>> {
        let db = self.0.lock().unwrap();
        let mut q = db.prepare(
            "SELECT id,config_id,status,detail,invocation FROM runs WHERE config_id=? ORDER BY rowid DESC",
        )?;
        Ok(q.query_map([config_id], read_run)?
            .collect::<rusqlite::Result<_>>()?)
    }
}
