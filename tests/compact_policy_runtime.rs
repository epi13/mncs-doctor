//! Integration tests for Phase IV-C: compact portable WASM policy runtime,
//! lazy `verify_process` loading, and retirement of `health_epoch.rs`.

use std::fs;
use std::process::Command;

fn doctor_bin() -> &'static str {
    env!("CARGO_BIN_EXE_mncs-doctor")
}

fn temp_workspace(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "mncs-doctor-phase4c-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir_all(&dir).unwrap();
    fs::write(
        dir.join("mncs-forge.toml"),
        "name = \"phase4c-fixture\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(
        dir.join("hello.mncs"),
        "module hello.v1\n\npub fn add(a: i64, b: i64) -> i64 {\n  a + b\n}\n",
    )
    .unwrap();
    dir
}

#[test]
fn doctor_runs_live_compact_wasm_policy_without_health_epoch() {
    let root = temp_workspace("live-wasm");
    let out = Command::new(doctor_bin())
        .args(["doctor", "--json", "--root", root.to_str().unwrap()])
        .output()
        .expect("run mncs-doctor");

    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("doctor emitted valid JSON");
    assert_eq!(json["schema_version"], mncs_doctor::REPORT_SCHEMA_VERSION);
    assert_eq!(json["inventory"]["epoch_reused"], false);
    assert!(json["inventory"].get("epoch_digest").is_none());
    assert!(
        !root.join(".mncs/doctor/health-epoch.json").exists(),
        "retired health-epoch.json must not be created"
    );

    let entrypoints = json["policy"]["entrypoints"]
        .as_array()
        .expect("policy entrypoints array");
    assert!(
        !entrypoints.is_empty(),
        "every doctor run executes the live compact MNCS policy runtime"
    );

    let backend_name = json["policy"]["engine"].as_str().unwrap_or("");
    assert!(
        !backend_name.is_empty(),
        "policy engine identity must be recorded"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn doctor_second_run_reuses_inventory_and_stays_live_on_mutation() {
    let root = temp_workspace("incremental");
    fs::write(
        root.join("other.mncs"),
        "module other.v1\n\npub fn one() -> i64 {\n  1\n}\n",
    )
    .unwrap();
    let first = Command::new(doctor_bin())
        .args(["doctor", "--json", "--root", root.to_str().unwrap()])
        .output()
        .expect("first run");
    let first_json: serde_json::Value = serde_json::from_slice(&first.stdout).unwrap();
    assert_eq!(first_json["inventory"]["files_checked"], 2);
    assert_eq!(first_json["inventory"]["epoch_reused"], false);

    // Mutate hello.mncs with mixed newlines and run scoped --changed-path:
    // other.mncs is reused from inventory cache while live policy catches the change immediately.
    fs::write(
        root.join("hello.mncs"),
        "module hello.v1\r\n\npub fn add(a: i64, b: i64) -> i64 {\n  a + b\n}\n",
    )
    .unwrap();
    let second = Command::new(doctor_bin())
        .args([
            "doctor",
            "--json",
            "--root",
            root.to_str().unwrap(),
            "--changed-path",
            "hello.mncs",
        ])
        .output()
        .expect("scoped run");
    let second_json: serde_json::Value = serde_json::from_slice(&second.stdout).unwrap();
    assert_eq!(second_json["inventory"]["files_reused"], 1);
    assert_eq!(second_json["inventory"]["files_rescanned"], 1);
    assert_eq!(second_json["inventory"]["epoch_reused"], false);
    assert!(
        !second_json["policy"]["entrypoints"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let checks = second_json["checks"].as_array().expect("checks array");
    let newline_check = checks
        .iter()
        .find(|c| c["id"] == "newline-encoding")
        .expect("newline-encoding check present");
    assert!(
        !newline_check["findings"]
            .as_array()
            .unwrap_or(&Vec::new())
            .is_empty(),
        "live policy must detect mixed newlines immediately after edit"
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn remediate_dry_run_runs_live_without_creating_epoch() {
    let root = temp_workspace("remediate");
    let out = Command::new(doctor_bin())
        .args([
            "remediate",
            "--dry-run",
            "--json",
            "--root",
            root.to_str().unwrap(),
        ])
        .output()
        .expect("run remediate");
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("remediate emitted valid JSON");
    assert_eq!(json["dry_run"], true);
    assert!(!root.join(".mncs/doctor/health-epoch.json").exists());
    let _ = fs::remove_dir_all(&root);
}
