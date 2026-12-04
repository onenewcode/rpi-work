//! Plugin-owned slots mounted by a declarative component renderer.
use crate::{canonical_plugin_id, identifier, is_plugin_id, text};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

pub const HOST_SLOT_OWNER: &str = "workrpi.host";

pub const MAX_SLOT_DECLARATIONS: usize = 32;
pub const MAX_SLOT_CONTRIBUTIONS: usize = 32;
pub const MAX_NESTED_SLOT_DEPTH: usize = 16;
pub const MAX_NESTED_SLOT_ROUTE_MOUNTS: usize = 256;

/// The optional `slots` field of a Work plugin schema v2 manifest.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlotManifest {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub declarations: Vec<SlotDeclaration>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contributions: Vec<SlotContribution>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlotDeclaration {
    #[serde(deserialize_with = "deserialize_local_id")]
    pub id: String,
    /// The local declarative component that mounts this slot.
    #[serde(deserialize_with = "deserialize_component_id")]
    pub component: String,
    #[serde(default)]
    pub mode: SlotMode,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SlotMode {
    #[default]
    List,
    Single,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlotTarget {
    #[serde(deserialize_with = "deserialize_owner")]
    pub owner: String,
    #[serde(deserialize_with = "deserialize_local_id")]
    pub slot: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SlotContribution {
    #[serde(deserialize_with = "deserialize_local_id")]
    pub id: String,
    pub target: SlotTarget,
    /// A local declarative component in the contributing plugin.
    #[serde(deserialize_with = "deserialize_component_id")]
    pub component: String,
    /// An exact match. Omitting the key selects only unkeyed outlets.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_key"
    )]
    pub key: Option<String>,
    #[serde(default)]
    pub operation: SlotOperation,
    #[serde(default)]
    pub priority: i32,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SlotOperation {
    #[default]
    Add,
    Replace,
    Wrap,
}

impl SlotManifest {
    pub fn is_empty(&self) -> bool {
        self.declarations.is_empty() && self.contributions.is_empty()
    }

    /// Validate a manifest after decoding or construction. Foreign slots can
    /// be declared by independently installed plugins and resolve at mount time.
    pub fn validate(&self, owner: &str) -> Result<(), String> {
        if !is_plugin_id(owner) {
            return Err("Invalid nested slot owner".into());
        }
        if self.declarations.len() > MAX_SLOT_DECLARATIONS
            || self.contributions.len() > MAX_SLOT_CONTRIBUTIONS
        {
            return Err("Too many nested slot declarations or contributions".into());
        }
        let mut declarations = BTreeSet::new();
        for declaration in &self.declarations {
            if !valid_local_id(&declaration.id)
                || !work_component_api::valid_id(&declaration.component)
                || !declarations.insert(declaration.id.as_str())
            {
                return Err(format!(
                    "Invalid or duplicate nested slot {}",
                    declaration.id
                ));
            }
        }
        let mut contributions = BTreeSet::new();
        for contribution in &self.contributions {
            if !valid_local_id(&contribution.id)
                || !contributions.insert(contribution.id.as_str())
                || !is_plugin_id(&contribution.target.owner)
                || !valid_local_id(&contribution.target.slot)
                || !work_component_api::valid_id(&contribution.component)
                || !valid_key(contribution.key.as_deref())
            {
                return Err(format!(
                    "Invalid or duplicate nested slot contribution {}",
                    contribution.id
                ));
            }
            if canonical_plugin_id(owner) == canonical_plugin_id(&contribution.target.owner)
                && !declarations.contains(contribution.target.slot.as_str())
            {
                return Err(format!(
                    "Unknown local nested slot {}",
                    contribution.target.slot
                ));
            }
        }
        Ok(())
    }
}

fn valid_local_id(id: &str) -> bool {
    identifier(id, 64, false)
}

fn valid_key(key: Option<&str>) -> bool {
    key.is_none_or(|key| text(key, 128, false))
}

fn deserialize_identifier<'de, D: Deserializer<'de>>(
    deserializer: D,
    valid: fn(&str) -> bool,
    message: &'static str,
) -> Result<String, D::Error> {
    let value = String::deserialize(deserializer)?;
    if valid(&value) {
        Ok(value)
    } else {
        Err(D::Error::custom(message))
    }
}

fn deserialize_local_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    deserialize_identifier(d, valid_local_id, "invalid nested slot local id")
}

fn deserialize_owner<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    deserialize_identifier(d, is_plugin_id, "invalid nested slot owner")
}

