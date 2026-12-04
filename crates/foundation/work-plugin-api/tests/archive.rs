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
            UiSlot::SessionRowMenu,
            UiSlot::SessionTitleView,
            UiSlot::InspectorMenu,
            UiSlot::ComposerControls,
            UiSlot::MarkdownCodeAfter,
            UiSlot::NestedComponents,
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

#[test]
fn desktop_inspector_bundle_is_bound_to_the_archive_and_only_claims_its_entries() {
    let plugin = include_bytes!("../../../../examples/work-plugin-rich-panel/plugin.json");
    let component =
        include_bytes!("../../../../examples/work-plugin-rich-panel/panels/component.json");
    let html = include_bytes!("../../../../examples/work-plugin-rich-panel/panels/guide.html");
    let build = |plugin: &[u8], component: &[u8], html: &[u8], extra: bool| {
        let mut builder = tar::Builder::new(Vec::new());
        add(&mut builder, "plugin.json", plugin);
        add(&mut builder, "panels/component.json", component);
        add(&mut builder, "panels/guide.html", html);
        if extra {
            add(&mut builder, "panels/extra.html", b"unused");
        }
        builder.into_inner().unwrap()
    };
    let host = "0.1.37";
    let bytes = build(plugin, component, html, false);
    let archive = Archive::parse(&bytes, host).unwrap();
    assert!(archive.manifest().resources.is_empty());
    assert_eq!(
        archive
            .inspector_bundle()
            .unwrap()
            .html("review-guide")
            .unwrap()
            .as_bytes(),
        html
    );
    let inspector = archive.inspector_bundle().unwrap();
    assert!(inspector.actions().is_empty());
    let stored = inspector.to_stored().unwrap();
    let mut changed: serde_json::Value = serde_json::from_slice(&stored).unwrap();
    changed["files"]["guide.html"] = serde_json::json!("<h2>Tampered</h2>");
    assert!(
        work_plugin_api::InspectorBundle::from_stored(
            &serde_json::to_vec(&changed).unwrap(),
            archive.manifest()
        )
        .is_err()
    );

    let mut with_actions: serde_json::Value = serde_json::from_slice(component).unwrap();
    with_actions["actions"] = serde_json::json!({
        "draft": {"capability": "desktop.insertDraft"},
        "read": {"capability": "node.read", "localOnly": true}
    });
    let bytes = build(
        plugin,
        &serde_json::to_vec(&with_actions).unwrap(),
        html,
        false,
    );
    let archive = Archive::parse(&bytes, host).unwrap();
    let inspector = archive.inspector_bundle().unwrap();
    let draft: &work_plugin_api::InspectorAction = &inspector.actions()["draft"];
    assert_eq!(draft.capability, "desktop.insertDraft");
    assert!(!draft.local_only);
    assert_eq!(inspector.actions()["read"].capability, "node.read");
    assert!(inspector.actions()["read"].local_only);
    let reloaded = work_plugin_api::InspectorBundle::from_stored(
        &inspector.to_stored().unwrap(),
        archive.manifest(),
    )
    .unwrap();
    assert_eq!(reloaded.actions(), inspector.actions());
    assert_eq!(reloaded.sha256(), inspector.sha256());

    let mut device_plugin: serde_json::Value = serde_json::from_slice(plugin).unwrap();
    device_plugin["contributions"][1]["scope"] = serde_json::json!("device");
    let bytes = build(
        &serde_json::to_vec(&device_plugin).unwrap(),
        &serde_json::to_vec(&with_actions).unwrap(),
        html,
        false,
    );
    let global = Archive::parse(&bytes, host).unwrap();
    assert!(
        global
            .inspector_bundle()
            .unwrap()
            .actions()
            .contains_key("draft")
    );

    for (field, value) in [
        ("id", serde_json::json!("another-plugin")),
        ("version", serde_json::json!("2.0.0")),
        (
            "runtime",
            serde_json::json!({"entryFlag": "run", "artifacts": {}}),
        ),
        (
            "actions",
            serde_json::json!({"call": {"capability":"desktop.unknown"}}),
        ),
    ] {
        let mut invalid: serde_json::Value = serde_json::from_slice(component).unwrap();
        invalid[field] = value;
        let bytes = build(plugin, &serde_json::to_vec(&invalid).unwrap(), html, false);
        assert!(Archive::parse(&bytes, host).is_err(), "accepted {field}");
    }
    for (field, value) in [
        ("id", serde_json::json!("missing-tab")),
        ("slot", serde_json::json!("settings")),
        ("protocol", serde_json::json!(2)),
        ("entry", serde_json::json!("other.html")),
    ] {
        let mut invalid: serde_json::Value = serde_json::from_slice(component).unwrap();
        invalid["panels"][0][field] = value;
        let bytes = build(plugin, &serde_json::to_vec(&invalid).unwrap(), html, false);
        assert!(
            Archive::parse(&bytes, host).is_err(),
            "accepted panel {field}"
        );
    }
    assert!(Archive::parse(&build(plugin, component, &[0xff], false), host).is_err());
    assert!(Archive::parse(&build(plugin, component, &vec![b'a'; 65_537], false), host).is_err());
    assert!(Archive::parse(&build(plugin, component, html, true), host).is_err());
}

