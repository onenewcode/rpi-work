use std::{collections::BTreeSet, fs, path::Path};

use serde_json::{Value, json};
use work_plugin_api::Archive;

use super::{
    ExportError, Format, Manifest, Pending, Record, Store, V1_FILE, V2_FILE, archive_path,
    inspector_path, lock,
};

const HOST: &str = "0.2.0";
const ID: &str = "example.plugin";
const FIRST_HASH: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SECOND_HASH: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn manifest(schema: u32, id: &str, version: &str) -> Manifest {
    let contribution = if schema == 1 {
        json!({"type": "settingsPanel", "id": "panel", "title": "Panel", "fields": [{"label": "Name", "text": "Value"}]})
    } else {
        json!({"type": "ui", "id": "card", "slot": "home.cards", "title": "Card"})
    };
    let manifest: Manifest = serde_json::from_value(json!({
        "schemaVersion": schema, "id": id, "version": version,
        "name": "Example", "engines": {"work": "*"}, "contributions": [contribution]
    }))
    .unwrap();
    manifest.validate(HOST).unwrap();
    manifest
}

fn install_manifest(
    directory: &Path,
    manifest: &Manifest,
    sha256: &str,
    source: Option<String>,
    previous: Option<&Record>,
) -> Result<Pending, String> {
    Store::install_at(
        directory,
        Record {
            manifest: manifest.clone(),
            sha256: sha256.into(),
            source,
            enabled: true,
            development: false,
            inspector_grants: BTreeSet::new(),
            inspector_bundle_sha256: None,
        },
        previous,
    )
}

#[test]
fn migration_commits_with_the_install_and_retains_the_v1_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path();
    let v1 = manifest(1, ID, "1.0.0");
    let v2 = manifest(2, ID, "2.0.0");
    install_manifest(directory, &v1, FIRST_HASH, Some("catalog".into()), None)
        .unwrap()
        .commit()
        .unwrap();
    let before = Store::change_at(directory, ID, Some(false), HOST).unwrap();
    let previous = &before.records()[0];
    assert_eq!(before.revision, 2);
    let rollback = fs::read(directory.join(V1_FILE)).unwrap();

    let abandoned = install_manifest(directory, &v2, SECOND_HASH, None, Some(previous)).unwrap();
    assert!(lock(directory).is_err());
    assert!(!directory.join(V2_FILE).exists());
    assert_eq!(Store::load_at(directory).unwrap().revision, before.revision);
    drop(abandoned);

    let active = install_manifest(directory, &v2, SECOND_HASH, None, Some(previous))
        .unwrap()
        .commit()
        .unwrap();
    assert_eq!(active.revision, 3);
    let upgraded = &active.records()[0];
    assert_eq!(upgraded.manifest.schema_version, 2);
    assert_eq!(upgraded.source.as_deref(), Some("catalog"));
    assert!(!upgraded.enabled);
    assert_eq!(rollback, fs::read(directory.join(V1_FILE)).unwrap());

    let reloaded = Store::change_at(directory, ID, Some(true), HOST).unwrap();
    assert_eq!(reloaded.revision, 4);
    assert!(reloaded.records()[0].enabled);
    assert!(Store::edit_record_at(directory, previous, |_, _| unreachable!()).is_err());
    Store::edit_record_at(directory, upgraded, |records, index| {
        records.remove(index);
    })
    .unwrap();

    let mut older_client = Store::read_at(directory, Format::V1).unwrap().unwrap();
    assert_eq!(older_client.records()[0].manifest.schema_version, 1);
    older_client.records[0].enabled = true;
    older_client.records[0].source = Some("older-client".into());
    older_client.revision = 10;
    older_client.save_at(directory).unwrap();
    let active = Store::load_at(directory).unwrap();
    assert_eq!(active.revision, 5);
    assert!(active.records().is_empty());

    let other = manifest(1, "example.other", "1.0.0");
    install_manifest(directory, &other, FIRST_HASH, None, None)
        .unwrap()
        .commit()
        .unwrap();
    let active = Store::load_at(directory).unwrap();
    assert_eq!(active.revision, 6);
    assert_eq!(active.records().len(), 1);
    assert_eq!(active.records()[0].manifest.id, other.id);
    assert_eq!(
        Store::read_at(directory, Format::V1)
            .unwrap()
            .unwrap()
            .revision,
        10
    );
}

#[test]
fn invalid_v2_registry_does_not_restore_the_rollback_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path();
    install_manifest(directory, &manifest(1, ID, "1.0.0"), FIRST_HASH, None, None)
        .unwrap()
        .commit()
        .unwrap();
    fs::write(directory.join(V2_FILE), b"invalid JSON").unwrap();
    assert!(Store::load_at(directory).is_err());
    assert!(Store::change_at(directory, ID, None, HOST).is_err());
    assert_eq!(
        Store::read_at(directory, Format::V1)
            .unwrap()
            .unwrap()
            .revision,
        1
    );
}

