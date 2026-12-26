//! `doctor` command: health inspection across repo shapes.

use std::fs;

mod common;

use common::{read_bytes, run, stage, stdout_json};
use mncs_doctor::discovery::{
    detect_newline, discover, discover_with_policy, discover_with_policy_and_scan,
    DiscoveryOptions, NewlineStyle,
};
use mncs_doctor::mncs_runtime::DoctorMncsRuntime;

#[test]
fn healthy_repo_reports_two_files() {
    let root = stage("repos/healthy");
    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = stdout_json(&out);
    assert_eq!(report["inventory"]["files_checked"], 2);
    assert_eq!(report["exit_code"], 0);
    assert_eq!(report["command"], "doctor");
    assert!(report["schema_version"].is_string());
    assert_eq!(report["policy"]["engine"], "mncs");
    assert_eq!(report["policy"]["backend"], "mncs-portable-wasm-mvp");
    let entrypoints = report["policy"]["entrypoints"].as_array().unwrap();
    assert!(entrypoints
        .iter()
        .any(|entrypoint| { entrypoint == "doctor.health.v1::check_status_with_skip" }));
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.report.v1::exit_for"));
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.discovery.v1::directory_decision"));
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.discovery.v1::file_class"));
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.version.v1::classify"));
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.scanner.v1::stream_feed"));
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.scanner.v1::stream_finish"));
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.scanner.v1::delimiter_feed"));
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.scanner.v1::delimiter_finish"));
    let modules = report["policy"]["modules"].as_object().unwrap();
    assert_eq!(modules.len(), 13);
    assert!(modules.contains_key("remediate"));
    assert!(modules.contains_key("verify_process"));
    // No error diagnostics anywhere.
    for (_path, diags) in report["file_diagnostics"].as_object().unwrap() {
        for diag in diags.as_array().unwrap() {
            assert_ne!(diag["severity"], "error", "{diag:?}");
        }
    }
}

#[test]
fn production_discovery_classifies_raw_names_with_native_policy() {
    let root = stage("repos/healthy");
    fs::create_dir_all(root.join("target")).unwrap();
    fs::write(root.join("target/ignored.mncs"), "not a source tree\n").unwrap();
    fs::write(
        root.join("native-uppercase.MNCS"),
        "mncs 0.18;\nmodule native_uppercase;\n",
    )
    .unwrap();

    // Compare the native production policy against the independent Rust
    // reference over the same real directory entries before invoking the CLI.
    let options = DiscoveryOptions::default();
    let reference = discover(&root, &options).unwrap();
    let policy = DoctorMncsRuntime::new().unwrap();
    let native = discover_with_policy(
        &root,
        &options,
        &|facts| {
            policy
                .discovery_directory_decision(facts)
                .map_err(|error| error.to_string())
        },
        &|facts| {
            policy
                .discovery_file_class(facts)
                .map_err(|error| error.to_string())
        },
        &|facts| {
            policy
                .discovery_symlink_decision(facts)
                .map_err(|error| error.to_string())
        },
    )
    .unwrap();
    assert_eq!(native.topology, reference.topology);
    assert_eq!(native.manifests, reference.manifests);
    assert_eq!(
        native
            .sources
            .iter()
            .map(|source| (&source.relative, &source.sha256))
            .collect::<Vec<_>>(),
        reference
            .sources
            .iter()
            .map(|source| (&source.relative, &source.sha256))
            .collect::<Vec<_>>()
    );

    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    assert!(
        out.status.success(),
        "status: {}; stderr: {}; stdout: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let report = stdout_json(&out);
    assert_eq!(report["inventory"]["files_checked"], 3);
    assert_eq!(report["inventory"]["skipped_dirs"], 1);
    assert!(report["policy"]["entrypoints"]
        .as_array()
        .unwrap()
        .iter()
        .any(|entrypoint| entrypoint == "doctor.discovery.v1::file_class"));
}

#[test]
fn production_inventory_and_health_use_native_newline_classification() {
    let root = stage("repos/healthy");
    let bytes = b"mncs 0.18;\r\nmodule native_newline;\r";
    fs::write(root.join("src/native-newline.mncs"), bytes).unwrap();

    // The independent Rust detector remains an oracle for its historical
    // LF/CRLF contract. Production uses the scanner's explicit bare-CR rule.
    assert_eq!(detect_newline(bytes), NewlineStyle::Crlf);
    let options = DiscoveryOptions::default();
    let policy = DoctorMncsRuntime::new().unwrap();
    let inventory = discover_with_policy_and_scan(
        &root,
        &options,
        &|facts| {
            policy
                .discovery_directory_decision(facts)
                .map_err(|error| error.to_string())
        },
        &|facts| {
            policy
                .discovery_file_class(facts)
                .map_err(|error| error.to_string())
        },
        &|facts| {
            policy
                .discovery_symlink_decision(facts)
                .map_err(|error| error.to_string())
        },
        &|bytes| policy.scan_bytes(bytes).map_err(|error| error.to_string()),
    )
    .unwrap();
    let source = inventory
        .sources
        .iter()
        .find(|source| source.relative == "src/native-newline.mncs")
        .expect("native newline source");
    assert_eq!(source.newline, NewlineStyle::Mixed);
    assert_eq!(source.native_scan.unwrap().newline, NewlineStyle::Mixed);

    // The production CLI consumes the inventory fact in the health check,
    // proving the native result reaches a real downstream consumer.
    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    let report = stdout_json(&out);
    let newline_check = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|check| check["id"] == "newline-encoding")
        .expect("newline health check");
    assert_eq!(newline_check["status"], "warning");
    assert!(newline_check["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|finding| {
            finding["path"] == "src/native-newline.mncs"
                && finding["message"] == "mixed line endings"
        }));
}

