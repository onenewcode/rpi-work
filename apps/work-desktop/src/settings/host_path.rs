use std::path::Path;

pub(super) fn display(path: &Path) -> String {
    #[cfg(windows)]
    {
        windows_display(&path.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        path.display().to_string()
    }
}

#[cfg(any(windows, test))]
fn windows_display(path: &str) -> String {
    if let Some(extended) = path.strip_prefix(r"\\?\") {
        if let Some(share) = extended.strip_prefix(r"UNC\") {
            return format!(r"\\{}", share.replace('/', r"\"));
        }
        if matches!(extended.as_bytes(), [drive, b':', b'\\', ..] if drive.is_ascii_alphabetic()) {
            return extended.replace('/', r"\");
        }
        // Other device namespaces have no equivalent drive or UNC spelling.
        return path.to_owned();
    }
    path.replace('/', r"\")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_current_and_pending_windows_executables() {
        assert_eq!(
            windows_display(r"\\?\C:\Users\bigfish\.cargo\bin\rpi.exe"),
            r"C:\Users\bigfish\.cargo\bin\rpi.exe"
        );
        assert_eq!(
            windows_display(
                r"C:\Users\bigfish\AppData\Local\rpi-work/runtime\versions\0.36.1\rpi.exe"
            ),
            r"C:\Users\bigfish\AppData\Local\rpi-work\runtime\versions\0.36.1\rpi.exe"
        );
    }

    #[test]
    fn preserves_network_roots_and_device_namespaces() {
        let share = r"\\server\共享\rpi.exe";
        assert_eq!(windows_display(r"\\?\UNC\server\共享\rpi.exe"), share);
        assert_eq!(windows_display(share), share);
        let device = r"\\?\Volume{example}\bin\rpi.exe";
        assert_eq!(windows_display(device), device);
    }

    #[test]
    fn displays_the_platform_path() {
        #[cfg(windows)]
        assert_eq!(display(Path::new(r"\\?\C:\bin\rpi.exe")), r"C:\bin\rpi.exe");
        #[cfg(not(windows))]
        assert_eq!(display(Path::new(r"/opt/a\b/rpi")), r"/opt/a\b/rpi");
    }
}