fn deserialize_component_id<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    deserialize_identifier(
        d,
        work_component_api::valid_id,
        "invalid declarative component id",
    )
}

fn deserialize_key<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    let key = Option::<String>::deserialize(d)?;
    if valid_key(key.as_deref()) {
        Ok(key)
    } else {
        Err(D::Error::custom("invalid nested slot key"))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlotComponentId {
    pub plugin: String,
    pub component: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlotContributionId {
    pub plugin: String,
    pub id: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SlotPlacement {
    pub contribution: SlotContributionId,
    pub component: SlotComponentId,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SlotContent {
    /// Ordered additions to the owner's normal content. An empty vector leaves
    /// the owner's normal content in place.
    Add(Vec<SlotPlacement>),
    Replace(SlotPlacement),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ResolvedSlot {
    pub content: SlotContent,
    /// Wrappers run outside-in around the entire slot content, including any
    /// normal content supplied by the slot owner.
    pub wrappers: Vec<SlotPlacement>,
    /// Contributions skipped because their component is already on this route.
    pub cycles: Vec<SlotContributionId>,
}

/// One live component instance. Remounting always allocates a fresh root handle.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct SlotMountId(u64);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SlotResolutionError {
    InvalidComponent,
    InvalidKey,
    InactiveOwner,
    UnknownSlot,
    PlacementNotSelected,
    Cycle,
    DepthLimit,
    RouteLimit,
    MountIdExhausted,
}

impl fmt::Display for SlotResolutionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::InvalidComponent => "Invalid mounted slot component",
            Self::InvalidKey => "Invalid nested slot key",
            Self::InactiveOwner => "Nested slot owner is no longer mounted",
            Self::UnknownSlot => "Mounted owner does not declare this nested slot",
            Self::PlacementNotSelected => "Contribution is not selected for this nested slot",
            Self::Cycle => "Nested slot would repeat a component on the current route",
            Self::DepthLimit => "Nested slot depth limit exceeded",
            Self::RouteLimit => "Nested slot route mount limit exceeded",
            Self::MountIdExhausted => "Nested slot mount IDs exhausted",
        })
    }
}

impl std::error::Error for SlotResolutionError {}

/// Catalog and active mounts for one UI lifetime context. The renderer owns
/// that context, decides which plugins are active, and performs the mounting.
#[derive(Default)]
pub struct SlotResolver {
    plugins: BTreeMap<String, SlotManifest>,
    mounts: BTreeMap<SlotMountId, Mount>,
}

struct Mount {
    component: SlotComponentId,
    root: SlotMountId,
    depth: usize,
    parent: Option<ParentSlot>,
}

struct ParentSlot {
    owner: SlotMountId,
    slot: String,
    key: Option<String>,
    id: String,
}

impl SlotResolver {
    /// Register or replace an active plugin. A replacement invalidates its
    /// instances and outlets affected by its old or new contributions.
    pub fn set_plugin(&mut self, plugin: &str, slots: SlotManifest) -> Result<(), String> {
        slots.validate(plugin)?;
        let plugin = canonical_plugin_id(plugin);
        let old = self.plugins.insert(plugin.to_owned(), slots);
        let new = &self.plugins[plugin];
        invalidate_plugin_mounts(
            &mut self.mounts,
            plugin,
            old.iter().chain(std::iter::once(new)),
        );
        Ok(())
    }

    /// Unregister a plugin and release its mounted components and affected slot subtrees.
    pub fn remove_plugin(&mut self, plugin: &str) {
        let plugin = canonical_plugin_id(plugin);
        let old = self.plugins.remove(plugin);
        invalidate_plugin_mounts(&mut self.mounts, plugin, old.iter());
    }

    pub fn mount_root(
        &mut self,
        mut component: SlotComponentId,
    ) -> Result<SlotMountId, SlotResolutionError> {
        if !is_plugin_id(&component.plugin) || !work_component_api::valid_id(&component.component) {
            return Err(SlotResolutionError::InvalidComponent);
        }
        component.plugin = canonical_plugin_id(&component.plugin).to_owned();
        let id = next_mount_id()?;
        self.mounts.insert(
            id,
            Mount {
                component,
                root: id,
                depth: 0,
                parent: None,
            },
        );
        Ok(id)
    }

    pub fn is_mounted(&self, mount: SlotMountId) -> bool {
        self.mounts.contains_key(&mount)
    }

