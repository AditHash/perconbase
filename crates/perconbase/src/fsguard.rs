//! Private data directory and file protection (plan revision 3.1, "M2a implementation decisions").
//!
//! Unix: the data directory is 0700 and owned by the current user; database files are 0600.
//! Windows: the data directory carries a protected DACL that grants only the current user and
//! SYSTEM; files inside inherit it. In both cases existing paths are verified, never silently
//! re-permissioned, and symlinks or reparse points are rejected.

use std::fmt;
use std::path::{Path, PathBuf};

/// Directory name under the platform's local data directory.
#[cfg(windows)]
pub const APP_DIR: &str = "PerconBase";
#[cfg(not(windows))]
pub const APP_DIR: &str = "perconbase";

/// A path that failed a safety check, with guidance on how to fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsafePath {
    pub path: PathBuf,
    pub problem: String,
    pub remedy: String,
}

impl fmt::Display for UnsafePath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unsafe path {}: {}. {}",
            self.path.display(),
            self.problem,
            self.remedy
        )
    }
}

impl std::error::Error for UnsafePath {}

fn unsafe_path(path: &Path, problem: impl Into<String>, remedy: impl Into<String>) -> UnsafePath {
    UnsafePath {
        path: path.to_path_buf(),
        problem: problem.into(),
        remedy: remedy.into(),
    }
}

/// Default data directory: `%LOCALAPPDATA%\PerconBase` on Windows, the user's local data
/// directory plus `perconbase` elsewhere.
pub fn default_data_dir() -> Result<PathBuf, UnsafePath> {
    dirs::data_local_dir()
        .map(|d| d.join(APP_DIR))
        .ok_or_else(|| {
            unsafe_path(
                Path::new(APP_DIR),
                "the local data directory for this user could not be determined",
                "pass --data-dir with a private directory",
            )
        })
}

/// Tighten the process umask so files SQLite creates (WAL, SHM) start owner-only. No-op on Windows.
pub fn restrict_process_creation_mode() {
    #[cfg(unix)]
    // SAFETY: umask only changes this process's file-creation mask.
    unsafe {
        libc::umask(0o077);
    }
}

/// Create `dir` as a private directory, or verify that an existing one is private.
pub fn ensure_private_dir(dir: &Path) -> Result<(), UnsafePath> {
    imp::ensure_private_dir(dir)
}

/// Verify that `dir` exists and is private, without creating it.
pub fn verify_private_dir(dir: &Path) -> Result<(), UnsafePath> {
    imp::verify_private_dir(dir)
}

/// Verify a file inside the private directory if it exists. A missing file is fine.
pub fn verify_private_file_if_present(path: &Path) -> Result<(), UnsafePath> {
    imp::verify_private_file_if_present(path)
}

/// Create an empty file with owner-only permissions if it does not exist yet.
pub fn create_private_file_if_missing(path: &Path) -> Result<(), UnsafePath> {
    imp::create_private_file_if_missing(path)
}

#[cfg(unix)]
mod imp {
    use super::{UnsafePath, unsafe_path};
    use std::fs;
    use std::io::ErrorKind;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::path::Path;

    fn current_uid() -> u32 {
        // SAFETY: geteuid has no preconditions and cannot fail.
        unsafe { libc::geteuid() }
    }

    fn check(path: &Path, meta: &fs::Metadata, want_dir: bool) -> Result<(), UnsafePath> {
        if meta.file_type().is_symlink() {
            return Err(unsafe_path(
                path,
                "it is a symbolic link",
                "replace it with a real directory or file owned by you",
            ));
        }
        if want_dir && !meta.is_dir() {
            return Err(unsafe_path(
                path,
                "it is not a directory",
                "remove it or choose another --data-dir",
            ));
        }
        if !want_dir && !meta.is_file() {
            return Err(unsafe_path(path, "it is not a regular file", "remove it"));
        }
        if meta.uid() != current_uid() {
            return Err(unsafe_path(
                path,
                "it is owned by another user",
                "use a directory you own, or chown it to yourself",
            ));
        }
        let mode = meta.mode() & 0o777;
        if mode & 0o077 != 0 {
            let fix = if want_dir { "chmod 700" } else { "chmod 600" };
            return Err(unsafe_path(
                path,
                format!("its permissions are {mode:03o}, which other users can access"),
                format!(
                    "run `{fix} {}` after checking nobody else needs it",
                    path.display()
                ),
            ));
        }
        Ok(())
    }

    pub fn verify_private_dir(dir: &Path) -> Result<(), UnsafePath> {
        let meta = fs::symlink_metadata(dir).map_err(|e| {
            unsafe_path(
                dir,
                format!("it cannot be read ({e})"),
                "run `perconbase init` first",
            )
        })?;
        check(dir, &meta, true)
    }

