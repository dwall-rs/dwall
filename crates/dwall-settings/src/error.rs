use dwall::RegistryError;
use serde::{Serialize, Serializer};

use crate::filesystem::DirectoryMoveError;

pub type DwallSettingsResult<T, E = DwallSettingsError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum DwallSettingsError {
    #[error(transparent)]
    Tauri(#[from] tauri::Error),
    #[error(transparent)]
    Update(#[from] tauri_plugin_updater::Error),
    #[error(transparent)]
    Request(#[from] reqwest::Error),
    #[error(transparent)]
    Zip(#[from] zip::result::ZipError),
    #[error(transparent)]
    Dwall(#[from] dwall::error::DwallError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Windows(#[from] windows::core::Error),
    #[error(transparent)]
    Registry(#[from] RegistryError),
    #[error(transparent)]
    NulError(#[from] std::ffi::NulError),
    #[error("Failed to spawn daemon: {0}")]
    Daemon(String),
    /// The user cancelled the download.
    ///
    /// A variant of its own so the retry loop can tell "the user asked us to stop"
    /// from "the transfer failed", which used to be a string comparison. The message
    /// is what the renderer matches on (`isCancellation`), so it stays as it was.
    #[error("Download cancelled")]
    Cancelled,
    /// The transfer would have written more than the caller allowed.
    ///
    /// A variant of its own for the same reason as [`Self::Cancelled`]: the retry loop
    /// has to tell it from a flaky transfer. The server answered the same way once and
    /// will answer the same way again, so retrying only writes the same bytes again.
    #[error("Download exceeds the {limit} byte limit")]
    DownloadTooLarge { limit: u64 },
    #[error(transparent)]
    Logger(#[from] log::SetLoggerError),
    #[error(transparent)]
    DirectoryMove(#[from] DirectoryMoveError),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    TomlDeserialize(#[from] toml::de::Error),
    #[error("{0}")]
    Other(String),
}

/// Replaces every URL in `text` with `<url>`.
///
/// `reqwest` appends the request URL to its `Display` ("error sending request for url
/// (…)"), and a private mirror template can embed a token in that URL. The text is
/// shown in the window and written to the log file the window links to, so neither may
/// carry it; the host is what diagnosis needs and it is not what is secret.
pub fn redact_urls(text: &str) -> String {
    let mut redacted = String::with_capacity(text.len());
    let mut rest = text;

    loop {
        let http = rest.find("http://");
        let https = rest.find("https://");
        let start = match (http, https) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (Some(a), None) | (None, Some(a)) => Some(a),
            (None, None) => None,
        };
        let Some(start) = start else {
            redacted.push_str(rest);
            return redacted;
        };

        redacted.push_str(&rest[..start]);

        let after = &rest[start..];
        let end = after
            .find(|character: char| {
                character.is_whitespace() || matches!(character, ')' | ']' | '}' | '"' | '\'')
            })
            .unwrap_or(after.len());

        redacted.push_str("<url>");
        rest = &after[end..];
    }
}

impl Serialize for DwallSettingsError {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&redact_urls(&self.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The exact shape `reqwest` produces, which is what used to reach the log and the
    /// window with a token in it.
    #[test]
    fn a_request_error_loses_its_url() {
        let message = "error sending request for url (https://user:token@ghproxy.example/https://github.com/dwall-rs/dwall/releases/download/v1/setup.exe)";

        assert_eq!(
            redact_urls(message),
            "error sending request for url (<url>)"
        );
    }

    #[test]
    fn a_message_without_a_url_is_unchanged() {
        assert_eq!(redact_urls("Disk full"), "Disk full");
    }

    #[test]
    fn every_url_is_replaced_and_the_text_between_them_survives() {
        let message = "a https://one.example/x b http://two.example/y) c";

        assert_eq!(redact_urls(message), "a <url> b <url>) c");
    }
}