#[cfg(unix)]
#[test]
fn production_discovery_uses_native_symlink_path_policy() {
    let root = stage("repos/healthy");
    fs::write(
        root.join("symlink-target.txt"),
        "mncs 0.18;\nmodule linked;\n",
    )
    .unwrap();
    std::os::unix::fs::symlink("symlink-target.txt", root.join("linked.mncs")).unwrap();
    std::os::unix::fs::symlink("missing-target", root.join("broken.mncs")).unwrap();

    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    assert!(
        out.status.success(),
        "status: {}; stderr: {}; stdout: {}",
        out.status,
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    let report = stdout_json(&out);
    // Two fixture sources plus the followed link; the broken link is skipped.
    assert_eq!(report["inventory"]["files_checked"], 3);
    assert_eq!(report["inventory"]["skipped_dirs"], 1);
    let entrypoints = report["policy"]["entrypoints"].as_array().unwrap();
    assert!(entrypoints
        .iter()
        .any(|entrypoint| entrypoint == "doctor.discovery.v1::symlink_decision"));
}

#[test]
fn outdated_repo_reports_sealed_profiles() {
    let root = stage("repos/outdated");
    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = stdout_json(&out);
    assert_eq!(report["inventory"]["files_checked"], 3);
    let text = serde_json::to_string(&report).unwrap();
    assert!(
        text.contains("DOC103"),
        "expected sealed-profile findings: {text}"
    );
    let drift = report["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "version-drift")
        .expect("version-drift check");
    assert_eq!(drift["status"], "warning");
}

#[test]
fn malformed_repo_fails_with_spans() {
    let root = stage("repos/malformed");
    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    let code = out.status.code().unwrap();
    assert!(
        code == 1 || code == 2,
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = stdout_json(&out);
    let text = serde_json::to_string(&report).unwrap();
    assert!(text.contains("DOC106"), "unbalanced delimiters: {text}");
    assert!(text.contains("DOC102"), "bad header version: {text}");
    assert!(text.contains("DOC108"), "non-UTF8 file: {text}");
    // DOC106 carries a precise in-file span.
    let diags = report["file_diagnostics"]["src/unbalanced.mncs"]
        .as_array()
        .unwrap();
    let d106 = diags.iter().find(|d| d["code"] == "DOC106").unwrap();
    let source = fs::read_to_string(root.join("src/unbalanced.mncs")).unwrap();
    let expected_offset = source.rfind('{').unwrap();
    assert_eq!(d106["span"]["start"].as_u64(), Some(expected_offset as u64));
    assert_eq!(d106["span"]["start_line"], d106["span"]["end_line"]);
}

#[test]
fn delimiter_scan_capacity_is_reported_instead_of_passing() {
    let root = stage("repos/empty");
    fs::write(root.join("deep.mncs"), "(".repeat(1_017)).unwrap();
    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    let report = stdout_json(&out);
    let diags = report["file_diagnostics"]["deep.mncs"].as_array().unwrap();
    assert!(diags
        .iter()
        .any(|diagnostic| diagnostic["code"] == "DOC109"));
    assert!(!diags
        .iter()
        .any(|diagnostic| diagnostic["code"] == "DOC106"));
}

#[test]
fn empty_repo_is_healthy_with_zero_files() {
    let root = stage("repos/empty");
    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    let report = stdout_json(&out);
    assert_eq!(report["inventory"]["files_checked"], 0);
    assert!(out.status.code() == Some(0) || out.status.code() == Some(1));
}

#[test]
fn changed_path_narrows_doctor_surface() {
    let root = stage("repos/malformed");
    let out = run(
        &root,
        &[
            "doctor",
            "--root",
            ".",
            "--changed-path",
            "src/unbalanced.mncs",
            "--json",
        ],
    );
    let report = stdout_json(&out);
    assert_eq!(report["inventory"]["files_checked"], 1);
    assert!(report["file_diagnostics"]
        .get("src/unbalanced.mncs")
        .is_some());
    assert!(report["file_diagnostics"]
        .get("src/badheader.mncs")
        .is_none());
    let notes = report["notes"].as_array().unwrap();
    assert!(notes
        .iter()
        .any(|note| note.as_str().unwrap().contains("changed surface")));
}

#[test]
fn changed_path_reuses_digest_bound_inventory_after_initialization() {
    let root = stage("repos/healthy");
    let initial = run(&root, &["doctor", "--root", ".", "--json"]);
    let initial_report = stdout_json(&initial);
    assert_eq!(initial_report["inventory"]["files_rescanned"], 2);

    let narrowed = run(
        &root,
        &[
            "doctor",
            "--root",
            ".",
            "--changed-path",
            "src/main.mncs",
            "--json",
        ],
    );
    let report = stdout_json(&narrowed);
    assert_eq!(report["inventory"]["files_checked"], 1);
    assert_eq!(report["inventory"]["files_rescanned"], 1);
    assert_eq!(report["inventory"]["files_reused"], 1);
    assert_eq!(report["inventory"]["invalidation_reason"], "changed_path");
    assert_eq!(report["inventory"]["topology_reused"], true);
    assert_eq!(report["inventory"]["topology_invalidated"], false);
    assert!(
        report["inventory"]["directories_revalidated"]
            .as_u64()
            .unwrap()
            >= 2
    );
    assert!(report["inventory"]["topology_identity"].is_string());
    assert!(report["inventory"]["cache_identity"].is_string());
}

#[test]
fn concurrent_scoped_checks_revalidate_and_publish_complete_snapshots() {
    let root = stage("repos/healthy");
    let args = [
        "doctor",
        "--root",
        ".",
        "--json",
        "--changed-path",
        "src/main.mncs",
        "--changed-path",
        "src/lib.mncs",
    ];
    assert!(run(&root, &args).status.success());
    let expected = stdout_json(&run(&root, &args));
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                start.wait();
                let out = run(&root, &args);
                assert!(
                    out.status.success(),
                    "{}",
                    String::from_utf8_lossy(&out.stderr)
                );
                assert_eq!(stdout_json(&out), expected);
            });
        }
    });
    assert_eq!(stdout_json(&run(&root, &args)), expected);

    fs::write(
        root.join("src/lib.mncs"),
        "mncs 0.18;\nmodule healthy.lib;\n}\n",
    )
    .unwrap();
    let changed = stdout_json(&run(&root, &args));
    assert_ne!(changed["exit_code"], 0);
    assert_eq!(changed["inventory"]["epoch_reused"], false);
    assert_eq!(changed["inventory"]["files_rescanned"], 2);
    assert!(changed["file_diagnostics"]["src/lib.mncs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|diagnostic| diagnostic["code"] == "DOC106"));
}

#[test]
fn changed_discovery_options_invalidate_the_incremental_cache() {
    let root = stage("repos/healthy");
    let initial = run(&root, &["doctor", "--root", ".", "--json"]);
    assert!(initial.status.success());

    let cache_path = root.join(".mncs/doctor/inventory.json");
    let mut cache: serde_json::Value =
        serde_json::from_slice(&fs::read(&cache_path).unwrap()).unwrap();
    cache["options_identity"] = serde_json::json!("changed-discovery-options");
    fs::write(&cache_path, serde_json::to_vec_pretty(&cache).unwrap()).unwrap();

    let narrowed = run(
        &root,
        &[
            "doctor",
            "--root",
            ".",
            "--changed-path",
            "src/main.mncs",
            "--json",
        ],
    );
    let report = stdout_json(&narrowed);
    assert_eq!(report["inventory"]["files_rescanned"], 2);
    assert_eq!(report["inventory"]["files_reused"], 0);
    assert!(report["inventory"]["invalidation_reason"]
        .as_str()
        .unwrap()
        .contains("cache_invalid:discovery options changed"));
}

#[test]
fn unreported_source_mutation_invalidates_incremental_inventory() {
    let root = stage("repos/healthy");
    let initial = run(&root, &["doctor", "--root", ".", "--json"]);
    assert!(initial.status.success());
    fs::write(
        root.join("src/lib.mncs"),
        "mncs 0.18;\nmodule healthy.lib;\n\nfn answer() -> (result: i64) {\n    return 420;\n}\n",
    )
    .unwrap();

    let narrowed = run(
        &root,
        &[
            "doctor",
            "--root",
            ".",
            "--changed-path",
            "src/main.mncs",
            "--json",
        ],
    );
    let report = stdout_json(&narrowed);
    assert_eq!(report["inventory"]["files_checked"], 1);
    assert_eq!(report["inventory"]["files_rescanned"], 2);
    assert_eq!(report["inventory"]["files_reused"], 0);
    assert!(report["inventory"]["invalidation_reason"]
        .as_str()
        .unwrap()
        .contains("unreported_source_metadata_changed:src/lib.mncs"));
    assert_eq!(report["inventory"]["topology_reused"], true);
    assert_eq!(report["inventory"]["topology_invalidated"], false);
}

#[test]
fn unreported_new_source_invalidates_topology_without_rescanning_reused_sources() {
    let root = stage("repos/healthy");
    let initial = run(&root, &["doctor", "--root", ".", "--json"]);
    assert!(initial.status.success());
    fs::write(
        root.join("src/new.mncs"),
        "mncs 0.18;\nmodule healthy.new;\n\nfn answer() -> (result: i64) {\n    return 42;\n}\n",
    )
    .unwrap();

    let narrowed = run(
        &root,
        &[
            "doctor",
            "--root",
            ".",
            "--changed-path",
            "src/main.mncs",
            "--json",
        ],
    );
    let report = stdout_json(&narrowed);
    assert_eq!(report["inventory"]["files_rescanned"], 2);
    assert_eq!(report["inventory"]["files_reused"], 1);
    assert_eq!(report["inventory"]["topology_invalidated"], true);
    assert_eq!(report["inventory"]["topology_reused"], false);
    assert_eq!(
        report["inventory"]["invalidation_reason"],
        "topology_invalidated"
    );
}

#[test]
fn deleted_cached_source_is_removed_by_topology_refresh() {
    let root = stage("repos/healthy");
    let initial = run(&root, &["doctor", "--root", ".", "--json"]);
    assert!(initial.status.success());
    fs::remove_file(root.join("src/lib.mncs")).unwrap();

    let narrowed = run(
        &root,
        &[
            "doctor",
            "--root",
            ".",
            "--changed-path",
            "src/main.mncs",
            "--json",
        ],
    );
    let report = stdout_json(&narrowed);
    assert_eq!(report["inventory"]["files_rescanned"], 1);
    assert_eq!(report["inventory"]["files_reused"], 0);
    assert_eq!(report["inventory"]["topology_invalidated"], true);
    assert_eq!(report["inventory"]["files_checked"], 1);
}

#[test]
fn renamed_cached_source_is_replaced_without_a_full_byte_scan() {
    let root = stage("repos/healthy");
    let initial = run(&root, &["doctor", "--root", ".", "--json"]);
    assert!(initial.status.success());
    fs::rename(root.join("src/lib.mncs"), root.join("src/moved.mncs")).unwrap();

    let narrowed = run(
        &root,
        &[
            "doctor",
            "--root",
            ".",
            "--changed-path",
            "src/main.mncs",
            "--json",
        ],
    );
    let report = stdout_json(&narrowed);
    assert_eq!(report["inventory"]["files_rescanned"], 2);
    assert_eq!(report["inventory"]["files_reused"], 0);
    assert_eq!(report["inventory"]["topology_invalidated"], true);
}

#[test]
fn mixed_repo_requires_review_for_manual_items() {
    // headless.mncs needs a human-chosen header (MANUAL): exit 2.
    let root = stage("repos/mixed");
    let out = run(&root, &["doctor", "--root", ".", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
#[cfg(unix)]
fn language_backend_plumbing_uses_mncs_cli() {
    use std::process::Command;
    let root = stage("repos/healthy");
    // Stub backend that always succeeds with no output: no diagnostics added.
    let out = Command::new(env!("CARGO_BIN_EXE_mncs-doctor"))
        .args(["doctor", "--root", ".", "--json", "--with-language-backend"])
        .env("MNCS_CLI", "true")
        .current_dir(&root)
        .output()
        .unwrap();
    let report = stdout_json(&out);
    let text = serde_json::to_string(&report["file_diagnostics"]).unwrap();
    assert!(!text.contains("DOC201"), "{text}");
    // Stub backend that always fails: fail-closed DOC201 per file.
    let out = Command::new(env!("CARGO_BIN_EXE_mncs-doctor"))
        .args(["doctor", "--root", ".", "--json", "--with-language-backend"])
        .env("MNCS_CLI", "false")
        .current_dir(&root)
        .output()
        .unwrap();
    let report = stdout_json(&out);
    let text = serde_json::to_string(&report["file_diagnostics"]).unwrap();
    assert!(text.contains("DOC201"), "{text}");
}

#[test]
fn human_output_is_stable_and_json_matches() {
    let root = stage("repos/outdated");
    let human = run(&root, &["doctor", "--root", "."]);
    let a = String::from_utf8_lossy(&human.stdout).into_owned();
    let human2 = run(&root, &["doctor", "--root", "."]);
    let b = String::from_utf8_lossy(&human2.stdout).into_owned();
    assert_eq!(a, b);
    assert!(a.contains("files checked"));
    assert!(a.contains("Checks:"));
    let _ = read_bytes(&root, "mncs-forge.toml");
}

#[test]
fn verify_command_uses_mncs_verification_and_report_policy() {
    let root = stage("repos/healthy");
    let out = run(&root, &["verify", "--root", ".", "--json"]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let report = stdout_json(&out);
    assert_eq!(report["policy"]["engine"], "mncs");
    assert_eq!(report["verification"]["passed"], true);
    let entrypoints = report["policy"]["entrypoints"].as_array().unwrap();
    for expected in [
        "doctor.discovery.v1::directory_decision",
        "doctor.discovery.v1::file_class",
        "doctor.scanner.v1::stream_feed",
        "doctor.scanner.v1::stream_finish",
        "doctor.verify.v1::delta_ok",
        "doctor.verify.v1::compose",
        "doctor.report.v1::exit_for",
    ] {
        assert!(
            entrypoints.iter().any(|entrypoint| entrypoint == expected),
            "live verify path omitted {expected}: {entrypoints:?}"
        );
    }
}
