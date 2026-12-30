//! Single-instance workspace locking (`.desktop.lock`) and focus handoff (`.desktop.focus`).

use std::fmt;
use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use fs4::fs_std::FileExt as _;
use serde::{Deserialize, Serialize};
use subtle::ConstantTimeEq as _;
use tempfile::NamedTempFile;
use zeroize::Zeroizing;

use crate::HostError;

/// Lock file name placed inside `workspace.paths().data_dir()`.
pub const LOCK_FILE_NAME: &str = ".desktop.lock";

/// Focus handoff metadata file name placed inside `workspace.paths().data_dir()`.
pub const FOCUS_FILE_NAME: &str = ".desktop.focus";

/// Maximum permitted byte size of `.desktop.focus`.
pub const MAX_FOCUS_FILE_BYTES: u64 = 4096;

/// Minimum debounce window for incoming `/internal/focus` requests.
pub const FOCUS_DEBOUNCE_DURATION: Duration = Duration::from_secs(1);

/// Default number of attempts when a secondary instance reads `.desktop.focus`.
pub const FOCUS_READ_RETRIES: usize = 5;

/// Default delay between `.desktop.focus` read retries.
pub const FOCUS_READ_RETRY_DELAY: Duration = Duration::from_millis(150);

/// Connect, read, and write timeout for the synchronous localhost focus request.
pub const FOCUS_HTTP_TIMEOUT: Duration = Duration::from_secs(1);

/// Maximum number of bytes read from the primary instance's HTTP status response.
const MAX_FOCUS_RESPONSE_BYTES: usize = 512;

/// Platform-specific `O_NOFOLLOW` flag without `libc` or `unsafe`.
#[cfg(unix)]
const O_NOFOLLOW: i32 = {
    #[cfg(all(
        target_os = "linux",
        any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "powerpc",
            target_arch = "powerpc64",
        )
    ))]
    {
        0o100_000
    }
    #[cfg(all(
        target_os = "linux",
        not(any(
            target_arch = "aarch64",
            target_arch = "arm",
            target_arch = "powerpc",
            target_arch = "powerpc64",
        ))
    ))]
    {
        0o400_000
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
    ))]
    {
        0x0100
    }
};

/// Platform-specific `O_NONBLOCK` flag without `libc` or `unsafe`.
#[cfg(unix)]
const O_NONBLOCK: i32 = {
    #[cfg(target_os = "linux")]
    {
        0o4_000
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
    ))]
    {
        0x0004
    }
};

/// Metadata written by the primary instance to `<data_dir>/.desktop.focus`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FocusRecord {
    /// Bound localhost TCP port of the primary instance.
    pub port: u16,
    /// Process identifier of the primary instance.
    pub pid: u32,
    /// 256-bit (64-hex) token required by `POST /internal/focus`.
    pub focus_token: String,
}

impl fmt::Debug for FocusRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FocusRecord")
            .field("port", &self.port)
            .field("pid", &self.pid)
            .field("focus_token", &"[REDACTED]")
            .finish()
    }
}

/// Generates a cryptographically secure 256-bit token encoded as 64 lowercase hex characters.
pub fn generate_hex_token_256() -> Result<String, HostError> {
    let mut bytes = [0u8; 32];
    getrandom::fill(&mut bytes).map_err(|err| HostError::TokenGeneration(err.to_string()))?;
    Ok(hex::encode(bytes))
}

