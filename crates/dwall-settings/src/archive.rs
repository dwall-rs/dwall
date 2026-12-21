//! Zip archive extraction.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use tokio::fs as async_fs;
use zip::ZipArchive;
use zip::read::root_dir_common_filter;

use crate::error::{DwallSettingsError, DwallSettingsResult};
use crate::filesystem::is_unwritable_name;

/// Bytes an archive may expand to, and the most this module is willing to write.
///
/// The downloader bounds the archive it fetches by the same number: a compressed
/// archive is never larger than what it expands to, so this is the largest file that
/// could still be extracted.
///
/// Two gigabytes is far past any real theme (the curated set is 100–300 MB, and the
/// largest published ones are under 500 MB), and it is what a failed download can
/// cost in disk: the archive and the staging directory exist at the same time while
/// it is extracted, so the worst case is twice this. The old 8 GiB bound allowed 16
/// GiB of writes for a payload no theme could reach.
pub(crate) const MAX_EXTRACTED_BYTES: u64 = 2 * 1024 * 1024 * 1024; // 2 GiB

/// Upper bound on the number of entries, so a zip bomb cannot create millions of
/// files either.
const MAX_ARCHIVE_ENTRIES: usize = 16_384;

/// Copy buffer for one entry.
const COPY_BUFFER_BYTES: usize = 64 * 1024;

/// Extract a zip archive to the target directory
///
/// Runs on a blocking thread (deflate + file writes) and streams from the archive
/// file instead of loading it into memory.
pub async fn extract_zip(
    zip_path: &Path,
    target_dir: &Path,
    cancel: Arc<AtomicBool>,
) -> DwallSettingsResult<()> {
    let zip_path = zip_path.to_path_buf();
    let target_dir = target_dir.to_path_buf();

    tauri::async_runtime::spawn_blocking(move || {
        extract_with_cancel(&zip_path, &target_dir, MAX_EXTRACTED_BYTES, &|| {
            cancel.load(Ordering::Relaxed)
        })
    })
    .await
    .map_err(|e| DwallSettingsError::Other(e.to_string()))?
}

/// Extracts `zip_path` into `target_dir`, writing at most `max_bytes`.
///
/// Every entry goes through [`copy_bounded`], so `max_bytes` bounds what actually
/// reaches the disk. Summing the sizes the central directory *declares* and then
/// handing the archive to the crate's extractor — which copies each entry without a
/// limit — let an archive that declares 1 KiB per entry and expands a thousandfold
/// pass the check and fill the disk.
#[cfg(test)]
fn extract_with_limit(
    zip_path: &Path,
    target_dir: &Path,
    max_bytes: u64,
) -> DwallSettingsResult<()> {
    extract_with_cancel(zip_path, target_dir, max_bytes, &|| false)
}

