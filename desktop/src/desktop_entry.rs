use std::{
    env, fs,
    io::Write,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use anyhow::{Context, Result};
use tempfile::NamedTempFile;

use crate::{APP_ICON_PNG, APP_ID};

const APP_ICON_SVG: &[u8] = include_bytes!("../assets/quaker-icon-stack.svg");
const DESKTOP_ENTRY: &str = include_str!("../assets/dev.quaker.desktop.desktop");

pub fn install() -> Result<()> {
    let executable = quaker_backend::platform::executable_path().context("无法确定 Quaker 的可执行文件路径")?;
    let executable = executable
        .to_str()
        .context("Quaker 的可执行文件路径必须是 UTF-8")?;
    let home = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute());
    let data_dir = env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| home.as_ref().map(|home| home.join(".local/share")))
        .context("没有可用的 XDG_DATA_HOME 或 HOME")?;

    let theme = data_dir.join("icons/hicolor");
    install_file(
        &theme.join(format!("scalable/apps/{APP_ID}.svg")),
        APP_ICON_SVG,
        0o644,
    )?;
    install_file(
        &theme.join(format!("512x512/apps/{APP_ID}.png")),
        APP_ICON_PNG,
        0o644,
    )?;
    // Icon themes detect installs through the theme directory's modification time.
    fs::File::open(&theme)?.set_modified(SystemTime::now())?;

    let filename = format!("{APP_ID}.desktop");
    let entry = DESKTOP_ENTRY.replacen(
        "Exec=/usr/bin/quaker",
        &format!("Exec={}", exec_value(executable)),
        1,
    );
    let menu_entry = data_dir.join("applications").join(&filename);
    install_file(&menu_entry, entry.as_bytes(), 0o644)?;
    println!("已安装应用菜单入口 {}", menu_entry.display());

    if let Some(desktop) = desktop_directory(home.as_deref()) {
        let shortcut = desktop.join(filename);
        install_file(&shortcut, entry.as_bytes(), 0o755)?;
        // GNOME desktop icons use GIO metadata in addition to the executable bit.
        let _ = Command::new("gio")
            .args(["set", "-t", "string"])
            .arg(&shortcut)
            .args(["metadata::trusted", "true"])
            .output();
        println!("已安装桌面快捷方式 {}", shortcut.display());
    }
    Ok(())
}

fn desktop_directory(home: Option<&Path>) -> Option<PathBuf> {
    Command::new("xdg-user-dir")
        .arg("DESKTOP")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|path| PathBuf::from(path.trim_end_matches('\n')))
        .or_else(|| home.map(|home| home.join("Desktop")))
        .filter(|path| path.is_absolute() && Some(path.as_path()) != home && path.is_dir())
}

fn exec_value(executable: &str) -> String {
    let mut value = String::new();
    // '=' is disallowed in the executable name, and some launchers check it before expanding '%%'.
    if executable.contains(['=', '%']) {
        value.push_str(r#"/bin/sh -c "exec \\"\\$1\\"" quaker "#);
    }
    value.push('"');
    for character in executable.chars() {
        match character {
            '\\' => value.push_str(r"\\\\"),
            '"' | '$' | '`' => {
                value.push_str(r"\\");
                value.push(character);
            }
            '%' => value.push_str("%%"),
            '\n' => value.push_str(r"\n"),
            '\r' => value.push_str(r"\r"),
            '\t' => value.push_str(r"\t"),
            _ => value.push(character),
        }
    }
    value.push('"');
    value
}

fn install_file(path: &Path, contents: &[u8], mode: u32) -> Result<()> {
    let parent = path.parent().context("桌面文件缺少父目录")?;
    fs::create_dir_all(parent).with_context(|| format!("无法创建 {}", parent.display()))?;
    let mut temporary = NamedTempFile::new_in(parent)?;
    temporary.write_all(contents)?;
    temporary
        .as_file()
        .set_permissions(fs::Permissions::from_mode(mode))?;
    temporary
        .persist(path)
        .with_context(|| format!("无法安装 {}", path.display()))?;
    Ok(())
}
