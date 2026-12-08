use std::{collections::HashSet, time::Duration};

use reqwest::{Client, redirect::Policy};
use semver::Version;
use serde::Deserialize;
use work_downloads::{NetworkSettings, Url, append_path, parse_url, required_url};
use work_plugin_api::{Archive, MAX_ARCHIVE_BYTES, is_digest, is_plugin_id};

const INDEX_URL: &str = "RPI_WORK_PLUGIN_INDEX_URL";
const CDN_INDEX_URL: &str = "RPI_WORK_PLUGIN_CDN_INDEX_URL";
const MAX_INDEX_BYTES: usize = 256 * 1024;

pub fn source(selected: Option<&str>, saved: Option<&str>) -> Result<Url, String> {
    match selected.or(saved) {
        None => required_url(INDEX_URL),
        Some("cdn") => required_url(CDN_INDEX_URL),
        Some("github") => work_downloads::bundled_url(INDEX_URL),
        Some(url) => parse_url(INDEX_URL, url),
    }
}

/// Desktop prefers the official CDN index. A missing or invalid mirror can be
/// bypassed without changing the meaning of an explicitly selected CLI source.
pub async fn desktop_index(client: &Client) -> Result<(Url, Catalog), String> {
    let cdn = source(Some("cdn"), None).ok();
    let github = source(Some("github"), None)?;
    fetch_preferred_index(client, cdn, github).await
}

async fn fetch_preferred_index(
    client: &Client,
    cdn: Option<Url>,
    github: Url,
) -> Result<(Url, Catalog), String> {
    if let Some(url) = cdn
        && let Ok(Ok(catalog)) =
            tokio::time::timeout(Duration::from_secs(12), Catalog::fetch(client, &url)).await
    {
        return Ok((url, catalog));
    }
    let catalog = Catalog::fetch(client, &github).await?;
    Ok((github, catalog))
}

pub fn http() -> Result<Client, String> {
    http_with_network(&NetworkSettings::direct())
}

pub fn http_with_network(network: &NetworkSettings) -> Result<Client, String> {
    network
        .configure(Client::builder())?
        .user_agent("rpi-work-plugin-catalog")
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(90))
        .redirect(Policy::custom(|attempt| {
            let url = attempt.url();
            let initial = &attempt.previous()[0];
            if attempt.previous().len() > 5
                || !url.username().is_empty()
                || url.password().is_some()
                || !(url.scheme() == "https" || url.origin() == initial.origin())
            {
                attempt.error("Invalid plugin download redirect")
            } else {
                attempt.follow()
            }
        }))
        .build()
        .map_err(|_| "Could not create the plugin download client".into())
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Catalog {
    schema_version: u32,
    // Published GitHub and CDN indexes pin downloads to a release tag.
    release_tag: Option<String>,
    pub plugins: Vec<Entry>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub id: String,
    pub version: String,
    pub sha256: String,
    size: usize,
}

impl Catalog {
    pub async fn fetch(client: &Client, url: &Url) -> Result<Self, String> {
        let bytes = download(client, url.clone(), MAX_INDEX_BYTES, "plugin index").await?;
        let catalog: Self = serde_json::from_slice(&bytes)
            .map_err(|error| format!("Invalid plugin index: {error}"))?;
        let mut ids = HashSet::new();
        if catalog.schema_version != 1
            || catalog.plugins.len() > 512
            || catalog.release_tag.as_deref().is_some_and(|tag| {
                tag.strip_prefix('v')
                    .and_then(|version| Version::parse(version).ok())
                    .is_none_or(|version| !version.pre.is_empty() || !version.build.is_empty())
            })
            || catalog.plugins.iter().any(|entry| {
                !is_plugin_id(&entry.id)
                    || !ids.insert(&entry.id)
                    || entry.version.len() > 64
                    || Version::parse(&entry.version).is_err()
                    || !is_digest(&entry.sha256)
                    || !(512..=MAX_ARCHIVE_BYTES).contains(&entry.size)
            })
        {
            return Err("Invalid or unsupported plugin index".into());
        }
        Ok(catalog)
    }

    pub async fn archive(
        &self,
        client: &Client,
        index: &Url,
        entry: &Entry,
        host_version: &str,
    ) -> Result<(Archive, Vec<u8>), String> {
        self.archive_with_network(
            client,
            index,
            entry,
            host_version,
            &NetworkSettings::direct(),
        )
        .await
    }

    pub async fn desktop_archive(
        &self,
        client: &Client,
        index: &Url,
        entry: &Entry,
        host_version: &str,
        network: &NetworkSettings,
    ) -> Result<(Archive, Vec<u8>), String> {
        let file = format!("{}-{}.tar", entry.id, entry.version);
        if let Ok(cdn) = source(Some("cdn"), None)
            && (self.release_tag.is_some() || &cdn == index)
            && let Ok(url) = archive_url(&cdn, self.release_tag.as_deref(), &file)
            && let Ok(Ok(bytes)) = tokio::time::timeout(
                Duration::from_secs(30),
                download(client, url, entry.size, &file),
            )
            .await
            && let Ok(archive) = verify_archive(&bytes, entry, &file, host_version)
        {
            return Ok((archive, bytes));
        }
        let github = source(Some("github"), None)?;
        self.archive_with_network(client, &github, entry, host_version, network)
            .await
    }