/// Returns `true` if `token` is a valid 64-character hexadecimal string (256 bits).
#[must_use]
pub fn is_valid_hex_token_256(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Result of attempting to acquire the single-instance workspace lock.
#[derive(Debug)]
pub enum InstanceAcquireResult {
    /// This process is the primary instance for the workspace.
    Primary(PrimaryInstanceGuard),
    /// Another process already holds the workspace lock.
    Secondary {
        /// Workspace `data_dir` containing `.desktop.focus`.
        data_dir: PathBuf,
    },
}

/// Entrypoint for acquiring the per-workspace single-instance lock.
#[derive(Debug)]
pub struct SingleInstanceLock;

impl SingleInstanceLock {
    /// Attempts to acquire an exclusive non-blocking lock on `<data_dir>/.desktop.lock`.
    pub fn try_acquire(data_dir: &Path) -> Result<InstanceAcquireResult, HostError> {
        std::fs::create_dir_all(data_dir)?;
        let lock_path = data_dir.join(LOCK_FILE_NAME);

        let file = open_nofollow_rw_create(&lock_path)?;
        let meta = file.metadata()?;
        if meta.file_type().is_symlink() {
            return Err(HostError::FocusFileSymlink);
        }
        if !meta.is_file() {
            return Err(HostError::InvalidFocusRecord(
                "lock path is not a regular file".to_owned(),
            ));
        }

        match file.try_lock_exclusive() {
            Ok(true) => Ok(InstanceAcquireResult::Primary(PrimaryInstanceGuard {
                lock_file: file,
                data_dir: data_dir.to_path_buf(),
                focus_file_written: false,
            })),
            Ok(false) => Ok(InstanceAcquireResult::Secondary {
                data_dir: data_dir.to_path_buf(),
            }),
            Err(err) if is_lock_contended(&err) => Ok(InstanceAcquireResult::Secondary {
                data_dir: data_dir.to_path_buf(),
            }),
            Err(err) => Err(HostError::Io(err)),
        }
    }
}

/// Guard holding the exclusive workspace lock and managing `.desktop.focus` lifecycle.
#[derive(Debug)]
pub struct PrimaryInstanceGuard {
    lock_file: File,
    data_dir: PathBuf,
    focus_file_written: bool,
}

impl PrimaryInstanceGuard {
    /// Returns the workspace `data_dir` guarded by this instance.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// Atomically writes `<data_dir>/.desktop.focus` with restricted permissions (`0600` on Unix,
    /// restricted DACL on Windows), overwriting any stale file left after `SIGKILL`.
    pub fn write_focus_record(&mut self, port: u16, focus_token: &str) -> Result<(), HostError> {
        validate_focus_fields(port, focus_token)?;

        let focus_path = self.data_dir.join(FOCUS_FILE_NAME);
        if let Ok(meta) = std::fs::symlink_metadata(&focus_path) {
            if meta.file_type().is_symlink() {
                return Err(HostError::FocusFileSymlink);
            }
        }

        let record = FocusRecord {
            port,
            pid: std::process::id(),
            focus_token: focus_token.to_owned(),
        };
        let payload = serde_json::to_vec(&record)?;

        let mut temp = NamedTempFile::new_in(&self.data_dir)?;
        restrict_file_permissions(temp.path())?;
        temp.write_all(&payload)?;
        temp.flush()?;
        temp.as_file().sync_all()?;

        temp.persist(&focus_path)
            .map_err(|err| HostError::Io(err.error))?;
        self.focus_file_written = true;
        Ok(())
    }
}

impl Drop for PrimaryInstanceGuard {
    fn drop(&mut self) {
        if self.focus_file_written {
            let _ = std::fs::remove_file(self.data_dir.join(FOCUS_FILE_NAME));
        }
        let _ = fs4::fs_std::FileExt::unlock(&self.lock_file);
    }
}

/// Reads and validates `<data_dir>/.desktop.focus`, retrying transient failures up to `attempts`.
pub fn read_focus_record_with_retry(
    data_dir: &Path,
    attempts: usize,
    delay: Duration,
) -> Result<FocusRecord, HostError> {
    let focus_path = data_dir.join(FOCUS_FILE_NAME);
    let total_attempts = attempts.max(1);
    let mut last_err = None;

    for attempt in 0..total_attempts {
        match read_focus_record_once(&focus_path) {
            Ok(record) => return Ok(record),
            Err(err @ (HostError::FocusFileSymlink | HostError::FocusFileTooLarge { .. })) => {
                return Err(err);
            }
            Err(err) => {
                last_err = Some(err);
                if attempt + 1 < total_attempts && !delay.is_zero() {
                    std::thread::sleep(delay);
                }
            }
        }
    }

    Err(last_err.unwrap_or(HostError::FocusFileUnreadable))
}

fn read_focus_record_once(focus_path: &Path) -> Result<FocusRecord, HostError> {
    let file = open_nofollow_readonly(focus_path)?;
    let meta = file.metadata()?;
    if meta.file_type().is_symlink() {
        return Err(HostError::FocusFileSymlink);
    }
    if !meta.is_file() {
        return Err(HostError::InvalidFocusRecord(
            "focus path is not a regular file".to_owned(),
        ));
    }
    if meta.len() > MAX_FOCUS_FILE_BYTES {
        return Err(HostError::FocusFileTooLarge {
            limit: MAX_FOCUS_FILE_BYTES,
        });
    }

    let mut bytes = Vec::new();
    file.take(MAX_FOCUS_FILE_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FOCUS_FILE_BYTES {
        return Err(HostError::FocusFileTooLarge {
            limit: MAX_FOCUS_FILE_BYTES,
        });
    }

    let record: FocusRecord = serde_json::from_slice(&bytes)?;
    validate_focus_fields(record.port, &record.focus_token)?;
    Ok(record)
}

/// Sends a synchronous HTTP/1.1 `POST /internal/focus` request to the primary instance on
/// `127.0.0.1:<record.port>`. Returns `Ok(true)` if the primary responds with `200`, `202`, or `204`.
pub fn send_focus_request(record: &FocusRecord) -> Result<bool, HostError> {
    validate_focus_fields(record.port, &record.focus_token)?;

    let addr = SocketAddr::from(([127, 0, 0, 1], record.port));
    let mut stream = TcpStream::connect_timeout(&addr, FOCUS_HTTP_TIMEOUT)
        .map_err(|err| HostError::FocusRequestFailed(err.to_string()))?;
    stream.set_read_timeout(Some(FOCUS_HTTP_TIMEOUT))?;
    stream.set_write_timeout(Some(FOCUS_HTTP_TIMEOUT))?;

    let body = serde_json::to_string(&serde_json::json!({
        "focus_token": record.focus_token,
    }))?;
    let request = format!(
        "POST /internal/focus HTTP/1.1\r\n\
         Host: 127.0.0.1:{port}\r\n\
         Content-Type: application/json\r\n\
         Content-Length: {len}\r\n\
         Connection: close\r\n\
         \r\n\
         {body}",
        port = record.port,
        len = body.len(),
    );

    stream
        .write_all(request.as_bytes())
        .map_err(|err| HostError::FocusRequestFailed(err.to_string()))?;
    stream
        .flush()
        .map_err(|err| HostError::FocusRequestFailed(err.to_string()))?;

    let mut line = Vec::new();
    let bytes_read = BufReader::new(stream.take(MAX_FOCUS_RESPONSE_BYTES as u64))
        .read_until(b'\n', &mut line)
        .map_err(|err| HostError::FocusRequestFailed(err.to_string()))?;
    if bytes_read == 0 {
        return Err(HostError::FocusRequestFailed(
            "empty or invalid HTTP response".to_owned(),
        ));
    }

    let status_line = std::str::from_utf8(&line)
        .map(str::trim_end)
        .map_err(|_| HostError::FocusRequestFailed("empty or invalid HTTP response".to_owned()))?;

    Ok(is_accepted_focus_status(status_line))
}

fn is_accepted_focus_status(status_line: &str) -> bool {
    let mut parts = status_line.split_whitespace();
    let Some(version) = parts.next() else {
        return false;
    };
    let Some(code) = parts.next() else {
        return false;
    };
    matches!(version, "HTTP/1.1" | "HTTP/1.0") && matches!(code, "200" | "202" | "204")
}

/// Outcome of validating and rate-limiting an incoming `/internal/focus` request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FocusGateOutcome {
    /// Provided token did not match the expected 256-bit focus token.
    InvalidToken,
    /// Token matched, but a previous focus trigger occurred within the debounce window.
    Debounced,
    /// Token matched and debounce window passed; the caller should focus the window.
    Triggered,
}

/// Constant-time token validator and debounce gate for `POST /internal/focus`.
pub struct FocusGate {
    expected_token: Zeroizing<String>,
    last_triggered: Mutex<Option<Instant>>,
    debounce: Duration,
}

impl fmt::Debug for FocusGate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FocusGate")
            .field("expected_token", &"[REDACTED]")
            .field("debounce", &self.debounce)
            .finish_non_exhaustive()
    }
}

