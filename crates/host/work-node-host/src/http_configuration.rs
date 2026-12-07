//! Owner-only saved listener settings. Password material is stored as the same
//! verifier used by the HTTP adapter and is never returned in a UI snapshot.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{io::Write, path::Path};
use work_http_component::{Configuration, Configure};
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Saved {
    pub configuration: Option<Configuration>,
    pub password_digest: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web_public_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub totp_secret: Option<[u8; 20]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_name: Option<String>,
}
pub(super) fn normalize(mut configuration: Configuration) -> Result<Configuration, String> {
    let bind = configuration
        .bind
        .parse::<std::net::IpAddr>()
        .map_err(|_| "监听地址必须是 IP 地址")?;
    configuration.bind = bind.to_string();
    if !configuration.public_url.is_empty() {
        configuration.public_url = work_node_service::public_address(&configuration.public_url)?.0;
    }
    Ok(configuration)
}
fn normalize_device_name(value: &str) -> Result<Option<String>, String> {
    let name = value.trim();
    if value.chars().any(char::is_control) || name.chars().count() > 64 {
        return Err("设备名称最多 64 个字符，且不能包含控制字符。".into());
    }
    Ok((!name.is_empty()).then(|| name.to_owned()))
}
fn normalize_web_public_url(value: &str) -> Result<String, String> {
    if value.len() > 2048
        || value
            .chars()
            .any(|ch| ch.is_control() || ch.is_whitespace())
    {
        return Err("Web 公网地址过长或包含无效字符。".into());
    }
    if value.is_empty() {
        return Ok(String::new());
    }
    let (url, authority) = work_node_service::public_address(value)?;
    if !url.starts_with("https://") || authority.ends_with(":0") {
        return Err("Web 公网地址必须使用 HTTPS 和有效端口。".into());
    }
    Ok(url)
}
fn read(path: &Path) -> Result<Option<Saved>, String> {
    match std::fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Ok(meta) if meta.is_file() && meta.len() <= 8192 => {}
        _ => return Err("无法读取 HTTP 设置，请在本机重新保存配置".into()),
    }
    let saved: Saved =
        serde_json::from_slice(&std::fs::read(path).map_err(|_| "无法读取 HTTP 设置")?)
            .map_err(|_| "HTTP 设置无效，请在本机重新保存配置")?;
    Ok(Some(saved))
}
pub(super) fn load(path: &Path) -> Result<Option<Saved>, String> {
    let Some(mut saved) = read(path)? else {
        return Ok(None);
    };
    saved.configuration = saved.configuration.map(normalize).transpose()?;
    saved.web_public_url = saved
        .web_public_url
        .as_deref()
        .map(normalize_web_public_url)
        .transpose()?;
    saved.device_name = saved
        .device_name
        .as_deref()
        .and_then(|name| normalize_device_name(name).ok().flatten());
    Ok(Some(saved))
}
#[cfg(test)]
fn save(path: &Path, request: Configure) -> Result<Saved, String> {
    save_with_totp(path, request, None)
}

