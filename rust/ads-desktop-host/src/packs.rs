//! Safe `.adspack` listing, two-step signature-verified import, and deletion.

use std::io::{ErrorKind, Write};
use std::path::{Component, Path};
use std::sync::{Arc, Mutex, PoisonError};

use ads_app::{PackDiscoveryOrigin, Workspace};
use ads_pack::{Pack, PackError, PackLoadLimits, compute_pack_key_id, parse_pubkey_hex};
use tempfile::NamedTempFile;

use crate::HostError;
use crate::dto::{PackDeleteResponseDto, PackImportResponseDto, PackInfoDto, PackOriginDto};

/// Maximum permitted `.adspack` import payload size (`64 KiB` header + `64 B` signature + `16 MiB` payload).
pub const MAX_PACK_IMPORT_BYTES: usize = 16_842_816;

/// Maximum length for each sanitized filename segment (`pack_id` and `version`) so
/// `{pack_id}-{version}.adspack` stays well below `NAME_MAX` (255 bytes).
const MAX_PACK_SEGMENT_LEN: usize = 80;

/// Lists detector packs discovered by the workspace, annotating each with its wire origin
/// and whether it can be deleted from the workspace `packs/` directory.
#[must_use]
pub fn list_workspace_packs(workspace: &Workspace, locale: Option<&str>) -> Vec<PackInfoDto> {
    let plan_state = workspace.plan_state();
    let Some(origin) = PackOriginDto::from_discovery_origin(plan_state.origin) else {
        return Vec::new();
    };
    let workspace_packs_dir = workspace.paths().packs_dir();

    workspace
        .list_packs(locale)
        .into_iter()
        .map(|pack| {
            let file_name = pack
                .file_path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let deletable = plan_state.origin == PackDiscoveryOrigin::Workspace
                && pack.file_path.parent() == Some(workspace_packs_dir.as_path())
                && has_adspack_extension(&file_name);

            PackInfoDto {
                pack_id: pack.pack_id,
                version: pack.version,
                key_id_hex: pack.key_id_hex,
                display_name: pack.display_name,
                description: pack.description,
                publisher: pack.publisher,
                file_name,
                size_bytes: pack.size_bytes,
                trusted: pack.trusted,
                detector_count: u32::try_from(pack.detector_count).unwrap_or(u32::MAX),
                origin,
                deletable,
            }
        })
        .collect()
}

/// Validates and atomically imports an `.adspack` bundle into the workspace `packs/` directory.
///
/// Signature verification against the workspace trust store (plus an optional `trust_pubkey_hex`
/// supplied via `X-ADS-Trust-Pubkey`) happens strictly BEFORE any disk write.
pub async fn import_pack(
    workspace: Arc<Workspace>,
    packs_lock: Arc<Mutex<()>>,
    bytes: Vec<u8>,
    trust_pubkey_hex: Option<String>,
    locale: Option<String>,
) -> Result<PackImportResponseDto, HostError> {
    if bytes.is_empty() {
        return Err(HostError::InvalidInput("pack payload is empty".to_owned()));
    }
    if bytes.len() > MAX_PACK_IMPORT_BYTES {
        return Err(HostError::PayloadTooLarge {
            limit: MAX_PACK_IMPORT_BYTES,
        });
    }

    tokio::task::spawn_blocking(move || {
        import_pack_blocking(
            &workspace,
            &packs_lock,
            &bytes,
            trust_pubkey_hex.as_deref(),
            locale.as_deref(),
        )
    })
    .await
    .map_err(|_| HostError::Io(std::io::Error::other("pack import task failed")))?
}

