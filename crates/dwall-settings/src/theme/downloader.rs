//! Theme download orchestration.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use tauri::Runtime;
use tokio::fs;
use tokio::time::sleep;

use crate::archive;
use crate::error::{DwallSettingsError, DwallSettingsResult};
use crate::filesystem::create_dir_if_missing;
use crate::network::progress::{OwnedProgressEmitter, ProgressEmitter};
use crate::network::tasks::DownloadTaskManager;
use crate::network::{DownloadValidator, HttpClient, MirrorUrlResolver};
use crate::theme::download_url::ThemeDownloadUrlBuilder;
use crate::theme::paths::{ThemePathResolver, download_scratch_dir};

/// Removes the download task from the tracker when dropped, so no early return can
/// leave the theme permanently marked as "already being processed".
struct DownloadTaskGuard<'a> {
    tracker: &'a DownloadTaskManager,
    theme_id: &'a str,
}

impl Drop for DownloadTaskGuard<'_> {
    fn drop(&mut self) {
        self.tracker.remove_task(self.theme_id);
    }
}

/// Removes the scratch paths of a download whose future is dropped before it
/// finishes.
///
/// Tauri spawns async commands detached, so cancelling an invoke does not drop this
/// future — cancellation is the flag — but a future can still be dropped on a panic
/// unwind or by any other caller. Without this guard the staging directory, the
/// intermediate archive and the partial download would stay behind until the next
/// download of the same theme happened to overwrite them. It is armed once the
/// exclusive staging create succeeded and disarmed on every error path after that,
/// where the explicit cleanup has already run (a failed transfer keeps a non-empty
/// partial so the next attempt can resume it).
struct ScratchGuard {
    staging_dir: PathBuf,
    zip_path: PathBuf,
    temp_path: PathBuf,
    armed: bool,
}

impl ScratchGuard {
    /// An armed guard, for the tests that exercise the drop behaviour directly.
    #[cfg(test)]
    fn new(staging_dir: PathBuf, zip_path: PathBuf, temp_path: PathBuf) -> Self {
        Self {
            staging_dir,
            zip_path,
            temp_path,
            armed: true,
        }
    }

    /// A guard that removes nothing until [`arm`](Self::arm) is called.
    ///
    /// The staging path is a theme id plus a suffix, so a directory there may belong to
    /// an installed theme named like an artifact. Nothing may be removed before this
    /// download has created (and marked) the directory itself.
    fn disarmed(staging_dir: PathBuf, zip_path: PathBuf, temp_path: PathBuf) -> Self {
        Self {
            staging_dir,
            zip_path,
            temp_path,
            armed: false,
        }
    }

    /// Takes ownership of the scratch paths: from here on a dropped future cleans them.
    fn arm(&mut self) {
        self.armed = true;
    }

    /// Leaves the paths to the explicit cleanup, which knows what to keep.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for ScratchGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }

        // Blocking removals, best effort: the future is being dropped, so there is no
        // async context left to await in and nothing to report the result to. A
        // staging directory left half written by an extraction that was already on a
        // blocking thread is cleared by the next download before it writes again.
        let _ = std::fs::remove_dir_all(&self.staging_dir);
        let _ = std::fs::remove_file(&self.zip_path);
        let _ = std::fs::remove_file(&self.temp_path);
    }
}

/// Puts a parked theme back at its original path when a download or swap fails before
/// installation.
///
/// The parked copy lives in `<scratch>/recovery`, which no age-based cleanup scans, for
/// the whole update; `restore` renames (or copies) it back to the original path, and
/// `finalize_parked_directory` moves it to the age-scanned orphan directory only after
/// the install commits. There is deliberately no `Drop` behaviour: Tauri spawns async
/// commands detached, so cancellation never drops the future, and on the remaining
/// unwind path the copy is simply left in the protected recovery directory instead of
/// in-drop filesystem work racing an extraction worker.
struct ParkedRestoreGuard {
    parked: Option<PathBuf>,
    original: PathBuf,
}

impl ParkedRestoreGuard {
    fn new(original: PathBuf) -> Self {
        Self {
            parked: None,
            original,
        }
    }

    fn set(&mut self, parked: PathBuf) {
        self.parked = Some(parked);
    }

    fn parked(&self) -> Option<&PathBuf> {
        self.parked.as_ref()
    }

    /// The new theme is installed: the parked copy now belongs to the orphan cleanup.
    fn disarm(&mut self) {
        self.parked = None;
    }

    /// Puts the parked theme back. Call only after the staging directory is gone and the
    /// scratch guard is disarmed. If the original path is occupied or the restore fails,
    /// the complete copy stays in the protected recovery directory and a warning names it.
    async fn restore(&mut self) {
        let Some(parked) = self.parked.take() else {
            return;
        };
        if !parked.exists() {
            return;
        }

        if !self.original.exists() {
            if fs::rename(&parked, &self.original).await.is_ok() {
                return;
            }
            if copy_tree_over(&parked, &self.original).is_ok() {
                let _ = fs::remove_dir_all(&parked).await;
                return;
            }
        }

        warn!(
            parked = %parked.display(),
            original = %self.original.display(),
            "Failed to restore a parked theme; the complete copy stays in the protected recovery directory"
        );
    }
}

/// Serialises theme downloads and startup cleanup against each other.
///
/// The tracker blocks a second download of the same id, but one theme's staging
/// directory (`<id>.staging`) is another theme's final directory when that theme's id
/// ends in `.staging`, and startup cleanup deletes stale `<id>.old` backups by pathname.
/// Holding one process-wide lock across the whole download/extract/swap sequence and
/// across cleanup means a cleanup cannot judge an old backup and then delete the fresh
/// one a swap just renamed into that path (or the reverse).
static DOWNLOAD_LOCK: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// Orchestrates the theme download use case
pub struct ThemeDownloader {
    task_tracker: DownloadTaskManager,
    http_client: HttpClient,
}

impl ThemeDownloader {
    pub fn new(http_client: HttpClient) -> Self {
        Self {
            task_tracker: DownloadTaskManager::new(),
            http_client,
        }
    }

    /// Download and extract a theme
    ///
    /// The archive is extracted into a staging directory and only swapped in once
    /// it succeeded, so a failed download cannot destroy a working installation.
    pub async fn download_and_extract<R: Runtime>(
        &self,
        config: &dwall::Config,
        theme_id: &str,
        progress_emitter: Option<&ProgressEmitter<'_, R>>,
    ) -> DwallSettingsResult<PathBuf> {
        // Register first: a second call for the same id fails fast, and a call queued behind
        // the download lock can still be cancelled (cancel_task only knows registered ids).
        let cancel_flag = self.task_tracker.add_task(theme_id)?;
        let _task_guard = DownloadTaskGuard {
            tracker: &self.task_tracker,
            theme_id,
        };

        // Wait for the download in progress, if any, to finish.
        let _download = DOWNLOAD_LOCK.lock().await;

        // A cancel that arrived while queued must stop before anything is written: the
        // partial is opened (and truncated on a non-resume try) only after this point.
        if cancel_flag.load(Ordering::Relaxed) {
            return Err(DwallSettingsError::Cancelled);
        }

        let github_url = ThemeDownloadUrlBuilder::build(theme_id);
        let asset_url = MirrorUrlResolver::resolve(config.network(), &github_url).await;

        let theme_dir = ThemePathResolver::theme_dir(config, theme_id);
        let staging_dir = ThemePathResolver::staging_dir(config, theme_id);
        let zip_path = ThemePathResolver::zip_path(theme_id);
        let temp_path = ThemePathResolver::temp_zip_path(theme_id);

        let themes_directory = config.themes_directory();
        let scratch_directory = download_scratch_dir();

        // A configured theme root that overlaps the cache would receive the app's own
        // archive, partial and orphan files inside a user folder (and cleanup would have
        // to skip it); downloads refuse that configuration before writing anything.
        if cache_overlaps_theme_roots(
            &[themes_directory, config.customized_themes_directory()],
            &scratch_directory,
        ) {
            return Err(DwallSettingsError::Other(format!(
                "A themes directory overlaps the app's download cache ({}); move it to a separate folder before downloading themes",
                scratch_directory.display()
            )));
        }

        // Restores a parked `<id>.staging` on every error return before the new theme is
        // installed: each post-arm error branch calls `restore()` after disarming the
        // scratch guard. It has no Drop behaviour (see ParkedRestoreGuard).
        let mut parked_staging = ParkedRestoreGuard::new(staging_dir.clone());

        // Cleans these up if this future is dropped before the download finishes; the
        // one path that keeps a file disarms it below. It starts disarmed: the staging
        // path may still be someone else's directory.
        let mut scratch =
            ScratchGuard::disarmed(staging_dir.clone(), zip_path.clone(), temp_path.clone());

        // The archive and its partial transfer live in this app's own cache directory,
        // never inside a themes root: every name there is a legal theme id. It is created
        // first, so a failure here cannot leave a marked staging directory behind.
        create_dir_if_missing(&scratch_directory).await?;

        let download_result = self
            .download_with_retry(
                &asset_url,
                &temp_path,
                &cancel_flag,
                progress_emitter,
                theme_id,
            )
            .await;

        if let Err(e) = download_result {
            self.handle_download_error(&temp_path, &e).await;
            // A non-empty partial is kept on purpose: the next attempt resumes it.
            scratch.disarm();
            parked_staging.restore().await;
            return Err(e);
        }

        // The transfer can finish just as the user cancels, so the flag is checked
        // again between the stages: a cancelled download must not be extracted, nor
        // swapped in, after the work it already did.
        if cancel_flag.load(Ordering::Relaxed) {
            let _ = fs::remove_file(&temp_path).await;
            scratch.disarm();
            parked_staging.restore().await;
            return Err(DwallSettingsError::Cancelled);
        }

        // The transfer succeeded, so only now is the themes root touched. Doing this
        // before the download would park a user's `X.staging` away for a download that
        // then failed, and the parked copy would be collected after its age limit.
        // The installed theme (if any) is left untouched until the swap below; a
        // directory this module cannot prove it created (an older layout, a hand-placed
        // theme named like one) is parked in the cache rather than deleted or allowed to
        // block the download.
        match clear_previous_staging(
            themes_directory,
            &scratch_directory,
            &staging_dir,
            Some(&mut parked_staging),
        )
        .await
        {
            Ok(Some(parked)) => parked_staging.set(parked),
            Ok(None) => {}
            Err(error) => {
                parked_staging.restore().await;
                return Err(error);
            }
        }
        if let Err(error) = create_staging_directory(themes_directory, &staging_dir).await {
            parked_staging.restore().await;
            return Err(error);
        }
        // The directory is this download's the moment the exclusive create succeeded.
        scratch.arm();
        if !mark_artifact(&staging_dir, STAGING_MARKER, theme_id).await {
            cleanup_dir(&staging_dir).await;
            scratch.disarm();
            parked_staging.restore().await;
            return Err(DwallSettingsError::Other(format!(
                "could not mark the staging directory {}; the download was stopped so it cannot be confused with an installed theme",
                staging_dir.display()
            )));
        }

        let extract_result = stage_archive(
            &temp_path,
            &zip_path,
            &staging_dir,
            Arc::clone(&cancel_flag),
        )
        .await;

        if let Err(e) = extract_result {
            cleanup_dir(&staging_dir).await;
            scratch.disarm();
            parked_staging.restore().await;
            return Err(e);
        }

        if cancel_flag.load(Ordering::Relaxed) {
            cleanup_dir(&staging_dir).await;
            scratch.disarm();
            parked_staging.restore().await;
            return Err(DwallSettingsError::Cancelled);
        }

        // The extracted archive is untrusted content: it can carry files named like this
        // module's markers. Rewrite the staging marker to the id this download owns and
        // drop an archive-supplied backup marker, so the installed theme cannot forge
        // ownership of a suffixed id (`Demo.staging` carrying a marker that names `Demo`).
        if !mark_artifact(&staging_dir, STAGING_MARKER, theme_id).await {
            cleanup_dir(&staging_dir).await;
            scratch.disarm();
            parked_staging.restore().await;
            return Err(DwallSettingsError::Other(format!(
                "could not mark the staging directory {}; the download was stopped so it cannot be confused with an installed theme",
                staging_dir.display()
            )));
        }
        if let Err(error) = remove_marker_entry(&staging_dir.join(BACKUP_MARKER)).await {
            cleanup_dir(&staging_dir).await;
            scratch.disarm();
            parked_staging.restore().await;
            return Err(DwallSettingsError::Other(format!(
                "could not remove an archive-supplied backup marker from {}: {error}",
                staging_dir.display()
            )));
        }

        // Extraction succeeding only means the archive unpacked. `archive::extract_zip`
        // strips a single shared top-level directory and nothing else, so an archive
        // carrying one stray top-level file leaves the theme one level down; and an
        // archive can be complete enough to unpack while missing a frame image. Both
        // are refused here, before the swap below deletes the installed copy.
        // Off the async runtime: this walks the staged theme and stats every declared
        // frame image, which is exactly the blocking work `commands/catalog.rs` already
        // wraps in `spawn_blocking` for the same call.
        let verify_dir = staging_dir.clone();
        let staged_config = config.clone();
        let verified = match tauri::async_runtime::spawn_blocking(move || {
            verify_staged_theme(&verify_dir, &staged_config)
        })
        .await
        {
            Ok(result) => result,
            Err(e) => {
                cleanup_dir(&staging_dir).await;
                scratch.disarm();
                parked_staging.restore().await;
                return Err(DwallSettingsError::Other(e.to_string()));
            }
        };

        if let Err(e) = verified {
            error!(
                theme_id = theme_id,
                staging_dir = %staging_dir.display(),
                error = %e,
                "Downloaded archive is not a theme the daemon can apply, keeping the installed theme"
            );
            cleanup_dir(&staging_dir).await;
            scratch.disarm();
            parked_staging.restore().await;
            return Err(e);
        }

        // The staging marker stays until the swap: it names the full download id and is
        // the daemon filter's proof that `<id>.staging` is not an installed theme, so it
        // must cover the whole swap (including parking an unowned backup) and is removed
        // by the swap after the installation rename.
        //
        // Swap: keep the previous installation until the replacement is in place.
        // Deleting it first meant a failed rename left the user with no theme at all;
        // the staging directory the rename would have moved is cleaned up by the
        // guard, so there was nothing left to recover from.
        if let Err(e) = swap_staged_theme(&staging_dir, &theme_dir, &scratch_directory).await {
            cleanup_dir(&staging_dir).await;
            scratch.disarm();
            parked_staging.restore().await;
            error!(
                theme_dir = %theme_dir.display(),
                error = %e,
                "Failed to move the extracted theme into place"
            );
            return Err(e.into());
        }

        // The new theme is installed: only now does the displaced theme move from the
        // protected recovery directory into the age-scanned orphan directory.
        if let Some(parked) = parked_staging.parked().cloned()
            && let Err(error) = finalize_parked_directory(&parked, &scratch_directory).await
        {
            warn!(
                parked = %parked.display(),
                error = %error,
                "Failed to move a parked theme into the orphan directory; it stays protected in recovery"
            );
        }
        parked_staging.disarm();
        Ok(theme_dir)
    }

