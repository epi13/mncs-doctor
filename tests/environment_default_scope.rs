use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use serde_json::Value;

#[test]
fn standalone_environment_keeps_declared_sibling_scope_read_only() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let environment: Value =
        serde_json::from_str(&fs::read_to_string(root.join(".mncs/environment.json")).unwrap())
            .unwrap();

    let scope: BTreeSet<&str> = environment["workspace_scope"]["repositories"]
        .as_array()
        .expect("workspace scope must be an explicit repository list")
        .iter()
        .map(|repository| repository.as_str().expect("repository identity is text"))
        .collect();
    let writable: BTreeSet<&str> = environment["intent"]["repositories"]
        .as_array()
        .expect("write intent must be an explicit repository list")
        .iter()
        .map(|repository| repository.as_str().expect("repository identity is text"))
        .collect();
    let protected: BTreeSet<&str> = environment["intent"]["protected_repositories"]
        .as_array()
        .expect("sibling read scope must be explicit")
        .iter()
        .map(|repository| repository.as_str().expect("repository identity is text"))
        .collect();

    assert_eq!(writable, BTreeSet::from(["mncs-doctor"]));
    assert_eq!(protected, scope.difference(&writable).copied().collect());
    assert!(protected.contains("mncs-language"));
}
