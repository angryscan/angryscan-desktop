//! Workspace mode resolution and startup scan reconciliation.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use ads_config::{WorkspaceMode, WorkspaceStore};

use crate::HostError;

/// Marker file placed next to the executable to enable portable mode automatically.
pub const PORTABLE_MARKER_FILE: &str = "portable.marker";

/// Environment variable overriding the workspace root directory.
pub const ENV_ADS_WORKSPACE: &str = "ADS_WORKSPACE";

/// CLI/launch arguments relevant to workspace resolution.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorkspaceResolveArgs {
    /// Explicit workspace root passed via `--workspace <path>`.
    pub workspace: Option<PathBuf>,
    /// Explicit portable flag passed via `--portable`.
    pub portable: bool,
}

/// Resolves the [`WorkspaceMode`] using strict precedence:
/// 1. `args.workspace` (if present and non-empty) -> `Portable { root }`
/// 2. `env_workspace` (`ADS_WORKSPACE`, if present and non-empty) -> `Portable { root }`
/// 3. `args.portable` or `<exe_dir>/portable.marker` -> `Portable { root: exe_dir.join("data") }`
///    (never falls back to CWD `./data`; returns [`HostError::PortableExeDirUnavailable`] if `exe_dir` is `None`)
/// 4. Otherwise -> [`WorkspaceMode::resolve_installed`]
pub fn resolve_workspace_mode(
    args: &WorkspaceResolveArgs,
    env_workspace: Option<&OsStr>,
    exe_dir: Option<&Path>,
) -> Result<WorkspaceMode, HostError> {
    if let Some(root) = args
        .workspace
        .as_ref()
        .filter(|path| !path.as_os_str().is_empty())
    {
        return Ok(WorkspaceMode::Portable { root: root.clone() });
    }

    if let Some(env_root) = env_workspace.filter(|value| !value.is_empty()) {
        return Ok(WorkspaceMode::Portable {
            root: PathBuf::from(env_root),
        });
    }

    let marker_present = exe_dir.is_some_and(|dir| dir.join(PORTABLE_MARKER_FILE).exists());
    if args.portable || marker_present {
        let Some(dir) = exe_dir else {
            return Err(HostError::PortableExeDirUnavailable);
        };
        return Ok(WorkspaceMode::Portable {
            root: dir.join("data"),
        });
    }

    Ok(WorkspaceMode::resolve_installed()?)
}

/// Convenience wrapper reading `ADS_WORKSPACE` and the current executable's directory
/// from the process environment.
pub fn resolve_workspace_mode_from_env(
    args: &WorkspaceResolveArgs,
) -> Result<WorkspaceMode, HostError> {
    let env_workspace = std::env::var_os(ENV_ADS_WORKSPACE);
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|path| path.parent().map(Path::to_path_buf));

    resolve_workspace_mode(args, env_workspace.as_deref(), exe_dir.as_deref())
}

/// Returns the resolved `data_dir` for the given [`WorkspaceMode`].
#[must_use]
pub fn workspace_data_dir(mode: &WorkspaceMode) -> PathBuf {
    WorkspaceStore::from_mode(mode.clone())
        .paths()
        .data_dir()
        .to_path_buf()
}

/// Reconciles interrupted scans in the given workspace on startup.
pub fn reconcile_workspace_scans(store: &WorkspaceStore) -> Result<usize, HostError> {
    Ok(ads_app::reconcile_interrupted_scans(store)?)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::fs;
    use std::path::PathBuf;

    use ads_config::{WorkspaceMode, WorkspaceStore};
    use tempfile::tempdir;

    use super::{
        PORTABLE_MARKER_FILE, WorkspaceResolveArgs, reconcile_workspace_scans,
        resolve_workspace_mode,
    };
    use crate::HostError;

    #[test]
    fn cli_workspace_has_highest_priority() {
        let exe_dir = tempdir().expect("temp exe dir");
        fs::write(exe_dir.path().join(PORTABLE_MARKER_FILE), b"").expect("write marker");

        let cli_root = PathBuf::from("/tmp/cli-workspace-root");
        let args = WorkspaceResolveArgs {
            workspace: Some(cli_root.clone()),
            portable: true,
        };

        let mode = resolve_workspace_mode(
            &args,
            Some(OsStr::new("/tmp/env-workspace-root")),
            Some(exe_dir.path()),
        )
        .expect("resolve mode");

        assert_eq!(mode, WorkspaceMode::Portable { root: cli_root });
    }

    #[test]
    fn env_workspace_beats_portable_flag_and_marker() {
        let exe_dir = tempdir().expect("temp exe dir");
        fs::write(exe_dir.path().join(PORTABLE_MARKER_FILE), b"").expect("write marker");

        let args = WorkspaceResolveArgs {
            workspace: Some(PathBuf::new()), // empty CLI arg must be ignored
            portable: true,
        };

        let mode = resolve_workspace_mode(
            &args,
            Some(OsStr::new("/tmp/env-workspace-root")),
            Some(exe_dir.path()),
        )
        .expect("resolve mode");

        assert_eq!(
            mode,
            WorkspaceMode::Portable {
                root: PathBuf::from("/tmp/env-workspace-root"),
            }
        );
    }

    #[test]
    fn portable_marker_uses_exe_dir_data_never_cwd() {
        let exe_dir = tempdir().expect("temp exe dir");
        fs::write(exe_dir.path().join(PORTABLE_MARKER_FILE), b"").expect("write marker");

        let args = WorkspaceResolveArgs::default();
        let mode = resolve_workspace_mode(&args, Some(OsStr::new("")), Some(exe_dir.path()))
            .expect("resolve mode");

        assert_eq!(
            mode,
            WorkspaceMode::Portable {
                root: exe_dir.path().join("data"),
            }
        );
    }

    #[test]
    fn portable_flag_uses_exe_dir_data_without_marker() {
        let exe_dir = tempdir().expect("temp exe dir");
        let args = WorkspaceResolveArgs {
            workspace: None,
            portable: true,
        };

        let mode = resolve_workspace_mode(&args, None, Some(exe_dir.path())).expect("resolve mode");

        assert_eq!(
            mode,
            WorkspaceMode::Portable {
                root: exe_dir.path().join("data"),
            }
        );
    }

    #[test]
    fn portable_flag_without_exe_dir_errors_instead_of_using_cwd() {
        let args = WorkspaceResolveArgs {
            workspace: None,
            portable: true,
        };

        let err = resolve_workspace_mode(&args, None, None).expect_err("expected error");
        assert!(matches!(err, HostError::PortableExeDirUnavailable));
    }

    #[test]
    fn defaults_to_installed_mode_when_no_overrides_or_marker() {
        let exe_dir = tempdir().expect("temp exe dir");
        let args = WorkspaceResolveArgs::default();

        let mode = resolve_workspace_mode(&args, None, Some(exe_dir.path())).expect("resolve mode");
        assert!(matches!(mode, WorkspaceMode::Installed { .. }));
    }

    #[test]
    fn reconcile_workspace_scans_succeeds_on_empty_workspace() {
        let root = tempdir().expect("temp workspace");
        let store = WorkspaceStore::from_mode(WorkspaceMode::Portable {
            root: root.path().to_path_buf(),
        });
        store.init_dirs().expect("init workspace dirs");

        let reconciled = reconcile_workspace_scans(&store).expect("reconcile");
        assert_eq!(reconciled, 0);
    }
}
