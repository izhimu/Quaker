use super::*;
#[cfg(target_os = "linux")]
use flate2::{Compression, write::GzEncoder};
use std::fs;
#[cfg(target_os = "linux")]
use std::{os::unix::fs::PermissionsExt, process::Command};

const NEW_VERSION: &str = "0.10.0";
const PACKAGE: &str = "quaker-0.10.0-linux-x86_64";

fn release(bytes: &[u8]) -> Release {
    Release {
        version: Version::parse(NEW_VERSION).unwrap(),
        filename: format!("{PACKAGE}.tar.gz"),
        size: bytes.len() as u64,
        sha256: format!("{:x}", Sha256::digest(bytes)),
    }
}

#[test]
fn selects_only_a_newer_stable_release_with_a_verifiable_asset() {
    let manifest = |draft, prerelease, digest| GitHubRelease {
        tag_name: format!("v{NEW_VERSION}"),
        draft,
        prerelease,
        assets: vec![GitHubAsset {
            name: format!("{PACKAGE}.tar.gz"),
            state: "uploaded".into(),
            size: 123,
            digest,
        }],
    };
    let current = Version::parse("0.9.0").unwrap();
    let digest = Some(format!("sha256:{}", "a".repeat(64)));
    assert!(matches!(
        manifest(false, false, digest.clone()).select(&current, "linux", "x86_64", Some("1")).unwrap(),
        Check::Available(Release { version, .. }) if version.to_string() == NEW_VERSION
    ));
    assert!(matches!(
        manifest(false, false, digest.clone())
            .select(&current, "linux", "aarch64", Some("1"))
            .unwrap(),
        Check::Unavailable(_)
    ));
    assert!(matches!(
        manifest(false, false, None)
            .select(&current, "linux", "x86_64", Some("1"))
            .unwrap(),
        Check::Unavailable(_)
    ));
    assert!(matches!(
        manifest(false, true, digest.clone())
            .select(&current, "linux", "x86_64", None)
            .unwrap(),
        Check::NoRelease
    ));
    assert!(matches!(
        manifest(false, false, digest)
            .select(&Version::new(0, 11, 0), "linux", "x86_64", None)
            .unwrap(),
        Check::Current
    ));
}

#[test]
fn selects_the_installer_for_the_requested_platform_and_architecture() {
    for (os, arch, build, filename) in [
        ("macos", "aarch64", None, "quaker-0.10.0-macos-aarch64.dmg"),
        ("macos", "x86_64", None, "quaker-0.10.0-macos-x86_64.dmg"),
        (
            "macos",
            "aarch64",
            Some("headless"),
            "quaker-0.10.0-macos-aarch64-headless.tar.gz",
        ),
        (
            "windows",
            "x86_64",
            Some("1"),
            "quaker-0.10.0-windows-x86_64-portable.zip",
        ),
        (
            "windows",
            "x86_64",
            Some("msi"),
            "quaker-0.10.0-windows-x86_64.msi",
        ),
        (
            "windows",
            "x86_64",
            Some("headless"),
            "quaker-0.10.0-windows-x86_64-headless.zip",
        ),
        ("linux", "aarch64", Some("deb"), "quaker_0.10.0_arm64.deb"),
        ("linux", "x86_64", Some("deb"), "quaker_0.10.0_amd64.deb"),
        (
            "linux",
            "x86_64",
            Some("rpm"),
            "quaker-0.10.0-linux-x86_64.rpm",
        ),
        (
            "linux",
            "aarch64",
            Some("appimage"),
            "quaker-0.10.0-linux-aarch64.AppImage",
        ),
    ] {
        let manifest = || GitHubRelease {
            tag_name: format!("v{NEW_VERSION}"),
            draft: false,
            prerelease: false,
            assets: vec![GitHubAsset {
                name: filename.into(),
                state: "uploaded".into(),
                size: 123,
                digest: Some(format!("sha256:{}", "a".repeat(64))),
            }],
        };
        let current = Version::new(0, 1, 0);
        assert!(matches!(
            manifest().select(&current, os, arch, build).unwrap(),
            Check::Available(_)
        ));
        assert!(matches!(
            manifest().select(&current, "linux", arch, None).unwrap(),
            Check::Unavailable(_)
        ));
    }
}

#[test]
fn rejects_changed_truncated_and_oversized_downloads() {
    let release = release(b"original");
    for content in [b"modified".as_slice(), b"short", b"original and more"] {
        assert!(
            release
                .verify_download(content, &mut tempfile::tempfile().unwrap(), |_, _| Ok(()))
                .is_err()
        );
    }
    release
        .verify_download(
            &b"original"[..],
            &mut tempfile::tempfile().unwrap(),
            |_, _| Ok(()),
        )
        .unwrap();
}