/// [`extract_with_limit`] with a cancellation flag.
///
/// `cancelled` is polled before every entry and before every copy chunk, so the cancel
/// button stops a large entry in progress instead of waiting for the whole archive.
fn extract_with_cancel(
    zip_path: &Path,
    target_dir: &Path,
    max_bytes: u64,
    cancelled: &dyn Fn() -> bool,
) -> DwallSettingsResult<()> {
    if cancelled() {
        info!("Archive extraction cancelled before any entry was written");
        return Err(DwallSettingsError::Cancelled);
    }

    let file = File::open(zip_path).map_err(|e| {
        error!(
            zip_path = %zip_path.display(),
            error = %e,
            "Failed to open zip archive"
        );
        e
    })?;

    let mut zip = ZipArchive::new(file)?;
    // Windows resolves paths case-insensitively. Two archive entries whose paths differ
    // only by case would overwrite each other, silently leaving one of them (and making
    // the staged theme fail validation with no hint why), so they are refused.
    let mut extracted_paths: HashSet<String> = HashSet::new();

    if zip.len() > MAX_ARCHIVE_ENTRIES {
        return Err(DwallSettingsError::Other(format!(
            "Archive has too many entries ({} > {MAX_ARCHIVE_ENTRIES})",
            zip.len()
        )));
    }

    // The declared sizes first: reading them decompresses nothing and rejects an
    // honest bomb before the first byte is written. The limit below is what the
    // guarantee rests on, and the two report different messages so a test can tell
    // which one fired. Both name the limit they were given rather than the compiled-in
    // default, so a caller with a smaller budget is not told about a number it never set.
    if declared_size(&mut zip)? > max_bytes {
        return Err(DwallSettingsError::Other(format!(
            "Archive declares more than {max_bytes} bytes"
        )));
    }

    // The single top-level directory every relevant entry shares, when there is
    // one: the crate's own detection, so archives keep unpacking into the same
    // layout they did under `extract_unwrapped_root_dir`.
    let root = zip.root_dir(root_dir_common_filter)?;

    fs::create_dir_all(target_dir).map_err(|e| {
        error!(
            target_dir = %target_dir.display(),
            error = %e,
            "Failed to create the extraction directory"
        );
        e
    })?;

    let mut written = 0u64;

    for index in 0..zip.len() {
        if cancelled() {
            info!(
                entries_done = index,
                written_bytes = written,
                "Archive extraction cancelled"
            );
            return Err(DwallSettingsError::Cancelled);
        }

        let mut entry = zip.by_index(index)?;

        // The entry's own name is checked before it is resolved into a path: a name
        // that Windows cannot write as an ordinary file — an alternate data stream or
        // a device — would put its content somewhere other than the path the entry
        // claims, and `enclosed_name` refuses some of them as escaping the directory,
        // which is not what happened.
        let entry_name = entry.name()?.to_string();
        if let Some(name) = entry_name
            .split(['/', '\\'])
            // `.` and `..` are not file names; escaping the directory is the next check's
            // job and is reported as such.
            .filter(|segment| !segment.is_empty() && *segment != "." && *segment != "..")
            .find(|segment| is_unwritable_name(segment))
        {
            error!(
                entry = %entry_name,
                "Archive entry names a path Windows cannot write"
            );
            return Err(DwallSettingsError::Other(format!(
                "Archive entry '{name}' is not a name Windows can write"
            )));
        }

        let Some(path) = entry.enclosed_name() else {
            error!(
                entry = %entry_name,
                "Archive entry resolves to a path outside the extraction directory"
            );
            return Err(DwallSettingsError::Other(format!(
                "Archive entry '{entry_name}' escapes the extraction directory"
            )));
        };

        let Some(relative) = relative_destination(&path, root.as_deref()) else {
            // Filtered junk (`.DS_Store`, `Thumbs.db`, `__MACOSX/**`) or the root
            // directory entry itself, which the unwrapping already accounts for.
            continue;
        };

        let out_path = target_dir.join(&relative);
        let normalized = out_path.to_string_lossy().to_lowercase();
        if !extracted_paths.insert(normalized) {
            return Err(DwallSettingsError::Other(format!(
                "Archive contains entries that collide on a case-insensitive filesystem: '{}'",
                relative.display()
            )));
        }

        if entry.is_dir() {
            fs::create_dir_all(&out_path)?;
            continue;
        }

        if entry.is_symlink() {
            // Writing the link's target as a regular file would be pointless for a
            // theme, and turning an archive entry into a real symlink is exactly the
            // escape this module exists to prevent.
            warn!(
                entry = entry.name(),
                "Skipping a symlink entry in the archive"
            );
            continue;
        }

        if let Some(parent) = out_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut out = File::create(&out_path).map_err(|e| {
            error!(
                path = %out_path.display(),
                error = %e,
                "Failed to create an extracted file"
            );
            e
        })?;

        written += match copy_bounded(
            &mut entry,
            &mut out,
            max_bytes.saturating_sub(written),
            cancelled,
        ) {
            Ok(copied) => copied,
            Err(e) => {
                // A refusal must not leave a truncated entry behind: the caller
                // clears the staging directory, but nothing downstream should have
                // to reason about a half-written file.
                let _ = fs::remove_file(&out_path);
                return Err(e);
            }
        };
    }

    info!(
        target_dir = %target_dir.display(),
        written_bytes = written,
        "Successfully extracted archive"
    );

    Ok(())
}

