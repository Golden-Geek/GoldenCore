//! A user-bound DPAPI envelope, written atomically. The OS lock serializes rotating
//! refresh tokens across app instances, including the network round trip.
use super::*;
use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;

const STORE: &str = "Could not access protected ChatGPT account storage.";
const MAX_FILE: u64 = 4 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
pub(super) struct Vault {
    pub host: String,
    pub active: Option<String>,
    pub welcomed: bool,
    pub accounts: Vec<Account>,
}

pub(super) struct Store {
    _lock: File,
    dir: PathBuf,
    pub vault: Vault,
}

impl Store {
    pub(super) async fn open(app: String) -> Result<Self, String> {
        tauri::async_runtime::spawn_blocking(move || {
            let dir = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .or_else(dirs::data_local_dir)
                .ok_or(STORE)?
                .join(app)
                .join("accounts");
            Self::at(dir)
        })
        .await
        .map_err(|_| STORE)?
    }

    pub(super) fn at(dir: PathBuf) -> Result<Self, String> {
        if !cfg!(windows) {
            return Err("Protected ChatGPT storage is currently available on Windows.".into());
        }
        fs::create_dir_all(&dir).map_err(|_| STORE)?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("chatgpt.lock"))
            .map_err(|_| STORE)?;
        lock.try_lock()
            .map_err(|_| "Another account operation is in progress. Try again shortly.")?;
        let path = dir.join("chatgpt.bin");
        let vault = if path.try_exists().map_err(|_| STORE)? {
            if fs::metadata(&path).map_err(|_| STORE)?.len() > MAX_FILE {
                return Err(STORE.into());
            }
            serde_json::from_slice(&protect(fs::read(path).map_err(|_| STORE)?, false)?).map_err(|_| STORE)?
        } else {
            Vault {
                host: format!("urn:uuid:{}", uuid::Uuid::new_v4()),
                active: None,
                welcomed: false,
                accounts: vec![],
            }
        };
        Ok(Self {
            _lock: lock,
            dir,
            vault,
        })
    }

    pub(super) fn save(&self) -> Result<(), String> {
        let bytes = protect(serde_json::to_vec(&self.vault).map_err(|_| STORE)?, true)?;
        if bytes.len() as u64 > MAX_FILE {
            return Err(STORE.into());
        }
        let mut file = tempfile::NamedTempFile::new_in(&self.dir).map_err(|_| STORE)?;
        file.write_all(&bytes).map_err(|_| STORE)?;
        file.as_file().sync_all().map_err(|_| STORE)?;
        file.persist(self.dir.join("chatgpt.bin")).map_err(|_| STORE)?;
        Ok(())
    }
}

#[cfg(windows)]
fn protect(mut bytes: Vec<u8>, encrypt: bool) -> Result<Vec<u8>, String> {
    use windows::Win32::{
        Foundation::{HLOCAL, LocalFree},
        Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData},
    };
    let input = CRYPT_INTEGER_BLOB {
        cbData: bytes.len().try_into().map_err(|_| STORE)?,
        pbData: bytes.as_mut_ptr(),
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: input lives for the call. DPAPI returns a LocalAlloc buffer on success.
    unsafe {
        if encrypt {
            CryptProtectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        } else {
            CryptUnprotectData(&input, None, None, None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut output)
        }
        .map_err(|_| STORE)?;
        if output.pbData.is_null() {
            return Err(STORE.into());
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

#[cfg(not(windows))]
fn protect(_: Vec<u8>, _: bool) -> Result<Vec<u8>, String> {
    Err(STORE.into())
}
