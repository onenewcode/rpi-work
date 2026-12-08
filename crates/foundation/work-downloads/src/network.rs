use std::{fs::File, io::Read, path::Path};

use serde_json::Value;

use crate::{Url, parse_url};

pub const OFFICIAL_ASSET_CDN: &str = "https://assets.bigfisharc.cn";

/// The release namespace differs between WorkrPi and the native resource mirrors.
pub fn official_cdn_asset(url: &Url) -> Option<Url> {
    if url.origin() != Url::parse("https://github.com").ok()?.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return None;
    }
    let segments: Vec<_> = url.path_segments()?.collect();
    let [owner, repo, "releases", "download", tag, asset] = segments.as_slice() else {
        return None;
    };
    if [*tag, *asset].iter().any(|segment| {
        segment.is_empty()
            || !segment.bytes().all(|byte| {
                byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b'+')
            })
    }) {
        return None;
    }
    let base = Url::parse(OFFICIAL_ASSET_CDN).ok()?;
    let path: &[&str] = match (*owner, *repo) {
        ("bigfish1913", "pi-rust") => &["rpi", "releases", tag, asset],
        ("pi-rust", "rpi-work" | "rpi-plugins") => &[repo, "releases", "download", tag, asset],
        ("pi-rust", "rpi-extension" | "rpi-package" | "rpi-skills") => {
            &[repo, "releases", tag, asset]
        }
        _ => return None,
    };
    Some(crate::append_path(base, path))
}

pub const DEFAULT_GITHUB_PREFIX: &str = "https://gh-proxy.org/";
pub const GITHUB_PREFIX_PRESETS: &[(&str, &str)] = &[
    ("gh-proxy.org", DEFAULT_GITHUB_PREFIX),
    ("gh-proxy.com", "https://gh-proxy.com/"),
];
/// Passed by the desktop supervisor so the node reads the same saved preferences
/// for each acquisition, even while the node is already running.
pub const DESKTOP_SETTINGS_ENV: &str = "RPI_WORK_DESKTOP_SETTINGS_FILE";

impl Default for NetworkSettings {
    fn default() -> Self {
        Self::parse("", "", DEFAULT_GITHUB_PREFIX).expect("valid default download source")
    }
}

impl NetworkSettings {
    pub fn direct() -> Self {
        Self {
            proxy: None,
            cdn: None,
            github_prefix: None,
        }
    }

    pub fn from_json(value: Option<&Value>) -> Result<Self, String> {
        let Some(value) = value else {
            return Ok(Self::default());
        };
        let object = value
            .as_object()
            .ok_or("updateNetwork 必须是 JSON 对象。")?;
        let address = |key, fallback| match object.get(key) {
            Some(value) => value
                .as_str()
                .ok_or_else(|| format!("updateNetwork.{key} 必须是字符串。")),
            None => Ok(fallback),
        };
        let cdn = address("cdn", "")?;
        Self::parse(
            address("proxy", "")?,
            cdn,
            address("githubPrefix", DEFAULT_GITHUB_PREFIX)?,
        )
        .map_err(|field| match field {
            NetworkField::Proxy => "updateNetwork.proxy 必须是有效的代理地址。".into(),
            NetworkField::Cdn => "updateNetwork.cdn 必须是有效的 HTTPS 下载根地址。".into(),
            NetworkField::GitHubPrefix => {
                "updateNetwork.githubPrefix 必须是有效的 HTTPS 加速地址。".into()
            }
        })
    }

    pub fn read_desktop(path: &Path) -> Self {
        let Ok(file) = File::open(path) else {
            return Self::default();
        };
        let mut bytes = Vec::new();
        if file.take(1024 * 1024 + 1).read_to_end(&mut bytes).is_err() || bytes.len() > 1024 * 1024
        {
            return Self::default();
        }
        serde_json::from_slice::<Value>(&bytes)
            .ok()
            .and_then(|document| Self::from_json(document.get("updateNetwork")).ok())
            .unwrap_or_default()
    }