fn inspector_archive(version: &str, content: &str, actions: Value) -> Archive {
    let plugin = include_str!("../../../../../examples/work-plugin-rich-panel/plugin.json")
        .replace("1.0.0", version);
    let mut component: Value = serde_json::from_str(include_str!(
        "../../../../../examples/work-plugin-rich-panel/panels/component.json"
    ))
    .unwrap();
    component["version"] = json!(version);
    component["actions"] = actions;
    let component = component.to_string();
    let mut tar = tar::Builder::new(Vec::new());
    for (path, text) in [
        ("plugin.json", plugin.as_str()),
        ("panels/component.json", component.as_str()),
        ("panels/guide.html", content),
    ] {
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(text.len() as u64);
        tar.append_data(&mut header, path, text.as_bytes()).unwrap();
    }
    Archive::parse(&tar.into_inner().unwrap(), "0.1.37").unwrap()
}

#[test]
fn desktop_inspector_content_follows_commit_disable_update_and_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let directory = tmp.path();
    let starter = inspector_archive("1.0.0", "<p>Version one</p>", json!({}));
    let updated = inspector_archive("1.1.0", "<p>Version two</p>", json!({}));
    let id = starter.manifest().id.as_str();
    let before = inspector_path(directory, starter.sha256()).unwrap();
    let after = inspector_path(directory, updated.sha256()).unwrap();
    let install = |archive, previous| {
        Store::install_archive_at(directory, archive, None, previous, BTreeSet::new()).unwrap()
    };
    drop(install(&starter, None));
    assert!(!before.exists());
    assert!(Store::load_at(directory).unwrap().records().is_empty());
    install(&starter, None).commit().unwrap();
    let initial = Store::load_at(directory).unwrap();
    let record = &initial.records()[0];
    assert_eq!(
        record
            .inspector_html_at(directory, "review-guide")
            .unwrap()
            .as_deref(),
        Some("<p>Version one</p>")
    );

    let disabled = Store::change_at(directory, id, Some(false), "0.1.37").unwrap();
    assert!(
        disabled.records()[0]
            .inspector_html_at(directory, "review-guide")
            .unwrap()
            .is_none()
    );
    assert!(before.exists());
    let enabled = Store::change_at(directory, id, Some(true), "0.1.37").unwrap();
    let previous = &enabled.records()[0];
    let mut failed = install(&updated, Some(previous));
    failed.path = directory.join("blocked-registry");
    fs::create_dir(&failed.path).unwrap();
    assert!(failed.commit().is_err());
    assert!(!after.exists());
    assert!(before.exists());

    let pending = install(&updated, Some(previous));
    assert!(!after.exists());
    assert_eq!(
        Store::load_at(directory).unwrap().records()[0].sha256,
        starter.sha256()
    );
    pending.commit().unwrap();
    assert!(!before.exists());
    let installed = Store::load_at(directory).unwrap();
    let record = &installed.records()[0];
    assert_eq!(
        record
            .inspector_html_at(directory, "review-guide")
            .unwrap()
            .as_deref(),
        Some("<p>Version two</p>")
    );
    Store::edit_record_at(directory, record, |records, index| {
        records.remove(index);
    })
    .unwrap();
    assert!(!after.exists());
}