    pub async fn archive_with_network(
        &self,
        client: &Client,
        index: &Url,
        entry: &Entry,
        host_version: &str,
        network: &NetworkSettings,
    ) -> Result<(Archive, Vec<u8>), String> {
        let file = format!("{}-{}.tar", entry.id, entry.version);
        let url = archive_url(index, self.release_tag.as_deref(), &file)?;
        if let Some(mirror) = network.mirror_asset(&url)
            && let Ok(bytes) = download(client, mirror, entry.size, &file).await
            && let Ok(archive) = verify_archive(&bytes, entry, &file, host_version)
        {
            return Ok((archive, bytes));
        }
        let bytes = download(client, url, entry.size, &file).await?;
        let archive = verify_archive(&bytes, entry, &file, host_version)?;
        Ok((archive, bytes))
    }
}

fn verify_archive(
    bytes: &[u8],
    entry: &Entry,
    file: &str,
    host_version: &str,
) -> Result<Archive, String> {
    if bytes.len() != entry.size {
        return Err(format!("Size mismatch for {file}"));
    }
    let archive = Archive::parse(bytes, host_version)?;
    if archive.sha256() != entry.sha256 {
        return Err(format!("SHA-256 mismatch for {file}"));
    }
    let manifest = archive.manifest();
    if manifest.id != entry.id || manifest.version != entry.version {
        return Err(format!("Plugin identity or version mismatch for {file}"));
    }
    Ok(archive)
}

fn archive_url(index: &Url, release_tag: Option<&str>, filename: &str) -> Result<Url, String> {
    let mut base = index.clone();
    let mut segments = base.path_segments_mut().expect("validated HTTP URL");
    segments.pop();
    if let Some(tag) = release_tag {
        // Preserve the user-selected host and mirror prefix across redirects.
        // Pin the TAR to the exact release that supplied its checked digest.
        if index.path().ends_with("/latest/download/plugin-index.json") {
            segments.pop().pop().extend(["download", tag]);
        } else if !index
            .path()
            .ends_with(&format!("/download/{tag}/plugin-index.json"))
        {
            return Err("The plugin index URL does not match its release tag".into());
        }
    }
    drop(segments);
    Ok(append_path(base, &[filename]))
}

async fn download(client: &Client, url: Url, max: usize, label: &str) -> Result<Vec<u8>, String> {
    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|_| format!("Could not download {label}"))?;
    if !response.status().is_success() {
        return Err(format!(
            "Could not download {label} (HTTP {})",
            response.status().as_u16()
        ));
    }
    if response
        .content_length()
        .is_some_and(|len| len > max as u64)
    {
        return Err(format!("Download exceeds the size limit for {label}"));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| format!("Could not read the full download for {label}"))?
    {
        if bytes.len() + chunk.len() > max {
            return Err(format!("Download exceeds the size limit for {label}"));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn desktop_index_prefers_a_valid_mirror_and_falls_back_on_failure() {
        use std::{
            io::{Read, Write},
            net::TcpListener,
        };

        const VALID: &str = r#"{"schemaVersion":1,"releaseTag":"v1.0.0","plugins":[]}"#;
        for (status, body, uses_mirror) in [
            ("200 OK", VALID, true),
            ("404 Not Found", "missing", false),
            ("200 OK", "invalid index", false),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let origin = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
            let mirror = append_path(origin.clone(), &["cdn", "plugin-index.json"]);
            let github = append_path(origin, &["github", "plugin-index.json"]);
            let server = std::thread::spawn(move || {
                for (path, status, body) in [("/cdn/", status, body), ("/github/", "200 OK", VALID)]
                    .into_iter()
                    .take(if uses_mirror { 1 } else { 2 })
                {
                    let (mut stream, _) = listener.accept().unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut request = [0; 2048];
                    let count = stream.read(&mut request).unwrap();
                    assert!(
                        String::from_utf8_lossy(&request[..count])
                            .starts_with(&format!("GET {path}"))
                    );
                    write!(stream, "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            });
            let client = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(5))
                .build()
                .unwrap();
            let (selected, _) =
                fetch_preferred_index(&client, Some(mirror.clone()), github.clone())
                    .await
                    .unwrap();
            assert_eq!(selected, if uses_mirror { mirror } else { github });
            server.join().unwrap();
        }
    }

    #[test]
    fn archive_urls_pin_the_release_and_keep_mirror_prefixes() {
        let file = "studio.review-1.2.3+build.tar";
        let prefix = "https://mirror.test/root/releases";
        let wanted = format!("{prefix}/download/v2.0.0/{file}");
        for path in ["latest/download", "download/v2.0.0"] {
            let index = Url::parse(&format!("{prefix}/{path}/plugin-index.json")).unwrap();
            assert_eq!(
                archive_url(&index, Some("v2.0.0"), file).unwrap().as_str(),
                wanted
            );
        }
        let index = Url::parse(&format!("{prefix}/download/v1.0.0/plugin-index.json")).unwrap();
        assert!(archive_url(&index, Some("v2.0.0"), file).is_err());
        let local = Url::parse("http://127.0.0.1:9000/plugins/index.json").unwrap();
        assert_eq!(
            archive_url(&local, None, file).unwrap().as_str(),
            format!("http://127.0.0.1:9000/plugins/{file}")
        );
    }
}