fn import_pack_blocking(
    workspace: &Workspace,
    packs_lock: &Mutex<()>,
    bytes: &[u8],
    trust_pubkey_hex: Option<&str>,
    locale: Option<&str>,
) -> Result<PackImportResponseDto, HostError> {
    let _guard = packs_lock.lock().unwrap_or_else(PoisonError::into_inner);

    let origin = workspace.plan_state().origin;
    if matches!(
        origin,
        PackDiscoveryOrigin::EnvVar | PackDiscoveryOrigin::Explicit
    ) {
        return Err(HostError::Conflict(
            "packs are managed externally via env/explicit configuration".to_owned(),
        ));
    }

    let mut trust_cfg = workspace.store().load_or_default_trust()?;
    let mut trust_store = trust_cfg.to_trust_store()?;

    let parsed_trust = if let Some(raw_hex) = trust_pubkey_hex {
        let trimmed = raw_hex.trim();
        let pubkey_bytes = parse_pubkey_hex(trimmed).map_err(|err| {
            HostError::InvalidInput(ads_app::sanitize_error_or_detail_text(&err.to_string()))
        })?;
        let normalized_hex = hex::encode(pubkey_bytes);
        let expected_key_id = compute_pack_key_id(&pubkey_bytes);
        trust_store.add_pubkey(&pubkey_bytes).map_err(|err| {
            HostError::InvalidInput(ads_app::sanitize_error_or_detail_text(&err.to_string()))
        })?;
        Some((normalized_hex, expected_key_id))
    } else {
        None
    };

    // Verify signature and structure strictly before any write to disk.
    let verified_pack = match Pack::from_bytes(bytes, &trust_store, &PackLoadLimits::default()) {
        Ok(pack) => pack,
        Err(PackError::UnknownSigningKey(key_id)) => {
            return Err(HostError::PackUntrustedKey {
                key_id_hex: hex::encode(key_id),
            });
        }
        Err(err) => {
            return Err(HostError::InvalidInput(
                ads_app::sanitize_error_or_detail_text(&err.to_string()),
            ));
        }
    };

    let original_trust_cfg = trust_cfg.clone();
    let trust_to_add = if let Some((normalized_hex, expected_key_id)) = parsed_trust {
        if expected_key_id != *verified_pack.key_id() {
            return Err(HostError::InvalidInput(
                "provided trust public key does not match pack signing key".to_owned(),
            ));
        }

        let already_present = trust_cfg
            .trusted_pubkeys
            .iter()
            .any(|existing| existing.trim().eq_ignore_ascii_case(&normalized_hex));
        (!already_present).then_some(normalized_hex)
    } else {
        None
    };

    let file_name = build_safe_pack_file_name(
        verified_pack.pack_id(),
        &verified_pack.pack_version().to_string(),
    )?;
    validate_pack_file_name(&file_name)?;

    let packs_dir = workspace.paths().packs_dir();
    std::fs::create_dir_all(&packs_dir)?;
    let target_path = packs_dir.join(&file_name);
    let (existing_backup, temp) = prepare_backup_and_temp_pack(&packs_dir, &target_path, bytes)?;

    let mut trust_added = false;
    if let Some(normalized_hex) = trust_to_add {
        trust_cfg.trusted_pubkeys.push(normalized_hex);
        workspace.store().save_trust(&trust_cfg)?;
        trust_added = true;
    }

    if let Err(err) = temp.persist(&target_path) {
        if trust_added {
            let _ = workspace.store().save_trust(&original_trust_cfg);
        }
        return Err(HostError::Io(err.error));
    }

    if let Err(err) = workspace.reload_packs() {
        rollback_pack_file(&packs_dir, &target_path, existing_backup.as_deref());
        if trust_added {
            let _ = workspace.store().save_trust(&original_trust_cfg);
        }
        let _ = workspace.reload_packs();
        return Err(HostError::from(err));
    }

    let listed = list_workspace_packs(workspace, locale);
    let imported = listed
        .into_iter()
        .find(|item| item.file_name == file_name && item.origin == PackOriginDto::Workspace)
        .ok_or_else(|| {
            HostError::Io(std::io::Error::other(
                "imported pack was not found after reload",
            ))
        })?;

    Ok(PackImportResponseDto {
        imported,
        trust_added,
    })
}

/// Deletes an `.adspack` file from the workspace `packs/` directory without modifying `trust.toml`.
pub async fn delete_pack(
    workspace: Arc<Workspace>,
    packs_lock: Arc<Mutex<()>>,
    file_name: String,
) -> Result<PackDeleteResponseDto, HostError> {
    tokio::task::spawn_blocking(move || delete_pack_blocking(&workspace, &packs_lock, &file_name))
        .await
        .map_err(|_| HostError::Io(std::io::Error::other("pack delete task failed")))?
}