    /// Cancel a theme download
    pub async fn cancel(&self, theme_id: &str) {
        self.task_tracker.cancel_task(theme_id);
    }

    /// Applies a changed network configuration to the HTTP client.
    pub fn reconfigure(&self, network: Option<&dwall::config::Network>) -> DwallSettingsResult<()> {
        self.http_client.reconfigure(network)
    }

    async fn download_with_retry(
        &self,
        url: &str,
        temp_path: &std::path::Path,
        cancel_flag: &Arc<AtomicBool>,
        progress_emitter: Option<&ProgressEmitter<'_, impl Runtime>>,
        task_id: &str,
    ) -> DwallSettingsResult<()> {
        const MAX_RETRIES: u32 = 3;

        let progress_callback = progress_emitter
            .map(|emitter| OwnedProgressEmitter::new(emitter.window()).throttled_callback(task_id));

        // Kept across attempts so a retry can ask the server whether the resource is
        // still the one the partial file was cut from.
        let mut validator: Option<DownloadValidator> = None;

        // A partial surviving from an earlier run has no validator; resume sends only
        // its length as a Range offset. Only bytes cut from this same URL may be
        // continued (see `prepare_partial_source`).
        prepare_partial_source(temp_path, url).await?;

        for attempt in 0..MAX_RETRIES {
            if attempt > 0 {
                warn!(attempt = attempt, "Retrying download");
                sleep(Duration::from_secs(1)).await;
            }

            let downloaded_bytes = if temp_path.exists() {
                fs::metadata(temp_path).await?.len()
            } else {
                0
            };

            match self
                .http_client
                .download_file_with_validators(
                    url,
                    temp_path,
                    downloaded_bytes,
                    MAX_THEME_ARCHIVE_BYTES,
                    Some(cancel_flag),
                    progress_callback.clone(),
                    &mut validator,
                )
                .await
            {
                Ok(_) => {
                    // The completed transfer no longer needs its source marker; the
                    // archive itself is renamed away by `stage_archive`.
                    let _ = fs::remove_file(partial_source_path(temp_path)).await;
                    return Ok(());
                }
                // A cancelled download is the user's decision, not a failure to
                // retry: the cancellation flag is still set, so the next attempt
                // would abort on its first chunk and the wait would be pointless.
                Err(e) if !is_retryable(&e) => return Err(e),
                Err(e) if attempt < MAX_RETRIES - 1 => {
                    // Redacted: reqwest's Display appends the request URL, and a
                    // private mirror template can carry a token in it.
                    warn!(
                        error = %crate::error::redact_urls(&e.to_string()),
                        "Download failed, will retry"
                    );
                }
                Err(e) => return Err(e),
            }
        }

        Err(DwallSettingsError::Other(
            "Download failed after retries".to_string(),
        ))
    }

    async fn handle_download_error(&self, temp_path: &std::path::Path, error: &DwallSettingsError) {
        // Keep a non-empty partial file: the next attempt resumes it with a range
        // request. Only a zero-byte leftover is useless.
        //
        // An oversized transfer is different: the server already sent more than the
        // extractor will ever accept, so resuming would only append to the same
        // dead file and fail again. Remove it and let the next attempt start clean.
        let remove = matches!(error, DwallSettingsError::DownloadTooLarge { .. });
        let keep = !remove
            && fs::metadata(temp_path)
                .await
                .is_ok_and(|metadata| metadata.len() > 0);

        if !keep {
            let _ = fs::remove_file(temp_path).await;
            // A discarded partial has no source to resume; do not leave its marker
            // behind for the age scan.
            let _ = fs::remove_file(partial_source_path(temp_path)).await;
        }
    }
}

/// Where the URL a partial transfer came from is recorded, beside the partial.
fn partial_source_path(temp_path: &Path) -> PathBuf {
    let mut name = temp_path.as_os_str().to_os_string();
    name.push(".source");
    PathBuf::from(name)
}

/// Keeps a partial transfer only when it was cut from the same URL, then records that URL.
///
/// Retries inside one run carry a `DownloadValidator`, so a 206 can be checked against
/// the resource the bytes came from. A partial that survived an earlier run has no
/// validator: the next run resumes it with only a `Range` offset, and a server for a
/// different URL answers 206 against that offset just the same. Appending the new
/// source's bytes to an old prefix can still form a valid zip — for example after a
/// mirror template is switched from plain http to https. The source marker is written
/// before the transfer starts; a partial without a marker (from an older build) or with
/// a different URL is discarded instead of resumed.
async fn prepare_partial_source(temp_path: &Path, url: &str) -> std::io::Result<()> {
    let source_path = partial_source_path(temp_path);

    match fs::metadata(temp_path).await {
        Ok(_) => {
            let recorded = fs::read_to_string(&source_path).await.ok();
            if recorded.as_deref() != Some(url) {
                fs::remove_file(temp_path).await?;
                let _ = fs::remove_file(&source_path).await;
                info!("Discarded a partial theme download from a different or unknown source");
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }

    fs::write(&source_path, url).await
}

/// The most the archive on disk may hold.
///
/// The same bound the extractor enforces: a compressed archive is never larger than
/// what it expands to, so this is the largest download that could still be extracted,
/// and a server that streams forever stops here instead of filling the disk first.
const MAX_THEME_ARCHIVE_BYTES: u64 = archive::MAX_EXTRACTED_BYTES;

/// Whether a failed attempt is worth trying again.
///
/// The cancellation message is part of the renderer contract
/// (`isCancellation` in `src/models/download.ts` matches this text), so it is
/// pinned by a test rather than left to whoever edits the variant next. An oversized
/// download is refused the same way: the server will answer with the same bytes
/// again, so a retry only writes them again.
///
/// The same holds for a request the server rejected (`404` for a release asset that
/// was replaced, `403` for a private repository): the retry used to spend two more
/// attempts and a second of sleep on it.
fn is_retryable(error: &DwallSettingsError) -> bool {
    match error {
        DwallSettingsError::Cancelled | DwallSettingsError::DownloadTooLarge { .. } => false,
        DwallSettingsError::Request(request) => request
            .status()
            .is_none_or(|status| !is_rejected_status(status)),
        _ => true,
    }
}

/// Whether a status is the server's final answer rather than a transient failure.
///
/// A timeout and a rate limit are the two client-error statuses that do clear up on
/// their own; everything else in the 4xx range is the same answer next time.
fn is_rejected_status(status: reqwest::StatusCode) -> bool {
    status.is_client_error()
        && status != reqwest::StatusCode::REQUEST_TIMEOUT
        && status != reqwest::StatusCode::TOO_MANY_REQUESTS
}

/// Age past which a download artifact is not worth keeping.
///
/// A cancelled or failed download deliberately keeps `<id>.zip.tmp` so the next
/// attempt resumes from what is on disk. Nothing collected the ones whose theme was
/// never tried again, and each can be as large as the download budget; a week is long
/// enough that a resume would still find the same release, and short enough that an
/// abandoned file does not live forever.
const STALE_PARTIAL_MAX_AGE: Duration = Duration::from_secs(7 * 24 * 3600);

/// Marker written into a staging directory.
///
/// Only a marked directory is a download artifact. A theme id may itself end in
/// `.staging` or `.old` — it is the directory name, so an installed theme can legitimately
/// be called `Summer.old` — and matching the suffix alone would delete it.
const STAGING_MARKER: &str = ".dwall-staging";

/// Marker written into the previous installation while a swap replaces it.
const BACKUP_MARKER: &str = ".dwall-backup";

/// Largest `.dwall-backup` file the swap will carry across an aborted update.
///
/// The marker this module writes holds a theme id, at most a few hundred bytes. A larger
/// pre-existing file of that name is a theme's own file: refusing the swap is better than
/// allocating it in memory, and continuing without preserving it would lose it on abort.
const MAX_BACKUP_MARKER_BYTES: u64 = 4096;

/// Largest ownership marker read from a candidate directory.
///
/// The marker this module writes holds a theme id (a few hundred bytes at most). A larger
/// file of that name is a theme's own content, not this module's marker, and must not be
/// read into memory on every cleanup pass; it simply does not count as ownership.
const MAX_ARTIFACT_MARKER_BYTES: u64 = 4096;

/// Whether `directory` carries `marker` for exactly `theme_id`.
///
/// The marker records the theme id it belongs to: a theme may be installed under a name
/// that itself ends in `.staging` or `.old`, so "a marker file exists" cannot tell this
/// module's crash leftover from an installed theme that kept one. `trim` tolerates the
/// newline an editor or a copy might add.
fn has_artifact_marker(directory: &Path, marker: &str, theme_id: &str) -> bool {
    let path = directory.join(marker);
    let Ok(metadata) = std::fs::symlink_metadata(&path) else {
        return false;
    };
    if !metadata.is_file() || metadata.len() > MAX_ARTIFACT_MARKER_BYTES {
        return false;
    }

    let Ok(file) = std::fs::File::open(&path) else {
        return false;
    };
    let mut contents = String::new();
    if std::io::Read::take(file, MAX_ARTIFACT_MARKER_BYTES + 1)
        .read_to_string(&mut contents)
        .is_err()
    {
        return false;
    }
    if contents.len() as u64 > MAX_ARTIFACT_MARKER_BYTES {
        return false;
    }

    contents.trim() == theme_id.trim()
}

/// Writes an artifact marker, reporting whether it landed.
///
/// The marker is what makes a directory removable by this module, so a download that
/// cannot write it has to stop: leaving an unmarked staging or backup directory behind
/// would make the next attempt refuse the path, or worse, hand the user's directory to
/// the cleanup.
async fn mark_artifact(directory: &Path, marker: &str, theme_id: &str) -> bool {
    match fs::write(directory.join(marker), theme_id).await {
        Ok(()) => true,
        Err(e) => {
            debug!(
                directory = %directory.display(),
                error = %e,
                "Failed to mark a download artifact"
            );
            false
        }
    }
}

/// Whether `path` is a directory this module created, and safe to delete.
///
/// Only the two marked directory kinds are considered here; archives are handled by the
/// scratch-directory scan. A backup is only redundant once its replacement exists: if
/// the swap was interrupted before the rename, that directory is the only copy of the
/// previous installation.
fn is_collectable_artifact(themes_directory: &Path, path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
        return false;
    };

    let (marker, theme_id) = if let Some(theme_id) = name.strip_suffix(".staging") {
        (STAGING_MARKER, theme_id)
    } else if let Some(theme_id) = name.strip_suffix(".old") {
        (BACKUP_MARKER, theme_id)
    } else {
        return false;
    };

    // A directory literally named `.staging` has no theme id; it is not an artifact.
    if theme_id.is_empty() {
        return false;
    }

    if !has_artifact_marker(path, marker, theme_id) {
        return false;
    }

    if marker == BACKUP_MARKER {
        return themes_directory.join(theme_id).is_dir();
    }

    true
}

/// Removes download leftovers older than [`STALE_PARTIAL_MAX_AGE`], returning how many
/// were removed: marked directories in the download themes root, files in the cache
/// scratch directory, and directories parked there. Files in a themes root are never
/// collected. Both configured theme roots are checked so neither can overlap the cache.
///
/// Synchronous on purpose: it walks the directories and is called from a blocking task,
/// not from the async runtime. It holds the same process-wide lock as a download/swap, so
/// its age check and removal of a stale backup cannot interleave with a swap that renames
/// a fresh backup into the same path. Call it from a blocking thread only.
pub fn cleanup_stale_partials(
    themes_directory: &Path,
    customized_themes_directory: &Path,
) -> usize {
    cleanup_stale_partials_in(
        themes_directory,
        customized_themes_directory,
        &download_scratch_dir(),
    )
}

/// The same pass with an explicit scratch directory (tests use a temporary one).
fn cleanup_stale_partials_in(
    themes_directory: &Path,
    customized_themes_directory: &Path,
    scratch_directory: &Path,
) -> usize {
    let _download = DOWNLOAD_LOCK.blocking_lock();
    cleanup_for_roots(
        &[themes_directory, customized_themes_directory],
        scratch_directory,
        STALE_PARTIAL_MAX_AGE,
    )
}

#[cfg(test)]
fn cleanup_partials_older_than(
    themes_directory: &Path,
    scratch_directory: &Path,
    max_age: Duration,
) -> usize {
    cleanup_for_roots(&[themes_directory], scratch_directory, max_age)
}

fn cleanup_for_roots(themes_roots: &[&Path], scratch_directory: &Path, max_age: Duration) -> usize {
    let Some(themes_directory) = themes_roots.first() else {
        return 0;
    };
    let mut removed = 0;

    // Directories in the themes root are ours only when they carry a marker for their
    // own id: everything else there is a theme, because a theme id is a directory name.
    // Files in a themes root are never collected: the layouts that wrote download files
    // there left no marker on them, so they cannot be told apart from a user's files.
    // A directory named `Summer.staging` here can be an installed theme, so the marker has
    // to name that very id for the directory to count as ours.
    if let Ok(entries) = std::fs::read_dir(themes_directory) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !is_collectable_artifact(themes_directory, &path) {
                continue;
            }

            removed += remove_if_older(&entry, &path, max_age);
        }
    }

    // The scratch and orphan directories are app-owned only while they do not overlap a
    // themes root: a configuration can point themes_directory at the cache or above it
    // (the theme-root validator allows any absolute path). In that case the user's
    // themes win — the marker-based scan above already judged them — and neither cache
    // scan runs, so no file that is inside a configured themes root is ever collected.
    let orphaned_directory = scratch_directory.join("orphaned");
    let cache_scans_safe = !cache_overlaps_theme_roots(themes_roots, scratch_directory);

    if cache_scans_safe {
        // The scratch directory holds nothing but this app's files (archives, partial
        // transfers). It is left in place: removing it could race a download starting at
        // the same moment into a missing parent directory.
        if let Ok(entries) = std::fs::read_dir(scratch_directory) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    continue;
                }

                removed += remove_if_older(&entry, &path, max_age);
            }
        }

        // Directories parked out of a themes root wait here until their age limit
        // passes; this is the one place where a directory inside the cache is collected.
        if let Ok(entries) = std::fs::read_dir(&orphaned_directory) {
            for entry in entries.flatten() {
                let path = entry.path();
                let modified = parked_at(&path).or_else(|| {
                    entry
                        .metadata()
                        .and_then(|metadata| metadata.modified())
                        .ok()
                });
                removed += remove_if_modified_older(&path, modified, max_age);
            }
        }
    }

    removed
}