    pub fn for_node() -> Option<Self> {
        std::env::var_os(DESKTOP_SETTINGS_ENV).map(|path| Self::read_desktop(Path::new(&path)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NetworkSettings {
    proxy: Option<Url>,
    cdn: Option<Url>,
    github_prefix: Option<Url>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetworkField {
    Proxy,
    Cdn,
    GitHubPrefix,
}

impl NetworkSettings {
    pub fn parse(proxy: &str, cdn: &str, github_prefix: &str) -> Result<Self, NetworkField> {
        let proxy = proxy.trim();
        let cdn = cdn.trim();
        Ok(Self {
            proxy: if proxy.is_empty() {
                None
            } else {
                Some(proxy_url(proxy).ok_or(NetworkField::Proxy)?)
            },
            github_prefix: if github_prefix.trim().is_empty() {
                None
            } else {
                Some(
                    parse_url("RPI_GITHUB_DOWNLOAD_PREFIX", github_prefix.trim())
                        .map_err(|_| NetworkField::GitHubPrefix)?,
                )
            },
            cdn: if cdn.is_empty() {
                None
            } else {
                Some(
                    parse_url("RPI_WORK_UPDATE_RELEASES_URL", cdn)
                        .map_err(|_| NetworkField::Cdn)?,
                )
            },
        })
    }

    pub fn proxy(&self) -> Option<&str> {
        self.proxy.as_ref().map(Url::as_str)
    }

    pub fn cdn(&self) -> Option<&str> {
        self.cdn.as_ref().map(Url::as_str)
    }

    pub fn github_prefix(&self) -> Option<&str> {
        self.github_prefix.as_ref().map(Url::as_str)
    }

    /// Verified downloads can try the official CDN before the configured
    /// GitHub accelerator, then use the original publisher URL.
    pub fn release_mirrors(&self, url: &Url) -> impl Iterator<Item = Url> {
        let cdn = official_cdn_asset(url);
        let accelerator = self
            .mirror_asset(url)
            .filter(|candidate| cdn.as_ref() != Some(candidate));
        cdn.into_iter().chain(accelerator)
    }

    /// Only public GitHub release assets use the accelerator. Metadata and
    /// digest verification still use the publisher's configured origin.
    pub fn asset(&self, url: Url) -> Url {
        self.mirror_asset(&url).unwrap_or(url)
    }

    pub fn mirror_asset(&self, url: &Url) -> Option<Url> {
        let prefix = self.github_prefix()?;
        (url.scheme() == "https"
            && url.host_str() == Some("github.com")
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none()
            && url.path_segments().is_some_and(|segments| {
                let mut tail = segments.skip(2);
                tail.next() == Some("releases")
                    && matches!(
                        (tail.next(), tail.next()),
                        (Some("download"), Some(_)) | (Some("latest"), Some("download"))
                    )
                    && tail.next().is_some_and(|file| !file.is_empty())
                    && tail.next().is_none()
            }))
        .then(|| Url::parse(&format!("{}/{url}", prefix.trim_end_matches('/'))).ok())
        .flatten()
    }

    pub fn configure(
        &self,
        builder: reqwest::ClientBuilder,
    ) -> Result<reqwest::ClientBuilder, String> {
        let Some(proxy) = &self.proxy else {
            return Ok(builder);
        };
        let proxy = reqwest::Proxy::all(proxy.as_str())
            .map_err(|error| error.without_url().to_string())?
            .no_proxy(reqwest::NoProxy::from_env());
        Ok(builder.proxy(proxy))
    }

    pub fn command_env(&self) -> impl Iterator<Item = (&'static str, &str)> {
        let proxy = self.proxy().into_iter().flat_map(|proxy| {
            [
                "HTTP_PROXY",
                "HTTPS_PROXY",
                "ALL_PROXY",
                "http_proxy",
                "https_proxy",
                "all_proxy",
            ]
            .map(|key| (key, proxy))
        });
        proxy.chain([(
            "RPI_GITHUB_DOWNLOAD_PREFIX",
            self.github_prefix().unwrap_or_default(),
        )])
    }
}

fn proxy_url(value: &str) -> Option<Url> {
    let (_, rest) = value.split_once("://")?;
    let authority = rest.split('/').next()?;
    if authority.is_empty()
        || authority.contains('@')
        || value.contains(['\\', '?', '#'])
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return None;
    }
    let url = Url::parse(value).ok()?;
    (matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
        && url.host().is_some()
        && matches!(url.path(), "" | "/"))
    .then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn preserves_legacy_mirror_and_persists_explicit_direct() {
        let legacy =
            json!({"proxy": "socks5h://127.0.0.1:1080", "cdn": "https://old.test/releases"});
        let settings = NetworkSettings::from_json(Some(&legacy)).unwrap();
        assert_eq!(settings.github_prefix(), Some(DEFAULT_GITHUB_PREFIX));
        assert_eq!(settings.cdn(), Some("https://old.test/releases"));
        let env: Vec<_> = settings.command_env().collect();
        assert!(env.contains(&("HTTPS_PROXY", "socks5h://127.0.0.1:1080")));
        assert!(env.contains(&("RPI_GITHUB_DOWNLOAD_PREFIX", DEFAULT_GITHUB_PREFIX)));
        let direct = NetworkSettings::from_json(Some(&json!({"githubPrefix": ""}))).unwrap();
        assert_eq!(direct, NetworkSettings::direct());
        assert_eq!(
            direct.command_env().collect::<Vec<_>>(),
            [("RPI_GITHUB_DOWNLOAD_PREFIX", "")]
        );
    }

    #[test]
    fn official_cdn_uses_the_published_layout_and_leaves_custom_sources_alone() {
        let source = |path| Url::parse(&format!("https://github.com/{path}")).unwrap();
        let entries = [
            (
                "bigfish1913/pi-rust/releases/download/v1.0.0/rpi.tar.gz",
                "/rpi/releases/v1.0.0/rpi.tar.gz",
            ),
            (
                "pi-rust/rpi-plugins/releases/download/v0.1.1/demo.tar",
                "/rpi-plugins/releases/download/v0.1.1/demo.tar",
            ),
            (
                "pi-rust/rpi-package/releases/download/demo-v1.0.0/release.json",
                "/rpi-package/releases/demo-v1.0.0/release.json",
            ),
        ];
        let settings = NetworkSettings::default();
        for (original, expected) in entries {
            let url = source(original);
            let choices: Vec<_> = settings.release_mirrors(&url).collect();
            assert_eq!(
                choices[0].as_str(),
                format!("{OFFICIAL_ASSET_CDN}{expected}")
            );
            assert_eq!(choices[1], settings.mirror_asset(&url).unwrap());
        }
        for path in [
            "other/rpi-package/releases/download/demo-v1.0.0/release.json",
            "pi-rust/rpi-plugins/releases/latest/download/demo.tar",
            "pi-rust/rpi-work/releases/download/v1/a.tar?private=1",
            "pi-rust/rpi-work/releases/download/v1/%2Fetc",
        ] {
            assert!(official_cdn_asset(&source(path)).is_none(), "{path}");
        }
    }

    #[test]
    fn only_rewrites_public_github_release_assets() {
        let network = NetworkSettings::parse("", "", "https://mirror.test/prefix/").unwrap();
        for release in ["download/rpi-node-v0.1.4", "latest/download"] {
            let url = format!(
                "https://github.com/pi-rust/rpi-extension/releases/{release}/file+arm64.zip"
            );
            let asset = network.asset(Url::parse(&url).unwrap());
            assert_eq!(asset.as_str(), format!("https://mirror.test/prefix/{url}"));
        }
        for url in [
            "https://api.github.com/repos/pi-rust/rpi-extension/releases/latest",
            "https://github.com/owner/repo/releases/latest",
            "https://github.com/owner/repo/releases/latest/other/archive.zip",
            "https://github.com/owner/repo/releases/download/v1/archive.zip?token=secret",
            "https://user@github.com/owner/repo/releases/download/v1/archive.zip",
            "https://elsewhere.test/owner/repo/releases/download/v1/archive.zip",
        ] {
            assert!(
                network.mirror_asset(&Url::parse(url).unwrap()).is_none(),
                "{url}"
            );
        }
        assert_eq!(
            NetworkSettings::parse("", "", "http://mirror.test"),
            Err(NetworkField::GitHubPrefix)
        );
    }
}