pub(super) fn save_with_totp(
    path: &Path,
    request: Configure,
    enrolled_secret: Option<[u8; 20]>,
) -> Result<Saved, String> {
    if request.configuration.is_none()
        && request.new_password.is_none()
        && request.web_public_url.is_none()
        && request.login_code_required.is_none()
        && request.device_name.is_none()
    {
        return Err("请填写要保存的节点设置".into());
    }
    let previous = match read(path) {
        Ok(saved) => saved,
        Err(_) if request.configuration.is_some() && request.web_public_url.is_none() => None,
        Err(error) => return Err(error),
    };
    let configuration = match request.configuration {
        Some(configuration) => Some(normalize(configuration)?),
        None => previous
            .as_ref()
            .and_then(|saved| saved.configuration.clone()),
    };
    let web_public_url = match request.web_public_url {
        Some(url) => Some(normalize_web_public_url(&url)?).filter(|url| !url.is_empty()),
        None => previous
            .as_ref()
            .and_then(|saved| saved.web_public_url.clone()),
    };
    let device_name = match request.device_name {
        Some(name) => normalize_device_name(&name)?,
        None => previous
            .as_ref()
            .and_then(|saved| saved.device_name.clone()),
    };
    let totp_secret = match request.login_code_required {
        Some(true) => Some(enrolled_secret.ok_or("请先绑定验证器")?),
        Some(false) => None,
        None => previous.as_ref().and_then(|saved| saved.totp_secret),
    };
    let password_digest = if let Some(password) = request.new_password {
        if password.is_empty() || password.len() > 512 {
            return Err("节点密码须为 1 到 512 字节".into());
        }
        Some(Sha256::digest(password.as_bytes()).into())
    } else {
        previous.and_then(|saved| saved.password_digest)
    };
    let saved = Saved {
        configuration,
        password_digest,
        web_public_url,
        totp_secret,
        device_name,
    };
    let mut temp = tempfile::NamedTempFile::new_in(path.parent().ok_or("无法定位 HTTP 设置目录")?)
        .map_err(|_| "无法保存 HTTP 设置")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        temp.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|_| "无法设置 HTTP 配置权限")?;
    }
    temp.write_all(&serde_json::to_vec(&saved).map_err(|_| "无法编码 HTTP 设置")?)
        .and_then(|()| temp.as_file().sync_all())
        .map_err(|_| "无法保存 HTTP 设置")?;
    temp.persist(path).map_err(|_| "无法更新 HTTP 设置")?;
    Ok(saved)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn two_factor_requires_enrollment_and_survives_other_settings_changes() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("http.json");
        let enable =
            || serde_json::from_value(serde_json::json!({"loginCodeRequired": true})).unwrap();
        assert!(save(&path, enable()).is_err());
        assert!(!path.exists());
        let secret = [21; 20];
        save_with_totp(&path, enable(), Some(secret)).unwrap();
        let request = |value| serde_json::from_value(value).unwrap();
        save(
            &path,
            request(serde_json::json!({"newPassword":"fixture-only"})),
        )
        .unwrap();
        assert_eq!(load(&path).unwrap().unwrap().totp_secret, Some(secret));
        save(
            &path,
            request(serde_json::json!({"loginCodeRequired":false})),
        )
        .unwrap();
        assert!(load(&path).unwrap().unwrap().totp_secret.is_none());
    }

    #[test]
    fn invalid_requests_preserve_settings_and_credentials_never_appear_in_form_data() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("http.json");
        let config = Configuration {
            bind: "127.0.0.1".into(),
            port: 14000,
            public_url: String::new(),
        };
        save(
            &path,
            Configure {
                configuration: Some(config.clone()),
                new_password: Some("fixture-private-only".into()),
                web_public_url: None,
                login_code_required: None,
                enrollment_code: None,
                device_name: None,
            },
        )
        .unwrap();
        let bytes = std::fs::read(&path).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("fixture-private-only"));
        assert!(load(&path).unwrap().unwrap().password_digest.is_some());
        let mut invalid = config.clone();
        invalid.bind = "0.0.0.0;command".into();
        assert!(
            save(
                &path,
                Configure {
                    configuration: Some(invalid),
                    new_password: None,
                    web_public_url: None,
                    login_code_required: None,
                    enrollment_code: None,
                    device_name: None,
                }
            )
            .is_err()
        );
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        save(
            &path,
            Configure {
                configuration: Some(config),
                new_password: None,
                web_public_url: None,
                login_code_required: None,
                enrollment_code: None,
                device_name: None,
            },
        )
        .unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    #[test]
    fn device_name_survives_other_changes_and_can_be_cleared() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("http.json");
        let configure = |value| save(&path, serde_json::from_value(value).unwrap());
        assert!(load(&path).unwrap().is_none());
        configure(serde_json::json!({"deviceName": "  工作室 Mac  "})).unwrap();
        configure(serde_json::json!({"webPublicUrl": "https://work.example.com"})).unwrap();
        let original = std::fs::read(&path).unwrap();
        for invalid in ["name\nwith controls".to_owned(), "长".repeat(65)] {
            assert!(configure(serde_json::json!({"deviceName": invalid})).is_err());
            assert_eq!(std::fs::read(&path).unwrap(), original);
        }
        assert_eq!(
            load(&path).unwrap().unwrap().device_name.as_deref(),
            Some("工作室 Mac")
        );
        configure(serde_json::json!({"deviceName": ""})).unwrap();
        let saved = load(&path).unwrap().unwrap();
        assert!(saved.device_name.is_none());
        assert_eq!(
            saved.web_public_url.as_deref(),
            Some("https://work.example.com/")
        );
    }

    #[test]
    fn web_domain_can_be_saved_and_cleared_independently_of_the_password() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("http.json");
        let configure = |value| save(&path, serde_json::from_value(value).unwrap());
        configure(
            serde_json::json!({"newPassword":"fixture-password", "configuration":{
                "bind":"127.0.0.1", "port":13031, "publicUrl":""
            }}),
        )
        .unwrap();
        let saved =
            configure(serde_json::json!({"webPublicUrl":"https://Work.Example.com:443"})).unwrap();
        assert_eq!(
            saved.web_public_url.as_deref(),
            Some("https://work.example.com/")
        );
        let bytes = std::fs::read(&path).unwrap();
        for url in [
            "http://work.example.com",
            "https://localhost",
            "https://work.example.com:0",
            "https://work.example.com/path",
            "https://user@work.example.com",
            "https://work.example.com?token=fixture",
        ] {
            assert!(
                configure(serde_json::json!({"webPublicUrl":url, "newPassword":"other"})).is_err(),
                "{url}"
            );
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
        let replaced =
            configure(serde_json::json!({"newPassword":"second-fixture-password"})).unwrap();
        assert_eq!(replaced.web_public_url, saved.web_public_url);
        let cleared = configure(serde_json::json!({"webPublicUrl":""})).unwrap();
        assert_eq!(cleared.configuration, saved.configuration);
        assert_eq!(cleared.password_digest, replaced.password_digest);
        assert!(load(&path).unwrap().unwrap().web_public_url.is_none());
    }

    #[test]
    fn password_only_save_preserves_listener_configuration() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("http.json");
        let config = Configuration {
            bind: "127.0.0.1".into(),
            port: 14000,
            public_url: String::new(),
        };
        for configuration in [None, Some(config)] {
            if let Some(config) = &configuration {
                save(
                    &path,
                    Configure {
                        configuration: Some(config.clone()),
                        new_password: None,
                        web_public_url: None,
                        login_code_required: None,
                        enrollment_code: None,
                        device_name: None,
                    },
                )
                .unwrap();
            }
            save(
                &path,
                serde_json::from_value(serde_json::json!({
                    "newPassword": "fixture-shared-only"
                }))
                .unwrap(),
            )
            .unwrap();
            let saved = load(&path).unwrap().unwrap();
            assert_eq!(saved.configuration, configuration);
            assert_eq!(
                saved.password_digest,
                Some(Sha256::digest(b"fixture-shared-only").into())
            );
        }
    }
}