#[cfg(target_os = "linux")]
fn archive(version: &str) -> Vec<u8> {
    let script = format!("#!/bin/sh\nprintf 'Quaker {version}\\n'\n");
    let mut tar = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::default()));
    let mut header = tar::Header::new_gnu();
    header.set_mode(0o755);
    header.set_size(script.len() as u64);
    tar.append_data(&mut header, format!("{PACKAGE}/quaker"), script.as_bytes())
        .unwrap();
    tar.into_inner().unwrap().finish().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn keeps_original_on_failure_and_backs_it_up_on_atomic_install() {
    let dir = tempfile::tempdir().unwrap();
    let installed = dir.path().join("quaker");
    fs::write(&installed, b"old binary").unwrap();
    fs::set_permissions(&installed, fs::Permissions::from_mode(0o755)).unwrap();

    let installation = linux::Installation::portable_fixture(&installed).unwrap();
    let install = |version| {
        let archive = archive(version);
        let release = release(&archive);
        let payload = dir.path().join("payload");
        fs::write(&payload, &archive)?;
        installation.replace(&release, &payload)
    };
    assert!(install("0.9.0").is_err());
    assert_eq!(fs::read(&installed).unwrap(), b"old binary");
    assert!(!dir.path().join("quaker.previous").exists());

    install(NEW_VERSION).unwrap();
    let output = Command::new(&installed).arg("--version").output().unwrap();
    assert_eq!(output.stdout, format!("Quaker {NEW_VERSION}\n").as_bytes());
    assert_eq!(
        fs::read(dir.path().join("quaker.previous")).unwrap(),
        b"old binary"
    );
    assert!(
        install(NEW_VERSION).is_err(),
        "stale installation replaced again"
    );
}

#[test]
fn checking_excludes_other_operations_and_an_error_can_be_retried() {
    use std::{sync::mpsc, thread};

    let updater = Updater::default();
    let worker = updater.clone();
    let (started, wait_for_start) = mpsc::channel();
    let (finish, wait_for_finish) = mpsc::channel();
    let check = thread::spawn(move || {
        worker.check_with(|| {
            started.send(())?;
            wait_for_finish.recv()?;
            bail!("isolated offline test")
        })
    });
    wait_for_start.recv().unwrap();
    assert_eq!(updater.snapshot().phase, UpdatePhase::Checking);
    assert!(updater.check_with(|| unreachable!()).is_err());
    assert!(updater.install().is_err());
    assert!(!updater.cancel());
    finish.send(()).unwrap();
    assert!(check.join().unwrap().is_err());
    let failed = updater.snapshot();
    assert_eq!(failed.phase, UpdatePhase::Failed);
    assert!(failed.retryable);
    assert_eq!(failed.message.as_deref(), Some("isolated offline test"));
    updater.check_with(|| Ok(Check::Current)).unwrap();
    let current = updater.snapshot();
    assert_eq!(current.phase, UpdatePhase::Idle);
    assert!(!current.retryable);
    assert!(current.downloaded_bytes.is_none() && current.total_bytes.is_none());
}

#[test]
fn auto_check_keeps_idle_or_available_state_on_transient_errors() {
    let updater = Updater::default();

    assert!(
        updater
            .check_auto_with(|| bail!("offline auto check"))
            .is_err()
    );
    let idle = updater.snapshot();
    assert_eq!(idle.phase, UpdatePhase::Idle);
    assert!(!idle.retryable);
    assert!(idle.message.is_none());

    let available_release = release(b"payload");
    updater
        .check_auto_with(|| Ok(Check::Available(available_release)))
        .unwrap();
    let available = updater.snapshot();
    assert_eq!(available.phase, UpdatePhase::Available);
    assert_eq!(available.target_version.as_deref(), Some(NEW_VERSION));

    assert!(
        updater
            .check_auto_with(|| bail!("transient timeout"))
            .is_err()
    );
    let preserved = updater.snapshot();
    assert_eq!(preserved.phase, UpdatePhase::Available);
    assert_eq!(preserved.target_version.as_deref(), Some(NEW_VERSION));
    assert!(!preserved.retryable);
}

#[test]
fn extracts_windows_portable_zip_executable_safely() {
    use zip::write::SimpleFileOptions;

    let mut buf = std::io::Cursor::new(Vec::new());
    {
        let mut writer = zip::ZipWriter::new(&mut buf);
        writer
            .start_file("skills/quaker/SKILL.md", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"# Skill").unwrap();
        writer
            .start_file("quaker.exe", SimpleFileOptions::default())
            .unwrap();
        writer.write_all(b"MZ-quaker-portable-binary").unwrap();
        writer.finish().unwrap();
    }
    let zip_bytes = buf.into_inner();
    let rel = Release {
        version: Version::parse(NEW_VERSION).unwrap(),
        filename: format!("quaker-{NEW_VERSION}-windows-x86_64-portable.zip"),
        size: zip_bytes.len() as u64,
        sha256: format!("{:x}", Sha256::digest(&zip_bytes)),
    };
    let out_dir = tempfile::tempdir().unwrap();
    let out_exe = out_dir.path().join("quaker.exe");
    let mut out_file = File::create(&out_exe).unwrap();
    rel.extract_zip_executable(std::io::Cursor::new(&zip_bytes), "quaker.exe", &mut out_file)
        .unwrap();
    drop(out_file);
    assert_eq!(fs::read(&out_exe).unwrap(), b"MZ-quaker-portable-binary");
}