/// Whether any configured theme root overlaps the cache scratch or orphan directory.
///
/// In that configuration the app's own download files would land inside a user's themes
/// root (and cleanup could collect them), so downloads refuse it and cleanup skips its
/// cache scans instead of classifying anything there.
fn cache_overlaps_theme_roots(themes_roots: &[&Path], scratch_directory: &Path) -> bool {
    let orphaned_directory = scratch_directory.join("orphaned");

    themes_roots.iter().any(|root| {
        path_contains(scratch_directory, root)
            || path_contains(root, scratch_directory)
            || path_contains(&orphaned_directory, root)
            || path_contains(root, &orphaned_directory)
    })
}

/// Case-folded path components, for containment checks on Windows.
fn comparable_components(path: &Path) -> Vec<String> {
    path.components()
        .map(|component| component.as_os_str().to_string_lossy().to_lowercase())
        .collect()
}

/// Case-folded components of `path` with its longest existing ancestor canonicalised and
/// the not-yet-existing tail appended; `None` when an existing entry could not be resolved
/// (for example a dangling junction).
///
/// A missing leaf cannot be canonicalised, but an alias in its existing prefix (a junction
/// or 8.3 name) still has to be seen: `C:\ThemeAlias\downloads\new` where `ThemeAlias`
/// points at the cache is inside that cache before `downloads` exists.
fn resolved_components(path: &Path) -> Option<Vec<String>> {
    let mut existing = path;
    let mut missing: Vec<&std::ffi::OsStr> = Vec::new();

    loop {
        if let Ok(canonical) = std::fs::canonicalize(existing) {
            let mut resolved = canonical;
            for component in missing.iter().rev() {
                resolved.push(component);
            }
            return Some(comparable_components(&resolved));
        }

        // Only a missing entry may be walked past. An entry that exists but cannot be
        // resolved (a dangling link or junction), or an error other than NotFound, leaves
        // the relationship unknown; the callers fail closed rather than compare its raw
        // name.
        match std::fs::symlink_metadata(existing) {
            Ok(_) => return None,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return None,
        }

        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                missing.push(name);
                existing = parent;
            }
            _ => return None,
        }
    }
}

/// Whether `path` is `ancestor` or inside it, comparing case-insensitively, by raw
/// components and through the resolved form of the longest existing ancestor (so a
/// junction or 8.3 alias must not hide the relationship even when the leaf is missing).
/// An unresolved side is treated as contained: the cache scans and the download preflight
/// fail closed rather than risk writing into or deleting a user's theme.
fn path_contains(ancestor: &Path, path: &Path) -> bool {
    if comparable_components(path).starts_with(&comparable_components(ancestor)) {
        return true;
    }

    match (resolved_components(path), resolved_components(ancestor)) {
        (Some(path), Some(ancestor)) => path.starts_with(&ancestor),
        _ => true,
    }
}

/// Removes `path` when its own timestamp is at least `max_age` old.
fn remove_if_older(entry: &std::fs::DirEntry, path: &Path, max_age: Duration) -> usize {
    let modified = entry
        .metadata()
        .and_then(|metadata| metadata.modified())
        .ok();
    remove_if_modified_older(path, modified, max_age)
}

/// Removes `path` when `modified` is at least `max_age` old; returns 1 when removed.
fn remove_if_modified_older(
    path: &Path,
    modified: Option<std::time::SystemTime>,
    max_age: Duration,
) -> usize {
    let Some(modified) = modified else {
        return 0;
    };
    let older_than_limit = std::time::SystemTime::now()
        .duration_since(modified)
        .is_ok_and(|age| age >= max_age);
    if !older_than_limit {
        return 0;
    }

    let removal = if path.is_dir() {
        std::fs::remove_dir_all(path)
    } else {
        std::fs::remove_file(path)
    };

    match removal {
        Ok(()) => {
            debug!(path = %path.display(), "Removed a stale theme download artifact");
            1
        }
        Err(e) => {
            warn!(
                path = %path.display(),
                error = %e,
                "Failed to remove a stale theme download artifact"
            );
            0
        }
    }
}

/// Moves the finished download into place, extracts it, and clears the archive.
///
/// The archive is removed on both paths: it used to be the last statement of the
/// extraction chain, so a failed extraction left `themes/<id>.zip` behind — the
/// largest file the app writes, in a directory nothing else cleans.
async fn stage_archive(
    temp_path: &std::path::Path,
    zip_path: &std::path::Path,
    staging_dir: &std::path::Path,
    cancel: Arc<AtomicBool>,
) -> DwallSettingsResult<()> {
    let extraction = async {
        fs::rename(temp_path, zip_path).await?;
        archive::extract_zip(zip_path, staging_dir, cancel).await
    }
    .await;

    if let Err(e) = archive::remove_file(zip_path).await {
        warn!(
            zip_path = %zip_path.display(),
            error = %e,
            "Failed to remove the downloaded archive"
        );
    }

    extraction
}

/// Creates the staging directory exclusively.
///
/// The path is `<id>.staging`, which can also be the final directory of a theme whose id
/// ends in `.staging`. Downloads are serialised, but the directory may still have appeared
/// since the ownership check — a user directory, or a leftover from an interrupted attempt.
/// Adopting an existing directory would mark it as this download's and then delete it on
/// failure, so an existing path aborts this attempt without touching it.
async fn create_staging_directory(
    themes_directory: &Path,
    staging_dir: &Path,
) -> DwallSettingsResult<()> {
    // The exclusive create below only makes the leaf; on a fresh profile the themes root
    // itself does not exist yet and this call used to create it through create_dir_all.
    create_dir_if_missing(themes_directory).await?;

    match fs::create_dir(staging_dir).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(DwallSettingsError::Other(format!(
                "{} appeared while the download was starting; the download was stopped without touching it",
                staging_dir.display()
            )))
        }
        Err(error) => Err(error.into()),
    }
}

/// Removes the staging directory of an earlier download of this theme.
///
/// `<id>.staging` is also a legal name for an installed theme (the id is the directory
/// name), so a directory without a matching marker belongs to the user: it is parked in
/// the cache instead of deleted, because the download has not succeeded yet and the
/// user's copy may be the only one.
async fn clear_previous_staging(
    themes_directory: &Path,
    scratch_directory: &Path,
    staging_dir: &Path,
    guard: Option<&mut ParkedRestoreGuard>,
) -> DwallSettingsResult<Option<PathBuf>> {
    if !staging_dir.exists() {
        return Ok(None);
    }

    if !is_collectable_artifact(themes_directory, staging_dir) {
        // An older layout wrote an empty marker or none at all, and a hand-placed theme
        // may simply be called like this. Keep the bytes, clear the path; the caller puts
        // the parked copy back if the update fails before installation.
        return Ok(Some(
            park_unowned_directory(staging_dir, scratch_directory, guard).await?,
        ));
    }

    fs::remove_dir_all(staging_dir).await?;
    Ok(None)
}

/// Moves a directory this module cannot prove it owns out of the themes root.
///
/// Deleting it could destroy a hand-placed theme with that name; leaving it would block
/// the download forever. The complete tree is copied into `<scratch>/recovery` first — no
/// age-based cleanup scans that directory — and only then is the source removed. If the
/// future is dropped or the process dies during that removal, the complete copy stays
/// protected in recovery rather than in the orphan directory, whose entries expire after
/// seven days. The copy stays in `recovery` until the caller finalizes it into
/// `<scratch>/orphaned` after the install commits; if removing the source fails, the copy
/// is put back over the source without deleting anything else.
async fn park_unowned_directory(
    directory: &Path,
    scratch_directory: &Path,
    guard: Option<&mut ParkedRestoreGuard>,
) -> std::io::Result<PathBuf> {
    let stem = directory
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("theme");
    let stem = truncate_component(stem, 200);

    let recovery_directory = scratch_directory.join("recovery");
    create_dir_if_missing(&recovery_directory).await?;

    let mut stamp = now_nanos();
    let mut protected = recovery_directory.join(format!("{stem}-{stamp}"));
    while protected.exists() {
        stamp = stamp.wrapping_add(1);
        protected = recovery_directory.join(format!("{stem}-{stamp}"));
    }

    // Copy first: until this completes the source is untouched. A partial copy is removed
    // and the source left alone.
    if let Err(error) = copy_tree_over(directory, &protected) {
        let _ = fs::remove_dir_all(&protected).await;
        return Err(error);
    }

    // From here the source may be removed: hand the protected copy to the guard first, so
    // a drop or error during the removal still puts the user's theme back.
    let mut guard = guard;
    if let Some(active) = guard.as_mut() {
        active.set(protected.clone());
    }

    match fs::remove_dir_all(directory).await {
        Ok(()) => {
            // The complete copy stays in `<scratch>/recovery` — not age-scanned — until the
            // update commits; `finalize_parked_directory` moves it to the orphan directory
            // only on success. A crash or a dropped future in between therefore leaves the
            // only copy protected instead of in the seven-day orphan store.
            warn!(
                from = %directory.display(),
                parked = %protected.display(),
                "Moved a directory this app could not prove it owns out of the themes root"
            );
            Ok(protected)
        }
        Err(error) => {
            // The source may be partially gone: put the complete protected copy back over
            // it, continuing past individual failures, without deleting the source again.
            match copy_tree_over(&protected, directory) {
                Ok(()) => {
                    let _ = fs::remove_dir_all(&protected).await;
                    if let Some(active) = guard.as_mut() {
                        active.disarm();
                    }
                    Err(error)
                }
                Err(restore) => {
                    warn!(
                        from = %directory.display(),
                        parked = %protected.display(),
                        error = %restore,
                        "Failed to put a parked directory back after a failed source removal; the complete copy is kept in recovery"
                    );
                    Err(std::io::Error::other(format!(
                        "{error}: {restore}; the complete copy is kept at {}",
                        protected.display()
                    )))
                }
            }
        }
    }
}

/// Moves a parked copy from the protected recovery directory into the age-scanned orphan
/// directory, once the update that displaced it has committed.
async fn finalize_parked_directory(
    parked: &Path,
    scratch_directory: &Path,
) -> std::io::Result<PathBuf> {
    let orphaned = scratch_directory.join("orphaned");
    create_dir_if_missing(&orphaned).await?;

    let Some(name) = parked.file_name() else {
        return Ok(parked.to_path_buf());
    };
    let mut destination = orphaned.join(name);
    if destination.exists() {
        destination = orphaned.join(format!("{}-{}", name.to_string_lossy(), now_nanos()));
    }

    fs::rename(parked, &destination).await?;
    Ok(destination)
}

/// Current wall-clock time in nanoseconds since the Unix epoch, for parking names.
fn now_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0)
}

/// Copies `from` over `to`, creating directories and overwriting files, without removing
/// anything already in `to`.
///
/// Used to put a parked copy back after a failed source removal: the source may be
/// partially gone, and a second delete would risk losing what is left.
fn copy_tree_over(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;

    let mut first_error: Option<std::io::Error> = None;
    let entries = std::fs::read_dir(from)?;

    for entry in entries {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                // An entry that could not be enumerated is not restored either; keep the
                // error so the caller does not treat the copy as complete.
                if first_error.is_none() {
                    first_error = Some(error);
                }
                continue;
            }
        };
        let path = entry.path();
        let target = to.join(entry.file_name());
        let file_type = entry.file_type().ok();
        if file_type.as_ref().is_some_and(|kind| kind.is_symlink()) {
            // A link is not copied: following it would read content from outside the theme
            // into the cache and a later restore would recreate it as a regular file.
            if first_error.is_none() {
                first_error = Some(std::io::Error::other(format!(
                    "{} is a symbolic link; the directory was not copied",
                    path.display()
                )));
            }
            continue;
        }
        let is_dir = file_type.is_some_and(|kind| kind.is_dir());
        let result = if is_dir {
            copy_tree_over(&path, &target)
        } else {
            std::fs::copy(&path, &target).map(|_| ())
        };
        // Keep restoring the rest: one entry that cannot be written must not leave every
        // later deleted file unrestored. The first error is reported afterwards.
        if let Err(error) = result
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }

    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// When a parked copy was made, from the timestamp in its name.
///
/// The parking time is part of the name rather than a marker file inside the copy, so the
/// payload is not written to and a pre-existing file of that name cannot be replaced.
fn parked_at(path: &Path) -> Option<std::time::SystemTime> {
    let name = path.file_name()?.to_str()?;
    let (_, stamp) = name.rsplit_once('-')?;
    let nanos: u64 = stamp.parse().ok()?;

    Some(std::time::SystemTime::UNIX_EPOCH + Duration::from_nanos(nanos))
}

