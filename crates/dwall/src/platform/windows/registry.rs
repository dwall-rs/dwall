//! Windows Registry client for system configuration access.

use windows::{
    Win32::{
        Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, WIN32_ERROR},
        System::Registry::{
            HKEY, HKEY_CURRENT_USER, REG_SAM_FLAGS, REG_VALUE_TYPE, RegCloseKey, RegDeleteValueW,
            RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
        },
    },
    core::PCWSTR,
};

use crate::utils::WideStringExt;

/// Registry operation errors
#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    /// Failed to open registry key
    #[error("Failed to open registry key: {0:?}")]
    Open(WIN32_ERROR),

    /// Failed to query registry value
    #[error("Failed to query registry value: {0:?}")]
    Query(WIN32_ERROR),

    /// Failed to set registry value
    #[error("Failed to set registry value: {0:?}")]
    Set(WIN32_ERROR),

    /// Failed to close registry handle
    #[error("Failed to close registry handle: {0:?}")]
    Close(WIN32_ERROR),

    /// Failed to delete registry key
    #[error("Failed to delete registry key: {0:?}")]
    Delete(WIN32_ERROR),
}

type RegistryResult<T> = Result<T, RegistryError>;

/// RAII wrapper for Windows registry key handles
pub struct RegistryKey {
    hkey: HKEY,
    path: String,
}

