use std::{
    cmp::Ordering,
    collections::{BTreeSet, HashMap, hash_map::Entry},
    path::Path,
};

use reqwest::Client;
use semver::Version;
use work_downloads::Url;
use work_host::plugins::{Record, Store};
use work_plugin_api::{Archive, canonical_plugin_id, is_plugin_id, kind_name};

use work_host::plugins::catalog::{self, Catalog};

const HOST_VERSION: &str = env!("RPI_WORK_DESKTOP_VERSION");

pub(crate) enum Command {
    Install(String, Option<String>, BTreeSet<String>),
    Update(Option<String>, Option<String>, BTreeSet<String>),
    Remove(String),
    List,
    Search(Option<String>, Option<String>),
}

impl Command {
    pub(crate) fn parse(
        name: &str,
        args: &[String],
        source: Option<String>,
        grants: BTreeSet<String>,
    ) -> Result<Self, String> {
        match (name, args) {
            ("install", [input]) if !input.trim().is_empty() && !input.starts_with('-') => {
                if source.is_some() && local_archive(input) {
                    return Err("--source applies to a plugin ID, not a local TAR".into());
                }
                Ok(Self::Install(input.clone(), source, grants))
            }
            ("update", []) => Ok(Self::Update(None, source, grants)),
            ("update", [id]) if id == "--all" => Ok(Self::Update(None, source, grants)),
            ("update", [id]) if is_plugin_id(id) => {
                Ok(Self::Update(Some(id.clone()), source, grants))
            }
            ("remove", [id]) if source.is_none() && is_plugin_id(id) => {
                Ok(Self::Remove(id.clone()))
            }
            ("list", []) if source.is_none() => Ok(Self::List),
            ("search", []) => Ok(Self::Search(None, source)),
            ("search", [query]) if !query.starts_with('-') => {
                Ok(Self::Search(Some(query.clone()), source))
            }
            _ => Err(format!(
                "Invalid arguments for rpi-work {name} (see --help)"
            )),
        }
    }
}

pub(crate) async fn run(command: Command) -> Result<(), String> {
    match command {
        Command::Install(input, _, grants) if local_archive(&input) => {
            let (archive, bytes) = Archive::read(Path::new(&input), HOST_VERSION)?;
            let mut installer = Installer {
                grants,
                ..Installer::default()
            };
            let result = installer.install(archive, bytes, None, None).await;
            installer.finish(result)
        }
        Command::Install(id, selected, grants) => {
            if !is_plugin_id(&id) {
                return Err("Expected a plugin ID or a local TAR path".into());
            }
            let client = catalog::http()?;
            let url = catalog::source(selected.as_deref(), None)?;
            let catalog = Catalog::fetch(&client, &url).await?;
            let entry = lookup(&catalog.plugins, &id, |entry| &entry.id)?;
            let (archive, bytes) = catalog.archive(&client, &url, entry, HOST_VERSION).await?;
            let mut installer = Installer {
                grants,
                ..Installer::default()
            };
            let result = installer
                .install(archive, bytes, Some(url.to_string()), None)
                .await;
            installer.finish(result)
        }
        Command::Update(id, source, grants) => {
            update(id.as_deref(), source.as_deref(), grants).await
        }
        Command::Remove(id) => {
            let store = Store::load()?;
            let record = lookup(store.records(), &id, |record| &record.manifest.id)?;
            Store::remove(record)?;
            println!(
                "Removed {}. Global rpi resources remain available.",
                record.manifest.id
            );
            Ok(())
        }
        Command::List => {
            let store = Store::load()?;
            for plugin in store.records() {
                let state = if plugin.enabled {
                    "enabled"
                } else {
                    "disabled"
                };
                let source = plugin.source.as_deref().unwrap_or("local TAR");
                let manifest = &plugin.manifest;
                println!("{}\t{}\t{state}\t{source}", manifest.id, manifest.version);
            }
            for plugin in work_host::plugins::legacy_catalog().plugins {
                println!("{}\tlegacy manifest", plugin.id);
            }
            Ok(())
        }
        Command::Search(query, source) => {
            let url = catalog::source(source.as_deref(), None)?;
            let catalog = Catalog::fetch(&catalog::http()?, &url).await?;
            let query = query.unwrap_or_default().to_ascii_lowercase();
            for entry in catalog
                .plugins
                .iter()
                .filter(|entry| entry.id.contains(&query))
            {
                println!("{}\t{}", entry.id, entry.version);
            }
            Ok(())
        }
    }
}

fn local_archive(input: &str) -> bool {
    input.to_ascii_lowercase().ends_with(".tar") || input.contains(['/', '\\'])
}

fn lookup<'a, T>(items: &'a [T], selector: &str, id: impl Fn(&T) -> &str) -> Result<&'a T, String> {
    if let Some(exact) = items.iter().find(|item| id(item) == selector) {
        return Ok(exact);
    }
    let canonical = canonical_plugin_id(selector);
    if let Some(renamed) = items
        .iter()
        .find(|item| canonical_plugin_id(id(item)) == canonical)
    {
        return Ok(renamed);
    }
    if !selector.contains('.') {
        let mut matches = items
            .iter()
            .filter(|item| id(item).rsplit('.').next() == Some(selector));
        if let Some(item) = matches.next() {
            return if matches.next().is_none() {
                Ok(item)
            } else {
                Err(format!(
                    "Plugin name {selector} is ambiguous. Use its full ID."
                ))
            };
        }
    }
    Err(format!("Plugin {selector} was not found"))
}