fn delete_pack_blocking(
    workspace: &Workspace,
    packs_lock: &Mutex<()>,
    file_name: &str,
) -> Result<PackDeleteResponseDto, HostError> {
    let _guard = packs_lock.lock().unwrap_or_else(PoisonError::into_inner);

    let origin = workspace.plan_state().origin;
    if matches!(
        origin,
        PackDiscoveryOrigin::EnvVar | PackDiscoveryOrigin::Explicit
    ) {
        return Err(HostError::Conflict(
            "packs are managed externally via env/explicit configuration".to_owned(),
        ));
    }

    validate_pack_file_name(file_name)?;

    let target = workspace.paths().packs_dir().join(file_name);
    let meta = match std::fs::symlink_metadata(&target) {
        Ok(meta) => meta,
        Err(err) if err.kind() == ErrorKind::NotFound => {
            return Err(HostError::NotFound("pack file not found".to_owned()));
        }
        Err(err) => return Err(HostError::Io(err)),
    };

    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(HostError::InvalidInput(
            "target pack path must be a regular file".to_owned(),
        ));
    }

    std::fs::remove_file(&target)?;
    workspace.reload_packs()?;

    Ok(PackDeleteResponseDto {
        deleted_file_name: file_name.to_owned(),
    })
}

fn sanitize_filename_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_PACK_SEGMENT_LEN));
    for ch in raw.chars() {
        if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') {
            out.push(ch);
        } else {
            out.push('_');
        }
    }
    while out.contains("..") {
        out = out.replace("..", "_");
    }
    if out.len() > MAX_PACK_SEGMENT_LEN {
        out.truncate(MAX_PACK_SEGMENT_LEN);
    }
    let trimmed = out.trim_matches('.');
    if trimmed.is_empty() {
        "pack".to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn build_safe_pack_file_name(pack_id: &str, version: &str) -> Result<String, HostError> {
    let safe_id = sanitize_filename_segment(pack_id);
    let safe_ver = sanitize_filename_segment(version);
    let file_name = format!("{safe_id}-{safe_ver}.adspack");
    validate_pack_file_name(&file_name)?;
    Ok(file_name)
}

fn prepare_backup_and_temp_pack(
    packs_dir: &Path,
    target_path: &Path,
    bytes: &[u8],
) -> Result<(Option<Vec<u8>>, NamedTempFile), HostError> {
    let existing_backup = match std::fs::symlink_metadata(target_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.is_file() {
                return Err(HostError::InvalidInput(
                    "target pack path must be a regular file".to_owned(),
                ));
            }
            Some(std::fs::read(target_path)?)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => None,
        Err(err) => return Err(HostError::Io(err)),
    };

    let mut temp = NamedTempFile::new_in(packs_dir)?;
    temp.write_all(bytes)?;
    temp.flush()?;
    temp.as_file().sync_all()?;
    Ok((existing_backup, temp))
}

fn rollback_pack_file(packs_dir: &Path, target_path: &Path, backup: Option<&[u8]>) {
    if let Some(backup_bytes) = backup {
        if let Ok(mut restore_tmp) = NamedTempFile::new_in(packs_dir) {
            if restore_tmp.write_all(backup_bytes).is_ok()
                && restore_tmp.flush().is_ok()
                && restore_tmp.as_file().sync_all().is_ok()
                && restore_tmp.persist(target_path).is_ok()
            {
                return;
            }
        }
        let _ = std::fs::write(target_path, backup_bytes);
    } else {
        let _ = std::fs::remove_file(target_path);
    }
}

fn has_adspack_extension(file_name: &str) -> bool {
    Path::new(file_name)
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("adspack"))
}

