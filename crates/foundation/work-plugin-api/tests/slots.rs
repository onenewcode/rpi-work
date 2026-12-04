use serde_json::json;
use work_plugin_api::slots::{
    MAX_NESTED_SLOT_DEPTH, SlotComponentId, SlotContent, SlotContribution, SlotContributionId,
    SlotDeclaration, SlotManifest, SlotMode, SlotMountId, SlotOperation, SlotResolutionError,
    SlotResolver, SlotTarget,
};

fn declaration(id: &str, component: &str, mode: SlotMode) -> SlotDeclaration {
    SlotDeclaration {
        id: id.into(),
        component: component.into(),
        mode,
    }
}

fn contribution(id: &str, owner: &str, slot: &str, component: &str) -> SlotContribution {
    SlotContribution {
        id: id.into(),
        target: SlotTarget {
            owner: owner.into(),
            slot: slot.into(),
        },
        component: component.into(),
        key: None,
        operation: SlotOperation::Add,
        priority: 0,
    }
}

fn root(resolver: &mut SlotResolver, plugin: &str, component: &str) -> SlotMountId {
    resolver
        .mount_root(SlotComponentId {
            plugin: plugin.into(),
            component: component.into(),
        })
        .unwrap()
}

fn contribution_id(plugin: &str, id: &str) -> SlotContributionId {
    SlotContributionId {
        plugin: plugin.into(),
        id: id.into(),
    }
}

#[test]
fn serde_and_manifest_validation() {
    let wire = json!({
        "declarations": [{ "id": "results", "component": "Review.Results_v2" }],
        "contributions": [{
            "id": "extra", "component": "Extra-Detail",
            "target": { "owner": "tools.foreign", "slot": "results" }
        }]
    });
    let spec: SlotManifest = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(spec.declarations[0].mode, SlotMode::List);
    assert_eq!(spec.contributions[0].operation, SlotOperation::Add);
    assert!(spec.validate("tools.host").is_ok());
    let encoded = serde_json::to_value(&spec).unwrap();
    assert_eq!(
        serde_json::from_value::<SlotManifest>(encoded).unwrap(),
        spec
    );

    let mut invalid = wire.clone();
    invalid["contributions"][0]["target"]["owner"] = json!("bad/owner");
    assert!(serde_json::from_value::<SlotManifest>(invalid).is_err());
    let mut invalid = wire.clone();
    invalid["contributions"][0]["key"] = json!("\n");
    assert!(serde_json::from_value::<SlotManifest>(invalid).is_err());
    let mut invalid = wire.clone();
    invalid["declarations"][0]["component"] = json!("../component");
    assert!(serde_json::from_value::<SlotManifest>(invalid).is_err());
    let mut invalid = wire;
    invalid["declarations"][0]["extra"] = json!(true);
    assert!(serde_json::from_value::<SlotManifest>(invalid).is_err());

    let mut invalid = spec.clone();
    invalid
        .declarations
        .push(declaration("results", "other", SlotMode::Single));
    assert!(invalid.validate("tools.host").is_err());
    let mut invalid = spec.clone();
    invalid.contributions.push(invalid.contributions[0].clone());
    assert!(invalid.validate("tools.host").is_err());
    let mut invalid = spec;
    invalid.contributions[0].target.owner = "pi-rust.review-workbench".into();
    invalid.contributions[0].target.slot = "missing".into();
    assert!(invalid.validate("review-workbench").is_err());
}