#[test]
fn inspector_grants_require_explicit_approval_for_each_archive_digest() {
    let tmp = tempfile::tempdir().unwrap();
    let directory = tmp.path();
    let actions = json!({
        "insert": {"capability": "desktop.insertDraft"},
        "read": {"capability": "node.read"}
    });
    let initial = inspector_archive("1.0.0", "<p>Initial</p>", actions.clone());
    let updated = inspector_archive("1.1.0", "<p>Updated</p>", actions);
    let reduced = inspector_archive(
        "1.2.0",
        "<p>Draft only</p>",
        json!({
            "insert": {"capability": "desktop.insertDraft"}
        }),
    );
    let id = &initial.manifest().id;
    let exact = BTreeSet::from(["desktop.insertDraft".into(), "node.read".into()]);
    let partial = BTreeSet::from(["desktop.insertDraft".into()]);
    let mut extra = exact.clone();
    extra.insert("node.write".into());
    let install = |archive, previous, grants| {
        Store::install_archive_at(directory, archive, None, previous, grants)
    };

    assert!(install(&initial, None, BTreeSet::new()).is_err());
    assert!(install(&initial, None, partial.clone()).is_err());
    assert!(install(&initial, None, extra).is_err());
    assert!(Store::load_at(directory).unwrap().records().is_empty());
    install(&initial, None, exact.clone())
        .unwrap()
        .commit()
        .unwrap();
    let installed = Store::load_at(directory).unwrap();
    let previous = &installed.records()[0];
    assert_eq!(previous.inspector_grants, exact);

    let admit = |revision, digest, capability| {
        Store::admit_inspector_call_at(directory, revision, id, digest, capability)
    };
    assert!(admit(installed.revision, initial.sha256(), "node.write").is_err());
    let admission = admit(installed.revision, initial.sha256(), "node.read").unwrap();
    assert!(Store::change_at(directory, id, Some(false), "0.1.37").is_err());
    drop(admission);
    assert_eq!(
        previous
            .inspector_bundle_at(directory)
            .unwrap()
            .unwrap()
            .actions()
            .len(),
        2
    );

    assert!(install(&updated, Some(previous), BTreeSet::new()).is_err());
    assert_eq!(
        Store::load_at(directory).unwrap().revision,
        installed.revision
    );
    install(&updated, Some(previous), exact.clone())
        .unwrap()
        .commit()
        .unwrap();
    let installed = Store::load_at(directory).unwrap();
    let current = &installed.records()[0];
    assert_eq!(current.sha256, updated.sha256());
    assert_eq!(current.inspector_grants, exact);
    assert!(admit(installed.revision, initial.sha256(), "node.read").is_err());
    assert!(previous.inspector_bundle_at(directory).unwrap().is_none());

    let disabled = Store::change_at(directory, id, Some(false), "0.1.37").unwrap();
    assert_eq!(disabled.records()[0].inspector_grants, exact);
    assert!(admit(disabled.revision, updated.sha256(), "node.read").is_err());
    assert!(
        disabled.records()[0]
            .inspector_bundle_at(directory)
            .unwrap()
            .is_none()
    );
    let enabled = Store::change_at(directory, id, Some(true), "0.1.37").unwrap();
    let previous = &enabled.records()[0];
    assert!(previous.inspector_bundle_at(directory).unwrap().is_some());

    assert!(install(&reduced, Some(previous), exact).is_err());
    install(&reduced, Some(previous), partial.clone())
        .unwrap()
        .commit()
        .unwrap();
    let installed = Store::load_at(directory).unwrap();
    assert_eq!(installed.records()[0].inspector_grants, partial);
    assert!(
        installed.records()[0]
            .inspector_bundle_at(directory)
            .unwrap()
            .unwrap()
            .actions()
            .get("read")
            .is_none()
    );
    check_inspector_grant_revocation(directory, &installed, &reduced);
}

fn check_inspector_grant_revocation(directory: &Path, installed: &Store, archive: &Archive) {
    let revoked = Store::edit_record_at(directory, &installed.records()[0], |records, index| {
        records[index].inspector_grants.clear();
    })
    .unwrap();
    let revoked = &revoked.records()[0];
    assert!(revoked.enabled);
    assert!(revoked.inspector_grants.is_empty());
    assert!(revoked.inspector_bundle_at(directory).unwrap().is_none());
    let granted_again = Store::install_archive_at(
        directory,
        archive,
        None,
        Some(revoked),
        BTreeSet::from(["desktop.insertDraft".into()]),
    )
    .unwrap()
    .commit()
    .unwrap();
    assert!(
        granted_again.records()[0]
            .inspector_bundle_at(directory)
            .unwrap()
            .is_some()
    );
    Store::change_at(directory, &archive.manifest().id, None, "0.1.37").unwrap();
    assert!(Store::load_at(directory).unwrap().records().is_empty());
    assert!(
        installed.records()[0]
            .inspector_bundle_at(directory)
            .unwrap()
            .is_none()
    );
}