    pub fn ensure_private_dir(dir: &Path) -> Result<(), UnsafePath> {
        match fs::symlink_metadata(dir) {
            Ok(meta) => check(dir, &meta, true),
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
                    fs::create_dir_all(parent).map_err(|e| {
                        unsafe_path(
                            parent,
                            format!("it could not be created ({e})"),
                            "create it yourself",
                        )
                    })?;
                }
                fs::DirBuilder::new().mode(0o700).create(dir).map_err(|e| {
                    unsafe_path(
                        dir,
                        format!("it could not be created ({e})"),
                        "check the parent directory",
                    )
                })?;
                verify_private_dir(dir)
            }
            Err(e) => Err(unsafe_path(
                dir,
                format!("it cannot be read ({e})"),
                "check its permissions",
            )),
        }
    }

    pub fn verify_private_file_if_present(path: &Path) -> Result<(), UnsafePath> {
        match fs::symlink_metadata(path) {
            Ok(meta) => check(path, &meta, false),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(unsafe_path(
                path,
                format!("it cannot be read ({e})"),
                "check its permissions",
            )),
        }
    }

    pub fn create_private_file_if_missing(path: &Path) -> Result<(), UnsafePath> {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => verify_private_file_if_present(path),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => verify_private_file_if_present(path),
            Err(e) => Err(unsafe_path(
                path,
                format!("it could not be created ({e})"),
                "check the directory",
            )),
        }
    }
}

