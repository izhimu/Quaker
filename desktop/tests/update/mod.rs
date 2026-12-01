use super::*;
use flate2::{Compression, write::GzEncoder};

const NEW_VERSION: &str = "0.10.0";
const PACKAGE: &str = "quaker-0.10.0-linux-x86_64";

fn release(bytes: &[u8]) -> Release {
    Release {
        version: Version::parse(NEW_VERSION).unwrap(),
        package: PACKAGE.into(),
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
        manifest(false, false, digest.clone()).select(&current, "linux", "x86_64", None).unwrap(),
        Check::Available(Release { version, .. }) if version.to_string() == NEW_VERSION
    ));
    assert!(matches!(
        manifest(false, false, digest.clone())
            .select(&current, "linux", "aarch64", None)
            .unwrap(),
        Check::Unavailable(_)
    ));
    assert!(matches!(
        manifest(false, false, None)
            .select(&current, "linux", "x86_64", None)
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
        (
            "windows",
            "x86_64",
            None,
            "quaker-0.10.0-windows-x86_64.msi",
        ),
        ("macos", "aarch64", None, "quaker-0.10.0-macos-aarch64.dmg"),
        ("macos", "x86_64", None, "quaker-0.10.0-macos-x86_64.dmg"),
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
                .verify_download(content, &mut tempfile::tempfile().unwrap())
                .is_err()
        );
    }
    release
        .verify_download(&b"original"[..], &mut tempfile::tempfile().unwrap())
        .unwrap();
}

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

#[test]
fn keeps_original_on_failure_and_backs_it_up_on_atomic_install() {
    let dir = tempfile::tempdir().unwrap();
    let installed = dir.path().join("quaker");
    fs::write(&installed, b"old binary").unwrap();
    fs::set_permissions(&installed, Permissions::from_mode(0o755)).unwrap();
    let running = installed.metadata().unwrap();

    let install = |version| {
        let archive = archive(version);
        let release = release(&archive);
        release.install_at(&installed, &running, || {
            let mut file = tempfile::tempfile()?;
            release.verify_download(archive.as_slice(), &mut file)?;
            file.rewind()?;
            Ok(file)
        })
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
        release(&[])
            .install_at(&installed, &running, || panic!("stale installation"))
            .is_err()
    );
}
