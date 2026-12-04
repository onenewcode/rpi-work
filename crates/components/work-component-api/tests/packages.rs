use serde_json::json;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
};
use work_component_api::{host::Host, Action, Bundle, Call, InstallRequest, Manifest, Panel};
fn bundle(id: &str) -> Bundle {
    Bundle::new(
        Manifest {
            schema_version: 1,
            runtime: None,
            id: id.into(),
            version: "1.0.0".into(),
            title: "Custom".into(),
            description: "Independent UI".into(),
            panels: vec![Panel {
                id: "settings".into(),
                title: "Settings".into(),
                slot: "settings".into(),
                entry: "index.html".into(),
                protocol: 1,
            }],
            actions: BTreeMap::from([(
                "run".into(),
                Action {
                    capability: "test.run".into(),
                    local_only: false,
                },
            )]),
        },
        BTreeMap::from([("index.html".into(), "<h1>Custom interface</h1>".into())]),
    )
    .unwrap()
}
fn call() -> Call {
    Call {
        action: "run".into(),
        expected_sha256: None,
        arguments: json!({}),
    }
}
#[test]
fn packages_persist_without_replacing_bundled_components() {
    let root = tempfile::tempdir().unwrap();
    let host = Host::open(root.path().into()).unwrap();
    host.register_builtin(bundle("official")).unwrap();
    assert!(host
        .install(InstallRequest {
            bundle: bundle("official"),
            grants: BTreeSet::new()
        })
        .is_err());
    assert!(host.remove("official").is_err());
    assert!(host.remove("../outside").is_err());
    host.install(InstallRequest {
        bundle: bundle("downloaded"),
        grants: BTreeSet::new(),
    })
    .unwrap();
    drop(host);
    let host = Host::open(root.path().into()).unwrap();
    assert_eq!(host.catalog().unwrap().len(), 1);
    assert!(host
        .panel("downloaded", "settings")
        .unwrap()
        .contains("Custom interface"));
    host.remove("downloaded").unwrap();
    assert!(host.catalog().unwrap().is_empty());
}
#[test]
fn corrupt_or_ungranted_packages_never_execute() {
    let root = tempfile::tempdir().unwrap();
    let host = Host::open(root.path().into()).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let observed = count.clone();
    host.register_capability(
        "test.run",
        true,
        Arc::new(move |_, _| {
            observed.fetch_add(1, Ordering::SeqCst);
            Ok(json!("ok"))
        }),
    )
    .unwrap();
    let mut corrupt = bundle("corrupt");
    corrupt.files.insert("index.html".into(), "changed".into());
    assert!(host
        .install(InstallRequest {
            bundle: corrupt,
            grants: BTreeSet::new()
        })
        .is_err());
    let mut traversal = bundle("bad");
    traversal.files.insert("../escape.html".into(), "x".into());
    assert!(traversal.validate().is_err());
    host.install(InstallRequest {
        bundle: bundle("ungranted"),
        grants: BTreeSet::new(),
    })
    .unwrap();
    assert!(host.call("ungranted", call(), true).is_err());
    host.install(InstallRequest {
        bundle: bundle("granted"),
        grants: BTreeSet::from(["test.run".into()]),
    })
    .unwrap();
    // Host policy is authoritative even if a package claims remote-safe actions.
    assert!(host.call("granted", call(), false).is_err());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    let mut request = call();
    request.expected_sha256 = Some("0".repeat(64));
    assert!(host.call("granted", request.clone(), true).is_err());
    assert_eq!(count.load(Ordering::SeqCst), 0);
    request.expected_sha256 = Some(bundle("granted").sha256);
    assert_eq!(host.call("granted", request, true).unwrap(), json!("ok"));
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn desktop_inspector_bundle_cannot_be_installed_as_a_node_component() {
    let original = bundle("desktop-only");
    let mut manifest = original.manifest;
    manifest.panels[0].slot = "inspector.tabs".into();
    let bundle = Bundle::new_desktop_inspector(manifest, original.files).unwrap();
    bundle.validate_desktop_inspector().unwrap();
    let root = tempfile::tempdir().unwrap();
    let host = Host::open(root.path().into()).unwrap();
    assert!(host
        .install(InstallRequest {
            bundle,
            grants: BTreeSet::new(),
        })
        .is_err());
    assert!(host.catalog().unwrap().is_empty());
}

#[test]
fn streaming_validation_preserves_digest_and_exact_wire_size_limit() {
    let sample = bundle("size-limit");
    let overhead = serde_json::to_vec(&sample).unwrap().len() - sample.files["index.html"].len();
    let mut html = "x".repeat(work_component_api::MAX_BUNDLE - overhead);
    let exact = Bundle::new(
        sample.manifest.clone(),
        BTreeMap::from([("index.html".into(), html.clone())]),
    )
    .unwrap();
    let canonical = serde_json::to_vec(&(&exact.manifest, &exact.files)).unwrap();
    assert_eq!(exact.sha256, format!("{:x}", Sha256::digest(canonical)));
    assert_eq!(
        serde_json::to_vec(&exact).unwrap().len(),
        work_component_api::MAX_BUNDLE
    );

    // Replace one byte with a byte that expands when serialized as a JSON string.
    html.pop();
    html.push('\n');
    assert!(Bundle::new(
        sample.manifest,
        BTreeMap::from([("index.html".into(), html)]),
    )
    .is_err());
}