    /// Match only declarations on this exact mounted component instance.
    /// Higher priority wins, then canonical plugin ID and contribution ID sort
    /// ascending. One replacement suppresses additions. Wrappers compose in rank order.
    pub fn resolve(
        &self,
        owner: SlotMountId,
        slot: &str,
        key: Option<&str>,
    ) -> Result<ResolvedSlot, SlotResolutionError> {
        self.resolve_filtered(owner, slot, key, |_, _| true)
    }

    /// Apply the host's current visibility and binding rules before ranking.
    pub fn resolve_filtered(
        &self,
        owner: SlotMountId,
        slot: &str,
        key: Option<&str>,
        eligible: impl Fn(&str, &str) -> bool,
    ) -> Result<ResolvedSlot, SlotResolutionError> {
        let mount = self
            .mounts
            .get(&owner)
            .ok_or(SlotResolutionError::InactiveOwner)?;
        let declaration = self
            .plugins
            .get(&mount.component.plugin)
            .and_then(|spec| {
                spec.declarations
                    .iter()
                    .find(|item| item.id == slot && item.component == mount.component.component)
            })
            .ok_or(SlotResolutionError::UnknownSlot)?;
        if !valid_key(key) {
            return Err(SlotResolutionError::InvalidKey);
        }
        let mut candidates: Vec<_> = self
            .plugins
            .iter()
            .flat_map(|(plugin, slots)| slots.contributions.iter().map(move |item| (plugin, item)))
            .filter(|(plugin, item)| {
                canonical_plugin_id(&item.target.owner) == mount.component.plugin
                    && item.target.slot == slot
                    && item.key.as_deref() == key
                    && eligible(plugin, &item.component)
            })
            .collect();
        if !candidates.is_empty() && mount.depth >= MAX_NESTED_SLOT_DEPTH {
            return Err(SlotResolutionError::DepthLimit);
        }
        candidates.sort_unstable_by(|(left_plugin, left), (right_plugin, right)| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left_plugin.cmp(right_plugin))
                .then_with(|| left.id.cmp(&right.id))
        });

        let mut additions = Vec::new();
        let mut replacement = None;
        let mut wrappers = Vec::new();
        let mut cycles = Vec::new();
        for (plugin, item) in candidates {
            if self.route_contains(owner, plugin, &item.component) {
                cycles.push(SlotContributionId {
                    plugin: plugin.clone(),
                    id: item.id.clone(),
                });
                continue;
            }
            let placement = || SlotPlacement {
                contribution: SlotContributionId {
                    plugin: plugin.clone(),
                    id: item.id.clone(),
                },
                component: SlotComponentId {
                    plugin: plugin.clone(),
                    component: item.component.clone(),
                },
            };
            match item.operation {
                SlotOperation::Add
                    if declaration.mode == SlotMode::List || additions.is_empty() =>
                {
                    additions.push(placement())
                }
                SlotOperation::Replace if replacement.is_none() => replacement = Some(placement()),
                SlotOperation::Wrap => wrappers.push(placement()),
                _ => {}
            }
        }
        let content = match replacement {
            Some(placement) => SlotContent::Replace(placement),
            None => SlotContent::Add(additions),
        };
        let content_count = match &content {
            SlotContent::Add(items) => items.len(),
            SlotContent::Replace(_) => 1,
        };
        // A root occupies one mount in the route.
        if content_count + wrappers.len() >= MAX_NESTED_SLOT_ROUTE_MOUNTS {
            return Err(SlotResolutionError::RouteLimit);
        }
        Ok(ResolvedSlot {
            content,
            wrappers,
            cycles,
        })
    }

    /// Mount one selected placement after checking the current resolution.
    /// Repeated calls for the same live placement return its existing handle.
    pub fn mount_child(
        &mut self,
        owner: SlotMountId,
        slot: &str,
        key: Option<&str>,
        contribution: &SlotContributionId,
    ) -> Result<SlotMountId, SlotResolutionError> {
        self.mount_child_filtered(owner, slot, key, contribution, |_, _| true)
    }

    pub fn mount_child_filtered(
        &mut self,
        owner: SlotMountId,
        slot: &str,
        key: Option<&str>,
        contribution: &SlotContributionId,
        eligible: impl Fn(&str, &str) -> bool,
    ) -> Result<SlotMountId, SlotResolutionError> {
        let resolved = self.resolve_filtered(owner, slot, key, eligible)?;
        if resolved.cycles.contains(contribution) {
            return Err(SlotResolutionError::Cycle);
        }
        let content = match &resolved.content {
            SlotContent::Add(items) => items.as_slice(),
            SlotContent::Replace(item) => std::slice::from_ref(item),
        };
        let placement = content
            .iter()
            .chain(&resolved.wrappers)
            .find(|item| item.contribution == *contribution)
            .ok_or(SlotResolutionError::PlacementNotSelected)?;
        let parent = &self.mounts[&owner];
        let (root, depth) = (parent.root, parent.depth + 1);
        if let Some((&id, _)) = self.mounts.iter().find(|(_, mount)| {
            mount.component.plugin == contribution.plugin
                && mount.parent.as_ref().is_some_and(|parent| {
                    parent.owner == owner
                        && parent.slot == slot
                        && parent.key.as_deref() == key
                        && parent.id == contribution.id
                })
        }) {
            return Ok(id);
        }
        if self
            .mounts
            .values()
            .filter(|mount| mount.root == root)
            .count()
            >= MAX_NESTED_SLOT_ROUTE_MOUNTS
        {
            return Err(SlotResolutionError::RouteLimit);
        }
        let id = next_mount_id()?;
        self.mounts.insert(
            id,
            Mount {
                component: placement.component.clone(),
                root,
                depth,
                parent: Some(ParentSlot {
                    owner,
                    slot: slot.to_owned(),
                    key: key.map(str::to_owned),
                    id: contribution.id.clone(),
                }),
            },
        );
        Ok(id)
    }

    /// Release a specific outlet instance and its descendants when it disappears
    /// or changes key. The owner and its other outlets remain mounted.
    pub fn unmount_slot(&mut self, owner: SlotMountId, slot: &str, key: Option<&str>) {
        retain_mounts(&mut self.mounts, |_, mount| {
            !mount.parent.as_ref().is_some_and(|parent| {
                parent.owner == owner && parent.slot == slot && parent.key.as_deref() == key
            })
        });
    }

    pub fn unmount(&mut self, id: SlotMountId) {
        retain_mounts(&mut self.mounts, |mount_id, _| mount_id != id);
    }

    /// Release every live route while keeping the current catalog available.
    pub fn clear_mounts(&mut self) {
        self.mounts.clear();
    }

    fn route_contains(&self, owner: SlotMountId, plugin: &str, component: &str) -> bool {
        let mut current = Some(owner);
        while let Some(id) = current {
            let mount = &self.mounts[&id];
            if mount.component.plugin == plugin && mount.component.component == component {
                return true;
            }
            current = mount.parent.as_ref().map(|parent| parent.owner);
        }
        false
    }
}