/// Validates that `file_name` is a single safe `.adspack` filename (no path traversal, no `trust.toml`).
pub fn validate_pack_file_name(file_name: &str) -> Result<(), HostError> {
    if file_name.is_empty()
        || file_name.contains('\0')
        || file_name.contains('/')
        || file_name.contains('\\')
        || file_name.contains("..")
        || file_name.starts_with('.')
        || file_name.eq_ignore_ascii_case("trust.toml")
        || !has_adspack_extension(file_name)
    {
        return Err(HostError::InvalidInput("invalid pack file name".to_owned()));
    }

    let mut components = Path::new(file_name).components();
    match (components.next(), components.next()) {
        (Some(Component::Normal(_)), None) => Ok(()),
        _ => Err(HostError::InvalidInput(
            "pack file name must be a single path component".to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::{Arc, Mutex};

    use ads_app::{Workspace, WorkspaceOpenOptions};
    use ads_config::WorkspaceMode;
    use ads_pack::{ADSPACK_FIXED_HEADER_LEN, ADSPACK_MAGIC, compute_pack_key_id};
    use ed25519_dalek::{Signer as _, SigningKey};
    use tempfile::tempdir;

    use super::{
        MAX_PACK_IMPORT_BYTES, delete_pack, import_pack, list_workspace_packs,
        validate_pack_file_name,
    };
    use crate::HostError;

    fn open_test_workspace() -> (tempfile::TempDir, Arc<Workspace>) {
        let dir = tempdir().expect("temp workspace");
        let opts = WorkspaceOpenOptions::with_mode(WorkspaceMode::Portable {
            root: dir.path().to_path_buf(),
        });
        let ws = Workspace::open(opts).expect("open workspace");
        (dir, Arc::new(ws))
    }

    fn cbor_text(buf: &mut Vec<u8>, s: &str) {
        let bytes = s.as_bytes();
        assert!(bytes.len() < 24);
        buf.push(0x60 | u8::try_from(bytes.len()).expect("len < 24"));
        buf.extend_from_slice(bytes);
    }

    fn build_signed_pack_bytes(signing_key: &SigningKey, pack_id: &str, version: &str) -> Vec<u8> {
        // Minimal CBOR map for PackPayloadWire:
        // { "pack_id": pack_id, "pack_version": version, "detectors": [], "dictionaries": {}, "locales": {} }
        let mut cbor = Vec::new();
        cbor.push(0xa5); // map(5)
        cbor_text(&mut cbor, "pack_id");
        cbor_text(&mut cbor, pack_id);
        cbor_text(&mut cbor, "pack_version");
        cbor_text(&mut cbor, version);
        cbor_text(&mut cbor, "detectors");
        cbor.push(0x80); // array(0)
        cbor_text(&mut cbor, "dictionaries");
        cbor.push(0xa2); // map(2)
        cbor_text(&mut cbor, "bin_tables");
        cbor.push(0xa0); // map(0)
        cbor_text(&mut cbor, "fst_sets");
        cbor.push(0xa0); // map(0)
        cbor_text(&mut cbor, "locales");
        cbor.push(0xa0); // map(0)

        assert!(cbor.len() < 256);

        // Minimal RFC 8878 zstd frame with a single Raw (uncompressed) block.
        let mut zstd_frame = Vec::with_capacity(9 + cbor.len());
        zstd_frame.extend_from_slice(&0xFD2F_B528u32.to_le_bytes()); // ZSTD magic
        zstd_frame.push(0x20); // Single_Segment_Flag = 1, 1-byte FCS
        zstd_frame.push(u8::try_from(cbor.len()).expect("cbor len < 256"));
        let block_header = (u32::try_from(cbor.len()).expect("fits u32") << 3) | 1; // Last_Block=1, Raw=0
        zstd_frame.extend_from_slice(&block_header.to_le_bytes()[..3]);
        zstd_frame.extend_from_slice(&cbor);

        let key_id = compute_pack_key_id(&signing_key.verifying_key().to_bytes());
        let mut header = Vec::with_capacity(ADSPACK_FIXED_HEADER_LEN);
        header.extend_from_slice(ADSPACK_MAGIC);
        header.extend_from_slice(
            &u32::try_from(ADSPACK_FIXED_HEADER_LEN)
                .expect("fits u32")
                .to_le_bytes(),
        );
        header.extend_from_slice(&0u32.to_le_bytes()); // flags = 0
        header.extend_from_slice(&key_id);
        header.extend_from_slice(&(cbor.len() as u64).to_le_bytes());
        header.extend_from_slice(&(zstd_frame.len() as u64).to_le_bytes());
        assert_eq!(header.len(), ADSPACK_FIXED_HEADER_LEN);

        let mut signed_msg = Vec::with_capacity(header.len() + zstd_frame.len());
        signed_msg.extend_from_slice(&header);
        signed_msg.extend_from_slice(&zstd_frame);
        let signature = signing_key.sign(&signed_msg);

        let mut out = Vec::with_capacity(header.len() + 64 + zstd_frame.len());
        out.extend_from_slice(&header);
        out.extend_from_slice(&signature.to_bytes());
        out.extend_from_slice(&zstd_frame);
        out
    }

    #[test]
    fn validate_pack_file_name_rejects_traversal_and_trust_toml() {
        for bad in [
            "",
            "trust.toml",
            "TRUST.TOML",
            "../evil.adspack",
            "sub/evil.adspack",
            r"sub\evil.adspack",
            ".hidden.adspack",
            "bad\0name.adspack",
            "not_a_pack.toml",
        ] {
            assert!(
                matches!(
                    validate_pack_file_name(bad),
                    Err(HostError::InvalidInput(_))
                ),
                "expected InvalidInput for {bad:?}"
            );
        }

        assert!(validate_pack_file_name("ru-core-1.0.0.adspack").is_ok());
        assert!(validate_pack_file_name("ru-core-1.0.0.ADSPACK").is_ok());
        assert!(validate_pack_file_name("ru-core-1.0.0.AdsPack").is_ok());
    }

    #[tokio::test]
    async fn two_step_import_deduplicates_trust_and_delete_preserves_trust_toml() {
        let (_dir, workspace) = open_test_workspace();
        let packs_lock = Arc::new(Mutex::new(()));

        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let verifying_bytes = signing_key.verifying_key().to_bytes();
        let pubkey_hex = hex::encode(verifying_bytes);
        let expected_key_id_hex = hex::encode(compute_pack_key_id(&verifying_bytes));

        let pack_bytes = build_signed_pack_bytes(&signing_key, "test-pack", "1.0.0");

        // Step 1: untrusted key returns PackUntrustedKey with 0 writes to disk.
        let err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            pack_bytes.clone(),
            None,
            None,
        )
        .await
        .expect_err("expected untrusted key error");

        assert!(matches!(
            err,
            HostError::PackUntrustedKey { ref key_id_hex } if key_id_hex == &expected_key_id_hex
        ));
        assert_eq!(list_workspace_packs(&workspace, None), Vec::new());
        assert_eq!(
            workspace
                .store()
                .load_or_default_trust()
                .expect("load trust")
                .trusted_pubkeys,
            Vec::<String>::new()
        );

        // Step 2: import with X-ADS-Trust-Pubkey succeeds and adds trust key once.
        let res = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            pack_bytes.clone(),
            Some(pubkey_hex.clone()),
            None,
        )
        .await
        .expect("import with trust pubkey");
        assert!(res.trust_added);
        assert_eq!(res.imported.pack_id, "test-pack");
        assert_eq!(res.imported.version, "1.0.0");
        assert_eq!(res.imported.file_name, "test-pack-1.0.0.adspack");
        assert!(res.imported.trusted);
        assert!(res.imported.deletable);

        // Step 3: re-import with uppercase pubkey deduplicates trust.toml.
        let res_again = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            pack_bytes,
            Some(pubkey_hex.to_ascii_uppercase()),
            None,
        )
        .await
        .expect("re-import with uppercase pubkey");
        assert!(!res_again.trust_added);
        let trust_after = workspace
            .store()
            .load_or_default_trust()
            .expect("load trust after");
        assert_eq!(trust_after.trusted_pubkeys.len(), 1);
        assert_eq!(trust_after.trusted_pubkeys[0], pubkey_hex);

        // Delete pack must NOT modify trust.toml.
        let deleted = delete_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            "test-pack-1.0.0.adspack".to_owned(),
        )
        .await
        .expect("delete pack");
        assert_eq!(deleted.deleted_file_name, "test-pack-1.0.0.adspack");
        assert_eq!(list_workspace_packs(&workspace, None), Vec::new());

        let trust_after_delete = workspace
            .store()
            .load_or_default_trust()
            .expect("load trust after delete");
        assert_eq!(trust_after_delete.trusted_pubkeys, vec![pubkey_hex]);
    }

    #[tokio::test]
    async fn import_rejects_empty_oversized_and_corrupt_payloads_without_disk_writes() {
        let (_dir, workspace) = open_test_workspace();
        let packs_lock = Arc::new(Mutex::new(()));

        let empty_err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            Vec::new(),
            None,
            None,
        )
        .await
        .expect_err("reject empty");
        assert!(matches!(empty_err, HostError::InvalidInput(_)));

        let oversized_err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            vec![0u8; MAX_PACK_IMPORT_BYTES + 1],
            None,
            None,
        )
        .await
        .expect_err("reject oversized");
        assert!(matches!(
            oversized_err,
            HostError::PayloadTooLarge {
                limit: MAX_PACK_IMPORT_BYTES
            }
        ));

        let corrupt_err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            b"not-a-valid-adspack-binary".to_vec(),
            None,
            None,
        )
        .await
        .expect_err("reject corrupt");
        assert!(matches!(corrupt_err, HostError::InvalidInput(_)));

        let packs_dir = workspace.paths().packs_dir();
        let entries_count = fs::read_dir(&packs_dir).map_or(0, Iterator::count);
        assert_eq!(entries_count, 0);
    }

    #[test]
    fn build_safe_pack_file_name_handles_trailing_dots_and_long_segments() {
        let with_dot = super::build_safe_pack_file_name("my.pack.", "1.0.").expect("valid name");
        assert_eq!(with_dot, "my.pack-1.0.adspack");
        assert!(validate_pack_file_name(&with_dot).is_ok());

        let long_id = "a".repeat(200);
        let long_ver = "9".repeat(200);
        let bounded = super::build_safe_pack_file_name(&long_id, &long_ver).expect("bounded name");
        assert!(bounded.len() < 255);
        assert!(validate_pack_file_name(&bounded).is_ok());
    }

    #[tokio::test]
    async fn import_rejects_mismatched_trust_pubkey_invalid_hex_and_bad_signature() {
        let (_dir, workspace) = open_test_workspace();
        let packs_lock = Arc::new(Mutex::new(()));

        let signing_key = SigningKey::from_bytes(&[11u8; 32]);
        let other_key = SigningKey::from_bytes(&[22u8; 32]);
        let pubkey_hex = hex::encode(signing_key.verifying_key().to_bytes());
        let other_pubkey_hex = hex::encode(other_key.verifying_key().to_bytes());

        let pack_bytes = build_signed_pack_bytes(&signing_key, "sig-pack", "1.0.0");

        // Invalid hex in X-ADS-Trust-Pubkey -> InvalidInput, 0 writes.
        let bad_hex_err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            pack_bytes.clone(),
            Some("not-hex".to_owned()),
            None,
        )
        .await
        .expect_err("reject invalid hex");
        assert!(matches!(bad_hex_err, HostError::InvalidInput(_)));

        // Valid 64-hex from a different key while pack is untrusted -> PackUntrustedKey, 0 writes.
        let wrong_key_untrusted = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            pack_bytes.clone(),
            Some(other_pubkey_hex.clone()),
            None,
        )
        .await
        .expect_err("reject wrong pubkey for untrusted pack");
        assert!(matches!(
            wrong_key_untrusted,
            HostError::PackUntrustedKey { .. }
        ));

        // Corrupted signature (flip 1 byte in signature range 64..128) -> InvalidInput, 0 writes.
        let mut tampered = pack_bytes.clone();
        tampered[ADSPACK_FIXED_HEADER_LEN] ^= 0xFF;
        let bad_sig_err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            tampered,
            Some(pubkey_hex.clone()),
            None,
        )
        .await
        .expect_err("reject tampered signature");
        assert!(matches!(bad_sig_err, HostError::InvalidInput(_)));

        assert_eq!(
            workspace
                .store()
                .load_or_default_trust()
                .expect("load trust")
                .trusted_pubkeys,
            Vec::<String>::new()
        );
        let packs_dir = workspace.paths().packs_dir();
        assert_eq!(fs::read_dir(&packs_dir).map_or(0, Iterator::count), 0);

        // Trust the real key, then attempt re-import with a DIFFERENT valid 64-hex pubkey ->
        // must fail with InvalidInput and must NOT add other_pubkey_hex to trust.toml.
        import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            pack_bytes.clone(),
            Some(pubkey_hex.clone()),
            None,
        )
        .await
        .expect("import with real key");

        let mismatched_err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            pack_bytes,
            Some(other_pubkey_hex),
            None,
        )
        .await
        .expect_err("reject mismatched pubkey for already-trusted pack");
        assert!(matches!(mismatched_err, HostError::InvalidInput(_)));
        assert_eq!(
            workspace
                .store()
                .load_or_default_trust()
                .expect("load trust after mismatch")
                .trusted_pubkeys,
            vec![pubkey_hex]
        );
    }

    #[tokio::test]
    async fn delete_rejects_missing_and_symlink_files() {
        let (_dir, workspace) = open_test_workspace();
        let packs_lock = Arc::new(Mutex::new(()));

        let missing_err = delete_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            "missing-1.0.0.adspack".to_owned(),
        )
        .await
        .expect_err("missing pack");
        assert!(matches!(missing_err, HostError::NotFound(_)));

        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;
            let packs_dir = workspace.paths().packs_dir();
            fs::create_dir_all(&packs_dir).expect("create packs dir");
            let outside = workspace.paths().data_dir().join("outside.txt");
            fs::write(&outside, b"keep").expect("write outside");
            let link_path = packs_dir.join("evil-1.0.0.adspack");
            symlink(&outside, &link_path).expect("create symlink");

            let sym_err = delete_pack(
                Arc::clone(&workspace),
                Arc::clone(&packs_lock),
                "evil-1.0.0.adspack".to_owned(),
            )
            .await
            .expect_err("reject symlink delete");
            assert!(matches!(sym_err, HostError::InvalidInput(_)));
            assert!(outside.exists());
        }
    }

    #[tokio::test]
    async fn import_pack_rolls_back_file_and_trust_when_reload_packs_fails() {
        let (_dir, workspace) = open_test_workspace();
        let packs_lock = Arc::new(Mutex::new(()));

        let key1 = SigningKey::from_bytes(&[31u8; 32]);
        let key1_hex = hex::encode(key1.verifying_key().to_bytes());
        let key2 = SigningKey::from_bytes(&[42u8; 32]);
        let key2_hex = hex::encode(key2.verifying_key().to_bytes());
        let key3 = SigningKey::from_bytes(&[53u8; 32]);
        let key3_hex = hex::encode(key3.verifying_key().to_bytes());

        // Seed an existing valid pack so we can test both overwrite-rollback and new-file-rollback.
        let original_bytes = build_signed_pack_bytes(&key1, "rollback-pack", "1.0.0");
        import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            original_bytes.clone(),
            Some(key1_hex.clone()),
            None,
        )
        .await
        .expect("seed existing pack");

        let packs_dir = workspace.paths().packs_dir();
        let existing_path = packs_dir.join("rollback-pack-1.0.0.adspack");
        assert_eq!(
            fs::read(&existing_path).expect("read seeded pack"),
            original_bytes
        );

        // Place a corrupt `.adspack` in `packs/` so `workspace.reload_packs()` fails after persist.
        fs::write(packs_dir.join("corrupt-9.9.9.adspack"), b"not-a-valid-pack")
            .expect("write corrupt pack");

        // Case 1: Overwriting an existing pack with a new signing key fails reload ->
        // original `.adspack` bytes and `trust.toml` must be restored.
        let replacement_bytes = build_signed_pack_bytes(&key2, "rollback-pack", "1.0.0");
        assert_ne!(replacement_bytes, original_bytes);
        let overwrite_err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            replacement_bytes,
            Some(key2_hex.clone()),
            None,
        )
        .await
        .expect_err("overwrite import must fail when reload_packs fails");
        assert!(
            !matches!(overwrite_err, HostError::PackUntrustedKey { .. }),
            "expected reload failure, got {overwrite_err:?}"
        );
        assert_eq!(
            fs::read(&existing_path).expect("read restored pack"),
            original_bytes
        );
        assert_eq!(
            workspace
                .store()
                .load_or_default_trust()
                .expect("load trust after overwrite rollback")
                .trusted_pubkeys,
            vec![key1_hex.clone()]
        );

        // Case 2: Importing a brand-new pack with a new signing key fails reload ->
        // newly persisted `.adspack` file must be removed and `trust.toml` restored.
        let fresh_bytes = build_signed_pack_bytes(&key3, "fresh-pack", "1.0.0");
        let fresh_path = packs_dir.join("fresh-pack-1.0.0.adspack");
        let fresh_err = import_pack(
            Arc::clone(&workspace),
            Arc::clone(&packs_lock),
            fresh_bytes,
            Some(key3_hex),
            None,
        )
        .await
        .expect_err("fresh import must fail when reload_packs fails");
        assert!(
            !matches!(fresh_err, HostError::PackUntrustedKey { .. }),
            "expected reload failure, got {fresh_err:?}"
        );
        assert!(
            !fresh_path.exists(),
            "new pack file must be removed on rollback"
        );
        assert_eq!(
            workspace
                .store()
                .load_or_default_trust()
                .expect("load trust after fresh rollback")
                .trusted_pubkeys,
            vec![key1_hex]
        );

        // Removing the corrupt pack confirms the restored original pack still reloads cleanly.
        fs::remove_file(packs_dir.join("corrupt-9.9.9.adspack")).expect("remove corrupt pack");
        workspace
            .reload_packs()
            .expect("reload after removing corrupt pack");
        let listed = list_workspace_packs(&workspace, None);
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].pack_id, "rollback-pack");
        assert_eq!(listed[0].file_name, "rollback-pack-1.0.0.adspack");
    }
}