#[cfg(windows)]
mod imp {
    //! Windows ACL checks. Reviewed against windows-sys 0.101 signatures; verified on Windows
    //! only by CI and Aditya's PC check, not in the Linux build environment.
    use super::{UnsafePath, unsafe_path};
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_SUCCESS, HANDLE, LocalFree};
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        ConvertStringSidToSidW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        ACE_HEADER, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, CheckTokenMembership,
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation,
        GetSecurityDescriptorControl, GetTokenInformation, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED, SECURITY_ATTRIBUTES, TOKEN_QUERY,
        TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        CreateDirectoryW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_REPARSE_POINT,
        GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    // From Win32_System_SystemServices; defined here to avoid another feature.
    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;
    const ACCESS_DENIED_ACE_TYPE: u8 = 1;
    const ACCESS_ALLOWED_ACE_SID_OFFSET: usize = 8; // ACE_HEADER (4) + Mask (4)
    // ACE_HEADER.AceFlags bits.
    const OBJECT_INHERIT_ACE: u8 = 0x1;
    const INHERIT_ONLY_ACE: u8 = 0x8;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn wide_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// The current user's SID, owned by a buffer that lives as long as this value.
    struct UserSid {
        buf: Vec<u8>,
    }

    impl UserSid {
        fn current() -> Result<Self, String> {
            // SAFETY: standard token query; handle closed below; buffer sized by the first call.
            unsafe {
                let mut token: HANDLE = null_mut();
                if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
                    return Err("cannot open the process token".into());
                }
                let mut len = 0u32;
                GetTokenInformation(token, TokenUser, null_mut(), 0, &mut len);
                let mut buf = vec![0u8; len as usize];
                let ok =
                    GetTokenInformation(token, TokenUser, buf.as_mut_ptr().cast(), len, &mut len);
                CloseHandle(token);
                if ok == 0 {
                    return Err("cannot read the current user's SID".into());
                }
                Ok(Self { buf })
            }
        }

        fn psid(&self) -> PSID {
            // SAFETY: buf holds a TOKEN_USER written by GetTokenInformation.
            unsafe { (*(self.buf.as_ptr() as *const TOKEN_USER)).User.Sid }
        }

        fn to_string_sid(&self) -> Result<String, String> {
            // SAFETY: the SID is valid; the returned string is freed with LocalFree.
            unsafe {
                let mut out: *mut u16 = null_mut();
                if ConvertSidToStringSidW(self.psid(), &mut out) == 0 {
                    return Err("cannot format the current user's SID".into());
                }
                let mut n = 0;
                while *out.add(n) != 0 {
                    n += 1;
                }
                let s = String::from_utf16_lossy(std::slice::from_raw_parts(out, n));
                LocalFree(out.cast());
                Ok(s)
            }
        }
    }

    /// A well-known SID such as LocalSystem (S-1-5-18), freed on drop.
    struct WellKnownSid(PSID);

    impl WellKnownSid {
        fn new(sid_string: &str) -> Result<Self, String> {
            let s = wide_str(sid_string);
            let mut sid: PSID = null_mut();
            // SAFETY: valid NUL-terminated string; result freed in Drop.
            if unsafe { ConvertStringSidToSidW(s.as_ptr(), &mut sid) } == 0 {
                return Err(format!("cannot build the SID {sid_string}"));
            }
            Ok(Self(sid))
        }

        /// Whether the current process token is an enabled member of this group.
        fn current_user_is_member(&self) -> bool {
            let mut member = 0;
            // SAFETY: a null token handle means the calling thread's token.
            unsafe { CheckTokenMembership(null_mut(), self.0, &mut member) != 0 && member != 0 }
        }
    }

    impl Drop for WellKnownSid {
        fn drop(&mut self) {
            // SAFETY: allocated by ConvertStringSidToSidW.
            unsafe { LocalFree(self.0.cast()) };
        }
    }

    // Win32 errors that mean the path does not exist. Every other failure is an error.
    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_PATH_NOT_FOUND: i32 = 3;

    pub(super) fn is_missing(code: Option<i32>) -> bool {
        matches!(code, Some(ERROR_FILE_NOT_FOUND | ERROR_PATH_NOT_FOUND))
    }

    /// File attributes, or `None` only when the path is confirmed missing. Any other failure,
    /// such as access denied, is returned as an error: treating it as missing would fail open.
    fn attributes(path: &Path) -> std::io::Result<Option<u32>> {
        let w = wide(path);
        // SAFETY: valid NUL-terminated path.
        let attrs = unsafe { GetFileAttributesW(w.as_ptr()) };
        if attrs != INVALID_FILE_ATTRIBUTES {
            return Ok(Some(attrs));
        }
        // Capture the error before any other call can overwrite it.
        let err = std::io::Error::last_os_error();
        if is_missing(err.raw_os_error()) {
            Ok(None)
        } else {
            Err(err)
        }
    }

    fn check(path: &Path, want_dir: bool) -> Result<(), UnsafePath> {
        let fail = |problem: String| {
            unsafe_path(
                path,
                problem,
                "remove it, or restrict it to your account and SYSTEM with inheritance disabled",
            )
        };
        let attrs = match attributes(path) {
            Ok(Some(a)) => a,
            Ok(None) => return Err(fail("it does not exist".into())),
            Err(e) => return Err(fail(format!("its attributes cannot be read ({e})"))),
        };
        if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err(fail(
                "it is a reparse point (symbolic link or junction)".into(),
            ));
        }
        let is_dir = attrs & FILE_ATTRIBUTE_DIRECTORY != 0;
        if is_dir != want_dir {
            return Err(fail(
                if want_dir {
                    "it is not a directory"
                } else {
                    "it is a directory"
                }
                .into(),
            ));
        }

        let user = UserSid::current().map_err(fail)?;
        let system = WellKnownSid::new("S-1-5-18").map_err(fail)?;
        let admins = WellKnownSid::new("S-1-5-32-544").map_err(fail)?;
        let w = wide(path);
        let mut owner: PSID = null_mut();
        let mut dacl: *mut ACL = null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: out-pointers are valid; sd is freed below.
        let rc = unsafe {
            GetNamedSecurityInfoW(
                w.as_ptr(),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                &mut owner,
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            )
        };
        if rc != ERROR_SUCCESS {
            return Err(fail(format!("its permissions cannot be read (error {rc})")));
        }
        let result = (|| {
            // SAFETY: owner, dacl and sd come from GetNamedSecurityInfoW and stay valid until LocalFree(sd).
            unsafe {
                // The directory must be owned by this user. Files may also be owned by the
                // Administrators group, which Windows makes the default owner of objects that
                // elevated administrators create (for example SQLite's WAL and SHM files), but
                // only when this user is a member; their DACL is still checked below.
                let owner_is_user = !owner.is_null() && EqualSid(owner, user.psid()) != 0;
                let owner_is_admins_member = !want_dir
                    && !owner.is_null()
                    && EqualSid(owner, admins.0) != 0
                    && admins.current_user_is_member();
                if !(owner_is_user || owner_is_admins_member) {
                    return Err("it is not owned by your account".to_string());
                }
                if dacl.is_null() {
                    return Err("it has no access control list, so everyone can access it".into());
                }
                if want_dir {
                    let mut control = 0u16;
                    let mut rev = 0u32;
                    if GetSecurityDescriptorControl(sd, &mut control, &mut rev) == 0
                        || control & SE_DACL_PROTECTED == 0
                    {
                        return Err("it inherits permissions from its parent".into());
                    }
                }
                let mut info = ACL_SIZE_INFORMATION {
                    AceCount: 0,
                    AclBytesInUse: 0,
                    AclBytesFree: 0,
                };
                if GetAclInformation(
                    dacl,
                    (&mut info as *mut ACL_SIZE_INFORMATION).cast::<c_void>(),
                    std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                    AclSizeInformation,
                ) == 0
                {
                    return Err("its access control list cannot be read".into());
                }
                // Only this user and SYSTEM may be granted access. This user needs an entry that
                // applies to the object itself, and in a directory also one that new files
                // inherit, so files SQLite creates later get the same private ACL.
                let mut user_has_access = false;
                let mut files_inherit_user_access = false;
                for i in 0..info.AceCount {
                    let mut ace: *mut c_void = null_mut();
                    if GetAce(dacl, i, &mut ace) == 0 {
                        return Err("an access control entry cannot be read".into());
                    }
                    let header = &*(ace as *const ACE_HEADER);
                    match header.AceType {
                        ACCESS_DENIED_ACE_TYPE => {}
                        ACCESS_ALLOWED_ACE_TYPE => {
                            let sid = (ace as *mut u8).add(ACCESS_ALLOWED_ACE_SID_OFFSET) as PSID;
                            if EqualSid(sid, user.psid()) != 0 {
                                if header.AceFlags & INHERIT_ONLY_ACE == 0 {
                                    user_has_access = true;
                                }
                                if header.AceFlags & OBJECT_INHERIT_ACE != 0 {
                                    files_inherit_user_access = true;
                                }
                            } else if EqualSid(sid, system.0) == 0 {
                                return Err("another account or group has access to it".into());
                            }
                        }
                        _ => {
                            return Err(
                                "it has an access control entry of an unsupported type".into()
                            );
                        }
                    }
                }
                if !user_has_access {
                    return Err("your account has no access to it".into());
                }
                if want_dir && !files_inherit_user_access {
                    return Err(
                        "files created in it would not inherit its private permissions".into(),
                    );
                }
                Ok(())
            }
        })();
        // SAFETY: sd was allocated by GetNamedSecurityInfoW.
        unsafe { LocalFree(sd.cast()) };
        result.map_err(fail)
    }

    pub fn verify_private_dir(dir: &Path) -> Result<(), UnsafePath> {
        check(dir, true)
    }

    pub fn ensure_private_dir(dir: &Path) -> Result<(), UnsafePath> {
        match attributes(dir) {
            Ok(Some(_)) => return check(dir, true),
            Ok(None) => {}
            Err(e) => {
                return Err(unsafe_path(
                    dir,
                    format!("its attributes cannot be read ({e})"),
                    "check that your account can access it",
                ));
            }
        }
        if let Some(parent) = dir.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent).map_err(|e| {
                unsafe_path(
                    parent,
                    format!("it could not be created ({e})"),
                    "create it yourself",
                )
            })?;
        }
        let fail = |problem: String| unsafe_path(dir, problem, "choose another --data-dir");
        let user = UserSid::current()
            .map_err(fail)?
            .to_string_sid()
            .map_err(fail)?;
        // Owned by the current user, with a protected DACL: full access for the current user
        // and SYSTEM only, inherited by children.
        let sddl = wide_str(&format!("O:{user}D:P(A;OICI;FA;;;{user})(A;OICI;FA;;;SY)"));
        let mut sd: PSECURITY_DESCRIPTOR = null_mut();
        // SAFETY: valid SDDL string; sd freed with LocalFree.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            )
        };
        if ok == 0 {
            return Err(fail("its security descriptor could not be built".into()));
        }
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let w = wide(dir);
        // SAFETY: valid path and security attributes.
        let created = unsafe { CreateDirectoryW(w.as_ptr(), &sa) };
        // SAFETY: allocated by ConvertStringSecurityDescriptorToSecurityDescriptorW.
        unsafe { LocalFree(sd.cast()) };
        if created == 0 {
            return Err(fail(format!(
                "it could not be created ({})",
                std::io::Error::last_os_error()
            )));
        }
        check(dir, true)
    }

    pub fn verify_private_file_if_present(path: &Path) -> Result<(), UnsafePath> {
        match attributes(path) {
            Ok(None) => Ok(()),
            Ok(Some(_)) => check(path, false),
            Err(e) => Err(unsafe_path(
                path,
                format!("its attributes cannot be read ({e})"),
                "check that your account can access it, or remove it",
            )),
        }
    }

    pub fn create_private_file_if_missing(path: &Path) -> Result<(), UnsafePath> {
        // New files inherit the protected DACL of the verified private directory.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(path)
        {
            Ok(_) => check(path, false),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => check(path, false),
            Err(e) => Err(unsafe_path(
                path,
                format!("it could not be created ({e})"),
                "check the directory",
            )),
        }
    }
}

#[cfg(all(test, windows))]
mod windows_tests {
    use super::imp::is_missing;

    #[test]
    fn only_not_found_errors_count_as_missing() {
        assert!(is_missing(Some(2))); // ERROR_FILE_NOT_FOUND
        assert!(is_missing(Some(3))); // ERROR_PATH_NOT_FOUND
        assert!(!is_missing(Some(5))); // ERROR_ACCESS_DENIED
        assert!(!is_missing(Some(32))); // ERROR_SHARING_VIOLATION
        assert!(!is_missing(None));
    }
}
