use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

fn repository_name(value: &Value) -> Option<&str> {
    value.get("repository").and_then(Value::as_str)
}

#[test]
fn environment_scope_covers_declared_providers_without_granting_them_write_intent() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let environment: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".mncs/environment.json")).unwrap())
            .unwrap();
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".mncs/project.json")).unwrap())
            .unwrap();
    let projections: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".mncs/projections.json")).unwrap())
            .unwrap();

    let workspace_scope = environment["workspace_scope"]["repositories"]
        .as_array()
        .expect("workspace provider scope must be an explicit repository list");
    let selected: BTreeSet<&str> = workspace_scope
        .iter()
        .map(|repository| repository.as_str().expect("repository identity is text"))
        .collect();
    let writable: BTreeSet<&str> = environment["intent"]["repositories"]
        .as_array()
        .expect("write intent must declare its repositories")
        .iter()
        .map(|repository| repository.as_str().expect("repository identity is text"))
        .collect();

    assert_eq!(writable, BTreeSet::from(["mncs-doctor"]));
    let mut required = BTreeSet::from(["mncs-doctor"]);

    for capability in manifest["contracts"]["provides"]
        .as_array()
        .expect("provided capabilities must be a list")
    {
        let Some(invocation) = capability.get("invocation") else {
            continue;
        };
        if let Some(repository) = invocation.get("toolchain").and_then(repository_name) {
            required.insert(repository);
        }
        if let Some(toolchains) = invocation.get("toolchains").and_then(Value::as_object) {
            for toolchain in toolchains.values() {
                if let Some(repository) = repository_name(toolchain) {
                    required.insert(repository);
                }
            }
        }
    }

    for capability in manifest["contracts"]["consumes"]
        .as_array()
        .expect("consumed capabilities must be a list")
    {
        if let Some(provider) = capability["contract"]
            .as_str()
            .and_then(|contract| contract.split_once('.').map(|(provider, _)| provider))
            .filter(|provider| provider.starts_with("mncs-"))
        {
            required.insert(provider);
        }
    }

    for projection in projections["projections"]
        .as_array()
        .expect("semantic projections must be a list")
    {
        if let Some(provider) = projection["provider_capability"]
            .as_str()
            .and_then(|capability| capability.split_once(':').map(|(provider, _)| provider))
            .filter(|provider| provider.starts_with("mncs-"))
        {
            required.insert(provider);
        }
    }

    let missing: Vec<&str> = required.difference(&selected).copied().collect();
    assert!(
        missing.is_empty(),
        "Environment workspace scope omits declared read-only providers: {missing:?}"
    );
}

#[test]
fn project_environment_grants_only_doctor_write_and_declared_toolchains_read() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let environment: Value = serde_json::from_str(
        &fs::read_to_string(root.join(".mncs/project-environment.json")).unwrap(),
    )
    .unwrap();
    let manifest: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".mncs/project.json")).unwrap())
            .unwrap();

    let scope: BTreeSet<&str> = environment["workspace_scope"]["repositories"]
        .as_array()
        .expect("project workspace scope must be an explicit repository list")
        .iter()
        .map(|repository| repository.as_str().expect("repository identity is text"))
        .collect();
    assert_eq!(environment["workspace_scope"]["kind"], "workspace");
    let intent: BTreeSet<&str> = environment["intent"]["repositories"]
        .as_array()
        .expect("project intent must declare its writable repositories")
        .iter()
        .map(|repository| repository.as_str().expect("repository identity is text"))
        .collect();
    let protected: BTreeSet<&str> = environment["intent"]["protected_repositories"]
        .as_array()
        .expect("protected read scope must be an explicit repository list")
        .iter()
        .map(|repository| repository.as_str().expect("repository identity is text"))
        .collect();

    let mut declared_toolchains = BTreeSet::new();
    for capability in manifest["contracts"]["provides"]
        .as_array()
        .expect("provided capabilities must be a list")
    {
        let Some(invocation) = capability.get("invocation") else {
            continue;
        };
        if let Some(repository) = invocation.get("toolchain").and_then(repository_name) {
            declared_toolchains.insert(repository);
        }
        if let Some(toolchains) = invocation.get("toolchains").and_then(Value::as_object) {
            for toolchain in toolchains.values() {
                if let Some(repository) = repository_name(toolchain) {
                    declared_toolchains.insert(repository);
                }
            }
        }
    }

    assert_eq!(intent, BTreeSet::from(["mncs-doctor"]));
    assert_eq!(protected, declared_toolchains);
    assert_eq!(scope, intent.union(&protected).copied().collect());
}