impl FocusGate {
    /// Creates a new [`FocusGate`]. Enforces a minimum debounce window of [`FOCUS_DEBOUNCE_DURATION`].
    #[must_use]
    pub fn new(expected_token: Zeroizing<String>, debounce: Duration) -> Self {
        Self {
            expected_token,
            last_triggered: Mutex::new(None),
            debounce: debounce.max(FOCUS_DEBOUNCE_DURATION),
        }
    }

    /// Returns the effective debounce duration.
    #[must_use]
    pub fn debounce(&self) -> Duration {
        self.debounce
    }

    /// Verifies `provided_token` in constant time and applies the debounce window.
    #[must_use]
    pub fn verify_and_try_trigger(&self, provided_token: &str) -> FocusGateOutcome {
        self.verify_and_try_trigger_at(provided_token, Instant::now())
    }

    fn verify_and_try_trigger_at(&self, provided_token: &str, now: Instant) -> FocusGateOutcome {
        let expected = self.expected_token.as_bytes();
        if expected.is_empty() {
            return FocusGateOutcome::InvalidToken;
        }
        let provided = provided_token.as_bytes();
        if expected.len() != provided.len() || !bool::from(expected.ct_eq(provided)) {
            return FocusGateOutcome::InvalidToken;
        }

        let mut last_guard = self
            .last_triggered
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(last) = *last_guard {
            if now.saturating_duration_since(last) < self.debounce {
                return FocusGateOutcome::Debounced;
            }
        }

        *last_guard = Some(now);
        FocusGateOutcome::Triggered
    }
}