#[test]
fn matches_owner_component_instance_and_exact_key() {
    let mut resolver = SlotResolver::default();
    for plugin in ["host-a", "host-b"] {
        resolver
            .set_plugin(
                plugin,
                SlotManifest {
                    declarations: vec![declaration("items", "main", SlotMode::List)],
                    ..SlotManifest::default()
                },
            )
            .unwrap();
    }
    let mut keyed = contribution("keyed", "host-a", "items", "keyed");
    keyed.key = Some("turn:123".into());
    resolver
        .set_plugin(
            "guest",
            SlotManifest {
                contributions: vec![keyed, contribution("default", "host-a", "items", "default")],
                ..SlotManifest::default()
            },
        )
        .unwrap();
    let first = root(&mut resolver, "host-a", "main");
    let second = root(&mut resolver, "host-a", "main");
    let other_plugin = root(&mut resolver, "host-b", "main");
    let other_component = root(&mut resolver, "host-a", "other");
    assert_eq!(
        resolver.resolve(other_component, "items", None),
        Err(SlotResolutionError::UnknownSlot)
    );
    for (owner, key) in [(other_plugin, None), (first, Some("turn:456"))] {
        assert_eq!(
            resolver.resolve(owner, "items", key).unwrap().content,
            SlotContent::Add(vec![])
        );
    }
    let keyed = contribution_id("guest", "keyed");
    assert_eq!(
        resolver.mount_child(first, "items", None, &keyed),
        Err(SlotResolutionError::PlacementNotSelected)
    );
    let first_child = resolver
        .mount_child(first, "items", Some("turn:123"), &keyed)
        .unwrap();
    let second_child = resolver
        .mount_child(second, "items", Some("turn:123"), &keyed)
        .unwrap();
    assert_eq!(
        resolver.mount_child(first, "items", Some("turn:123"), &keyed),
        Ok(first_child)
    );
    assert_ne!(first_child, second_child);
    let unkeyed_child = resolver
        .mount_child(first, "items", None, &contribution_id("guest", "default"))
        .unwrap();
    resolver.unmount_slot(first, "items", Some("turn:123"));
    assert!(!resolver.is_mounted(first_child));
    assert!(resolver.is_mounted(second_child));
    assert!(resolver.is_mounted(unkeyed_child));
    assert!(resolver.is_mounted(first));
    let mut other_context = SlotResolver::default();
    root(&mut other_context, "host-a", "main");
    assert_eq!(
        other_context.resolve(first, "items", None),
        Err(SlotResolutionError::InactiveOwner)
    );
}

#[test]
fn orders_additions_replacements_and_wrappers() {
    let mut resolver = SlotResolver::default();
    resolver
        .set_plugin(
            "host",
            SlotManifest {
                declarations: vec![
                    declaration("list", "main", SlotMode::List),
                    declaration("single", "main", SlotMode::Single),
                ],
                ..SlotManifest::default()
            },
        )
        .unwrap();
    let owner = root(&mut resolver, "host", "main");
    for plugin in ["z-plugin", "a-plugin"] {
        let mut items = Vec::new();
        for slot in ["list", "single"] {
            for (id, priority, operation) in [
                ("z", 1, SlotOperation::Add),
                ("a", 1, SlotOperation::Add),
                ("high", 2, SlotOperation::Add),
                ("wrap", 0, SlotOperation::Wrap),
            ] {
                let mut item = contribution(&format!("{slot}-{id}"), "host", slot, id);
                item.priority = priority;
                item.operation = operation;
                items.push(item);
            }
        }
        resolver
            .set_plugin(
                plugin,
                SlotManifest {
                    contributions: items,
                    ..SlotManifest::default()
                },
            )
            .unwrap();
    }
    let list = resolver.resolve(owner, "list", None).unwrap();
    let SlotContent::Add(additions) = list.content else {
        panic!("expected additions");
    };
    let ids: Vec<_> = additions
        .into_iter()
        .map(|item| item.contribution)
        .collect();
    assert_eq!(
        ids,
        [
            contribution_id("a-plugin", "list-high"),
            contribution_id("z-plugin", "list-high"),
            contribution_id("a-plugin", "list-a"),
            contribution_id("a-plugin", "list-z"),
            contribution_id("z-plugin", "list-a"),
            contribution_id("z-plugin", "list-z"),
        ]
    );
    let single = resolver.resolve(owner, "single", None).unwrap();
    let SlotContent::Add(single) = single.content else {
        panic!("expected one addition");
    };
    assert_eq!(single.len(), 1);
    assert_eq!(
        single[0].contribution,
        contribution_id("a-plugin", "single-high")
    );
    assert_eq!(
        list.wrappers[0].contribution,
        contribution_id("a-plugin", "list-wrap")
    );
    assert_eq!(
        list.wrappers[1].contribution,
        contribution_id("z-plugin", "list-wrap")
    );

    let mut replacement = contribution("chosen", "host", "list", "chosen");
    replacement.operation = SlotOperation::Replace;
    replacement.priority = -1;
    let mut suppressed = contribution("suppressed", "host", "list", "suppressed");
    suppressed.operation = SlotOperation::Replace;
    suppressed.priority = -2;
    resolver
        .set_plugin(
            "replacement",
            SlotManifest {
                contributions: vec![suppressed, replacement],
                ..SlotManifest::default()
            },
        )
        .unwrap();
    let replaced = resolver.resolve(owner, "list", None).unwrap();
    let SlotContent::Replace(item) = replaced.content else {
        panic!("expected replacement");
    };
    assert_eq!(item.contribution, contribution_id("replacement", "chosen"));
    assert_eq!(replaced.wrappers, list.wrappers);
    let eligible = |_: &str, component: &str| component != "chosen";
    let filtered = resolver
        .resolve_filtered(owner, "list", None, eligible)
        .unwrap();
    let SlotContent::Replace(fallback) = filtered.content else {
        panic!("expected the next eligible replacement");
    };
    assert_eq!(
        fallback.contribution,
        contribution_id("replacement", "suppressed")
    );
    let mounted = resolver
        .mount_child_filtered(owner, "list", None, &fallback.contribution, eligible)
        .unwrap();
    assert!(resolver.is_mounted(mounted));
    resolver.unmount(mounted);
    assert!(!resolver.is_mounted(mounted));
    assert_eq!(
        resolver.mount_child(owner, "list", None, &ids[0]),
        Err(SlotResolutionError::PlacementNotSelected)
    );
}