impl RegistryKey {
    /// Open a registry key with specified access rights
    pub fn open(path: &str, access: REG_SAM_FLAGS) -> RegistryResult<Self> {
        debug!(path = path, "Attempting to open registry key");
        let wide_path = Vec::from_str(path);
        let mut hkey = HKEY::default();

        let result = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(wide_path.as_ptr()),
                None,
                access,
                &mut hkey,
            )
        };

        match result {
            ERROR_SUCCESS => {
                debug!(path = path, "Successfully opened registry key");
                Ok(Self {
                    hkey,
                    path: path.to_string(),
                })
            }
            err => {
                error!(
                    path = path,
                    error_code = err.0,
                    "Failed to open registry key"
                );
                Err(RegistryError::Open(err))
            }
        }
    }

    /// Query registry value.
    ///
    /// A missing value is still an error so callers that know it must exist can tell,
    /// but it is not logged as an error here: absence is an ordinary answer for optional
    /// settings. Use [`query_optional`](Self::query_optional) when absence is expected.
    /// A buffer that is too small (`ERROR_MORE_DATA`) is likewise a caller-handled
    /// probe, logged at debug rather than error.
    pub fn query(
        &self,
        name: &str,
        data_type: Option<*mut REG_VALUE_TYPE>,
        data: Option<*mut u8>,
        data_size: Option<*mut u32>,
    ) -> RegistryResult<()> {
        trace!(
            path = self.path,
            name = name,
            "Attempting to query registry value"
        );

        let value_name_wide = Vec::from_str(name);
        let value_name = PCWSTR(value_name_wide.as_ptr());

        let result =
            unsafe { RegQueryValueExW(self.hkey, value_name, None, data_type, data, data_size) };

        match result {
            ERROR_SUCCESS => {
                debug!(pointer = ?data, "Retrieved data from registry");
                Ok(())
            }
            ERROR_FILE_NOT_FOUND => Err(RegistryError::Query(result)),
            ERROR_MORE_DATA => {
                debug!(
                    name = name,
                    "Registry value is larger than the supplied buffer"
                );
                Err(RegistryError::Query(result))
            }
            _ => {
                error!(
                    name = name,
                    error_code = result.0,
                    "Failed to query registry value"
                );
                Err(RegistryError::Query(result))
            }
        }
    }

    /// Query a registry value where a missing value is a normal answer.
    ///
    /// Returns `Ok(None)` when the value does not exist (without an error log),
    /// `Ok(Some(()))` when it was read into the supplied buffers, and `Err` for any
    /// real failure (access denied, a buffer that is too small, ...).
    pub fn query_optional(
        &self,
        name: &str,
        data_type: Option<*mut REG_VALUE_TYPE>,
        data: Option<*mut u8>,
        data_size: Option<*mut u32>,
    ) -> RegistryResult<Option<()>> {
        match self.query(name, data_type, data, data_size) {
            Ok(()) => Ok(Some(())),
            Err(RegistryError::Query(error)) if error == ERROR_FILE_NOT_FOUND => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Set a registry value
    pub fn set(&self, name: &str, value_type: REG_VALUE_TYPE, data: &[u8]) -> RegistryResult<()> {
        let value_name_wide = Vec::from_str(name);
        let value_name = PCWSTR(value_name_wide.as_ptr());

        unsafe {
            let result = RegSetValueExW(self.hkey, value_name, None, value_type, Some(data));

            match result {
                ERROR_SUCCESS => {
                    debug!(name = name, "Successfully set registry value");
                    Ok(())
                }
                err => {
                    error!(
                        name = name,
                        error_code = err.0,
                        "Failed to set registry value"
                    );
                    Err(RegistryError::Set(err))
                }
            }
        }
    }

    /// Delete a registry value
    pub fn delete(&self, name: &str) -> RegistryResult<()> {
        let value_name_wide = Vec::from_str(name);
        let value_name = PCWSTR(value_name_wide.as_ptr());

        unsafe {
            let result = RegDeleteValueW(self.hkey, value_name);

            match result {
                ERROR_SUCCESS => {
                    debug!(name = name, "Successfully deleted registry value");
                    Ok(())
                }
                ERROR_FILE_NOT_FOUND => {
                    warn!(name = name, "Registry value not found, skipping deletion");
                    Ok(())
                }
                err => {
                    error!(
                        name = name,
                        error_code = err.0,
                        "Failed to delete registry value"
                    );
                    Err(RegistryError::Delete(err))
                }
            }
        }
    }
}

impl Drop for RegistryKey {
    fn drop(&mut self) {
        trace!(path = self.path, "Automatically closing registry key");
        unsafe {
            let err = RegCloseKey(self.hkey);
            if err != ERROR_SUCCESS {
                warn!(
                    path = self.path,
                    error_code = err.0,
                    "Failed to close registry key on drop"
                );
            } else {
                debug!(path = self.path, "Successfully closed registry key");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows::Win32::System::Registry::{KEY_READ, KEY_WRITE, REG_DWORD, REG_SZ};

    use super::*;

    /// Only HKCU\Software is touched: it always exists for the user running the test.
    /// The tests write only uniquely named scratch values directly under it and delete
    /// each one after the assertion; no real setting (the Personalize values, the Run
    /// entry) is read, written or deleted. Deleting a name that does not exist is a no-op.
    const SAFE_KEY: &str = "Software";

    fn unique_name(prefix: &str) -> String {
        format!("{prefix}_{}", std::process::id())
    }

    #[test]
    fn registry_delete_of_a_missing_value_succeeds() {
        let key = RegistryKey::open(SAFE_KEY, KEY_WRITE).expect("HKCU Software opens");
        let missing = unique_name("DwallTestMissingValue");

        // Deleting a value that was never written is the documented cleanup path:
        // uninstalling auto-start twice must not fail.
        match key.delete(&missing) {
            Ok(()) => {}
            Err(error) => panic!("deleting a missing value must succeed, got {error}"),
        }
    }

    /// A missing value is a normal answer for `query_optional` (and is not an error
    /// log), while the strict `query` still reports it as `Query(ERROR_FILE_NOT_FOUND)`.
    #[test]
    fn query_optional_returns_none_for_a_missing_value() {
        let key = RegistryKey::open(SAFE_KEY, KEY_READ).expect("HKCU Software opens");
        let missing = unique_name("DwallTestOptionalMissing");
        let mut size = 4u32;

        assert!(
            matches!(
                key.query_optional(&missing, None, None, Some(&mut size)),
                Ok(None)
            ),
            "a missing optional value is not an error"
        );
        assert!(
            matches!(
                key.query(&missing, None, None, Some(&mut size)),
                Err(RegistryError::Query(error)) if error == ERROR_FILE_NOT_FOUND
            ),
            "the strict query still distinguishes a missing value"
        );
    }

    /// A present value is read through `query_optional`; a buffer that is too small is
    /// still a real error (`ERROR_MORE_DATA`), not a missing value.
    #[test]
    fn query_optional_reads_a_present_value_and_keeps_more_data_an_error() {
        let key = RegistryKey::open(SAFE_KEY, KEY_READ | KEY_WRITE).expect("HKCU Software opens");
        let name = unique_name("DwallTestOptionalPresent");
        key.set(&name, REG_DWORD, &7u32.to_le_bytes())
            .expect("scratch value is written");

        let mut data = 0u32;
        let mut size = std::mem::size_of_val(&data) as u32;
        let mut data_type = REG_SZ;
        let read = key.query_optional(
            &name,
            Some(std::ptr::addr_of_mut!(data_type)),
            Some(std::ptr::addr_of_mut!(data) as *mut u8),
            Some(&mut size),
        );
        assert!(matches!(read, Ok(Some(()))), "a present value is Some");
        assert_eq!(data, 7);
        assert_eq!(data_type, REG_DWORD);
        assert_eq!(size, 4);

        let mut tiny = [0u8; 2];
        let mut tiny_size = tiny.len() as u32;
        let too_small =
            key.query_optional(&name, None, Some(tiny.as_mut_ptr()), Some(&mut tiny_size));
        assert!(
            matches!(too_small, Err(RegistryError::Query(error)) if error == ERROR_MORE_DATA),
            "a too-small buffer is a real error, not a missing value"
        );

        key.delete(&name).expect("scratch value is removed");
    }

    #[test]
    fn registry_open_of_a_missing_key_errors() {
        let path = format!("{SAFE_KEY}\\DwallTest_{}\\Missing", std::process::id());

        match RegistryKey::open(&path, KEY_READ) {
            Ok(_) => panic!("opening '{path}' must fail"),
            Err(RegistryError::Open(error)) => {
                assert_eq!(
                    error, ERROR_FILE_NOT_FOUND,
                    "a missing key is reported as such"
                );
            }
            Err(other) => panic!("expected an open error, got {other}"),
        }
    }
}