fn validate_focus_fields(port: u16, focus_token: &str) -> Result<(), HostError> {
    if port == 0 {
        return Err(HostError::InvalidFocusRecord(
            "focus port must be non-zero".to_owned(),
        ));
    }
    if !is_valid_hex_token_256(focus_token) {
        return Err(HostError::InvalidFocusRecord(
            "focus token must be 64 hex characters".to_owned(),
        ));
    }
    Ok(())
}

fn is_lock_contended(err: &std::io::Error) -> bool {
    err.kind() == ErrorKind::WouldBlock || err.kind() == fs4::lock_contended_error().kind()
}

fn open_nofollow_rw_create(path: &Path) -> Result<File, HostError> {
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(O_NOFOLLOW);
    }
    #[cfg(not(unix))]
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(HostError::FocusFileSymlink);
        }
    }

    opts.open(path).map_err(|err| map_nofollow_error(path, err))
}

fn open_nofollow_readonly(path: &Path) -> Result<File, HostError> {
    let mut opts = OpenOptions::new();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    }
    #[cfg(not(unix))]
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return Err(HostError::FocusFileSymlink);
        }
    }

    opts.open(path).map_err(|err| map_nofollow_error(path, err))
}

fn map_nofollow_error(path: &Path, err: std::io::Error) -> HostError {
    if is_eloop(&err) {
        return HostError::FocusFileSymlink;
    }
    if let Ok(meta) = std::fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() {
            return HostError::FocusFileSymlink;
        }
    }
    HostError::Io(err)
}

#[cfg(unix)]
fn is_eloop(err: &std::io::Error) -> bool {
    #[cfg(target_os = "linux")]
    const ELOOP: i32 = 40;
    #[cfg(any(
        target_os = "macos",
        target_os = "ios",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly",
    ))]
    const ELOOP: i32 = 62;

    err.raw_os_error() == Some(ELOOP)
}

#[cfg(not(unix))]
fn is_eloop(_err: &std::io::Error) -> bool {
    false
}

