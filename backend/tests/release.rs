//! Exercise the real release CLI against isolated service packages.
use flate2::{Compression, write::GzEncoder};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::fs::{PermissionsExt, symlink},
    path::Path,
    process::Command,
};

const NAME: &str = "router-service-v1.0.1-1234567";

fn package(root: &Path, failure: &str) -> String {
    let source = root.join("src");
    fs::create_dir_all(source.join("scripts")).unwrap();
    for (name, script) in [
        ("starter", "echo new-$1 >> ../events"),
        ("upgrade", "echo $1 >> ../events"),
        ("health-check", "exit 0"),
        (
            "test",
            if failure == "smoke" {
                "exit 1"
            } else {
                "exit 0"
            },
        ),
    ] {
        fs::write(source.join(format!("scripts/{name}.sh")), script).unwrap();
    }
    if failure == "link" {
        symlink("/tmp", source.join("link")).unwrap();
    }
    let mut archive = tar::Builder::new(GzEncoder::new(Vec::new(), Compression::fast()));
    archive.follow_symlinks(false);
    archive.append_dir_all(NAME, source).unwrap();
    let bytes = archive.into_inner().unwrap().finish().unwrap();
    let package = format!("{NAME}.tar.gz");
    fs::write(root.join(&package), &bytes).unwrap();
    let artifact = json!({"unit_id":"router-service","type":"service","version":"1.0.1",
        "package":package,"package_root":NAME,"sha256":hex::encode(Sha256::digest(bytes)),
        "service_target":{"module":"router","path":"/opt/deploy/router"}});
    let manifest = json!({"schema_version":1,"repository":"router","source_commit":"1234567890".repeat(4),
        "artifacts":if failure=="duplicate" {vec![&artifact,&artifact]} else {vec![&artifact]}});
    let bytes = serde_json::to_vec(&manifest).unwrap();
    fs::write(root.join("manifest"), &bytes).unwrap();
    if failure == "digest" {
        fs::write(root.join(package), b"damaged").unwrap();
    }
    hex::encode(Sha256::digest(bytes))
}

fn deploy(failure: &str) -> (i32, String, String) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    fs::set_permissions(root, fs::Permissions::from_mode(0o700)).unwrap();
    let old = "router-service-v1.0.0-abcdef0";
    let current = root.join(old);
    fs::create_dir_all(current.join("scripts")).unwrap();
    fs::write(current.join("config.gateway.yaml"), "").unwrap();
    for name in ["starter", "test", "health-check"] {
        fs::write(
            current.join(format!("scripts/{name}.sh")),
            "echo old-$1 >> ../events",
        )
        .unwrap();
    }
    symlink(old, root.join("router")).unwrap();
    let env = root.join("gateway.env");
    fs::write(&env,"ROUTER_GATEWAY_SHARED_TOKEN=01234567890123456789012345678901\nROUTER_GATEWAY_OPENAI_API_KEY=example\n").unwrap();
    fs::set_permissions(&env, fs::Permissions::from_mode(0o600)).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_orchestrator-release"))
        .current_dir(root)
        .args([
            "--module",
            "router",
            "--root",
            ".",
            "--from",
            "v1.0.0-abcdef0",
            "--version",
            "v1.0.1-1234567",
            "--gateway-env",
            "gateway.env",
            "--manifest",
            "manifest",
            "--manifest-sha256",
            &package(root, failure),
        ])
        .output()
        .unwrap();
    let status = output.status.code().unwrap();
    let events = fs::read_to_string(root.join("events")).unwrap_or_default();
    let link = fs::read_link(root.join("router")).unwrap();
    let history = fs::read_to_string(root.join(".router.releases.jsonl")).unwrap();
    assert!(!history.contains("example"));
    assert!(
        history.contains(match status {
            0 => "activated",
            20 => "rolled_back",
            _ => "failed",
        }),
        "{history}"
    );
    (status, events, link.into_os_string().into_string().unwrap())
}

#[test]
fn rejects_invalid_packages_before_disrupting_service() {
    for reason in ["digest", "duplicate", "link"] {
        let (status, events, link) = deploy(reason);
        assert_ne!(status, 0);
        assert!(events.is_empty());
        assert_eq!(link, "router-service-v1.0.0-abcdef0");
    }
}

#[test]
fn promotes_after_smoke_and_recovers_previous_release_on_failure() {
    let (status, events, link) = deploy("");
    assert_eq!(status, 0);
    assert_eq!(link, NAME);
    assert_eq!(
        events,
        "old---level\nprepare\nold-stop\ncopy-config\npost-copy\nnew-start\nfinalize\n"
    );
    let (status, events, link) = deploy("smoke");
    assert_eq!(status, 20);
    assert_eq!(link, "router-service-v1.0.0-abcdef0");
    assert!(events.ends_with("new-stop\nold-start\nold---level\nold---suite\n"));
}
