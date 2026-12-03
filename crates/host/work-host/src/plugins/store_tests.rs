use std::fs;

use serde_json::json;

use super::{Format, Manifest, Store, V1_FILE, V2_FILE, lock};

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

#[test]
fn migration_commits_with_the_install_and_retains_the_v1_snapshot() {
    let temp = tempfile::tempdir().unwrap();
    let directory = temp.path();
    let v1 = manifest(1, ID, "1.0.0");
    let v2 = manifest(2, ID, "2.0.0");
    Store::install_at(directory, &v1, FIRST_HASH, Some("catalog".into()), None)
        .unwrap()
        .commit()
        .unwrap();
    let before = Store::change_at(directory, ID, Some(false), HOST).unwrap();
    let previous = &before.records()[0];
    assert_eq!(before.revision, 2);
    let rollback = fs::read(directory.join(V1_FILE)).unwrap();

    let abandoned = Store::install_at(directory, &v2, SECOND_HASH, None, Some(previous)).unwrap();
    assert!(lock(directory).is_err());
    assert!(!directory.join(V2_FILE).exists());
    assert_eq!(Store::load_at(directory).unwrap().revision, before.revision);
    drop(abandoned);

    let active = Store::install_at(directory, &v2, SECOND_HASH, None, Some(previous))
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
    Store::install_at(directory, &other, FIRST_HASH, None, None)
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
    Store::install_at(directory, &manifest(1, ID, "1.0.0"), FIRST_HASH, None, None)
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