fn next_mount_id() -> Result<SlotMountId, SlotResolutionError> {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    // AtomicU64::try_update is unavailable on the supported Rust 1.85 toolchain.
    #[allow(deprecated)]
    NEXT.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        .map(SlotMountId)
        .map_err(|_| SlotResolutionError::MountIdExhausted)
}

fn invalidate_plugin_mounts<'a>(
    mounts: &mut BTreeMap<SlotMountId, Mount>,
    plugin: &str,
    manifests: impl Iterator<Item = &'a SlotManifest>,
) {
    let affected: BTreeSet<_> = manifests
        .flat_map(|spec| &spec.contributions)
        .map(|item| {
            (
                canonical_plugin_id(&item.target.owner),
                item.target.slot.as_str(),
                item.key.as_deref(),
            )
        })
        .collect();
    let affected_mounts = mounts
        .iter()
        .filter_map(|(&id, mount)| {
            let parent = mount.parent.as_ref()?;
            let owner = &mounts[&parent.owner].component.plugin;
            affected
                .contains(&(owner.as_str(), parent.slot.as_str(), parent.key.as_deref()))
                .then_some(id)
        })
        .collect::<BTreeSet<_>>();
    retain_mounts(mounts, |id, mount| {
        mount.component.plugin != plugin && !affected_mounts.contains(&id)
    });
}

fn retain_mounts(
    mounts: &mut BTreeMap<SlotMountId, Mount>,
    mut keep: impl FnMut(SlotMountId, &Mount) -> bool,
) {
    // A parent receives its handle before its children. Ordered traversal can
    // therefore propagate removal to descendants in one pass.
    let mut removed = BTreeSet::new();
    mounts.retain(|&id, mount| {
        let keep = keep(id, mount)
            && mount
                .parent
                .as_ref()
                .is_none_or(|parent| !removed.contains(&parent.owner));
        if !keep {
            removed.insert(id);
        }
        keep
    });
}
