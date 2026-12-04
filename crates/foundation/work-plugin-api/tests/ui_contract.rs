use serde_json::{Value, json};
use work_plugin_api::{Contribution, Manifest, UiAction, UiField, UiMetric, UiScope, UiSlot};

const HOST: &str = "0.1.34";

fn manifest(schema_version: u32, contributions: Vec<Value>) -> Manifest {
    serde_json::from_value(json!({
        "schemaVersion": schema_version,
        "id": "example.desktop",
        "name": "Desktop example",
        "version": "1.0.0",
        "engines": { "work": "^0.1.34" },
        "contributions": contributions,
    }))
    .unwrap()
}

fn ui(id: &str, slot: &str, mut details: Value) -> Value {
    let fields = details.as_object_mut().unwrap();
    fields.insert("type".into(), json!("ui"));
    fields.insert("id".into(), json!(id));
    fields.insert("slot".into(), json!(slot));
    fields.insert("title".into(), json!("Example"));
    details
}

#[test]
fn v2_wire_names_and_defaults() {
    for (slot, key) in [
        (UiSlot::HomeCards, "home.cards"),
        (UiSlot::SidebarEntries, "sidebar.entries"),
        (UiSlot::SidebarRailActions, "sidebar.rail.actions"),
        (UiSlot::SidebarFooterActions, "sidebar.footer.actions"),
        (
            UiSlot::ConversationMessageActions,
            "conversation.message.actions",
        ),
        (UiSlot::ConversationTurnAfter, "conversation.turn.after"),
        (UiSlot::ConversationToolResult, "conversation.tool.result"),
        (UiSlot::InspectorTabs, "inspector.tabs"),
        (UiSlot::ComposerActions, "composer.actions"),
        (UiSlot::ComposerFooterItems, "composer.footer.items"),
        (UiSlot::SettingsMenuItems, "settings.menu.items"),
        (UiSlot::SettingsSections, "settings.sections"),
    ] {
        assert_eq!(serde_json::to_value(slot).unwrap(), json!(key));
        assert_eq!(serde_json::from_value::<UiSlot>(json!(key)).unwrap(), slot);
    }
    assert_eq!(serde_json::to_value(UiScope::Project).unwrap(), "project");
    assert_eq!(
        serde_json::to_value(UiMetric::InputTokens).unwrap(),
        "inputTokens"
    );
    assert_eq!(
        serde_json::to_value(UiMetric::OutputTokens).unwrap(),
        "outputTokens"
    );
    assert_eq!(
        serde_json::to_value(UiMetric::ContextPercent).unwrap(),
        "contextPercent"
    );
    let card = ui("welcome", "home.cards", json!({}));
    let contribution = serde_json::from_value::<Contribution>(card).unwrap();
    let Contribution::Ui {
        slot,
        scope,
        order,
        text,
        metric,
        tool,
        action,
        fields,
        ..
    } = &contribution
    else {
        panic!("expected a UI contribution");
    };
    assert_eq!(
        (*slot, *scope, *order),
        (UiSlot::HomeCards, UiScope::Device, 0)
    );
    assert!(text.is_none() && metric.is_none() && tool.is_none() && action.is_none());
    assert!(fields.is_empty());
    let wire = serde_json::to_value(contribution).unwrap();
    assert_eq!(wire["type"], "ui");
    assert_eq!(wire["scope"], "device");
    assert_eq!(
        serde_json::to_value(UiAction::CopyMessage {}).unwrap(),
        json!({"type": "copyMessage"})
    );
    assert!(
        serde_json::from_value::<UiAction>(json!({"type": "copyMessage", "text": "extra"}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<UiField>(
            json!({"type": "toggle", "id": "quiet", "label": "Quiet", "default": "false"})
        )
        .is_err()
    );
}

#[test]
fn rail_icon_opens_a_panel_in_its_scope() {
    let panel = ui("jobs", "inspector.tabs", json!({"scope": "project"}));
    let mut rail = ui(
        "jobs-entry",
        "sidebar.rail.actions",
        json!({"scope": "project", "icon": "clock", "action": {"type": "openPanel", "target": "jobs"}}),
    );
    let archive = manifest(2, vec![rail.clone(), panel.clone()]);
    archive.validate(HOST).unwrap();
    assert_eq!(
        serde_json::to_value(&archive.contributions[0]).unwrap()["icon"],
        "clock"
    );

    let mut unsupported = rail.clone();
    unsupported["icon"] = json!("unknown");
    assert!(serde_json::from_value::<Contribution>(unsupported).is_err());

    let mut wrong_scope = rail.clone();
    wrong_scope["scope"] = json!("device");
    assert!(
        manifest(2, vec![wrong_scope, panel.clone()])
            .validate(HOST)
            .is_err()
    );

    let mut unsupported_action = rail.clone();
    unsupported_action["action"] = json!({"type": "copyText", "text": "jobs"});
    assert!(
        manifest(2, vec![unsupported_action])
            .validate(HOST)
            .is_err()
    );

    let mut text_entry = rail.clone();
    text_entry["slot"] = json!("sidebar.entries");
    assert!(
        manifest(2, vec![text_entry, panel.clone()])
            .validate(HOST)
            .is_err()
    );

    rail.as_object_mut().unwrap().remove("icon");
    assert!(manifest(2, vec![rail, panel]).validate(HOST).is_err());
}

#[test]
fn v1_wire_and_limits_are_preserved() {
    let prompts: Vec<_> = (0..9)
        .map(|index| {
            json!({ "type": "promptTemplate", "id": format!("p{index}"),
                "command": format!("p{index}"), "label": "Prompt", "text": "Do something" })
        })
        .collect();
    let legacy = manifest(1, prompts[..8].to_vec());
    legacy.validate(HOST).unwrap();
    assert_eq!(
        serde_json::to_value(&legacy.contributions).unwrap(),
        json!(prompts[..8])
    );
    assert!(manifest(1, prompts.clone()).validate(HOST).is_err());
    manifest(2, prompts).validate(HOST).unwrap();

    let cards: Vec<_> = (0..33)
        .map(|index| ui(&format!("card-{index}"), "home.cards", json!({})))
        .collect();
    assert!(manifest(1, cards[..1].to_vec()).validate(HOST).is_err());
    assert!(manifest(3, cards[..1].to_vec()).validate(HOST).is_err());
    manifest(2, cards[..32].to_vec()).validate(HOST).unwrap();
    assert!(manifest(2, cards).validate(HOST).is_err());
}

#[test]
fn rejects_invalid_slot_scope_tool_and_action_combinations() {
    let invalid = [
        ("sidebar.entries", json!({})),
        ("sidebar.footer.actions", json!({})),
        ("conversation.message.actions", json!({"scope": "session"})),
        ("composer.actions", json!({})),
        ("settings.menu.items", json!({})),
        (
            "settings.menu.items",
            json!({"action": {"type": "insertDraft", "text": "Draft"}}),
        ),
        (
            "conversation.message.actions",
            json!({"action": {"type": "copyMessage"}}),
        ),
        ("conversation.turn.after", json!({"scope": "project"})),
        ("conversation.tool.result", json!({"tool": "read"})),
        ("conversation.tool.result", json!({"scope": "session"})),
        (
            "conversation.tool.result",
            json!({"scope": "session", "tool": "read*"}),
        ),
        (
            "conversation.turn.after",
            json!({"scope": "session", "tool": "read"}),
        ),
        (
            "composer.footer.items",
            json!({"scope": "project", "metric": "contextPercent"}),
        ),
        (
            "composer.actions",
            json!({"scope": "session", "action": {"type": "copyMessage"}}),
        ),
    ];
    for (slot, details) in invalid {
        let item = ui("invalid", slot, details);
        assert!(
            manifest(2, vec![item.clone()]).validate(HOST).is_err(),
            "accepted {item}"
        );
    }

    manifest(
        2,
        vec![
            ui(
                "copy",
                "conversation.message.actions",
                json!({"scope": "session", "action": {"type": "copyMessage"}}),
            ),
            ui(
                "turn",
                "conversation.turn.after",
                json!({"scope": "session", "metric": "outputTokens"}),
            ),
            ui(
                "tool",
                "conversation.tool.result",
                json!({"scope": "session", "tool": "mcp__Example_tool"}),
            ),
            ui(
                "usage",
                "composer.footer.items",
                json!({"scope": "session", "metric": "contextPercent"}),
            ),
        ],
    )
    .validate(HOST)
    .unwrap();
}

#[test]
fn action_targets_use_the_correct_slot_and_equal_or_broader_scope() {
    for (action_type, target_slot) in [
        ("openPanel", "inspector.tabs"),
        ("openSettings", "settings.sections"),
    ] {
        for (origin_rank, origin) in ["device", "project", "session"].into_iter().enumerate() {
            let opener = ui(
                "entry",
                "settings.menu.items",
                json!({
                    "scope": origin, "action": {"type": action_type, "target": "surface"}
                }),
            );
            for (target_rank, target) in ["device", "project", "session"].into_iter().enumerate() {
                let surface = ui("surface", target_slot, json!({"scope": target}));
                assert_eq!(
                    manifest(2, vec![opener.clone(), surface])
                        .validate(HOST)
                        .is_ok(),
                    target_rank <= origin_rank,
                    "{origin} {action_type} to {target}",
                );
            }
            let wrong_surface = ui("surface", "home.cards", json!({}));
            assert!(
                manifest(2, vec![opener.clone(), wrong_surface])
                    .validate(HOST)
                    .is_err()
            );
            let legacy_surface = json!({ "type": "settingsPanel", "id": "surface",
                "title": "Legacy", "fields": [{"label": "Help", "text": "Instructions"}] });
            assert!(
                manifest(2, vec![opener.clone(), legacy_surface])
                    .validate(HOST)
                    .is_err()
            );
            assert!(manifest(2, vec![opener]).validate(HOST).is_err());
        }
    }
}

#[test]
fn validates_plain_form_fields_and_stable_unique_ids() {
    let toggle = json!({"type": "toggle", "id": "quiet", "label": "Quiet", "default": false});
    let choice = json!({"type": "choice", "id": "mode", "label": "Mode",
        "options": ["Fast", "Detailed"], "default": "Detailed"});
    let section = ui(
        "preferences",
        "settings.sections",
        json!({"fields": [toggle, choice]}),
    );
    let form = manifest(2, vec![section.clone()]);
    form.validate(HOST).unwrap();
    assert_eq!(
        serde_json::to_value(&form.contributions[0]).unwrap()["fields"],
        section["fields"]
    );

    let fields = section["fields"].clone();
    assert!(
        manifest(2, vec![ui("card", "home.cards", json!({"fields": fields}))])
            .validate(HOST)
            .is_err()
    );
    assert!(
        manifest(2, vec![section.clone(), section.clone()])
            .validate(HOST)
            .is_err()
    );
    let mut invalid_id = section.clone();
    invalid_id["id"] = json!("../preferences");
    assert!(manifest(2, vec![invalid_id]).validate(HOST).is_err());
    for (key, invalid) in [
        ("id", json!("quiet")),
        ("id", json!("Mode")),
        ("label", json!("\nMode")),
        ("options", json!(["Detailed", "Detailed"])),
        ("options", json!(["   ", "Detailed"])),
        (
            "options",
            json!(["Detailed", "a", "b", "c", "d", "e", "f", "g", "h"]),
        ),
        ("default", json!("Missing")),
    ] {
        let mut item = section.clone();
        item["fields"][1][key] = invalid;
        assert!(
            manifest(2, vec![item.clone()]).validate(HOST).is_err(),
            "accepted {item}"
        );
    }
    let too_many_fields: Vec<_> = (0..9)
        .map(|index| json!({"type": "toggle", "id": format!("toggle-{index}"), "label": "Toggle", "default": true}))
        .collect();
    assert!(
        manifest(
            2,
            vec![ui(
                "form",
                "settings.sections",
                json!({"fields": too_many_fields})
            )]
        )
        .validate(HOST)
        .is_err()
    );
}

#[test]
fn bounds_title_body_and_action_text() {
    let card = ui(
        "card",
        "home.cards",
        json!({"text": "Body\nline", "action": {"type": "copyText", "text": "Copy\tthis"}}),
    );
    manifest(2, vec![card.clone()]).validate(HOST).unwrap();
    for (key, invalid) in [
        ("title", json!("Two\nlines")),
        ("title", json!("x".repeat(121))),
        ("text", json!("\u{0000}")),
        ("text", json!("x".repeat(2049))),
        ("action", json!({"type": "copyText", "text": " "})),
        (
            "action",
            json!({"type": "insertDraft", "text": "x".repeat(4097)}),
        ),
    ] {
        let mut item = card.clone();
        item[key] = invalid;
        assert!(
            manifest(2, vec![item]).validate(HOST).is_err(),
            "accepted invalid {key}"
        );
    }
}

#[test]
fn requires_conditions_to_reference_own_settings_toggle() {
    let field = ui(
        "settings",
        "settings.sections",
        json!({"fields": [
            {"type": "toggle", "id": "show", "label": "Show", "default": true}
        ]}),
    );
    let mut card = ui(
        "card",
        "home.cards",
        json!({
            "when": {"section": "settings", "field": "show", "equals": true}
        }),
    );
    manifest(2, vec![field.clone(), card.clone()])
        .validate(HOST)
        .unwrap();
    card["when"]["field"] = json!("missing");
    assert!(manifest(2, vec![field, card]).validate(HOST).is_err());
}

#[test]
fn validates_native_dependencies_and_resources_that_provide_them() {
    let mut plugin = manifest(2, vec![]);
    assert!(plugin.validate(HOST).is_err());
    plugin.dependencies = serde_json::from_value(json!([
        {"kind": "skill", "name": "review-kit", "version": "^1.0"},
        {"kind": "package", "name": "review-kit", "version": "~2.4"},
        {"kind": "extension", "name": "review_helper", "version": "=3.0.0", "sha256": "a".repeat(64)}
    ])).unwrap();
    plugin.validate(HOST).unwrap();
    assert_eq!(plugin.external_dependencies().count(), 3);

    plugin.resources = serde_json::from_value(json!([
        {"kind": "skill", "name": "review-kit", "version": "1.2.0", "source": {"type": "bundled", "path": "resources/review-kit"}}
    ])).unwrap();
    plugin.validate(HOST).unwrap();
    assert_eq!(plugin.external_dependencies().count(), 2);

    plugin.resources[0].version = "2.0.0".into();
    assert!(
        plugin
            .validate(HOST)
            .unwrap_err()
            .contains("does not satisfy")
    );
    plugin.resources[0].version = "1.2.0".into();
    plugin.dependencies[0].sha256 = Some("b".repeat(64));
    assert!(plugin.validate(HOST).unwrap_err().contains("pins SHA-256"));
    plugin.resources[0].source = work_plugin_api::Source::Global {
        sha256: "b".repeat(64),
    };
    plugin.validate(HOST).unwrap();

    plugin.dependencies[1].version = "latest".into();
    assert!(plugin.validate(HOST).is_err());
    plugin.dependencies[1].version = "~2.4".into();
    plugin.dependencies.push(plugin.dependencies[1].clone());
    plugin.dependencies[3].name = "Review-kit".into();
    assert!(plugin.validate(HOST).is_err());
    plugin.dependencies.pop();
    plugin.schema_version = 1;
    assert!(
        plugin
            .validate(HOST)
            .unwrap_err()
            .contains("require schema v2")
    );
    assert!(
        serde_json::to_value(manifest(1, vec![]))
            .unwrap()
            .get("dependencies")
            .is_none()
    );
}