/// Sum of the uncompressed sizes the archive's central directory declares.
fn declared_size(zip: &mut ZipArchive<File>) -> DwallSettingsResult<u64> {
    let mut declared_bytes = 0u64;

    for index in 0..zip.len() {
        declared_bytes = declared_bytes.saturating_add(zip.by_index(index)?.size());
    }

    Ok(declared_bytes)
}

/// The refusal for an entry that does not fit what is left of the budget.
///
/// It names the limit that fired rather than the compiled-in default, so a caller
/// with a smaller budget is not told about a number it never set.
fn expanded_too_much_error(limit: u64) -> DwallSettingsError {
    DwallSettingsError::Other(format!("Archive expands to more than {limit} bytes"))
}

/// Where an entry that resolved to `path` is written, relative to the target.
///
/// `None` means the entry is left out: with a root directory, entries the root
/// filter excluded are not under it, and the root directory entry itself strips
/// down to nothing.
fn relative_destination(path: &Path, root: Option<&Path>) -> Option<PathBuf> {
    let relative = match root {
        Some(root) => path.strip_prefix(root).ok()?.to_path_buf(),
        None => path.to_path_buf(),
    };

    if relative.as_os_str().is_empty() {
        return None;
    }

    Some(relative)
}

/// Copies `reader` into `writer`, refusing to write more than `limit` bytes.
///
/// The limit is checked before each chunk is written, so a refusal never writes
/// past it, and the returned count is what really reached the writer.
fn copy_bounded(
    reader: &mut impl Read,
    writer: &mut impl Write,
    limit: u64,
    cancelled: &dyn Fn() -> bool,
) -> DwallSettingsResult<u64> {
    let mut buffer = [0u8; COPY_BUFFER_BYTES];
    let mut written = 0u64;

    loop {
        if cancelled() {
            return Err(DwallSettingsError::Cancelled);
        }

        let read = reader.read(&mut buffer)?;
        if read == 0 {
            return Ok(written);
        }

        if written + read as u64 > limit {
            error!(
                limit = limit,
                "Archive entry expands past the remaining size limit"
            );
            return Err(expanded_too_much_error(limit));
        }

        writer.write_all(&buffer[..read])?;
        written += read as u64;
    }
}