/// Truncates a path component to `max_units` UTF-16 units without splitting a character.
///
/// The parking name appends a timestamp, and a theme id may already use the whole 255-unit
/// component budget, so the stem has to make room for it.
fn truncate_component(name: &str, max_units: usize) -> String {
    let mut truncated = String::new();
    let mut units = 0;

    for character in name.chars() {
        let character_units = character.len_utf16();
        if units + character_units > max_units {
            break;
        }
        truncated.push(character);
        units += character_units;
    }

    truncated
}

/// Removes one of this module's marker entries, whatever kind an archive shipped under
/// that name: a regular file, a directory or a link.
async fn remove_marker_entry(path: &Path) -> std::io::Result<()> {
    match fs::symlink_metadata(path).await {
        Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(path).await,
        Ok(_) => fs::remove_file(path).await,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

/// Puts a marker file back exactly as it was, best effort.
async fn restore_marker(directory: &Path, marker: &str, previous: Option<&[u8]>) {
    let path = directory.join(marker);
    let result = match previous {
        Some(bytes) => fs::write(&path, bytes).await,
        None => fs::remove_file(&path).await,
    };
    if let Err(error) = result {
        debug!(
            path = %path.display(),
            error = %error,
            "Failed to restore a marker file"
        );
    }
}

/// Best-effort removal of a staging directory.
async fn cleanup_dir(dir: &std::path::Path) {
    if dir.exists()
        && let Err(e) = fs::remove_dir_all(dir).await
    {
        warn!(dir = %dir.display(), error = %e, "Failed to clean up the staging directory");
    }
}

/// The directory an installed theme is parked in while its replacement is moved in.
fn backup_directory(theme_dir: &Path) -> PathBuf {
    let mut name = theme_dir
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_default();
    name.push(".old");

    theme_dir.with_file_name(name)
}

/// Moves `staging_dir` onto `theme_dir`, keeping the installed copy recoverable.
///
/// The previous directory is renamed aside first, so a failed move can put it back;
/// it is deleted only after the replacement is in place. A marked backup left by an
/// interrupted swap is restored before a fresh one is taken (the download lock rules
/// out a live writer).
async fn swap_staged_theme(
    staging_dir: &Path,
    theme_dir: &Path,
    scratch_directory: &Path,
) -> std::io::Result<()> {
    let Some(theme_id) = theme_dir.file_name().and_then(|name| name.to_str()) else {
        return Err(std::io::Error::other(format!(
            "theme directory {} has no usable name",
            theme_dir.display()
        )));
    };

    let backup_dir = backup_directory(theme_dir);
    let mut had_previous = theme_dir.is_dir();
    // Restores an unowned `<id>.old` parked for this swap if it fails.
    let mut parked_guard = ParkedRestoreGuard::new(backup_dir.clone());

    if backup_dir.is_dir() {
        // `<id>.old` may be an installed theme with that name; only a backup marked with
        // this very theme id may be touched. Anything else is parked in the cache, so the
        // update can proceed without deleting the user's directory.
        if !has_artifact_marker(&backup_dir, BACKUP_MARKER, theme_id) {
            if let Err(error) =
                park_unowned_directory(&backup_dir, scratch_directory, Some(&mut parked_guard))
                    .await
            {
                parked_guard.restore().await;
                return Err(error);
            }
        } else {
            // An earlier swap was interrupted after parking the old theme: the backup is
            // the only copy left, so put it back before taking a fresh one.
            if !theme_dir.is_dir() {
                fs::rename(&backup_dir, theme_dir).await?;
                let _ = fs::remove_file(theme_dir.join(BACKUP_MARKER)).await;
                had_previous = true;
            }

            if backup_dir.is_dir() {
                fs::remove_dir_all(&backup_dir).await?;
            }
        }
    }

    // A theme can ship a file named like the backup marker; it is put back when the swap
    // aborts instead of being left overwritten or deleted. Only a missing entry means
    // "no marker": an existing file is read within a bound, or the swap stops before it
    // is overwritten. An entry that is not a regular file is refused the same way —
    // writing through a link or over a directory would change something this swap cannot
    // restore.
    let marker_path = theme_dir.join(BACKUP_MARKER);
    let previous_marker = match fs::symlink_metadata(&marker_path).await {
        Ok(metadata) if metadata.is_file() => {
            if metadata.len() > MAX_BACKUP_MARKER_BYTES {
                parked_guard.restore().await;
                return Err(std::io::Error::other(format!(
                    "{} is larger than the {} bytes this swap preserves; move or shrink it before updating the theme",
                    marker_path.display(),
                    MAX_BACKUP_MARKER_BYTES
                )));
            }

            let mut bytes = Vec::new();
            let read_result = match std::fs::File::open(&marker_path) {
                Ok(file) => {
                    std::io::Read::take(file, MAX_BACKUP_MARKER_BYTES + 1).read_to_end(&mut bytes)
                }
                Err(error) => Err(error),
            };
            if let Err(error) = read_result {
                parked_guard.restore().await;
                return Err(error);
            }
            if bytes.len() as u64 > MAX_BACKUP_MARKER_BYTES {
                parked_guard.restore().await;
                return Err(std::io::Error::other(format!(
                    "{} grew past the {} bytes this swap preserves; move or shrink it before updating the theme",
                    marker_path.display(),
                    MAX_BACKUP_MARKER_BYTES
                )));
            }
            Some(bytes)
        }
        Ok(_) => {
            parked_guard.restore().await;
            return Err(std::io::Error::other(format!(
                "{} is not a regular file; the swap was stopped without changing it",
                marker_path.display()
            )));
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => {
            parked_guard.restore().await;
            return Err(error);
        }
    };

    if had_previous {
        // The marker has to be written before the rename: a drop between the rename and
        // the mark would leave an unmarked backup, which the next swap refuses to touch
        // and the cleanup will not collect. A pre-existing file of that name cannot be
        // preserved while the swap runs, but it is put back when the swap aborts.
        if !mark_artifact(theme_dir, BACKUP_MARKER, theme_id).await {
            restore_marker(theme_dir, BACKUP_MARKER, previous_marker.as_deref()).await;
            parked_guard.restore().await;
            return Err(std::io::Error::other(format!(
                "could not mark {} as the backup of this swap",
                theme_dir.display()
            )));
        }

        if let Err(error) = fs::rename(theme_dir, &backup_dir).await {
            restore_marker(theme_dir, BACKUP_MARKER, previous_marker.as_deref()).await;
            parked_guard.restore().await;
            return Err(error);
        }
    }

    if let Err(error) = fs::rename(staging_dir, theme_dir).await {
        if had_previous {
            match fs::rename(&backup_dir, theme_dir).await {
                Ok(()) => {
                    restore_marker(theme_dir, BACKUP_MARKER, previous_marker.as_deref()).await;
                }
                Err(restore) => {
                    error!(
                        theme_dir = %theme_dir.display(),
                        error = %restore,
                        "Failed to restore the previous theme after a failed swap"
                    );
                    // The old theme stays at `<id>.old`. Put a pre-existing marker file
                    // back byte-for-byte; when there was none, keep this swap's marker so
                    // the directory still proves it is `<id>`'s backup for the next swap.
                    match previous_marker.as_deref() {
                        Some(bytes) => {
                            restore_marker(&backup_dir, BACKUP_MARKER, Some(bytes)).await;
                        }
                        None => {
                            if !mark_artifact(&backup_dir, BACKUP_MARKER, theme_id).await {
                                warn!(
                                    backup_dir = %backup_dir.display(),
                                    "Failed to keep the backup marker after a failed rollback"
                                );
                            }
                        }
                    }
                }
            }
        }
        parked_guard.restore().await;
        return Err(error);
    }

    // Markers are internal and never part of an installed theme. An archive can carry
    // files with these names, and one left behind could forge ownership for a suffixed
    // id, so both are removed whatever kind of entry they are.
    for marker in [STAGING_MARKER, BACKUP_MARKER] {
        if let Err(error) = remove_marker_entry(&theme_dir.join(marker)).await {
            warn!(
                theme_dir = %theme_dir.display(),
                marker = marker,
                error = %error,
                "Failed to remove an internal marker from the installed theme"
            );
        }
    }

    if had_previous && let Err(error) = fs::remove_dir_all(&backup_dir).await {
        // The new theme is already in place; a leftover backup only costs disk.
        warn!(
            backup_dir = %backup_dir.display(),
            error = %error,
            "Failed to remove the previous theme after a successful swap"
        );
    }

    // The new theme is installed: only now does a displaced `<id>.old` move from the
    // protected recovery directory into the age-scanned orphan directory.
    if let Some(parked) = parked_guard.parked().cloned()
        && let Err(error) = finalize_parked_directory(&parked, scratch_directory).await
    {
        warn!(
            parked = %parked.display(),
            error = %error,
            "Failed to move a parked theme into the orphan directory; it stays protected in recovery"
        );
    }
    parked_guard.disarm();
    Ok(())
}

/// Whether a staging directory holds a theme the daemon can actually apply.
///
/// Runs the daemon's own [`dwall::ThemeValidator`] against the staging directory,
/// so "this download is accepted" and "the daemon can apply it" are the same
/// question rather than two answers that can drift apart. The validator is
/// addressed the way it expects — a themes directory plus a theme id — which the
/// staging path already is (`<themes_directory>/<id>.staging`).
fn verify_staged_theme(staging_dir: &Path, config: &dwall::Config) -> DwallSettingsResult<()> {
    let Some(themes_directory) = staging_dir.parent() else {
        return Err(DwallSettingsError::Other(format!(
            "Staging directory has no parent: {}",
            staging_dir.display()
        )));
    };

    let Some(theme_identifier) = staging_dir.file_name().and_then(|name| name.to_str()) else {
        return Err(DwallSettingsError::Other(format!(
            "Staging directory has no usable name: {}",
            staging_dir.display()
        )));
    };

    // `customized = false`: a download always lands in `themes_directory`, whose
    // layout the daemon reads as `<theme>/<image_format>/<n>.<ext>`.
    //
    // The uncached entry point matters here: `<id>.staging` is reused by every
    // download of one theme, so the daemon's path-keyed parse cache would hand back
    // the previous download's frames and image format.
    dwall::ThemeValidator::validate_uncached(
        themes_directory,
        theme_identifier,
        false,
        config.image_format(),
    )?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    use crate::network::testing::{TestServer, response};
    use crate::testing::ScratchDir;

    #[test]
    fn an_oversized_download_is_not_retried() {
        assert!(!is_retryable(&DwallSettingsError::DownloadTooLarge {
            limit: 1
        }));
        assert!(!is_retryable(&DwallSettingsError::Cancelled));
        assert!(is_retryable(&DwallSettingsError::Other(
            "connection reset".to_string()
        )));
    }

    /// An empty scratch themes directory of its own, so the tests can run in
    /// parallel without sharing a staging path.
    fn scratch_themes_directory(name: &str) -> ScratchDir {
        ScratchDir::new(&format!("downloader_{name}"))
    }

    fn config_for(themes_directory: &Path) -> dwall::Config {
        dwall::Config::default().with_themes_directory(themes_directory)
    }

    fn write_solar_json(theme: &Path, frames: &str) {
        fs::write(theme.join("solar.json"), frames).unwrap();
    }

    /// A legacy (`solar.json`) theme: images live under the config's format.
    fn write_layered_theme(theme: &Path) {
        fs::create_dir_all(theme.join("jpg")).unwrap();
        write_solar_json(
            theme,
            r#"[{"index": 0, "altitude": 10.0, "azimuth": 20.0}]"#,
        );
        fs::write(theme.join("jpg").join("1.jpg"), b"image").unwrap();
    }

    #[test]
    fn a_staged_legacy_theme_is_accepted() {
        let root = scratch_themes_directory("accept");
        let staging = root.join("Demo.staging");
        write_layered_theme(&staging);

        assert!(verify_staged_theme(&staging, &config_for(&root)).is_ok());
    }

    /// The extractor only strips a top-level directory when *every* entry shares
    /// it, so a release asset that gains one top-level file (`README.md`,
    /// `LICENSE`) unpacks to `<staging>/<Theme>/solar.json`. Accepting that would
    /// delete the working theme and leave a directory the daemon cannot read.
    #[test]
    fn a_stray_top_level_file_does_not_make_the_nested_theme_valid() {
        let root = scratch_themes_directory("nested");
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("README.md"), b"# release notes").unwrap();
        write_layered_theme(&staging.join("Demo"));

        assert!(verify_staged_theme(&staging, &config_for(&root)).is_err());
    }

    #[test]
    fn an_empty_staging_directory_is_rejected() {
        let root = scratch_themes_directory("empty");
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();

        assert!(verify_staged_theme(&staging, &config_for(&root)).is_err());
    }

    #[test]
    fn a_theme_missing_a_frame_image_is_rejected() {
        let root = scratch_themes_directory("missing_image");
        let staging = root.join("Demo.staging");
        fs::create_dir_all(staging.join("jpg")).unwrap();
        write_solar_json(
            &staging,
            r#"[{"index": 0, "altitude": 10.0, "azimuth": 20.0},
                {"index": 1, "altitude": 40.0, "azimuth": 90.0}]"#,
        );
        fs::write(staging.join("jpg").join("1.jpg"), b"image").unwrap();

        assert!(verify_staged_theme(&staging, &config_for(&root)).is_err());
    }

    #[test]
    fn a_staged_manifest_theme_uses_its_own_image_format() {
        let root = scratch_themes_directory("manifest");
        let staging = root.join("Demo.staging");
        fs::create_dir_all(staging.join("png")).unwrap();
        fs::write(
            staging.join("theme.toml"),
            r#"
schema = 1

[theme]
id = "demo"
name = "Demo"
author = "alice"
version = 1
created_at = 1700000000
image_format = "png"

[solar]
mode = "native"

[[solar.frames]]
index = 0
altitude = 10.0
azimuth = 20.0
"#,
        )
        .unwrap();
        fs::write(staging.join("png").join("1.png"), b"image").unwrap();

        assert!(verify_staged_theme(&staging, &config_for(&root)).is_ok());
    }

    #[test]
    fn a_staging_directory_without_a_usable_name_is_rejected() {
        let root = scratch_themes_directory("no_name");

        assert!(verify_staged_theme(&root, &config_for(&root)).is_err());
    }

    /// `<id>.staging` is reused by every download of one theme, so the second
    /// download has to be judged on its own files. The daemon's validator reads
    /// through a path-keyed cache, and its entry from the first check would
    /// otherwise decide the second.
    #[test]
    fn reusing_a_staging_directory_revalidates_its_new_contents() {
        let root = scratch_themes_directory("reused");
        let staging = root.join("Demo.staging");

        // First download: one frame with its image.
        write_layered_theme(&staging);
        assert!(verify_staged_theme(&staging, &config_for(&root)).is_ok());

        // Second download into the same path: two frames, one image missing.
        fs::remove_dir_all(&staging).unwrap();
        fs::create_dir_all(staging.join("jpg")).unwrap();
        write_solar_json(
            &staging,
            r#"[{"index": 0, "altitude": 10.0, "azimuth": 20.0},
                {"index": 1, "altitude": 40.0, "azimuth": 90.0}]"#,
        );
        fs::write(staging.join("jpg").join("1.jpg"), b"image").unwrap();

        assert!(verify_staged_theme(&staging, &config_for(&root)).is_err());
    }

    // ── scratch location ────────────────────────────────────────────────────

    /// The archive paths resolve into the app's cache, not into a themes root: every
    /// name inside a themes root is a legal theme id.
    #[test]
    fn download_archives_live_outside_every_themes_root() {
        let scratch = download_scratch_dir();
        let zip = ThemePathResolver::zip_path("Demo");
        let temp = ThemePathResolver::temp_zip_path("Demo");

        assert!(
            scratch.starts_with(&*dwall::DWALL_CACHE_DIR),
            "the scratch directory belongs to the cache: {scratch:?}"
        );
        assert!(zip.starts_with(&scratch), "{zip:?}");
        assert!(temp.starts_with(&scratch), "{temp:?}");
    }

    // ── swap ────────────────────────────────────────────────────────────────

    #[test]
    fn a_swap_replaces_the_installed_theme_and_leaves_no_backup() {
        let root = scratch_themes_directory("swap_ok");
        let theme_dir = root.join("Demo");
        let staging_dir = root.join("Demo.staging");
        let backup_dir = root.join("Demo.old");

        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("old.jpg"), b"old").unwrap();
        fs::create_dir_all(&staging_dir).unwrap();
        fs::write(staging_dir.join("new.jpg"), b"new").unwrap();
        // A marked backup left by an earlier crash is cleaned before the swap.
        fs::create_dir_all(&backup_dir).unwrap();
        fs::write(backup_dir.join("stale.jpg"), b"stale").unwrap();
        fs::write(backup_dir.join(BACKUP_MARKER), b"Demo").unwrap();

        runtime()
            .block_on(swap_staged_theme(
                &staging_dir,
                &theme_dir,
                &root.join("scratch"),
            ))
            .unwrap();

        assert!(theme_dir.join("new.jpg").is_file());
        assert!(!theme_dir.join("old.jpg").exists());
        assert!(!staging_dir.exists());
        assert!(!backup_dir.exists());
    }

    /// The reason the swap keeps a backup at all: a failed move must put the
    /// installed copy back instead of leaving the user with no theme.
    #[test]
    fn a_failed_swap_restores_the_installed_theme() {
        let root = scratch_themes_directory("swap_restore");
        let theme_dir = root.join("Demo");
        let staging_dir = root.join("Demo.staging");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("old.jpg"), b"old").unwrap();
        // No staging directory: the second rename fails after the first succeeded.

        let error = runtime()
            .block_on(swap_staged_theme(
                &staging_dir,
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect_err("the staging directory does not exist");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(theme_dir.join("old.jpg").is_file());
        assert!(!root.join("Demo.old").exists());
    }

    /// Paths parked out of a themes root into `scratch`, by file-name prefix.
    fn parked_entries(scratch: &Path, prefix: &str) -> Vec<PathBuf> {
        let orphaned = scratch.join("orphaned");
        let Ok(entries) = fs::read_dir(&orphaned) else {
            return Vec::new();
        };

        entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with(prefix))
            })
            .collect()
    }

    fn remove_parked(scratch: &Path, prefix: &str) {
        for path in parked_entries(scratch, prefix) {
            let _ = fs::remove_dir_all(path);
        }
    }

    /// A theme id is a directory name, so `<id>.old` can be an installed theme; the swap
    /// must not delete it. It is parked in the cache and the update proceeds.
    #[test]
    fn an_installed_theme_named_like_the_backup_is_parked_not_deleted() {
        let root = scratch_themes_directory("swap_backup_name");
        let theme_dir = root.join("Demo");
        let staging_dir = root.join("Demo.staging");
        let installed_like_artifact = root.join("Demo.old");
        remove_parked(&root.join("scratch"), "Demo.old-");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("old.jpg"), b"old").unwrap();
        fs::create_dir_all(&staging_dir).unwrap();
        fs::write(staging_dir.join("new.jpg"), b"new").unwrap();
        fs::create_dir_all(&installed_like_artifact).unwrap();
        fs::write(installed_like_artifact.join("solar.json"), "[]").unwrap();

        runtime()
            .block_on(swap_staged_theme(
                &staging_dir,
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect("the update proceeds after parking the directory it cannot own");

        assert!(
            theme_dir.join("new.jpg").is_file(),
            "the new theme is installed"
        );
        assert!(
            !installed_like_artifact.exists(),
            "the user's directory is moved out of the themes root"
        );
        let parked = parked_entries(&root.join("scratch"), "Demo.old-");
        assert_eq!(parked.len(), 1, "{parked:?}");
        assert!(
            parked[0].join("solar.json").is_file(),
            "the user's copy survives in the cache"
        );
        remove_parked(&root.join("scratch"), "Demo.old-");

        let _ = fs::remove_dir_all(&root);
    }

    /// A swap interrupted after parking the old theme leaves the marked backup as the
    /// only copy; the next attempt puts it back before taking a fresh backup.
    #[test]
    fn an_interrupted_swap_is_restored_before_the_next_one() {
        let root = scratch_themes_directory("swap_interrupted");
        let theme_dir = root.join("Demo");
        let staging_dir = root.join("Demo.staging");
        let backup_dir = root.join("Demo.old");
        fs::create_dir_all(&backup_dir).unwrap();
        fs::write(backup_dir.join("old.jpg"), b"old").unwrap();
        fs::write(backup_dir.join(BACKUP_MARKER), b"Demo").unwrap();
        fs::create_dir_all(&staging_dir).unwrap();
        fs::write(staging_dir.join("new.jpg"), b"new").unwrap();

        runtime()
            .block_on(swap_staged_theme(
                &staging_dir,
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect("the interrupted swap has to recover");

        assert!(theme_dir.join("new.jpg").is_file());
        assert!(!backup_dir.exists(), "the backup was consumed by the swap");
        assert!(!staging_dir.exists());

        let _ = fs::remove_dir_all(&root);
    }

    /// A theme can ship a file named like the backup marker; an aborted swap must put it
    /// back instead of leaving the installed payload changed.
    #[test]
    fn an_aborted_swap_restores_a_preexisting_backup_marker() {
        let root = scratch_themes_directory("marker_restore");
        let theme_dir = root.join("Demo");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("solar.json"), "[]").unwrap();
        fs::write(theme_dir.join(BACKUP_MARKER), "user data").unwrap();
        // No staging directory: the replacement rename fails after the marker was written.

        let error = runtime()
            .block_on(swap_staged_theme(
                &root.join("Demo.staging"),
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect_err("the staging directory does not exist");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert_eq!(
            fs::read_to_string(theme_dir.join(BACKUP_MARKER)).unwrap(),
            "user data",
            "the theme's own file is restored, not deleted"
        );
        assert!(theme_dir.join("solar.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// A theme's own file named like the marker is not loaded without a bound: the swap
    /// refuses an oversized one before it writes or renames anything.
    #[test]
    fn an_oversized_backup_marker_file_stops_the_swap_untouched() {
        let root = scratch_themes_directory("marker_too_large");
        let theme_dir = root.join("Demo");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("solar.json"), "[]").unwrap();
        let marker = theme_dir.join(BACKUP_MARKER);
        fs::write(&marker, vec![b'x'; MAX_BACKUP_MARKER_BYTES as usize + 1]).unwrap();
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("new.jpg"), b"new").unwrap();

        let error = runtime()
            .block_on(swap_staged_theme(
                &staging,
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect_err("an oversized marker file is not loaded");

        assert!(
            error.to_string().contains("larger than"),
            "unexpected error: {error}"
        );
        assert_eq!(
            fs::metadata(&marker).unwrap().len(),
            MAX_BACKUP_MARKER_BYTES + 1,
            "the theme's file is left untouched"
        );
        assert!(theme_dir.join("solar.json").is_file());
        assert!(staging.join("new.jpg").is_file(), "nothing was moved yet");

        let _ = fs::remove_dir_all(&root);
    }

    /// An entry at the marker path that is not a regular file is refused before the swap
    /// can write to it or remove it on an abort.
    #[test]
    fn a_non_file_backup_marker_stops_the_swap_untouched() {
        let root = scratch_themes_directory("marker_not_file");
        let theme_dir = root.join("Demo");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("solar.json"), "[]").unwrap();
        fs::create_dir(theme_dir.join(BACKUP_MARKER)).unwrap();
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("new.jpg"), b"new").unwrap();

        let error = runtime()
            .block_on(swap_staged_theme(
                &staging,
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect_err("a directory at the marker path is not a marker file");

        assert!(
            error.to_string().contains("not a regular file"),
            "unexpected error: {error}"
        );
        assert!(theme_dir.join(BACKUP_MARKER).is_dir());
        assert!(theme_dir.join("solar.json").is_file());
        assert!(staging.join("new.jpg").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// An archive can carry files named like the internal markers; they must not survive
    /// installation and make a suffixed theme look like a download artifact.
    #[test]
    fn archive_supplied_markers_are_removed_when_a_theme_is_installed() {
        let root = scratch_themes_directory("forged_marker");
        let theme_dir = root.join("Demo.staging");
        let staging_dir = root.join("Demo.staging.staging");
        fs::create_dir_all(&staging_dir).unwrap();
        fs::write(staging_dir.join("solar.json"), "[]").unwrap();
        // A crafted archive for id `Demo.staging` can ship these two entries; the backup
        // marker is a directory, which a plain remove_file would leave behind.
        fs::write(staging_dir.join(STAGING_MARKER), "Demo").unwrap();
        fs::create_dir(staging_dir.join(BACKUP_MARKER)).unwrap();
        fs::write(staging_dir.join(BACKUP_MARKER).join("inner"), b"x").unwrap();

        runtime()
            .block_on(swap_staged_theme(
                &staging_dir,
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect("the theme installs");

        assert!(theme_dir.join("solar.json").is_file());
        assert!(!theme_dir.join(STAGING_MARKER).exists());
        assert!(
            !theme_dir.join(BACKUP_MARKER).exists(),
            "an archive-supplied marker directory is removed too"
        );

        // The prefix theme `Demo` exists, so a forged marker would have made cleanup
        // treat `Demo.staging` as an artifact; it must survive.
        fs::create_dir(root.join("Demo")).unwrap();
        fs::write(root.join("Demo").join("solar.json"), "[]").unwrap();
        assert_eq!(
            cleanup_partials_older_than(&root, &root.join("scratch"), Duration::ZERO),
            0
        );
        assert!(theme_dir.join("solar.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// The staging directory is created exclusively: a directory that appeared after the
    /// ownership check is left untouched and the attempt stops.
    #[test]
    fn an_existing_staging_directory_is_not_adopted() {
        let root = scratch_themes_directory("staging_exclusive");
        let staging = root.join("Demo.staging");
        fs::create_dir(&staging).unwrap();
        fs::write(staging.join("solar.json"), "[]").unwrap();

        let error = runtime()
            .block_on(create_staging_directory(&root, &staging))
            .expect_err("an existing directory is not adopted");

        assert!(
            error.to_string().contains("appeared while the download"),
            "{error}"
        );
        assert!(
            staging.join("solar.json").is_file(),
            "the existing directory is untouched"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// On a fresh profile the themes root does not exist yet; creating the staging
    /// directory exclusively has to create the root first.
    #[test]
    fn a_missing_themes_root_is_created_for_the_staging_directory() {
        let root = scratch_themes_directory("staging_fresh_root");
        let missing_root = root.join("themes");
        assert!(!missing_root.exists());

        runtime()
            .block_on(create_staging_directory(
                &missing_root,
                &missing_root.join("Demo.staging"),
            ))
            .expect("the themes root is created");

        assert!(missing_root.join("Demo.staging").is_dir());

        let _ = fs::remove_dir_all(&root);
    }

    /// One entry that cannot be overwritten must not stop the rest of a restore.
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn copy_tree_over_continues_past_an_unwritable_target() {
        let root = scratch_themes_directory("copy_over_partial");
        let source = root.join("source");
        let parked = root.join("parked");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&parked).unwrap();
        fs::write(parked.join("a.txt"), b"a").unwrap();
        fs::write(parked.join("b.txt"), b"b").unwrap();
        let blocked = source.join("a.txt");
        fs::write(&blocked, b"old").unwrap();
        let mut permissions = fs::metadata(&blocked).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&blocked, permissions).unwrap();

        let error = copy_tree_over(&parked, &source)
            .expect_err("the read-only target cannot be overwritten");

        assert!(error.kind() != std::io::ErrorKind::NotFound);
        assert_eq!(
            fs::read(source.join("b.txt")).unwrap(),
            b"b",
            "the other entries are restored even though one failed"
        );

        let mut permissions = fs::metadata(&blocked).unwrap().permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&blocked, permissions).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    /// The overlap preflight covers every direction the cleanup guard does.
    #[test]
    fn cache_overlap_preflight_detects_every_direction() {
        let root = scratch_themes_directory("overlap_helper");
        let scratch = root.join("cache").join("downloads");
        let orphaned = scratch.join("orphaned");
        std::fs::create_dir_all(&orphaned).unwrap();

        assert!(!cache_overlaps_theme_roots(
            &[&root.join("themes")],
            &scratch
        ));
        assert!(cache_overlaps_theme_roots(&[&scratch], &scratch));
        assert!(cache_overlaps_theme_roots(&[&orphaned], &scratch));
        assert!(cache_overlaps_theme_roots(&[&root], &scratch));
        assert!(cache_overlaps_theme_roots(
            &[&scratch.join("sub")],
            &scratch
        ));

        let _ = fs::remove_dir_all(&root);
    }

    /// Startup cleanup runs on a blocking thread and takes the same lock a download uses:
    /// it must wait for an in-flight download (the lock is held here by the test) and
    /// `blocking_lock` inside spawn_blocking must not panic.
    #[test]
    fn cleanup_waits_for_the_download_lock() {
        let root = scratch_themes_directory("cleanup_lock_wait");
        let other = scratch_themes_directory("cleanup_lock_wait_other");
        let scratch_root = scratch_themes_directory("cleanup_lock_wait_scratch");
        let scratch = scratch_root.to_path_buf();
        std::fs::create_dir_all(scratch.join("orphaned")).unwrap();
        std::fs::create_dir(scratch.join("orphaned").join("Old-1")).unwrap();

        let done = Arc::new(AtomicBool::new(false));
        let done_in_task = Arc::clone(&done);
        let themes = root.to_path_buf();
        let customized = other.to_path_buf();
        let cleanup_scratch = scratch.clone();
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();

        runtime().block_on(async {
            let guard = DOWNLOAD_LOCK.lock().await;
            let handle = tokio::task::spawn_blocking(move || {
                // Signal that the task is now running, so the negative check below
                // cannot pass merely because the blocking pool has not started it yet.
                let _ = started_tx.send(());
                let removed = cleanup_stale_partials_in(&themes, &customized, &cleanup_scratch);
                done_in_task.store(true, Ordering::SeqCst);
                removed
            });

            started_rx.await.expect("the blocking task started");
            tokio::time::sleep(Duration::from_millis(100)).await;
            assert!(
                !done.load(Ordering::SeqCst),
                "cleanup must wait while a download holds the lock"
            );

            drop(guard);
            assert_eq!(handle.await.expect("the blocking task runs"), 1);
        });

        assert!(done.load(Ordering::SeqCst));
        assert!(!scratch.join("orphaned").join("Old-1").exists());
        let _ = fs::remove_dir_all(&root);
    }

    /// Parking refuses a directory tree containing a junction/link, leaves the source
    /// untouched, and does not copy the link target into the cache.
    #[cfg(windows)]
    #[test]
    fn parking_refuses_a_tree_containing_a_junction() {
        let root = scratch_themes_directory("parking_junction");
        let scratch_root = scratch_themes_directory("parking_junction_scratch");
        let scratch = &*scratch_root;
        let target = scratch_root.join("outside_target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("secret.txt"), b"outside").unwrap();
        let source = root.join("Summer.staging");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("solar.json"), "[]").unwrap();
        let linked = source.join("linked");
        let created = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&linked)
            .arg(&target)
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !created {
            eprintln!("skipping: could not create a junction in this environment");
            return;
        }

        let error = runtime()
            .block_on(park_unowned_directory(&source, scratch, None))
            .expect_err("a tree with a link is not parked");

        assert!(error.to_string().contains("symbolic link"), "{error}");
        assert!(
            source.join("solar.json").is_file(),
            "the source tree is left untouched"
        );
        let recovery = scratch.join("recovery");
        let leftovers: Vec<_> = fs::read_dir(&recovery)
            .map(|entries| entries.flatten().collect())
            .unwrap_or_default();
        assert!(
            leftovers.is_empty(),
            "the partial copy is removed: {leftovers:?}"
        );

        let _ = fs::remove_dir_all(&root);
    }
    /// An existing ancestor is resolved even when the leaf does not exist yet.
    #[test]
    fn path_contains_resolves_an_existing_ancestor_when_the_leaf_is_missing() {
        let root = scratch_themes_directory("ancestor_resolve");
        let existing = root.join("existing");
        std::fs::create_dir_all(&existing).unwrap();
        let missing_child = existing.join("missing").join("deeper");

        assert!(path_contains(&existing, &missing_child));
        assert!(!path_contains(&missing_child, &existing));
        assert!(
            resolved_components(&missing_child)
                .unwrap()
                .starts_with(&resolved_components(&existing).unwrap())
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// A junction alias in an existing ancestor is resolved before its missing child exists.
    #[cfg(windows)]
    #[test]
    fn path_contains_resolves_a_junction_with_a_missing_child() {
        let root = scratch_themes_directory("junction_alias");
        let target = root.join("cache_downloads");
        std::fs::create_dir_all(&target).unwrap();
        let alias = root.join("ThemeAlias");
        let created = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&alias)
            .arg(&target)
            .status()
            .map(|status| status.success())
            .unwrap_or(false);
        if !created {
            eprintln!("skipping: could not create a junction in this environment");
            return;
        }

        let missing = alias.join("missing").join("child");
        assert!(
            path_contains(&target, &missing),
            "the alias prefix is resolved even though the leaf is missing"
        );
        assert!(
            path_contains(&alias, &missing),
            "the raw prefix still matches"
        );
        assert!(!path_contains(&missing, &alias));

        let _ = std::fs::remove_dir_all(&root);
    }

    /// Copies kept in `<scratch>/recovery` are not aged by cleanup: the directory exists so
    /// a parked copy survives an interrupted removal.
    #[test]
    fn a_recovery_copy_is_not_aged_by_cleanup() {
        let root = scratch_themes_directory("recovery_kept");
        let scratch_root = scratch_themes_directory("recovery_kept_scratch");
        let scratch = &*scratch_root;
        let recovery = scratch.join("recovery");
        std::fs::create_dir_all(recovery.join("Demo.staging-1")).unwrap();
        std::fs::write(recovery.join("Demo.staging-1").join("solar.json"), "[]").unwrap();

        assert_eq!(
            cleanup_partials_older_than(&root, scratch, Duration::ZERO),
            0,
            "the recovery directory is not an age-scanned cache directory"
        );
        assert!(recovery.join("Demo.staging-1").join("solar.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// Parking hands the protected copy to the guard before removing the source, so an
    /// explicit restore after parking puts the user's theme back.
    #[test]
    fn a_guard_armed_by_parking_restores_the_theme_when_restored() {
        let root = scratch_themes_directory("parking_guard");
        let scratch_root = scratch_themes_directory("parking_guard_scratch");
        let scratch = &*scratch_root;
        let source = root.join("Summer.staging");
        std::fs::create_dir_all(&source).unwrap();
        std::fs::write(source.join("solar.json"), "[]").unwrap();

        let mut guard = ParkedRestoreGuard::new(source.clone());
        let parked = runtime()
            .block_on(park_unowned_directory(&source, scratch, Some(&mut guard)))
            .expect("the directory is parked");
        assert!(!source.exists());
        assert!(parked.join("solar.json").is_file());

        runtime().block_on(guard.restore());
        assert!(
            source.join("solar.json").is_file(),
            "restoring the guard puts the user's theme back"
        );
        assert!(!parked.exists());

        let _ = fs::remove_dir_all(&root);
    }

    /// Restoring puts the parked directory back after a failed update; when the original
    /// path is occupied the complete copy is kept where it already is in `recovery`, not
    /// in the age-scanned orphan directory.
    #[test]
    fn a_parked_directory_is_restored_after_a_failed_update() {
        let root = scratch_themes_directory("parked_restore");
        let original = root.join("Summer.staging");
        let parked = root.join("parked");
        std::fs::create_dir_all(&parked).unwrap();
        std::fs::write(parked.join("solar.json"), "[]").unwrap();

        let mut guard = ParkedRestoreGuard::new(original.clone());
        guard.set(parked.clone());
        runtime().block_on(guard.restore());
        assert!(original.join("solar.json").is_file());
        assert!(!parked.exists());

        // The original path is occupied again: the parked copy is left where it already
        // is (the protected recovery directory).
        std::fs::create_dir_all(&parked).unwrap();
        std::fs::write(parked.join("solar.json"), "[]").unwrap();
        let mut guard = ParkedRestoreGuard::new(original.clone());
        guard.set(parked.clone());
        runtime().block_on(guard.restore());
        assert!(original.join("solar.json").is_file());
        assert!(
            parked.join("solar.json").is_file(),
            "the complete copy stays protected in recovery"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// A failed swap must not lose the user's unowned `<id>.old` directory it parked.
    #[test]
    fn a_failed_swap_puts_a_parked_backup_directory_back() {
        let root = scratch_themes_directory("swap_parked_restore");
        let theme_dir = root.join("Demo");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("old.jpg"), b"old").unwrap();
        let user_old = root.join("Demo.old");
        fs::create_dir_all(&user_old).unwrap();
        fs::write(user_old.join("solar.json"), "[]").unwrap();
        // No staging directory: the swap fails after parking Demo.old and renaming Demo.

        let error = runtime()
            .block_on(swap_staged_theme(
                &root.join("Demo.staging"),
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect_err("the staging directory does not exist");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(theme_dir.join("old.jpg").is_file(), "the theme is restored");
        assert!(
            user_old.join("solar.json").is_file(),
            "the user's Demo.old is back in the themes root"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// A source left partially deleted by a failed parking removal is restored from the
    /// complete parked copy by copying over it, not by deleting it again.
    #[test]
    fn a_copy_over_restores_a_partially_deleted_theme() {
        let root = scratch_themes_directory("copy_over");
        let source = root.join("Demo.staging");
        let parked = root.join("parked");
        fs::create_dir_all(&source).unwrap();
        fs::write(source.join("kept.jpg"), b"kept").unwrap();
        fs::create_dir_all(parked.join("jpg")).unwrap();
        fs::write(parked.join("kept.jpg"), b"kept").unwrap();
        fs::write(parked.join("jpg").join("1.jpg"), b"frame").unwrap();
        fs::write(parked.join("solar.json"), "[]").unwrap();

        copy_tree_over(&parked, &source).expect("the parked copy is copied back");

        assert!(source.join("kept.jpg").is_file());
        assert!(source.join("jpg").join("1.jpg").is_file());
        assert!(source.join("solar.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// The recovery matters when the replacement then fails: the restored old theme must
    /// be back in place, not lost together with the backup. Before the recovery existed
    /// this state left no theme at all.
    #[test]
    fn an_interrupted_swap_stays_recoverable_when_the_replacement_fails() {
        let root = scratch_themes_directory("swap_interrupted_fail");
        let theme_dir = root.join("Demo");
        let staging_dir = root.join("Demo.staging");
        let backup_dir = root.join("Demo.old");
        fs::create_dir_all(&backup_dir).unwrap();
        fs::write(backup_dir.join("old.jpg"), b"old").unwrap();
        fs::write(backup_dir.join(BACKUP_MARKER), b"Demo").unwrap();
        // No installed directory and no staging directory: the swap recovers the backup,
        // then the replacement rename fails and has to put it back again.

        let error = runtime()
            .block_on(swap_staged_theme(
                &staging_dir,
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect_err("the staging directory does not exist");

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(
            theme_dir.join("old.jpg").is_file(),
            "the only copy is back in place"
        );
        assert!(
            !backup_dir.exists(),
            "the backup was consumed by the recovery"
        );
        assert!(!theme_dir.join(BACKUP_MARKER).exists());

        let _ = fs::remove_dir_all(&root);
    }

    // ── staging ownership ───────────────────────────────────────────────────

    /// `<id>.staging` is also a legal theme directory name; a directory without the
    /// marker belongs to the user and is parked instead of deleted.
    #[test]
    fn an_installed_theme_named_like_the_staging_directory_is_parked() {
        let root = scratch_themes_directory("staging_installed");
        let staging = root.join("Installed.staging");
        remove_parked(&root.join("scratch"), "Installed.staging-");
        write_layered_theme(&staging);

        let parked = runtime()
            .block_on(clear_previous_staging(
                &root,
                &root.join("scratch"),
                &staging,
                None,
            ))
            .expect("the directory is parked, not refused")
            .expect("a parked path");

        assert!(
            !staging.exists(),
            "the themes root is cleared for the download"
        );
        assert!(
            parked.starts_with(root.join("scratch").join("recovery")),
            "the parked copy is held in the protected recovery directory: {parked:?}"
        );
        assert!(
            parked.join("solar.json").is_file(),
            "the user's copy survives in the cache"
        );
        let _ = fs::remove_dir_all(&parked);

        let _ = fs::remove_dir_all(&root);
    }

    /// Artifacts from the previous layout carry an empty marker; they are parked too,
    /// so an upgrade cannot leave a download permanently refused.
    #[test]
    fn an_old_layout_staging_directory_is_parked() {
        let root = scratch_themes_directory("staging_old_layout");
        let staging = root.join("OldLayout.staging");
        remove_parked(&root.join("scratch"), "OldLayout.staging-");
        write_layered_theme(&staging);
        fs::write(staging.join(STAGING_MARKER), b"").unwrap();

        let parked = runtime()
            .block_on(clear_previous_staging(
                &root,
                &root.join("scratch"),
                &staging,
                None,
            ))
            .expect("an old-layout artifact is parked")
            .expect("a parked path");

        assert!(!staging.exists());
        assert!(parked.starts_with(root.join("scratch").join("recovery")));
        let _ = fs::remove_dir_all(&parked);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_marked_staging_directory_is_cleared() {
        let root = scratch_themes_directory("staging_marked");
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("leftover.jpg"), b"old").unwrap();
        fs::write(staging.join(STAGING_MARKER), b"Demo").unwrap();

        runtime()
            .block_on(clear_previous_staging(
                &root,
                &root.join("scratch"),
                &staging,
                None,
            ))
            .expect("a marked staging directory is this module's to clear");

        assert!(!staging.exists());

        let _ = fs::remove_dir_all(&root);
    }

    /// The marker records the id it belongs to: a directory whose marker names another
    /// theme is not ours and is parked.
    #[test]
    fn a_marker_for_another_theme_is_not_ours() {
        let root = scratch_themes_directory("marker_other_id");
        let staging = root.join("OtherId.staging");
        remove_parked(&root.join("scratch"), "OtherId.staging-");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("solar.json"), "[]").unwrap();
        fs::write(staging.join(STAGING_MARKER), "Other").unwrap();

        let parked = runtime()
            .block_on(clear_previous_staging(
                &root,
                &root.join("scratch"),
                &staging,
                None,
            ))
            .expect("a marker for another id is parked, not trusted")
            .expect("a parked path");

        assert!(!staging.exists());
        assert!(parked.starts_with(root.join("scratch").join("recovery")));
        let _ = fs::remove_dir_all(&parked);

        let _ = fs::remove_dir_all(&root);
    }

    /// A marker that cannot be written aborts the swap before anything is renamed.
    #[test]
    #[allow(clippy::permissions_set_readonly_false)]
    fn a_marker_that_cannot_be_written_aborts_the_swap() {
        let root = scratch_themes_directory("marker_unwritable");
        let theme_dir = root.join("Demo");
        fs::create_dir_all(&theme_dir).unwrap();
        fs::write(theme_dir.join("solar.json"), "[]").unwrap();
        let marker = theme_dir.join(BACKUP_MARKER);
        fs::write(&marker, "user data").unwrap();
        // A read-only file makes the marker write fail; reading it for preservation works.
        let mut permissions = fs::metadata(&marker).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&marker, permissions).unwrap();
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("new.jpg"), b"new").unwrap();

        let error = runtime()
            .block_on(swap_staged_theme(
                &staging,
                &theme_dir,
                &root.join("scratch"),
            ))
            .expect_err("an unmarked backup cannot be recovered later");

        assert!(error.to_string().contains("could not mark"), "{error}");
        assert_eq!(
            fs::read_to_string(&marker).unwrap(),
            "user data",
            "the theme's own file is untouched by the failed mark"
        );
        assert!(theme_dir.join("solar.json").is_file());
        assert!(staging.join("new.jpg").is_file());

        let mut permissions = fs::metadata(&marker).unwrap().permissions();
        permissions.set_readonly(false);
        fs::set_permissions(&marker, permissions).unwrap();
        let _ = fs::remove_dir_all(&root);
    }

    // ── stage_archive ───────────────────────────────────────────────────────

    /// Builds a zip archive at `path` from `(name, contents)` pairs.
    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        use std::io::Write;
        use zip::CompressionMethod;
        use zip::write::SimpleFileOptions;

        let file = fs::File::create(path).unwrap();
        let mut writer = zip::ZipWriter::new(file);
        let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

        for (name, contents) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(contents).unwrap();
        }

        writer.finish().unwrap();
    }

    fn runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
    }

    #[test]
    fn a_staged_archive_is_extracted_and_the_archive_is_removed() {
        let root = scratch_themes_directory("stage_ok");
        let temp_path = root.join("Demo.zip.tmp");
        let zip_path = root.join("Demo.zip");
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();
        write_zip(
            &temp_path,
            &[("Demo/solar.json", b"[]"), ("Demo/jpg/1.jpg", b"x")],
        );

        runtime()
            .block_on(stage_archive(
                &temp_path,
                &zip_path,
                &staging,
                Arc::new(AtomicBool::new(false)),
            ))
            .unwrap();

        assert!(staging.join("solar.json").is_file());
        assert!(
            !zip_path.exists(),
            "the intermediate archive must not survive"
        );
        assert!(!temp_path.exists());
    }

    /// The leak this closes: `remove_file` used to be the last statement of the
    /// extraction chain, so a failed extraction left the archive behind forever.
    #[test]
    fn a_failed_extraction_still_removes_the_archive() {
        let root = scratch_themes_directory("stage_corrupt");
        let temp_path = root.join("Demo.zip.tmp");
        let zip_path = root.join("Demo.zip");
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();
        // Not a zip at all: `extract_zip` fails after the rename.
        fs::write(&temp_path, b"<html>not a zip</html>").unwrap();

        let result = runtime().block_on(stage_archive(
            &temp_path,
            &zip_path,
            &staging,
            Arc::new(AtomicBool::new(false)),
        ));

        assert!(result.is_err());
        assert!(
            !zip_path.exists(),
            "a failed extraction must not leave the archive on disk"
        );
    }

    /// A cancel that arrives before the extraction starts must stop the move,
    /// remove the intermediate archive, and keep the staging directory empty. (A cancel
    /// that lands mid-extraction is covered by the extractor's own test.)
    #[test]
    fn a_cancelled_extraction_removes_the_archive() {
        let root = scratch_themes_directory("stage_cancelled");
        let temp_path = root.join("Demo.zip.tmp");
        let zip_path = root.join("Demo.zip");
        let staging = root.join("Demo.staging");
        fs::create_dir_all(&staging).unwrap();
        write_zip(
            &temp_path,
            &[("Demo/solar.json", b"[]"), ("Demo/jpg/1.jpg", b"x")],
        );

        let cancel = Arc::new(AtomicBool::new(true));
        let result = runtime().block_on(stage_archive(&temp_path, &zip_path, &staging, cancel));

        assert!(matches!(result, Err(DwallSettingsError::Cancelled)));
        assert!(!zip_path.exists(), "the archive must be removed on cancel");
        assert!(!temp_path.exists());
        assert!(
            !staging.join("solar.json").exists(),
            "a cancelled extraction must not install files"
        );
    }
    // ── ScratchGuard ────────────────────────────────────────────────────────

    /// Dropping the future is what cancelling an invoke does; the scratch paths must
    /// not survive it.
    #[test]
    fn a_dropped_scratch_guard_removes_the_staging_directory_and_archives() {
        let root = scratch_themes_directory("scratch_drop");
        let staging = root.join("Demo.staging");
        let zip_path = root.join("Demo.zip");
        let temp_path = root.join("Demo.zip.tmp");
        fs::create_dir_all(&staging).unwrap();
        fs::write(&temp_path, b"partial").unwrap();
        fs::write(&zip_path, b"archive").unwrap();

        drop(ScratchGuard::new(
            staging.clone(),
            zip_path.clone(),
            temp_path.clone(),
        ));

        assert!(!staging.exists(), "the staging directory must go");
        assert!(!zip_path.exists(), "the intermediate archive must go");
        assert!(!temp_path.exists(), "the partial download must go");

        let _ = fs::remove_dir_all(&root);
    }

    /// The failure path keeps a non-empty partial on purpose, so the guard is disarmed
    /// once the explicit cleanup has decided what to keep.
    #[test]
    fn a_disarmed_scratch_guard_removes_nothing() {
        let root = scratch_themes_directory("scratch_disarmed");
        let staging = root.join("Demo.staging");
        let temp_path = root.join("Demo.zip.tmp");
        fs::create_dir_all(&staging).unwrap();
        fs::write(&temp_path, b"partial").unwrap();

        let mut guard =
            ScratchGuard::new(staging.clone(), root.join("Demo.zip"), temp_path.clone());
        guard.disarm();
        drop(guard);

        assert!(
            temp_path.exists(),
            "a disarmed guard must leave the partial alone"
        );
        assert!(staging.exists(), "a disarmed guard removes nothing");

        let _ = fs::remove_dir_all(&root);
    }

    /// The guard is only armed once the download has created the staging directory; an
    /// unarmed guard must not delete a directory that belongs to the user.
    #[test]
    fn an_unarmed_scratch_guard_removes_nothing_until_it_is_armed() {
        let root = scratch_themes_directory("scratch_unarmed");
        let staging = root.join("Summer.staging");
        fs::create_dir_all(&staging).unwrap();
        fs::write(staging.join("solar.json"), "[]").unwrap();

        drop(ScratchGuard::disarmed(
            staging.clone(),
            root.join("Demo.zip"),
            root.join("Demo.zip.tmp"),
        ));
        assert!(
            staging.join("solar.json").is_file(),
            "an unarmed guard deletes nothing"
        );

        let mut guard = ScratchGuard::disarmed(
            staging.clone(),
            root.join("Demo.zip"),
            root.join("Demo.zip.tmp"),
        );
        guard.arm();
        drop(guard);
        assert!(
            !staging.exists(),
            "an armed guard owns the paths it was given"
        );

        let _ = fs::remove_dir_all(&root);
    }

    // ── stale partials ──────────────────────────────────────────────────────

    /// A partial is kept so the next attempt can resume it; every artifact of an
    /// interrupted download is collected once it is old enough, and an installed theme
    /// is never touched.
    #[test]
    fn stale_download_artifacts_are_removed_and_installed_themes_are_kept() {
        let root = scratch_themes_directory("partials");
        let dir = &*root;
        // The cache scratch directory lives outside the themes root, as it does in the app.
        let scratch_root = scratch_themes_directory("partials_scratch");
        let scratch = &*scratch_root;
        std::fs::create_dir_all(scratch).unwrap();
        std::fs::write(scratch.join("Old.zip.tmp"), b"partial").unwrap();
        std::fs::write(scratch.join("New.zip.tmp"), b"partial").unwrap();
        std::fs::write(scratch.join("Theme.zip"), b"archive").unwrap();
        // A user's own archive in the themes root is not this app's to remove.
        std::fs::write(dir.join("Backup.zip"), b"mine").unwrap();
        // Files in the themes root are never ours: no layout that wrote one marked it, so
        // neither old partials nor archives can be told apart from a user's file.
        std::fs::write(dir.join("Legacy.zip.tmp"), b"partial").unwrap();
        std::fs::write(dir.join("Demo.zip"), b"archive").unwrap();
        std::fs::create_dir(dir.join("Demo.staging")).unwrap();
        std::fs::write(dir.join("Demo.staging").join("solar.json"), "[]").unwrap();
        std::fs::write(dir.join("Demo.staging").join(STAGING_MARKER), "Demo").unwrap();
        std::fs::create_dir(dir.join("Demo.old")).unwrap();
        std::fs::write(dir.join("Demo.old").join(BACKUP_MARKER), "Demo").unwrap();
        // The replacement the backup was taken for: without it the backup is the only
        // copy left and must stay.
        std::fs::create_dir(dir.join("Demo")).unwrap();
        std::fs::write(dir.join("Demo").join("solar.json"), "[]").unwrap();
        std::fs::create_dir(dir.join("Big Sur")).unwrap();
        std::fs::write(dir.join("Big Sur").join("solar.json"), "[]").unwrap();

        // Fresh files: nothing is old enough to be abandoned, and a download may
        // still be running.
        assert_eq!(
            cleanup_partials_older_than(dir, scratch, Duration::from_secs(3_600)),
            0
        );
        assert!(scratch.join("Old.zip.tmp").exists());

        assert_eq!(cleanup_partials_older_than(dir, scratch, Duration::ZERO), 5);
        for artifact in ["Old.zip.tmp", "New.zip.tmp", "Theme.zip"] {
            assert!(
                !scratch.join(artifact).exists(),
                "{artifact} must be collected"
            );
        }
        for artifact in ["Demo.staging", "Demo.old"] {
            assert!(!dir.join(artifact).exists(), "{artifact} must be collected");
        }
        for user_file in ["Demo.zip", "Legacy.zip.tmp"] {
            assert!(
                dir.join(user_file).is_file(),
                "{user_file} is a file in the themes root and is left alone"
            );
        }
        assert!(
            scratch.is_dir(),
            "the scratch directory is left in place for a download starting at the same time"
        );
        assert!(
            dir.join("Backup.zip").is_file(),
            "a user archive in the themes root is not ours to remove"
        );
        assert!(
            dir.join("Big Sur").join("solar.json").is_file(),
            "an installed theme is not an artifact"
        );
    }

    /// A finished archive in the themes root carries no marker, so it cannot be told
    /// apart from a user's file and is never collected.
    #[test]
    fn a_root_archive_is_not_an_artifact() {
        let root = scratch_themes_directory("root_archive");
        let dir = &*root;
        std::fs::write(dir.join("Demo.zip"), b"archive").unwrap();
        std::fs::write(dir.join("Backup.zip"), b"mine").unwrap();

        assert_eq!(
            cleanup_partials_older_than(dir, &dir.join("scratch"), Duration::ZERO),
            0
        );
        assert!(dir.join("Demo.zip").is_file());
        assert!(dir.join("Backup.zip").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// Parking a directory must not let it inherit the source's timestamp: the cleanup
    /// measures the parking time encoded in the parked name, so an old user directory
    /// survives its first cleanup run.
    #[test]
    fn a_parked_directory_is_aged_from_its_parking_time() {
        let root = scratch_themes_directory("parked_age");
        let dir = &*root;
        let scratch_root = scratch_themes_directory("parked_age_scratch");
        let scratch = &*scratch_root;
        let source = dir.join("Summer.staging");
        std::fs::create_dir(&source).unwrap();
        std::fs::write(source.join("solar.json"), "[]").unwrap();

        let parked = runtime()
            .block_on(park_unowned_directory(&source, scratch, None))
            .expect("the directory is parked");

        assert!(!source.exists());
        assert!(parked.join("solar.json").is_file());
        assert_eq!(
            cleanup_partials_older_than(dir, scratch, STALE_PARTIAL_MAX_AGE),
            0,
            "a freshly parked copy is not old enough to collect"
        );
        assert!(parked.join("solar.json").is_file());

        // A parking timestamp from long ago is collectable; the age comes from the
        // name, not from the source directory's own timestamp.
        std::fs::create_dir_all(scratch.join("orphaned")).unwrap();
        std::fs::create_dir(scratch.join("orphaned").join("Old.staging-1")).unwrap();
        assert_eq!(
            cleanup_partials_older_than(dir, scratch, STALE_PARTIAL_MAX_AGE),
            1
        );
        assert!(!scratch.join("orphaned").join("Old.staging-1").exists());
        assert!(
            parked.join("solar.json").is_file(),
            "a parked copy still in recovery is not aged"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// A configured themes root that points into the cache orphan directory is still the
    /// user's themes root, not a pile of parked copies.
    #[test]
    fn an_orphan_directory_used_as_the_themes_root_is_not_collected() {
        let root = scratch_themes_directory("orphan_namespace");
        let scratch = root.join("scratch");
        let orphaned = scratch.join("orphaned");
        std::fs::create_dir_all(&orphaned).unwrap();
        std::fs::create_dir(orphaned.join("Summer")).unwrap();
        std::fs::write(orphaned.join("Summer").join("solar.json"), "[]").unwrap();

        assert_eq!(
            cleanup_partials_older_than(&orphaned, &scratch, Duration::ZERO),
            0,
            "the themes root is not treated as a parked copy"
        );
        assert!(orphaned.join("Summer").join("solar.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// The same protection holds when the configured path differs only in case.
    #[test]
    fn an_orphan_path_in_another_case_is_not_collected() {
        let root = scratch_themes_directory("orphan_case");
        let scratch = root.join("scratch");
        let orphaned = scratch.join("orphaned");
        std::fs::create_dir_all(&orphaned).unwrap();
        std::fs::create_dir(orphaned.join("Summer")).unwrap();
        std::fs::write(orphaned.join("Summer").join("solar.json"), "[]").unwrap();
        let varied = PathBuf::from(orphaned.to_string_lossy().to_uppercase());

        assert_eq!(
            cleanup_partials_older_than(&varied, &scratch, Duration::ZERO),
            0,
            "case does not hide the overlap"
        );
        assert!(orphaned.join("Summer").join("solar.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// A themes root that contains the cache scratch directory is not scanned as cache:
    /// none of its files may be collected.
    #[test]
    fn a_themes_root_above_the_scratch_directory_is_not_scanned_as_cache() {
        let root = scratch_themes_directory("cache_under_themes");
        let scratch = root.join("downloads");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(scratch.join("Demo.zip.tmp"), b"partial").unwrap();
        std::fs::write(scratch.join("User.zip"), b"user").unwrap();

        assert_eq!(
            cleanup_partials_older_than(&root, &scratch, Duration::ZERO),
            0
        );
        assert!(scratch.join("Demo.zip.tmp").is_file());
        assert!(scratch.join("User.zip").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// A cache directory configured as the themes root is still a themes root.
    #[test]
    fn a_cache_directory_used_as_the_themes_root_is_not_scanned_as_cache() {
        let root = scratch_themes_directory("cache_as_themes");
        let scratch = root.join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::write(scratch.join("Demo.zip.tmp"), b"partial").unwrap();

        assert_eq!(
            cleanup_partials_older_than(&scratch, &scratch, Duration::ZERO),
            0
        );
        assert!(scratch.join("Demo.zip.tmp").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// The customized themes root is guarded like the download root: pointing it into
    /// the cache orphan directory must not turn its themes into parked copies.
    #[test]
    fn a_customized_root_inside_the_orphan_directory_is_not_collected() {
        // Siblings: the download root does not overlap the cache, so only the customized
        // root can trigger the guard.
        let root = scratch_themes_directory("custom_orphan_themes");
        let scratch_root = scratch_themes_directory("custom_orphan_scratch");
        let scratch = &*scratch_root;
        let orphaned = scratch.join("orphaned");
        std::fs::create_dir_all(&orphaned).unwrap();
        std::fs::create_dir(orphaned.join("Summer")).unwrap();
        std::fs::write(orphaned.join("Summer").join("solar.json"), "[]").unwrap();

        assert_eq!(
            cleanup_for_roots(&[&root, &orphaned], scratch, Duration::ZERO),
            0,
            "the customized root overlaps the cache, so neither cache scan runs"
        );
        assert!(orphaned.join("Summer").join("solar.json").is_file());

        let _ = fs::remove_dir_all(&root);
    }

    /// The window between renaming the old installation aside and renaming the new one
    /// in leaves the backup as the only copy; it must outlive the cleanup.
    #[test]
    fn an_interrupted_swap_keeps_its_only_backup() {
        let root = scratch_themes_directory("backup_only");
        let dir = &*root;
        std::fs::create_dir(dir.join("Demo.old")).unwrap();
        std::fs::write(dir.join("Demo.old").join("solar.json"), "[]").unwrap();
        std::fs::write(dir.join("Demo.old").join(BACKUP_MARKER), "Demo").unwrap();

        assert_eq!(
            cleanup_partials_older_than(dir, &dir.join("scratch"), Duration::ZERO),
            0
        );
        assert!(
            dir.join("Demo.old").join("solar.json").is_file(),
            "the only recoverable copy must not be deleted"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// A theme id is a directory name, so an installed theme may end in one of the
    /// artifact suffixes; only a marked directory is an artifact.
    #[test]
    fn installed_themes_named_like_artifacts_are_kept() {
        let root = scratch_themes_directory("artifact_names");
        let dir = &*root;

        for name in ["Summer.old", "Summer.staging", "Summer.zip"] {
            let theme = dir.join(name);
            std::fs::create_dir_all(&theme).unwrap();
            std::fs::write(theme.join("solar.json"), "[]").unwrap();
        }

        assert_eq!(
            cleanup_partials_older_than(dir, &dir.join("scratch"), Duration::ZERO),
            0
        );
        for name in ["Summer.old", "Summer.staging", "Summer.zip"] {
            assert!(
                dir.join(name).join("solar.json").is_file(),
                "{name} is an installed theme, not an artifact"
            );
        }

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_missing_themes_directory_has_nothing_to_clean() {
        assert_eq!(
            cleanup_partials_older_than(
                Path::new("no/such/themes"),
                Path::new("no/such/scratch"),
                Duration::ZERO
            ),
            0
        );
    }

    // ── is_retryable ────────────────────────────────────────────────────────

    #[test]
    fn a_cancelled_download_is_not_retried() {
        assert!(!is_retryable(&DwallSettingsError::Cancelled));
    }

    #[test]
    fn an_ordinary_failure_is_retried() {
        assert!(is_retryable(&DwallSettingsError::Other(
            "connection reset".to_string()
        )));
        assert!(is_retryable(&DwallSettingsError::Io(
            std::io::Error::other("disk full")
        )));
    }
    /// A status the server will repeat: a release asset that was replaced (404), a
    /// private repository (403). Only the two client errors that clear up on their own
    /// stay retryable.
    #[test]
    fn a_rejected_request_is_not_retryable() {
        for rejected in [
            reqwest::StatusCode::NOT_FOUND,
            reqwest::StatusCode::FORBIDDEN,
            reqwest::StatusCode::BAD_REQUEST,
        ] {
            assert!(is_rejected_status(rejected), "{rejected}");
        }

        for transient in [
            reqwest::StatusCode::REQUEST_TIMEOUT,
            reqwest::StatusCode::TOO_MANY_REQUESTS,
            reqwest::StatusCode::INTERNAL_SERVER_ERROR,
            reqwest::StatusCode::OK,
        ] {
            assert!(!is_rejected_status(transient), "{transient}");
        }
    }

    /// The renderer decides "the user cancelled" by matching this text
    /// (`isCancellation`), so the variant's message is part of the contract.
    #[test]
    fn the_cancellation_message_stays_what_the_renderer_matches() {
        assert_eq!(
            DwallSettingsError::Cancelled.to_string(),
            "Download cancelled"
        );
    }

    // ── Partial downloads ───────────────────────────────────────────────────

    fn downloader() -> ThemeDownloader {
        ThemeDownloader::new(HttpClient::new(None).unwrap())
    }

    #[test]
    fn a_non_empty_partial_download_is_kept_for_the_next_attempt() {
        let root = scratch_themes_directory("keep_partial");
        let temp_path = root.join("Demo.zip.tmp");
        fs::write(&temp_path, b"partial").unwrap();
        fs::write(
            partial_source_path(&temp_path),
            b"https://example.test/Demo.zip",
        )
        .unwrap();

        runtime().block_on(
            downloader().handle_download_error(&temp_path, &DwallSettingsError::Cancelled),
        );

        assert_eq!(
            fs::read(&temp_path).unwrap(),
            b"partial",
            "a non-empty partial is what the next attempt resumes from"
        );
        assert!(
            partial_source_path(&temp_path).exists(),
            "the resume needs its source marker too"
        );
    }

    #[test]
    fn an_empty_partial_download_is_removed() {
        let root = scratch_themes_directory("drop_empty");
        let temp_path = root.join("Demo.zip.tmp");
        fs::write(&temp_path, b"").unwrap();
        fs::write(
            partial_source_path(&temp_path),
            b"https://example.test/Demo.zip",
        )
        .unwrap();

        runtime().block_on(
            downloader().handle_download_error(&temp_path, &DwallSettingsError::Cancelled),
        );

        assert!(
            !temp_path.exists(),
            "a zero-byte leftover has nothing to resume from"
        );
        assert!(
            !partial_source_path(&temp_path).exists(),
            "the marker of a discarded partial is removed too"
        );
    }

    #[test]
    fn an_oversized_partial_download_is_removed_instead_of_resumed() {
        let root = scratch_themes_directory("drop_oversized");
        let temp_path = root.join("Demo.zip.tmp");
        fs::write(&temp_path, b"too much").unwrap();
        fs::write(
            partial_source_path(&temp_path),
            b"https://example.test/Demo.zip",
        )
        .unwrap();

        runtime().block_on(downloader().handle_download_error(
            &temp_path,
            &DwallSettingsError::DownloadTooLarge { limit: 1 },
        ));

        assert!(
            !temp_path.exists(),
            "resuming an oversized transfer can only fail again"
        );
        assert!(
            !partial_source_path(&temp_path).exists(),
            "the marker of a discarded partial is removed too"
        );
    }

    /// The downloader reads the bytes already on disk and asks for the rest: this is
    /// the arithmetic download_file cannot do on its own.
    #[test]
    fn download_with_retry_resumes_from_the_bytes_already_on_disk() {
        let root = scratch_themes_directory("resume_retry");
        let temp_path = root.join("Demo.zip.tmp");
        fs::write(&temp_path, b"aaaa").unwrap();

        let server = TestServer::new(response("206 Partial Content", b"bbbb"));
        // The partial is only resumable when it came from this same URL.
        fs::write(partial_source_path(&temp_path), &server.url).unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let no_emitter: Option<&ProgressEmitter<'_, tauri::Wry>> = None;

        runtime()
            .block_on(downloader().download_with_retry(
                &server.url,
                &temp_path,
                &cancel,
                no_emitter,
                "Demo",
            ))
            .unwrap();

        assert_eq!(fs::read(&temp_path).unwrap(), b"aaaabbbb");
        assert!(
            server
                .request_head()
                .to_lowercase()
                .contains("range: bytes=4-"),
            "the partial file's length has to become the range start: {}",
            server.request_head()
        );
    }

    /// A server error is retried, and the second attempt gets the scripted success:
    /// this is what the scripted fixture is for.
    #[test]
    fn download_with_retry_tries_again_after_a_server_error() {
        let root = scratch_themes_directory("retry");
        let temp_path = root.join("Demo.zip.tmp");

        let server = TestServer::scripted(vec![
            response("500 Internal Server Error", b"nope"),
            response("200 OK", b"archive"),
        ]);
        let cancel = Arc::new(AtomicBool::new(false));
        let no_emitter: Option<&ProgressEmitter<'_, tauri::Wry>> = None;

        runtime()
            .block_on(downloader().download_with_retry(
                &server.url,
                &temp_path,
                &cancel,
                no_emitter,
                "Demo",
            ))
            .unwrap();

        assert_eq!(fs::read(&temp_path).unwrap(), b"archive");
        assert_eq!(
            server.requests().len(),
            2,
            "the failed attempt has to be retried"
        );
    }

    /// A partial cut from one URL must not be continued from another: the old HTTP
    /// mirror's prefix could otherwise be spliced onto the new source's bytes and still
    /// form a zip.
    #[test]
    fn download_with_retry_discards_a_partial_from_a_different_source() {
        let root = scratch_themes_directory("resume_different_source");
        let temp_path = root.join("Demo.zip.tmp");
        fs::write(&temp_path, b"old").unwrap();
        fs::write(
            partial_source_path(&temp_path),
            "http://old.insecure.example/Demo.zip",
        )
        .unwrap();

        let server = TestServer::new(response("200 OK", b"fresh"));
        let cancel = Arc::new(AtomicBool::new(false));
        let no_emitter: Option<&ProgressEmitter<'_, tauri::Wry>> = None;

        runtime()
            .block_on(downloader().download_with_retry(
                &server.url,
                &temp_path,
                &cancel,
                no_emitter,
                "Demo",
            ))
            .unwrap();

        assert_eq!(fs::read(&temp_path).unwrap(), b"fresh");
        assert!(
            !server.request_head().to_lowercase().contains("range:"),
            "a partial from another source must not be resumed: {}",
            server.request_head()
        );
        assert!(
            !partial_source_path(&temp_path).exists(),
            "the source marker is removed when the transfer completes"
        );

        let _ = fs::remove_dir_all(&root);
    }

    /// Partials written before the source marker existed cannot be attributed to a URL;
    /// they are discarded once rather than risk splicing an old insecure prefix.
    #[test]
    fn download_with_retry_discards_a_partial_without_a_source_marker() {
        let root = scratch_themes_directory("resume_legacy_partial");
        let temp_path = root.join("Demo.zip.tmp");
        fs::write(&temp_path, b"old").unwrap();

        let server = TestServer::new(response("200 OK", b"fresh"));
        let cancel = Arc::new(AtomicBool::new(false));
        let no_emitter: Option<&ProgressEmitter<'_, tauri::Wry>> = None;

        runtime()
            .block_on(downloader().download_with_retry(
                &server.url,
                &temp_path,
                &cancel,
                no_emitter,
                "Demo",
            ))
            .unwrap();

        assert_eq!(fs::read(&temp_path).unwrap(), b"fresh");
        assert!(
            !server.request_head().to_lowercase().contains("range:"),
            "a partial with no recorded source must not be resumed: {}",
            server.request_head()
        );

        let _ = fs::remove_dir_all(&root);
    }
}