#[test]
fn inspector_sidecars_are_bound_and_legacy_records_only_load_static_html() {
    let tmp = tempfile::tempdir().unwrap();
    let directory = tmp.path();
    let initial = inspector_archive("1.0.0", "<p>Static</p>", json!({}));
    let with_action = inspector_archive(
        "1.0.0",
        "<p>Action</p>",
        json!({
            "insert": {"capability": "desktop.insertDraft"}
        }),
    );
    let path = inspector_path(directory, initial.sha256()).unwrap();
    Store::install_archive_at(directory, &initial, None, None, BTreeSet::new())
        .unwrap()
        .commit()
        .unwrap();
    let initial_sidecar = fs::read(&path).unwrap();
    let replacement = with_action.inspector_bundle().unwrap().to_stored().unwrap();
    fs::write(&path, &replacement).unwrap();
    let registered = Store::load_at(directory).unwrap();
    assert!(
        registered.records()[0]
            .inspector_bundle_at(directory)
            .is_err()
    );

    let mut legacy: Value = serde_json::from_slice(&registered.serialized().unwrap()).unwrap();
    let fields = legacy["records"][0].as_object_mut().unwrap();
    assert!(!fields.contains_key("inspector_grants"));
    assert!(fields.remove("inspector_bundle_sha256").is_some());
    fs::write(
        directory.join(V2_FILE),
        serde_json::to_vec(&legacy).unwrap(),
    )
    .unwrap();
    let legacy = Store::load_at(directory).unwrap();
    let record = &legacy.records()[0];
    assert!(record.inspector_grants.is_empty());
    assert!(record.inspector_bundle_at(directory).is_err());
    fs::write(&path, initial_sidecar).unwrap();
    assert_eq!(
        record
            .inspector_html_at(directory, "review-guide")
            .unwrap()
            .as_deref(),
        Some("<p>Static</p>")
    );
    assert!(
        record
            .inspector_bundle_at(directory)
            .unwrap()
            .unwrap()
            .actions()
            .is_empty()
    );
}

#[test]
fn exporting_an_installed_plugin_preserves_its_tar_and_requires_original_bytes() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path();
    let bytes =
        include_bytes!("../../../../../examples/work-plugin-token-usage/token-usage-1.0.1.tar");
    let archive = Archive::parse(bytes, "0.1.37").unwrap();
    let grants = BTreeSet::from(["desktop.usageNodes".into(), "desktop.queryUsage".into()]);
    let install =
        || Store::install_archive_at(directory, &archive, None, None, grants.clone()).unwrap();
    let legacy = install().commit().unwrap();
    let record = &legacy.records()[0];
    let destination = directory.join("exported.tar");
    let export = || Store::export_archive_at(directory, record, &destination);
    let cache = archive_path(directory, &record.sha256).unwrap();

    assert!(matches!(export(), Err(ExportError::MissingArchive)));
    assert!(install().commit_with_archive(b"different bytes").is_err());
    assert!(!cache.exists());
    install().commit_with_archive(bytes).unwrap();
    export().unwrap();
    let (exported, original) = Archive::read(&destination, "0.1.37").unwrap();
    assert_eq!(exported.sha256(), record.sha256);
    assert_eq!(original, bytes.as_slice());
    assert!(matches!(export(), Err(ExportError::DestinationExists)));
    assert_eq!(fs::read(&destination).unwrap(), bytes.as_slice());

    fs::write(&cache, b"altered archive").unwrap();
    fs::remove_file(&destination).unwrap();
    assert!(matches!(export(), Err(ExportError::Failed(_))));
    assert!(!destination.exists());
    Store::change_at(directory, &record.manifest.id, None, "0.1.37").unwrap();
    assert!(!cache.exists());
}

#[test]
fn development_reload_can_replace_its_digest_without_retaining_grants() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path();
    let make_archive = |title: &str| {
        let mut manifest = manifest(2, ID, "1.0.0");
        manifest.name = title.into();
        let manifest = serde_json::to_vec(&manifest).unwrap();
        let mut archive = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_ustar();
        header.set_mode(0o644);
        header.set_size(manifest.len() as u64);
        archive
            .append_data(&mut header, "plugin.json", manifest.as_slice())
            .unwrap();
        archive.into_inner().unwrap()
    };
    let source = directory.join("development.tar");
    let other_source = directory.join("other.tar");
    let reload = |path| Store::reload_development_archive_at(directory, path, HOST);
    let first = make_archive("First");
    let second = make_archive("Second");
    fs::write(&source, first).unwrap();
    let initial = reload(&source).unwrap();
    fs::write(&other_source, &second).unwrap();
    assert!(reload(&other_source).is_err());
    let archive = Archive::parse(&second, HOST).unwrap();
    assert!(Store::install_archive_at(directory, &archive, None, None, BTreeSet::new()).is_err());

    Store::change_at(directory, ID, Some(false), HOST).unwrap();
    fs::write(&source, second).unwrap();
    let updated = reload(&source).unwrap();
    assert!(updated.revision > initial.revision);
    let record = &updated.records()[0];
    assert!(record.development && !record.enabled);
    assert_eq!(record.sha256, archive.sha256());
    assert!(record.inspector_grants.is_empty());

    fs::remove_file(&other_source).unwrap();
    assert_eq!(reload(&other_source).unwrap().revision, updated.revision);
    fs::remove_file(&source).unwrap();
    let unloaded = reload(&source).unwrap();
    assert!(unloaded.revision > updated.revision);
    assert!(unloaded.records().is_empty());
    assert_eq!(reload(&source).unwrap().revision, unloaded.revision);
}