async fn update(
    id: Option<&str>,
    selected: Option<&str>,
    grants: BTreeSet<String>,
) -> Result<(), String> {
    let store = Store::load()?;
    let records = match id {
        Some(id) => {
            std::slice::from_ref(lookup(store.records(), id, |record| &record.manifest.id)?)
        }
        None => store.records(),
    };
    let client = catalog::http()?;
    let mut catalogs = HashMap::new();
    let mut installer = Installer {
        grants,
        ..Installer::default()
    };
    let mut failures = 0;
    for record in records {
        if id.is_none() && selected.is_none() && record.source.is_none() {
            println!("Skipped {} (local TAR)", record.manifest.id);
            continue;
        }
        let result = update_one(&client, &mut catalogs, &mut installer, record, selected).await;
        if let Err(error) = result {
            if id.is_some() {
                return installer.finish(Err(error));
            }
            work_host::report_error(&format!("{}: {error}", record.manifest.id));
            failures += 1;
        }
    }
    let result = if failures == 0 {
        Ok(())
    } else {
        Err(format!("Could not update {failures} plugin(s)"))
    };
    installer.finish(result)
}

async fn update_one(
    client: &Client,
    catalogs: &mut HashMap<Url, Result<Catalog, String>>,
    installer: &mut Installer,
    record: &Record,
    source: Option<&str>,
) -> Result<(), String> {
    let url = catalog::source(source, record.source.as_deref())?;
    let catalog = match catalogs.entry(url.clone()) {
        Entry::Occupied(cached) => cached.into_mut(),
        Entry::Vacant(slot) => slot.insert(Catalog::fetch(client, &url).await),
    }
    .as_ref()
    .map_err(Clone::clone)?;
    let entry = lookup(&catalog.plugins, &record.manifest.id, |entry| &entry.id)?;
    let before = Version::parse(&record.manifest.version).map_err(|error| error.to_string())?;
    let after = Version::parse(&entry.version).map_err(|error| error.to_string())?;
    match after.cmp_precedence(&before) {
        Ordering::Less => Err(format!(
            "Source has {} but installed version is {}",
            entry.version, record.manifest.version
        )),
        Ordering::Equal if entry.sha256 != record.sha256 => {
            Err("The source published a different archive SHA-256 for the installed version".into())
        }
        Ordering::Equal if installer.grants.is_empty() => {
            if record.source.as_deref() != Some(url.as_str()) {
                Store::set_source(record, url.to_string())?;
            }
            println!("{} {} is up to date", entry.id, entry.version);
            Ok(())
        }
        Ordering::Equal | Ordering::Greater => {
            let (archive, bytes) = catalog.archive(client, &url, entry, HOST_VERSION).await?;
            installer
                .install(archive, bytes, Some(url.to_string()), Some(record))
                .await
        }
    }
}

#[derive(Default)]
struct Installer {
    owner: Option<work_host::LocalGuard>,
    grants: BTreeSet<String>,
}

impl Installer {
    async fn install(
        &mut self,
        archive: Archive,
        bytes: Vec<u8>,
        source: Option<String>,
        previous: Option<&Record>,
    ) -> Result<(), String> {
        let pending =
            Store::install_with_inspector_grants(&archive, source, previous, self.grants.clone())?;
        let manifest = archive.manifest();
        let resources = if manifest.needs_local_resources() {
            if self.owner.is_none() {
                self.owner = Some(work_host::plugins::start_resource_owner()?);
            }
            let client = work_host::client().ok_or("Local owner is unavailable")?;
            client
                .install_local_plugin_resources(bytes.clone(), HOST_VERSION)
                .await
                .map_err(|error| error.to_string())?
        } else {
            Vec::new()
        };
        pending.commit_with_archive(&bytes).map_err(|error| {
            format!("Could not save the plugin registration: {error}. Retry with the same archive.")
        })?;
        let action = if previous.is_some() {
            "Updated"
        } else {
            "Installed"
        };
        println!("{action} {} {}", manifest.id, manifest.version);
        for dependency in &manifest.dependencies {
            if let Some(resource) = resources.iter().find(|resource| {
                resource.kind == dependency.kind && resource.name == dependency.name
            }) {
                println!(
                    "Verified {} {} ({}) · SHA-256 {}",
                    kind_name(resource.kind),
                    resource.name,
                    dependency.version,
                    resource.sha256
                );
            }
        }
        Ok(())
    }

    fn finish(self, result: Result<(), String>) -> Result<(), String> {
        let shutdown = self
            .owner
            .map_or(Ok(()), work_host::LocalGuard::checked_shutdown);
        result.and(shutdown)
    }
}

#[cfg(test)]
mod tests {
    use super::lookup;

    #[test]
    fn review_workbench_resolves_during_and_after_the_rename() {
        let old = "pi-rust.review-workbench";
        let new = "review-workbench";
        let other = "studio.review-workbench";
        assert_eq!(*lookup(&[new, other], old, |id| *id).unwrap(), new);
        assert_eq!(*lookup(&[old, other], new, |id| *id).unwrap(), old);
        assert_eq!(*lookup(&[new, other], new, |id| *id).unwrap(), new);
        assert_eq!(*lookup(&[new, other], other, |id| *id).unwrap(), other);
        assert!(lookup(&["studio.review", "example.review"], "review", |id| *id).is_err());
    }
}