#[test]
fn scopes_cycles_and_invalidates_changed_outlet_subtrees() {
    let mut resolver = SlotResolver::default();
    let mut loop_back = contribution("loop", "child", "detail", "main");
    loop_back.priority = i32::MAX;
    resolver
        .set_plugin(
            "host",
            SlotManifest {
                declarations: vec![
                    declaration("items", "main", SlotMode::List),
                    declaration("sibling", "main", SlotMode::List),
                ],
                contributions: vec![
                    loop_back,
                    contribution("sibling-item", "host", "sibling", "other"),
                ],
            },
        )
        .unwrap();
    resolver
        .set_plugin(
            "child",
            SlotManifest {
                declarations: vec![declaration("detail", "inner", SlotMode::Single)],
                contributions: vec![contribution("inner", "host", "items", "inner")],
            },
        )
        .unwrap();
    resolver
        .set_plugin(
            "leaf",
            SlotManifest {
                contributions: vec![contribution("leaf", "child", "detail", "leaf")],
                ..SlotManifest::default()
            },
        )
        .unwrap();
    let owner = root(&mut resolver, "host", "main");
    let child = resolver
        .mount_child(owner, "items", None, &contribution_id("child", "inner"))
        .unwrap();
    let sibling = resolver
        .mount_child(
            owner,
            "sibling",
            None,
            &contribution_id("host", "sibling-item"),
        )
        .unwrap();
    let cycle = contribution_id("host", "loop");
    assert_eq!(
        resolver.resolve(child, "detail", None).unwrap().cycles,
        std::slice::from_ref(&cycle)
    );
    assert_eq!(
        resolver.mount_child(child, "detail", None, &cycle),
        Err(SlotResolutionError::Cycle)
    );
    let leaf = resolver
        .mount_child(child, "detail", None, &contribution_id("leaf", "leaf"))
        .unwrap();

    let mut replacement = contribution("replace", "host", "items", "replacement");
    replacement.operation = SlotOperation::Replace;
    resolver
        .set_plugin(
            "new-plugin",
            SlotManifest {
                contributions: vec![replacement],
                ..SlotManifest::default()
            },
        )
        .unwrap();
    assert_eq!(
        resolver.resolve(child, "detail", None),
        Err(SlotResolutionError::InactiveOwner)
    );
    assert!(!resolver.is_mounted(leaf));
    assert!(resolver.is_mounted(sibling));
    assert!(resolver.is_mounted(owner));
    let replaced = resolver
        .mount_child(
            owner,
            "items",
            None,
            &contribution_id("new-plugin", "replace"),
        )
        .unwrap();
    resolver.remove_plugin("new-plugin");
    assert!(!resolver.is_mounted(replaced));
    let remounted = resolver
        .mount_child(owner, "items", None, &contribution_id("child", "inner"))
        .unwrap();
    assert_ne!(remounted, child);
    resolver.unmount(owner);
    assert!(!resolver.is_mounted(remounted));
    assert!(!resolver.is_mounted(sibling));
    resolver.clear_mounts();
    let fresh = root(&mut resolver, "host", "main");
    assert!(resolver.resolve(fresh, "items", None).is_ok());
    resolver.remove_plugin("host");
    assert!(!resolver.is_mounted(fresh));
}