#[test]
fn token_dashboard_contains_a_bounded_sandbox_module_and_packaged_asset() {
    use work_plugin_api::InspectorBundle;

    let bytes =
        include_bytes!("../../../../examples/work-plugin-token-usage/token-usage-1.0.1.tar");
    let archive = Archive::parse(bytes, "0.1.37").unwrap();
    let bundle = archive.inspector_bundle().unwrap();
    assert!(bundle.is_interactive("token-usage"));
    assert!(
        bundle
            .actions()
            .values()
            .any(|action| action.capability == "desktop.queryUsage")
    );
    let html = bundle.html("token-usage").unwrap();
    assert!(html.contains("module.type = 'module'"));
    assert!(html.contains("No recorded usage was returned"));
    assert_eq!(html.matches("<script").count(), 1);
    let stored =
        InspectorBundle::from_stored(&bundle.to_stored().unwrap(), archive.manifest()).unwrap();
    assert_eq!(stored.sha256(), bundle.sha256());
    assert_eq!(stored.html("token-usage"), Some(html));
}

#[test]
fn client_module_rejects_unclaimed_resources_and_escapes_html_delimiters() {
    let plugin = include_bytes!("../../../../examples/work-plugin-token-usage/plugin.json");
    let component =
        include_bytes!("../../../../examples/work-plugin-token-usage/panels/component.json");
    let build = |manifest: &[u8]| {
        let mut tar = tar::Builder::new(Vec::new());
        add(&mut tar, "plugin.json", plugin);
        add(&mut tar, "panels/component.json", component);
        add(&mut tar, "panels/usage.html", b"<h1>Usage</h1>");
        add(&mut tar, "panels/client.json", manifest);
        add(
            &mut tar,
            "panels/client/usage.mjs",
            b"console.log('</script><script>');",
        );
        add(&mut tar, "panels/client/message.txt", b"</script>");
        tar.into_inner().unwrap()
    };
    let bytes = build(br#"{"usage.html":{"module":"client/usage.mjs","assets":{"message":"client/message.txt"}}}"#);
    let archive = Archive::parse(&bytes, "0.1.37").unwrap();
    let html = archive
        .inspector_bundle()
        .unwrap()
        .html("token-usage")
        .unwrap();
    assert_eq!(html.matches("</script>").count(), 1);
    assert_eq!(html.matches("<script").count(), 1);
    for manifest in [
        br#"{"usage.html":{"module":"client/usage.mjs"}}"#.as_slice(),
        br#"{"missing.html":{"module":"client/usage.mjs"}}"#,
        br#"{"usage.html":{"module":"client/../usage.mjs"}}"#,
        br#"{"usage.html":{"module":"client/usage.mjs","assets":{"message":"client/absent.txt"}}}"#,
    ] {
        assert!(Archive::parse(&build(manifest), "0.1.37").is_err());
    }
}
