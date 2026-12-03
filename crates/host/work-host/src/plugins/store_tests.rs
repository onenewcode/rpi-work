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

#[test]
fn desktop_inspector_content_follows_commit_disable_update_and_removal() {
    let tmp = tempfile::tempdir().unwrap();
    let directory = tmp.path();
    let make_archive = |version: &str, content: &str| {
        let plugin = include_str!("../../../../../examples/work-plugin-rich-panel/plugin.json")
            .replace("1.0.0", version);
        let component =
            include_str!("../../../../../examples/work-plugin-rich-panel/panels/component.json")
                .replace("1.0.0", version);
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
        work_plugin_api::Archive::parse(&tar.into_inner().unwrap(), "0.1.37").unwrap()
    };
    let starter = make_archive("1.0.0", "<p>Version one</p>");
    let updated = make_archive("1.1.0", "<p>Version two</p>");
    let id = starter.manifest().id.as_str();
    let before = super::inspector_path(directory, starter.sha256()).unwrap();
    let after = super::inspector_path(directory, updated.sha256()).unwrap();
    drop(Store::install_archive_at(directory, &starter, None, None).unwrap());
    assert!(!before.exists());
    assert!(Store::load_at(directory).unwrap().records().is_empty());
    Store::install_archive_at(directory, &starter, None, None)
        .unwrap()
        .commit()
        .unwrap();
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
    let mut failed = Store::install_archive_at(directory, &updated, None, Some(previous)).unwrap();
    failed.path = directory.join("blocked-registry");
    fs::create_dir(&failed.path).unwrap();
    assert!(failed.commit().is_err());
    assert!(!after.exists());
    assert!(before.exists());

    let pending = Store::install_archive_at(directory, &updated, None, Some(previous)).unwrap();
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
