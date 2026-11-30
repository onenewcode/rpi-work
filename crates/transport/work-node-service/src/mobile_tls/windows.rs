//! Create the key file with a protected ACL before writing any key material.
use std::{
    fs::{File, Metadata},
    io,
    os::windows::{
        ffi::OsStrExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::Path,
    ptr::null_mut,
};
use windows_sys::Win32::{
    Foundation::{GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE, LocalFree},
    Security::{
        Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW,
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
            SE_FILE_OBJECT,
        },
        DACL_SECURITY_INFORMATION, SECURITY_ATTRIBUTES,
    },
    Storage::FileSystem::{
        CREATE_NEW, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ,
        FILE_SHARE_WRITE,
    },
};

// P blocks inherited ACEs. OW grants full access to the file owner.
const OWNER_ONLY_DACL: &str = "D:P(A;;FA;;;OW)";

struct LocalAllocation<T>(*mut T);

impl<T> Drop for LocalAllocation<T> {
    fn drop(&mut self) {
        // These pointers come from Win32 APIs allocating with LocalAlloc.
        unsafe { LocalFree(self.0.cast()) };
    }
}

pub(super) fn private_tempfile(data: &Path) -> io::Result<tempfile::NamedTempFile> {
    let acl: Vec<_> = OWNER_ONLY_DACL.encode_utf16().chain([0]).collect();
    let mut descriptor = LocalAllocation(null_mut());
    // The ACL string is NUL-terminated and the descriptor is freed after file creation.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            acl.as_ptr(),
            SDDL_REVISION_1,
            &raw mut descriptor.0,
            null_mut(),
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let attributes = SECURITY_ATTRIBUTES {
        nLength: u32::try_from(size_of::<SECURITY_ATTRIBUTES>()).unwrap(),
        lpSecurityDescriptor: descriptor.0,
        bInheritHandle: 0,
    };
    tempfile::Builder::new().make_in(data, |path| {
        let name: Vec<_> = path.as_os_str().encode_wide().chain([0]).collect();
        // The name and security attributes stay valid for the call. CREATE_NEW
        // prevents replacing a file that already has this temporary name.
        let handle = unsafe {
            CreateFileW(
                name.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
                &raw const attributes,
                CREATE_NEW,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error());
        }
        // Transfer ownership of the new handle to File.
        Ok(unsafe { File::from_raw_handle(handle) })
    })
}

pub(super) fn private_permissions(file: &File, _metadata: &Metadata) -> io::Result<bool> {
    let mut descriptor = LocalAllocation(null_mut());
    // Query the opened file so the permission check applies to the bytes we read.
    let status = unsafe {
        GetSecurityInfo(
            file.as_raw_handle(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            &raw mut descriptor.0,
        )
    };
    if status != 0 {
        return Err(io::Error::from_raw_os_error(i32::try_from(status).unwrap()));
    }
    let mut acl = LocalAllocation(null_mut());
    let mut length = 0;
    // Convert the DACL and its protection flag to the same format used at creation.
    if unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            descriptor.0,
            SDDL_REVISION_1,
            DACL_SECURITY_INFORMATION,
            &raw mut acl.0,
            &raw mut length,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    let expected: Vec<_> = OWNER_ONLY_DACL.encode_utf16().collect();
    let length = length as usize;
    // Win32 returns a NUL-terminated string. Compare just the expected characters.
    Ok((length == expected.len() || length == expected.len() + 1)
        && unsafe { std::slice::from_raw_parts(acl.0, expected.len()) } == expected)
}
