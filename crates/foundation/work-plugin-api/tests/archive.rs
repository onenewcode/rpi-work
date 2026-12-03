use std::io;
use work_plugin_api::{Archive, Contribution};

const EXAMPLE: &[u8] = include_bytes!("../../../../examples/work-plugin/plugin.json");
const PACKAGE: &[u8] =
    include_bytes!("../../../../examples/work-plugin/resources/review-kit/prompts/system.md");
const SKILL: &[u8] =
    include_bytes!("../../../../examples/work-plugin/resources/review-checklist/SKILL.md");
const HOST: &str = "0.1.34";

fn tar(extra: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    tar_with_manifest(EXAMPLE, extra)
}

fn tar_with_manifest(manifest: &[u8], extra: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut archive = tar::Builder::new(Vec::new());
    add(&mut archive, "plugin.json", manifest);
    add(
        &mut archive,
        "resources/review-kit/prompts/system.md",
        PACKAGE,
    );
    add(&mut archive, "resources/review-checklist/SKILL.md", SKILL);
    extra(&mut archive);
    archive.into_inner().unwrap()
}

fn add(archive: &mut tar::Builder<Vec<u8>>, path: &str, contents: &[u8]) {
    let mut header = tar::Header::new_ustar();
    header.set_mode(0o644);
    header.set_size(contents.len() as u64);
    archive.append_data(&mut header, path, contents).unwrap();
}

#[test]
fn documented_archive_is_portable_and_selects_the_expected_files() {
    let bytes = tar(|_| {});
    let archive = Archive::parse(&bytes, HOST).unwrap();
    assert_eq!(archive.manifest().id, "example.review-workbench");
    assert_eq!(archive.manifest().resources.len(), 2);
    assert!(matches!(
        archive.manifest().contributions[1],
        Contribution::SettingsPanel { .. }
    ));
    assert_eq!(
        archive
            .files_under("resources/review-kit")
            .collect::<Vec<_>>(),
        [("prompts/system.md", PACKAGE)]
    );
    assert!(Archive::parse(&bytes, "0.1.33").is_err());
}

#[test]
fn desktop_ui_example_is_an_installable_archive_with_every_outlet() {
    use work_plugin_api::UiSlot;
    let mut builder = tar::Builder::new(Vec::new());
    add(
        &mut builder,
        "plugin.json",
        include_bytes!("../../../../examples/work-plugin-ui/plugin.json"),
    );
    let bytes = builder.into_inner().unwrap();
    let archive = Archive::parse(&bytes, "0.1.37").unwrap();
    assert_eq!(archive.manifest().schema_version, 2);
    let slots: std::collections::HashSet<_> = archive
        .manifest()
        .contributions
        .iter()
        .filter_map(|item| match item {
            Contribution::Ui { slot, .. } => Some(*slot),
            _ => None,
        })
        .collect();
    assert_eq!(
        slots,
        std::collections::HashSet::from([
            UiSlot::HomeCards,
            UiSlot::SidebarEntries,
            UiSlot::SidebarFooterActions,
            UiSlot::ConversationMessageActions,
            UiSlot::ConversationTurnAfter,
            UiSlot::ConversationToolResult,
            UiSlot::InspectorTabs,
            UiSlot::ComposerActions,
            UiSlot::ComposerFooterItems,
            UiSlot::SettingsMenuItems,
            UiSlot::SettingsSections,
        ])
    );
}

#[test]
fn accepts_a_short_plugin_id_in_the_archive() {
    let mut manifest: serde_json::Value = serde_json::from_slice(EXAMPLE).unwrap();
    manifest["id"] = "review-workbench".into();
    let bytes = tar_with_manifest(&serde_json::to_vec(&manifest).unwrap(), |_| {});
    assert_eq!(
        Archive::parse(&bytes, HOST).unwrap().manifest().id,
        "review-workbench"
    );
    for invalid in [
        "review/workbench",
        "Review-workbench",
        "review-workbench-",
        ".review-workbench",
    ] {
        manifest["id"] = invalid.into();
        let bytes = tar_with_manifest(&serde_json::to_vec(&manifest).unwrap(), |_| {});
        assert!(Archive::parse(&bytes, HOST).is_err(), "accepted {invalid}");
    }
}

#[test]
fn rejects_links_unclaimed_files_case_collisions_traversal_and_concatenation() {
    let cases = [
        tar(|archive| {
            let mut link = tar::Header::new_ustar();
            link.set_entry_type(tar::EntryType::Symlink);
            link.set_size(0);
            link.set_link_name("/outside").unwrap();
            archive
                .append_data(&mut link, "resources/link", io::empty())
                .unwrap();
        }),
        tar(|archive| add(archive, "unclaimed.txt", b"outside resources")),
        tar(|archive| {
            add(
                archive,
                "resources/Review-Kit/prompts/other.md",
                b"case conflict",
            )
        }),
        tar(|archive| {
            let mut header = tar::Header::new_ustar();
            header.as_mut_bytes()[..12].copy_from_slice(b"../escape.md");
            header.set_size(0);
            header.set_cksum();
            archive.append(&header, io::empty()).unwrap();
        }),
    ];
    for bytes in cases {
        assert!(Archive::parse(&bytes, HOST).is_err());
    }
    let mut valid = tar(|_| {});
    valid.extend(tar(|_| {}));
    assert!(Archive::parse(&valid, HOST).is_err());
}