fn restrict_file_permissions(path: &Path) -> Result<(), HostError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    {
        ads_reveal::set_restricted_file_dacl(path)
            .map_err(|err| HostError::SecurityDescriptor(err.to_string()))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;
    use std::time::{Duration, Instant};

    use tempfile::tempdir;
    use zeroize::Zeroizing;

    use super::{
        FOCUS_DEBOUNCE_DURATION, FOCUS_FILE_NAME, FocusGate, FocusGateOutcome, FocusRecord,
        InstanceAcquireResult, MAX_FOCUS_FILE_BYTES, SingleInstanceLock, generate_hex_token_256,
        is_valid_hex_token_256, read_focus_record_with_retry, send_focus_request,
    };
    use crate::HostError;

    #[test]
    fn generated_token_is_64_hex_and_debug_masks_secret() {
        let token = generate_hex_token_256().expect("generate token");
        assert!(is_valid_hex_token_256(&token));

        let record = FocusRecord {
            port: 12345,
            pid: 42,
            focus_token: token.clone(),
        };
        let debug_out = format!("{record:?}");
        assert!(!debug_out.contains(&token));
        assert!(debug_out.contains("[REDACTED]"));
    }

    #[test]
    fn single_instance_lock_distinguishes_primary_and_secondary() {
        let dir = tempdir().expect("temp dir");

        let primary = match SingleInstanceLock::try_acquire(dir.path()).expect("primary acquire") {
            InstanceAcquireResult::Primary(guard) => guard,
            InstanceAcquireResult::Secondary { .. } => panic!("expected primary"),
        };

        let secondary = SingleInstanceLock::try_acquire(dir.path()).expect("secondary acquire");
        assert!(matches!(
            secondary,
            InstanceAcquireResult::Secondary { data_dir } if data_dir == dir.path()
        ));

        drop(primary);

        let reacquired = SingleInstanceLock::try_acquire(dir.path()).expect("reacquire");
        assert!(matches!(reacquired, InstanceAcquireResult::Primary(_)));
    }

    #[test]
    fn write_focus_record_overwrites_stale_file_sets_0600_and_cleans_up_on_drop() {
        let dir = tempdir().expect("temp dir");
        let focus_path = dir.path().join(FOCUS_FILE_NAME);
        fs::write(&focus_path, b"{\"stale\":true}").expect("write stale focus file");

        let token = generate_hex_token_256().expect("token");
        let mut guard = match SingleInstanceLock::try_acquire(dir.path()).expect("acquire") {
            InstanceAcquireResult::Primary(guard) => guard,
            InstanceAcquireResult::Secondary { .. } => panic!("expected primary"),
        };

        guard
            .write_focus_record(45678, &token)
            .expect("write focus record");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::metadata(&focus_path)
                .expect("focus metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }

        let read_back =
            read_focus_record_with_retry(dir.path(), 1, Duration::ZERO).expect("read focus record");
        assert_eq!(read_back.port, 45678);
        assert_eq!(read_back.pid, std::process::id());
        assert_eq!(read_back.focus_token, token);

        drop(guard);
        assert!(!focus_path.exists(), "focus file should be removed on drop");
    }

    #[cfg(unix)]
    #[test]
    fn nofollow_rejects_symlinks_for_lock_and_focus_files() {
        use std::os::unix::fs::symlink;

        use super::LOCK_FILE_NAME;

        let dir = tempdir().expect("temp dir");
        let target = dir.path().join("target.txt");
        fs::write(&target, b"dummy").expect("write target");

        let lock_link = dir.path().join(LOCK_FILE_NAME);
        symlink(&target, &lock_link).expect("symlink lock");
        let lock_err = SingleInstanceLock::try_acquire(dir.path()).expect_err("reject lock link");
        assert!(matches!(lock_err, HostError::FocusFileSymlink));
        fs::remove_file(&lock_link).expect("remove lock link");

        let focus_link = dir.path().join(FOCUS_FILE_NAME);
        symlink(&target, &focus_link).expect("symlink focus");
        let read_err = read_focus_record_with_retry(dir.path(), 1, Duration::ZERO)
            .expect_err("reject focus link on read");
        assert!(matches!(read_err, HostError::FocusFileSymlink));

        let mut guard = match SingleInstanceLock::try_acquire(dir.path()).expect("acquire") {
            InstanceAcquireResult::Primary(guard) => guard,
            InstanceAcquireResult::Secondary { .. } => panic!("expected primary"),
        };
        let token = generate_hex_token_256().expect("token");
        let write_err = guard
            .write_focus_record(1234, &token)
            .expect_err("reject focus link on write");
        assert!(matches!(write_err, HostError::FocusFileSymlink));
    }

    #[test]
    fn read_focus_record_enforces_max_size_cap() {
        let dir = tempdir().expect("temp dir");
        let focus_path = dir.path().join(FOCUS_FILE_NAME);
        let oversized = vec![b' '; usize::try_from(MAX_FOCUS_FILE_BYTES + 1).expect("fits usize")];
        fs::write(&focus_path, oversized).expect("write oversized file");

        let err = read_focus_record_with_retry(dir.path(), 1, Duration::ZERO)
            .expect_err("reject oversized");
        assert!(matches!(
            err,
            HostError::FocusFileTooLarge {
                limit: MAX_FOCUS_FILE_BYTES
            }
        ));
    }

    #[test]
    fn focus_gate_checks_constant_time_token_and_debounce() {
        let token = generate_hex_token_256().expect("token");
        let gate = FocusGate::new(Zeroizing::new(token.clone()), Duration::from_millis(10));
        assert_eq!(gate.debounce(), FOCUS_DEBOUNCE_DURATION);

        let gate_debug = format!("{gate:?}");
        assert!(!gate_debug.contains(&token));
        assert!(gate_debug.contains("[REDACTED]"));

        let t0 = Instant::now();
        assert_eq!(
            gate.verify_and_try_trigger_at("wrong-token", t0),
            FocusGateOutcome::InvalidToken
        );
        assert_eq!(
            gate.verify_and_try_trigger_at(&token, t0),
            FocusGateOutcome::Triggered
        );
        assert_eq!(
            gate.verify_and_try_trigger_at(&token, t0 + Duration::from_millis(500)),
            FocusGateOutcome::Debounced
        );
        assert_eq!(
            gate.verify_and_try_trigger_at(&token, t0 + FOCUS_DEBOUNCE_DURATION),
            FocusGateOutcome::Triggered
        );
    }

    #[test]
    fn send_focus_request_posts_valid_http_request_to_mock_listener() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        let port = listener.local_addr().expect("local addr").port();
        let token = generate_hex_token_256().expect("token");
        let expected_token = token.clone();

        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 1024];
            let n = stream.read(&mut buf).expect("read request");
            let req = String::from_utf8_lossy(&buf[..n]).into_owned();
            assert!(req.starts_with("POST /internal/focus HTTP/1.1\r\n"));
            assert!(req.contains(&format!("Host: 127.0.0.1:{port}\r\n")));
            assert!(req.contains(&format!("\"focus_token\":\"{expected_token}\"")));
            stream
                .write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n")
                .expect("write response");
        });

        let record = FocusRecord {
            port,
            pid: std::process::id(),
            focus_token: token,
        };
        let accepted = send_focus_request(&record).expect("send focus request");
        assert!(accepted);
        server.join().expect("server thread");
    }

    #[test]
    fn focus_gate_rejects_empty_expected_token() {
        let gate = FocusGate::new(Zeroizing::new(String::new()), FOCUS_DEBOUNCE_DURATION);
        assert_eq!(
            gate.verify_and_try_trigger_at("", Instant::now()),
            FocusGateOutcome::InvalidToken
        );
    }

    #[test]
    fn send_focus_request_returns_on_status_line_without_waiting_for_eof_or_utf8_body() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock listener");
        let port = listener.local_addr().expect("local addr").port();
        let token = generate_hex_token_256().expect("token");

        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            // Send status line + headers + non-UTF-8 body, and keep the socket open
            // until the client finishes (proving client did not block until 1s timeout).
            let mut resp = b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n".to_vec();
            resp.extend_from_slice(&[0xff, 0xfe, 0xfd, 0xfc]);
            stream.write_all(&resp).expect("write response");
            stream.flush().expect("flush");
            let _ = done_rx.recv_timeout(Duration::from_secs(2));
        });

        let record = FocusRecord {
            port,
            pid: std::process::id(),
            focus_token: token,
        };
        let started = Instant::now();
        let accepted = send_focus_request(&record).expect("send focus request");
        let elapsed = started.elapsed();
        let _ = done_tx.send(());
        server.join().expect("server thread");

        assert!(accepted);
        assert!(
            elapsed < Duration::from_millis(500),
            "expected prompt return on status line, took {elapsed:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn read_focus_record_does_not_block_on_fifo() {
        let dir = tempdir().expect("temp dir");
        let fifo_path = dir.path().join(FOCUS_FILE_NAME);
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("spawn mkfifo");
        assert!(status.success(), "mkfifo failed");

        let started = Instant::now();
        let err = read_focus_record_with_retry(dir.path(), 1, Duration::ZERO)
            .expect_err("FIFO must be rejected as non-regular file");
        assert!(matches!(err, HostError::InvalidFocusRecord(_)));
        assert!(
            started.elapsed() < Duration::from_millis(500),
            "O_NONBLOCK must prevent blocking on FIFO"
        );
    }
}
