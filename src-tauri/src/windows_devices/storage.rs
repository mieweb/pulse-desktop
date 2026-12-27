//! Per-user Windows Data Protection API records. The account name is also the
//! entropy context, so moving a saved credential between two links fails closed.
use std::{
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Write},
    os::windows::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    ptr::{null, null_mut},
    sync::OnceLock,
};
use windows_sys::Win32::{
    Foundation::LocalFree,
    Security::Cryptography::{
        BCryptGenRandom, CryptProtectData, CryptUnprotectData, BCRYPT_USE_SYSTEM_PREFERRED_RNG,
        CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    },
};

const ERROR: &str = "Cannot open private device data. Check the Windows profile and reopen Pulse.";
const KEY: &str = "My Devices storage key";
static ROOT: OnceLock<PathBuf> = OnceLock::new();

pub fn initialize(root: &Path) -> Result<(File, Vec<u8>), String> {
    fs::create_dir_all(root).map_err(|_| ERROR)?;
    // Only one desktop process may mutate a link or its pending transfer.
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(root.join("links.lock"))
        .map_err(|_| "Quit any other copy of Pulse Desktop before using My Devices.")?;
    ROOT.set(root.to_owned()).map_err(|_| ERROR)?;
    let key = match load(KEY)? {
        Some(key) if key.len() == 32 => key,
        Some(_) => return Err(ERROR.into()),
        None if root.join("links.bin").exists() => return Err(ERROR.into()),
        None => {
            let mut key = vec![0; 32];
            // SAFETY: a system RNG fills exactly the 32 writable bytes in key.
            if unsafe {
                BCryptGenRandom(
                    null_mut(),
                    key.as_mut_ptr(),
                    32,
                    BCRYPT_USE_SYSTEM_PREFERRED_RNG,
                )
            } != 0
            {
                return Err(ERROR.into());
            }
            save(KEY, Some(&key))?;
            key
        }
    };
    Ok((lock, key))
}

fn protect(input: &[u8], account: &str, encrypt: bool) -> Result<Vec<u8>, String> {
    fn blob(bytes: &[u8]) -> Result<CRYPT_INTEGER_BLOB, String> {
        Ok(CRYPT_INTEGER_BLOB {
            cbData: bytes.len().try_into().map_err(|_| ERROR)?,
            pbData: bytes.as_ptr().cast_mut(),
        })
    }
    let data = blob(input)?;
    let entropy = blob(account.as_bytes())?;
    let mut output = CRYPT_INTEGER_BLOB::default();
    // SAFETY: DPAPI borrows both inputs read-only for this call. The successful
    // result is a LocalAlloc buffer of cbData bytes, copied and freed exactly once.
    unsafe {
        let ok = if encrypt {
            CryptProtectData(
                &data,
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        } else {
            CryptUnprotectData(
                &data,
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if ok == 0 || output.pbData.is_null() {
            return Err(ERROR.into());
        }
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(output.pbData.cast());
        Ok(result)
    }
}

pub fn load(account: &str) -> Result<Option<Vec<u8>>, String> {
    let path = ROOT.get().ok_or(ERROR)?.join(account);
    match fs::read(path) {
        Ok(bytes) => protect(&bytes, account, false).map(Some),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(_) => Err(ERROR.into()),
    }
}

pub fn save(account: &str, data: Option<&[u8]>) -> Result<(), String> {
    let path = ROOT.get().ok_or(ERROR)?.join(account);
    let Some(data) = data else {
        return match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(_) => Err(ERROR.into()),
        };
    };
    let bytes = protect(data, account, true)?;
    let tmp = path.with_extension(uuid::Uuid::new_v4().to_string());
    let mut file = File::create_new(&tmp).map_err(|_| ERROR)?;
    let result = file.write_all(&bytes).and_then(|_| file.sync_all());
    drop(file);
    result.and_then(|_| fs::rename(&tmp, path)).map_err(|_| {
        let _ = fs::remove_file(tmp);
        ERROR.to_string()
    })
}

#[cfg(test)]
#[test]
fn dpapi_records_are_scoped_to_the_link() {
    let sealed = protect(b"record", "link one", true).unwrap();
    assert_eq!(protect(&sealed, "link one", false).unwrap(), b"record");
    assert!(protect(&sealed, "link two", false).is_err());
}
