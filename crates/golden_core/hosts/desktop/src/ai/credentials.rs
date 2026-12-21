use windows::{
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CRED_MAX_CREDENTIAL_BLOB_SIZE, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW,
            CredFree, CredReadW, CredWriteW,
        },
    },
    core::{HSTRING, PWSTR},
};

const STORE_ERROR: &str = "Windows Credential Manager is unavailable.";

pub(super) fn read(target: &str) -> Result<Option<String>, &'static str> {
    let mut raw = std::ptr::null_mut();
    // SAFETY: CredReadW initializes raw on success. Its blob is valid until CredFree.
    unsafe {
        if let Err(error) = CredReadW(&HSTRING::from(target), CRED_TYPE_GENERIC, None, &mut raw) {
            return if error.code() == ERROR_NOT_FOUND.to_hresult() {
                Ok(None)
            } else {
                Err(STORE_ERROR)
            };
        }
        let entry = &*raw;
        let size = entry.CredentialBlobSize;
        let secret = if entry.CredentialBlob.is_null() || size == 0 || size > CRED_MAX_CREDENTIAL_BLOB_SIZE {
            None
        } else {
            let bytes = std::slice::from_raw_parts(entry.CredentialBlob, size as usize);
            std::str::from_utf8(bytes).ok().map(str::to_owned)
        };
        CredFree(raw.cast());
        secret
            .map(Some)
            .ok_or("The stored credential is invalid. Save a new API key.")
    }
}

pub(super) fn write(target: &str, secret: &str) -> Result<(), &'static str> {
    if secret.is_empty()
        || secret.len() > CRED_MAX_CREDENTIAL_BLOB_SIZE as usize
        || !secret.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err("Enter a valid API key.");
    }
    let mut name = target.encode_utf16().chain([0]).collect::<Vec<_>>();
    let credential = CREDENTIALW {
        Type: CRED_TYPE_GENERIC,
        TargetName: PWSTR(name.as_mut_ptr()),
        CredentialBlob: secret.as_ptr().cast_mut(),
        CredentialBlobSize: secret.len() as u32,
        Persist: CRED_PERSIST_LOCAL_MACHINE,
        ..Default::default()
    };
    // SAFETY: CredWriteW copies the input-only name and blob during the call.
    unsafe { CredWriteW(&credential, 0) }.map_err(|_| STORE_ERROR)
}

pub(super) fn forget(target: &str) -> Result<(), &'static str> {
    // SAFETY: the target remains a valid terminated string for the duration of the call.
    match unsafe { CredDeleteW(&HSTRING::from(target), CRED_TYPE_GENERIC, None) } {
        Ok(()) => Ok(()),
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(()),
        Err(_) => Err(STORE_ERROR),
    }
}