/// Remove a file (used for cleanup after extraction)
///
/// A file that is already gone counts as removed: the callers use this to clear an
/// intermediate archive, and the step that failed may have taken it with it.
pub async fn remove_file(path: &Path) -> DwallSettingsResult<()> {
    match async_fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => {
            error!(
                path = %path.display(),
                error = %e,
                "Failed to remove file"
            );
            Err(e.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use zip::CompressionMethod;
    use zip::write::SimpleFileOptions;

    use super::*;

    use crate::testing::ScratchDir;

    /// A zip archive built in memory from `(name, contents)` pairs.
    fn archive(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        for (name, contents) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(contents).unwrap();
        }

        writer.finish().unwrap().into_inner()
    }

    fn scratch(name: &str) -> ScratchDir {
        ScratchDir::new(&format!("archive_{name}"))
    }

    /// Rewrites the uncompressed size the central directory declares, leaving the
    /// deflate payload alone: what a crafted archive does to mislead a pre-check.
    fn lie_about_uncompressed_size(bytes: &mut [u8], declared: u32) {
        // Central directory file header: the uncompressed size sits 24 bytes in.
        let signature = [0x50, 0x4b, 0x01, 0x02];
        let offset = bytes
            .windows(signature.len())
            .position(|window| window == signature)
            .expect("the archive has a central directory");

        bytes[offset + 24..offset + 28].copy_from_slice(&declared.to_le_bytes());
    }

    fn write_archive(dir: &Path, bytes: &[u8]) -> PathBuf {
        let path = dir.join("theme.zip");
        fs::write(&path, bytes).unwrap();

        path
    }

    /// Extracts `entries` with `limit` into a fresh scratch directory, returning
    /// `(extraction target, scratch directory)`.
    fn extract_ok(name: &str, entries: &[(&str, &[u8])], limit: u64) -> (PathBuf, ScratchDir) {
        let dir = scratch(name);
        let zip_path = write_archive(&dir, &archive(entries));
        let target = dir.join("out");

        extract_with_limit(&zip_path, &target, limit).expect("extraction should have succeeded");

        (target, dir)
    }

    #[test]
    fn extraction_is_cancelled_before_the_first_entry() {
        let dir = scratch("cancel_first");
        let zip_path = write_archive(&dir, &archive(&[("Theme/a.jpg", b"a")]));
        let target = dir.join("out");

        let error = extract_with_cancel(&zip_path, &target, MAX_EXTRACTED_BYTES, &|| true)
            .expect_err("a cancelled extraction must not run");

        assert!(matches!(error, DwallSettingsError::Cancelled));
        assert!(!target.exists(), "a cancel must not create the target");
    }

    /// Cancelling while an entry is being copied must stop between chunks, not after
    /// the whole entry, and must not leave the partially written file behind.
    #[test]
    fn a_cancel_mid_entry_stops_copying_and_removes_the_partial_file() {
        let dir = scratch("cancel_mid");
        let big = vec![b'x'; 512 * 1024];
        let zip_path = write_archive(&dir, &archive(&[("Theme/big.bin", &big)]));
        let target = dir.join("out");

        let checks = std::sync::atomic::AtomicUsize::new(0);
        let partial_bytes = std::sync::atomic::AtomicU64::new(0);
        let cancelled = || {
            let check = checks.fetch_add(1, Ordering::Relaxed);

            // The cancel has to land inside `copy_bounded`, after the entry file exists
            // and at least one chunk has been written; polling only at entry boundaries
            // would let this single-entry archive finish.
            if check == 3 {
                partial_bytes.store(
                    std::fs::metadata(target.join("big.bin"))
                        .map(|meta| meta.len())
                        .unwrap_or(0),
                    Ordering::Relaxed,
                );
            }

            check >= 3
        };

        let error = extract_with_cancel(&zip_path, &target, MAX_EXTRACTED_BYTES, &cancelled)
            .expect_err("a cancelled extraction must not finish");

        assert!(matches!(error, DwallSettingsError::Cancelled));
        assert!(
            partial_bytes.load(Ordering::Relaxed) > 0,
            "the cancel must land after the entry was partially written"
        );
        assert!(
            !target.join("big.bin").exists(),
            "a cancelled entry must not leave a partial file behind"
        );
    }
    #[test]
    fn a_single_shared_root_directory_is_unwrapped() {
        let (target, _dir) = extract_ok(
            "unwrap",
            &[("Theme/solar.json", b"[]"), ("Theme/jpg/1.jpg", b"image")],
            MAX_EXTRACTED_BYTES,
        );

        assert!(target.join("solar.json").is_file());
        assert!(target.join("jpg").join("1.jpg").is_file());
        assert!(!target.join("Theme").exists());
    }

    #[test]
    fn a_stray_top_level_file_keeps_the_root_directory() {
        // The daemon refuses a theme that sits one level down, so the layout has to
        // stay visible rather than being silently flattened or dropped.
        let (target, _dir) = extract_ok(
            "stray",
            &[("Theme/solar.json", b"[]"), ("README.md", b"# notes")],
            MAX_EXTRACTED_BYTES,
        );

        assert!(target.join("Theme").join("solar.json").is_file());
        assert!(target.join("README.md").is_file());
    }

    #[test]
    fn junk_entries_are_left_out_when_a_root_is_unwrapped() {
        let (target, _dir) = extract_ok(
            "junk",
            &[
                ("Theme/solar.json", b"[]"),
                (".DS_Store", b"junk"),
                ("__MACOSX/._solar.json", b"junk"),
            ],
            MAX_EXTRACTED_BYTES,
        );

        assert!(target.join("solar.json").is_file());
        assert!(!target.join(".DS_Store").exists());
        assert!(!target.join("__MACOSX").exists());
    }

    #[test]
    fn a_nested_directory_is_created_on_demand() {
        let (target, _dir) = extract_ok(
            "nested",
            &[("Theme/a/b/c/deep.txt", b"deep")],
            MAX_EXTRACTED_BYTES,
        );

        assert_eq!(
            fs::read_to_string(target.join("a").join("b").join("c").join("deep.txt")).unwrap(),
            "deep"
        );
    }

    /// An archive whose entries lie about their size is refused, and none of it is left
    /// behind.
    ///
    /// The regression this started as: summing the sizes the central directory declares
    /// and then handing the archive to the crate's extractor let an archive that
    /// declares 16 bytes and expands to 64 KiB fill the disk — the cap on written bytes
    /// is what stopped it. `copying_stops_exactly_at_the_limit` pins that cap directly,
    /// because `zip` 9 refuses a lying entry in its own reader ("File is larger than its
    /// declared uncompressed size"), so this extraction now fails before reaching it.
    #[test]
    fn an_archive_that_lies_about_its_sizes_is_refused_and_leaves_nothing() {
        let dir = scratch("lie");
        let mut bytes = archive(&[("Theme/big.bin", &[b'x'; 64 * 1024])]);
        lie_about_uncompressed_size(&mut bytes, 16);
        let zip_path = write_archive(&dir, &bytes);
        let target = dir.join("out");

        extract_with_limit(&zip_path, &target, 4096)
            .expect_err("an archive that lies about its sizes must not be extracted");

        assert!(
            !target.join("big.bin").is_file(),
            "the oversized file must not be left behind"
        );
    }

    /// A size that is over the budget before anything is decompressed is refused
    /// without writing, which is what the declared-size check is for.
    #[test]
    fn an_archive_larger_than_the_budget_is_refused_before_writing() {
        let dir = scratch("cap");
        let zip_path = write_archive(&dir, &archive(&[("Theme/big.bin", &[b'x'; 4096])]));
        let target = dir.join("out");

        let error = extract_with_limit(&zip_path, &target, 1024)
            .expect_err("the budget must reject the extraction")
            .to_string();

        assert!(
            error.contains("declares more than 1024 bytes"),
            "the refusal has to name the budget it was given: {error}"
        );
        assert!(!target.join("big.bin").is_file());
    }

    /// A colon opens an alternate data stream, `CON` and `NUL` address devices, and a
    /// trailing dot is dropped: an archive must not be able to write through any of them.
    #[test]
    fn entries_windows_cannot_write_as_files_are_refused() {
        for name in [
            "Theme/evil.txt:ads",
            "Theme/CON",
            "Theme/nul.txt",
            "Theme/trailing.",
        ] {
            let dir = scratch("unwritable");
            let zip_path = write_archive(&dir, &archive(&[(name, b"payload")]));
            let target = dir.join("out");

            let error = extract_with_limit(&zip_path, &target, MAX_EXTRACTED_BYTES)
                .expect_err("a name Windows cannot write must be refused")
                .to_string();

            assert!(error.contains("is not a name Windows can write"), "{error}");
            assert!(
                !target.join("evil.txt").exists(),
                "the refused entry must not be written anywhere"
            );

            let _ = fs::remove_dir_all(&dir);
        }
    }

    /// Windows resolves paths case-insensitively, so these two entries would end up as
    /// one file and the theme would fail validation with no hint about the archive.
    #[test]
    fn entries_that_collide_on_a_case_insensitive_filesystem_are_refused() {
        let dir = scratch("case_collision");
        let zip_path = write_archive(
            &dir,
            &archive(&[("Theme/Solar.json", b"one"), ("Theme/SOLAR.json", b"two")]),
        );
        let target = dir.join("out");

        let error = extract_with_limit(&zip_path, &target, MAX_EXTRACTED_BYTES)
            .expect_err("case-variant entries must be refused")
            .to_string();

        assert!(error.contains("case-insensitive"), "{error}");

        let _ = fs::remove_dir_all(&dir);
    }

    /// The device names are reserved with an extension but only up to nine, and only as
    /// the whole stem, so these are ordinary files.
    #[test]
    fn names_that_merely_start_like_a_device_are_written() {
        for name in ["Theme/CONSOLE.txt", "Theme/COM10.txt", "Theme/PRINTER.txt"] {
            let dir = scratch("writable");
            let zip_path = write_archive(&dir, &archive(&[(name, b"payload")]));
            let target = dir.join("out");

            extract_with_limit(&zip_path, &target, MAX_EXTRACTED_BYTES)
                .expect("this is an ordinary file name on Windows");

            let _ = fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn an_archive_over_the_entry_limit_is_refused() {
        let dir = scratch("entries");
        let zip_path = dir.join("theme.zip");
        let mut writer = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        let options = SimpleFileOptions::default();

        for index in 0..=MAX_ARCHIVE_ENTRIES {
            writer
                .start_file(format!("Theme/{index}.txt"), options)
                .unwrap();
        }
        writer.finish().unwrap();

        let result = extract_with_limit(&zip_path, &dir.join("out"), MAX_EXTRACTED_BYTES);

        assert!(result.is_err());
        assert!(
            result.unwrap_err().to_string().contains("too many entries"),
            "the entry limit must be what rejected it"
        );
    }

    #[test]
    fn a_non_zip_payload_is_refused() {
        let dir = scratch("notzip");
        let zip_path = dir.join("theme.zip");
        fs::write(&zip_path, b"<html>this is not a zip</html>").unwrap();

        let result = extract_with_limit(&zip_path, &dir.join("out"), MAX_EXTRACTED_BYTES);

        assert!(result.is_err());
    }

    #[test]
    fn a_missing_archive_is_refused() {
        let dir = scratch("missing");

        let result = extract_with_limit(
            &dir.join("absent.zip"),
            &dir.join("out"),
            MAX_EXTRACTED_BYTES,
        );

        assert!(result.is_err());
    }

    #[test]
    fn copying_stops_exactly_at_the_limit() {
        let mut source = Cursor::new(vec![b'x'; 10]);
        let mut sink = Vec::new();
        assert_eq!(
            copy_bounded(&mut source, &mut sink, 10, &|| false).unwrap(),
            10
        );
        assert_eq!(
            sink.len(),
            10,
            "a source exactly at the limit is copied whole"
        );

        // One byte past it: the chunk that does not fit is refused before it is
        // written, and the failure names the limit that fired. This is the guarantee
        // the extraction rests on, independent of what the zip crate trusts.
        let mut source = Cursor::new(vec![b'x'; 11]);
        let mut sink = Vec::new();
        let error = copy_bounded(&mut source, &mut sink, 10, &|| false)
            .expect_err("eleven bytes may not fit through a ten byte limit")
            .to_string();

        assert_eq!(sink.len(), 0, "the oversized chunk must not be written");
        assert!(error.contains("expands to more than 10 bytes"), "{error}");
    }

    #[test]
    fn an_entry_belonging_to_the_root_is_stripped_to_its_path() {
        let root = Path::new("Theme");

        assert_eq!(
            relative_destination(Path::new("Theme/jpg/1.jpg"), Some(root)),
            Some(PathBuf::from("jpg").join("1.jpg"))
        );
        assert_eq!(
            relative_destination(Path::new("jpg/1.jpg"), None),
            Some(PathBuf::from("jpg").join("1.jpg"))
        );
    }

    #[test]
    fn the_root_entry_itself_and_filtered_junk_have_no_destination() {
        let root = Path::new("Theme");

        assert_eq!(relative_destination(Path::new("Theme"), Some(root)), None);
        assert_eq!(
            relative_destination(Path::new(".DS_Store"), Some(root)),
            None
        );
    }

    #[test]
    fn removing_a_file_that_is_already_gone_is_not_an_error() {
        let dir = scratch("remove");
        let present = dir.join("present.zip");
        fs::write(&present, b"x").unwrap();

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        runtime.block_on(async {
            assert!(remove_file(&present).await.is_ok());
            assert!(!present.exists());
            assert!(remove_file(&present).await.is_ok());
        });
    }

    #[test]
    fn archive_entry_with_parent_components_is_refused() {
        let dir = scratch("escape");
        let zip_path = write_archive(&dir, &archive(&[("../../escape.txt", b"payload")]));
        let target = dir.join("out");

        let error = extract_with_limit(&zip_path, &target, MAX_EXTRACTED_BYTES)
            .expect_err("an entry with parent components must not be extracted")
            .to_string();

        assert!(
            error.contains("escapes the extraction directory"),
            "the refusal has to name the escape: {error}"
        );
        assert!(!target.join("escape.txt").exists());
        assert!(
            !dir.join("escape.txt").exists(),
            "nothing may be written outside the extraction directory"
        );
    }

    #[test]
    fn archive_symlink_entries_are_skipped() {
        let dir = scratch("symlink");
        let zip_path = dir.join("theme.zip");
        let mut writer = zip::ZipWriter::new(File::create(&zip_path).unwrap());
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        writer.start_file("Theme/solar.json", options).unwrap();
        writer.write_all(b"[]").unwrap();
        writer
            .add_symlink("Theme/evil", "../outside", options)
            .unwrap();
        writer.finish().unwrap();

        let target = dir.join("out");
        extract_with_limit(&zip_path, &target, MAX_EXTRACTED_BYTES)
            .expect("a symlink entry must not fail the extraction");

        assert!(target.join("solar.json").is_file());
        assert!(
            !target.join("evil").exists(),
            "a symlink entry must not be materialised"
        );
    }

    #[test]
    fn archive_at_the_entry_limit_is_accepted() {
        let dir = scratch("entry_limit");

        let build = |name: &str, count: usize| {
            let path = dir.join(name);
            let mut writer = zip::ZipWriter::new(File::create(&path).unwrap());
            let options = SimpleFileOptions::default();

            for index in 0..count {
                writer
                    .start_file(format!("Theme/{index}.txt"), options)
                    .unwrap();
            }
            writer.finish().unwrap();

            path
        };

        let at_limit = build("at_limit.zip", MAX_ARCHIVE_ENTRIES);
        let target = dir.join("out");
        extract_with_limit(&at_limit, &target, MAX_EXTRACTED_BYTES)
            .expect("an archive exactly at the entry limit is accepted");
        assert!(target.join("0.txt").is_file());
        assert!(
            target
                .join(format!("{}.txt", MAX_ARCHIVE_ENTRIES - 1))
                .is_file()
        );

        let over_limit = build("over_limit.zip", MAX_ARCHIVE_ENTRIES + 1);
        let over_target = dir.join("over_out");
        let error = extract_with_limit(&over_limit, &over_target, MAX_EXTRACTED_BYTES)
            .expect_err("one entry past the limit must be refused")
            .to_string();
        assert!(error.contains("too many entries"), "{error}");
    }

    #[test]
    fn remove_file_on_a_directory_is_an_error() {
        let dir = scratch("remove_directory");
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        runtime.block_on(async {
            match remove_file(&dir).await {
                Err(DwallSettingsError::Io(error)) => {
                    assert_ne!(
                        error.kind(),
                        std::io::ErrorKind::NotFound,
                        "only a missing file may be swallowed"
                    );
                }
                Ok(()) => panic!("removing a directory must not report success"),
                Err(other) => panic!("the io error has to be preserved, got {other:?}"),
            }

            assert!(dir.is_dir(), "the directory must still exist");
        });
    }
}
