//! Protected local filesystem browser backing `GET /api/v1/fs/list`.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::HostError;
use crate::dto::{FsEntryDto, FsListResponseDto};

/// Maximum number of visible entries returned per directory listing.
pub const FS_LIST_MAX_ENTRIES: usize = 1000;

/// Maximum wall-clock duration permitted for a single directory listing.
pub const FS_LIST_TIMEOUT: Duration = Duration::from_secs(5);

/// Lists a local directory with strict path validation, symlink non-dereferencing,
/// bounded entry count ([`FS_LIST_MAX_ENTRIES`]), and a wall-clock timeout ([`FS_LIST_TIMEOUT`]).
pub async fn list_directory(
    path: Option<String>,
    show_hidden: bool,
) -> Result<FsListResponseDto, HostError> {
    let join_handle =
        tokio::task::spawn_blocking(move || list_directory_blocking(path.as_deref(), show_hidden));

    match tokio::time::timeout(FS_LIST_TIMEOUT, join_handle).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(HostError::Io(std::io::Error::other(
            "directory listing task failed",
        ))),
        Err(_) => Err(HostError::Timeout("directory listing timed out".to_owned())),
    }
}

/// Validates a user-supplied directory path BEFORE any filesystem access.
///
/// Rejects NUL bytes, Windows UNC/device paths (`\\...` and `//...`) on all platforms,
/// and any non-absolute (relative) path.
pub fn validate_requested_path(raw: &str) -> Result<PathBuf, HostError> {
    if raw.contains('\0') {
        return Err(HostError::InvalidInput(
            "path must not contain NUL bytes".to_owned(),
        ));
    }
    if matches!(raw.as_bytes(), [b'\\' | b'/', b'\\' | b'/', ..]) {
        return Err(HostError::InvalidInput(
            "UNC and device paths are not permitted".to_owned(),
        ));
    }

    let path = Path::new(raw);
    if !path.is_absolute() {
        return Err(HostError::InvalidInput(
            "relative paths are not permitted".to_owned(),
        ));
    }

    Ok(path.to_path_buf())
}

fn list_directory_blocking(
    path: Option<&str>,
    show_hidden: bool,
) -> Result<FsListResponseDto, HostError> {
    let dir_path = match path {
        Some(raw) if !raw.is_empty() => validate_requested_path(raw)?,
        _ => default_start_dir()?,
    };

    let dir_meta = match std::fs::metadata(&dir_path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(HostError::NotFound("directory not found".to_owned()));
        }
        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
            return Err(HostError::PermissionDenied(
                "permission denied reading directory".to_owned(),
            ));
        }
        Err(err) => return Err(HostError::Io(err)),
    };

    if !dir_meta.is_dir() {
        return Err(HostError::InvalidInput(
            "requested path is not a directory".to_owned(),
        ));
    }

    let read_dir = match std::fs::read_dir(&dir_path) {
        Ok(iter) => iter,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(HostError::NotFound("directory not found".to_owned()));
        }
        Err(err) if err.kind() == ErrorKind::PermissionDenied => {
            return Err(HostError::PermissionDenied(
                "permission denied reading directory".to_owned(),
            ));
        }
        Err(err) => return Err(HostError::Io(err)),
    };

    let mut entries = Vec::new();
    let mut truncated = false;

    for entry_res in read_dir {
        let Ok(entry) = entry_res else {
            continue;
        };

        let entry_path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&entry_path) else {
            continue;
        };

        let name = entry.file_name().to_string_lossy().into_owned();
        let is_symlink = meta.file_type().is_symlink();
        let is_dir = !is_symlink && meta.is_dir();
        let size_bytes = (!is_symlink && meta.is_file()).then_some(meta.len());
        let is_hidden = is_entry_hidden(&name, &meta);

        if !show_hidden && is_hidden {
            continue;
        }

        if entries.len() >= FS_LIST_MAX_ENTRIES {
            truncated = true;
            break;
        }

        entries.push(FsEntryDto {
            name,
            path: entry_path.to_string_lossy().into_owned(),
            is_dir,
            is_symlink,
            is_hidden,
            size_bytes,
        });
    }

    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });

    let parent = dir_path
        .parent()
        .map(|parent_path| parent_path.to_string_lossy().into_owned());
    let roots = enumerate_roots();

    Ok(FsListResponseDto {
        path: dir_path.to_string_lossy().into_owned(),
        parent,
        entries,
        truncated,
        roots,
    })
}

