//! Node passwords live in the operating system's credential store.

use serde_json::json;

pub(super) struct Saved {
    pub(super) node_id: String,
    pub(super) value: String,
}

pub(super) const SUPPORTED: bool = cfg!(any(
    target_os = "macos",
    target_os = "windows",
    target_os = "linux"
));

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
const SERVICE: &str = "com.pirust.rpiwork.node-password";

pub(super) fn read(address: &str) -> Option<Saved> {
    let payload = read_entry(address)?;
    let payload: serde_json::Value = serde_json::from_str(&payload).ok()?;
    let node_id = payload["nodeId"].as_str()?.to_owned();
    let value = payload["value"].as_str()?.to_owned();
    (!node_id.is_empty() && !value.is_empty()).then_some(Saved { node_id, value })
}

pub(super) fn save(address: &str, node_id: &str, value: &str) -> Result<(), ()> {
    let payload = json!({ "nodeId": node_id, "value": value }).to_string();
    save_entry(address, &payload)
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn read_entry(address: &str) -> Option<String> {
    keyring::Entry::new(SERVICE, address)
        .ok()?
        .get_password()
        .ok()
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
fn save_entry(address: &str, payload: &str) -> Result<(), ()> {
    keyring::Entry::new(SERVICE, address)
        .and_then(|entry| entry.set_password(payload))
        .map_err(|_| ())
}

#[cfg(any(target_os = "macos", target_os = "windows", target_os = "linux"))]
pub(super) fn forget(address: &str) -> Result<(), ()> {
    match keyring::Entry::new(SERVICE, address).and_then(|entry| entry.delete_credential()) {
        Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
        Err(_) => Err(()),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn read_entry(_: &str) -> Option<String> {
    None
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
fn save_entry(_: &str, _: &str) -> Result<(), ()> {
    Err(())
}

#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
pub(super) fn forget(_: &str) -> Result<(), ()> {
    Err(())
}
