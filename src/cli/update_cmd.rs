//! Interactive and headless CLI self-update command (`quaker update`).

use crate::update::{RELEASES_PAGE, UpdatePhase, Updater, format_bytes};
use anyhow::Result;
use std::{
    io::{IsTerminal, Write},
    sync::Arc,
    thread,
    time::Duration,
};

pub(crate) fn run_cli_update(check_only: bool, assume_yes: bool) -> Result<()> {
    let updater = Arc::new(Updater::default());
    let initial = updater.snapshot();
    println!(
        "当前版本: Quaker v{} — 正在查询 GitHub Releases…",
        initial.current_version
    );

    updater.check()?;
    let snap = updater.snapshot();

    let Some(target) = snap.target_version.as_deref() else {
        if let Some(msg) = snap.message.as_deref() {
            println!("{msg}");
        }
        return Ok(());
    };

    if !snap.supported || snap.phase != UpdatePhase::Available {
        if let Some(msg) = snap.message.as_deref() {
            println!("{msg}");
        }
        println!("GitHub Releases: {RELEASES_PAGE}");
        return Ok(());
    }

    if check_only {
        println!(
            "发现可升级新版本: Quaker v{target}（可执行 `quaker update --yes` 直接下载、校验 SHA-256 并升级）。"
        );
        return Ok(());
    }

    if !assume_yes {
        if !std::io::stdin().is_terminal() {
            anyhow::bail!(
                "检测到非交互式终端；请使用 `quaker update --yes` 确认升级至 v{target}"
            );
        }
        print!("发现新版本 Quaker v{target}，是否立即下载、校验 SHA-256 并安装？[y/N]: ");
        std::io::stdout().flush()?;
        let mut answer = String::new();
        std::io::stdin().read_line(&mut answer)?;
        if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
            println!("已取消升级。");
            return Ok(());
        }
    }

    let bg = updater.clone();
    let worker = thread::spawn(move || bg.install());
    let mut last_bucket: Option<(UpdatePhase, u8)> = None;
    while !worker.is_finished() {
        let cur = updater.snapshot();
        let done = cur.downloaded_bytes.unwrap_or(0);
        let total = cur.total_bytes.unwrap_or(0);
        let pct = if total > 0 {
            ((done as f64 / total as f64).clamp(0.0, 1.0) * 100.0).round() as u8
        } else {
            0
        };
        let bucket = (pct / 10) * 10;
        if last_bucket != Some((cur.phase, bucket)) {
            last_bucket = Some((cur.phase, bucket));
            match cur.phase {
                UpdatePhase::Downloading => println!(
                    "  正在下载… {} / {} ({pct}%)",
                    format_bytes(done),
                    format_bytes(total)
                ),
                UpdatePhase::Verifying => println!("  正在校验文件大小与 SHA-256 摘要…"),
                UpdatePhase::Installing => println!("  正在安装并验证新版 Quaker 可执行文件…"),
                _ => {}
            }
        }
        thread::sleep(Duration::from_millis(80));
    }
    worker
        .join()
        .map_err(|_| anyhow::anyhow!("升级工作线程异常终止"))??;
    updater.apply_cli_post_install(target)?;

    println!("已成功升级至 Quaker v{target}！重启正在运行的 Quaker 桌面端或后台进程后即切换至新版本。");
    Ok(())
}