#[cfg(unix)]
fn is_entry_hidden(name: &str, _meta: &std::fs::Metadata) -> bool {
    name.starts_with('.')
}

#[cfg(windows)]
fn is_entry_hidden(name: &str, meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
    (meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN) != 0 || name.starts_with('.')
}

#[cfg(not(any(unix, windows)))]
fn is_entry_hidden(name: &str, _meta: &std::fs::Metadata) -> bool {
    name.starts_with('.')
}

#[cfg(unix)]
#[allow(clippy::unnecessary_wraps)]
fn default_start_dir() -> Result<PathBuf, HostError> {
    if let Some(home) = std::env::var_os("HOME") {
        let candidate = PathBuf::from(home);
        if candidate.is_absolute() && candidate.is_dir() {
            return Ok(candidate);
        }
    }
    Ok(PathBuf::from("/"))
}

#[cfg(windows)]
fn default_start_dir() -> Result<PathBuf, HostError> {
    if let Some(profile) = std::env::var_os("USERPROFILE") {
        let candidate = PathBuf::from(profile);
        if candidate.is_absolute() && candidate.is_dir() {
            return Ok(candidate);
        }
    }
    for letter in b'A'..=b'Z' {
        let drive = PathBuf::from(format!("{}:\\", letter as char));
        if drive.exists() {
            return Ok(drive);
        }
    }
    Err(HostError::NotFound(
        "no accessible filesystem root found".to_owned(),
    ))
}

#[cfg(not(any(unix, windows)))]
fn default_start_dir() -> Result<PathBuf, HostError> {
    Ok(PathBuf::from("/"))
}

#[cfg(unix)]
fn enumerate_roots() -> Vec<String> {
    let mut roots = vec!["/".to_owned()];
    if let Some(home) = std::env::var_os("HOME") {
        let candidate = PathBuf::from(home);
        if candidate.is_absolute() && candidate.is_dir() {
            let home_str = candidate.to_string_lossy().into_owned();
            if home_str != "/" {
                roots.push(home_str);
            }
        }
    }
    roots
}

#[cfg(windows)]
fn enumerate_roots() -> Vec<String> {
    let mut roots = Vec::new();
    for letter in b'A'..=b'Z' {
        let drive = format!("{}:\\", letter as char);
        if Path::new(&drive).exists() {
            roots.push(drive);
        }
    }
    roots
}

#[cfg(not(any(unix, windows)))]
fn enumerate_roots() -> Vec<String> {
    vec!["/".to_owned()]
}

#[cfg(test)]
mod tests {
    use std::fs;

    use tempfile::tempdir;

    use super::{FS_LIST_MAX_ENTRIES, list_directory, validate_requested_path};
    use crate::HostError;

    #[test]
    fn rejects_nul_unc_device_and_relative_paths() {
        let bad_paths = [
            "relative/path",
            "./local",
            "../parent",
            "file.txt",
            "/tmp/bad\0path",
            r"\\server\share",
            r"\\.\PhysicalDrive0",
            r"\\?\C:\Windows",
            "//server/share",
            "//./PhysicalDrive0",
            "//?/C:/Windows",
            r"\/server\share",
            r"/\server\share",
            r"/\.\PhysicalDrive0",
        ];

        for bad in bad_paths {
            let err = validate_requested_path(bad).unwrap_err();
            assert!(
                matches!(err, HostError::InvalidInput(_)),
                "expected InvalidInput for {bad:?}, got {err:?}"
            );
        }
    }