#[test]
fn enforces_depth_and_route_mount_limits() {
    let mut resolver = SlotResolver::default();
    let mut spec = SlotManifest::default();
    for i in 0..=MAX_NESTED_SLOT_DEPTH {
        let slot = format!("slot-{i}");
        spec.declarations.push(declaration(
            &slot,
            &format!("component-{i}"),
            SlotMode::List,
        ));
        spec.contributions.push(contribution(
            &format!("child-{i}"),
            "chain",
            &slot,
            &format!("component-{}", i + 1),
        ));
    }
    resolver.set_plugin("chain", spec).unwrap();
    let mut owner = root(&mut resolver, "chain", "component-0");
    for i in 0..MAX_NESTED_SLOT_DEPTH {
        owner = resolver
            .mount_child(
                owner,
                &format!("slot-{i}"),
                None,
                &contribution_id("chain", &format!("child-{i}")),
            )
            .unwrap();
    }
    assert_eq!(
        resolver.resolve(owner, &format!("slot-{MAX_NESTED_SLOT_DEPTH}"), None),
        Err(SlotResolutionError::DepthLimit)
    );

    resolver
        .set_plugin(
            "host",
            SlotManifest {
                declarations: vec![declaration("items", "main", SlotMode::List)],
                ..SlotManifest::default()
            },
        )
        .unwrap();
    for group in 0..16 {
        let mut contributions = Vec::new();
        for i in 0..32 {
            let mut item = contribution(&format!("item-{i}"), "host", "items", "entry");
            item.key = Some(if group < 8 { "first" } else { "second" }.into());
            contributions.push(item);
        }
        resolver
            .set_plugin(
                &format!("group-{group}"),
                SlotManifest {
                    contributions,
                    ..SlotManifest::default()
                },
            )
            .unwrap();
    }
    let broad = root(&mut resolver, "host", "main");
    assert_eq!(
        resolver.resolve(broad, "items", Some("first")),
        Err(SlotResolutionError::RouteLimit)
    );

    // Reduce each outlet to 224 placements, which fit separately but not together.
    resolver.remove_plugin("group-0");
    resolver.remove_plugin("group-8");
    for group in 1..8 {
        for i in 0..32 {
            resolver
                .mount_child(
                    broad,
                    "items",
                    Some("first"),
                    &contribution_id(&format!("group-{group}"), &format!("item-{i}")),
                )
                .unwrap();
        }
    }
    for i in 0..31 {
        resolver
            .mount_child(
                broad,
                "items",
                Some("second"),
                &contribution_id("group-9", &format!("item-{i}")),
            )
            .unwrap();
    }
    let over_limit = contribution_id("group-9", "item-31");
    assert_eq!(
        resolver.mount_child(broad, "items", Some("second"), &over_limit),
        Err(SlotResolutionError::RouteLimit)
    );
    resolver.unmount_slot(broad, "items", Some("first"));
    assert!(
        resolver
            .mount_child(broad, "items", Some("second"), &over_limit)
            .is_ok()
    );
}