    #[tokio::test]
    async fn lists_directory_with_sorting_hidden_filter_and_non_dereferenced_symlinks() {
        let dir = tempdir().expect("temp dir");
        fs::create_dir(dir.path().join("beta_dir")).expect("create beta_dir");
        fs::create_dir(dir.path().join("Alpha_dir")).expect("create Alpha_dir");
        fs::write(dir.path().join("zeta.txt"), b"12345").expect("write zeta");
        fs::write(dir.path().join("apple.txt"), b"12").expect("write apple");
        fs::write(dir.path().join(".secret"), b"hidden").expect("write hidden");

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            symlink(dir.path().join("beta_dir"), dir.path().join("link_to_dir"))
                .expect("symlink dir");
            symlink(dir.path().join("zeta.txt"), dir.path().join("link_to_file"))
                .expect("symlink file");
        }

        let res = list_directory(Some(dir.path().to_string_lossy().into_owned()), false)
            .await
            .expect("list without hidden");

        assert!(!res.truncated);
        assert_ne!(res.roots.len(), 0);
        assert!(!res.entries.iter().any(|e| e.name == ".secret"));

        // Directories first, case-insensitive alphabetical.
        assert_eq!(res.entries[0].name, "Alpha_dir");
        assert!(res.entries[0].is_dir);
        assert_eq!(res.entries[0].size_bytes, None);

        assert_eq!(res.entries[1].name, "beta_dir");
        assert!(res.entries[1].is_dir);

        let apple = res
            .entries
            .iter()
            .find(|e| e.name == "apple.txt")
            .expect("apple.txt");
        assert!(!apple.is_dir);
        assert!(!apple.is_symlink);
        assert_eq!(apple.size_bytes, Some(2));

        #[cfg(unix)]
        {
            let link_dir = res
                .entries
                .iter()
                .find(|e| e.name == "link_to_dir")
                .expect("link_to_dir");
            assert!(link_dir.is_symlink);
            assert!(!link_dir.is_dir);
            assert_eq!(link_dir.size_bytes, None);

            let link_file = res
                .entries
                .iter()
                .find(|e| e.name == "link_to_file")
                .expect("link_to_file");
            assert!(link_file.is_symlink);
            assert!(!link_file.is_dir);
            assert_eq!(link_file.size_bytes, None);
        }

        let res_hidden = list_directory(Some(dir.path().to_string_lossy().into_owned()), true)
            .await
            .expect("list with hidden");
        let secret = res_hidden
            .entries
            .iter()
            .find(|e| e.name == ".secret")
            .expect(".secret visible");
        assert!(secret.is_hidden);
    }

    #[tokio::test]
    async fn enforces_entry_cap_and_sets_truncated() {
        let dir = tempdir().expect("temp dir");
        for idx in 0..(FS_LIST_MAX_ENTRIES + 25) {
            fs::write(dir.path().join(format!("file_{idx:04}.txt")), b"")
                .expect("create test file");
        }

        let res = list_directory(Some(dir.path().to_string_lossy().into_owned()), false)
            .await
            .expect("list capped dir");

        assert!(res.truncated);
        assert_eq!(res.entries.len(), FS_LIST_MAX_ENTRIES);
    }

    #[tokio::test]
    async fn returns_not_found_and_invalid_input_for_file() {
        let dir = tempdir().expect("temp dir");
        let missing = dir.path().join("does_not_exist");
        let err = list_directory(Some(missing.to_string_lossy().into_owned()), false)
            .await
            .expect_err("missing dir");
        assert!(matches!(err, HostError::NotFound(_)));

        let regular_file = dir.path().join("plain.txt");
        fs::write(&regular_file, b"hi").expect("write file");
        let err = list_directory(Some(regular_file.to_string_lossy().into_owned()), false)
            .await
            .expect_err("file is not dir");
        assert!(matches!(err, HostError::InvalidInput(_)));
    }
}
