//! Keep the original QR pairing and each personal device link in separate Keychain
//! items. The TLS identity, token hash and pending clip always belong to one peer.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
use std::{net::Ipv4Addr, path::PathBuf, sync::Mutex};
use uuid::Uuid;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved {
    pub interface: String,
    pub address: Ipv4Addr,
    pub port: u16,
    pub enabled: bool,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Record {
    pub generation: Uuid,
    pub saved: Saved,
    pub certificate: Vec<u8>,
    pub private_key: Vec<u8>,
    pub verifier: Option<[u8; 32]>,
    pub ready: Option<Ready>,
    pub acknowledged: Option<Uuid>,
}

// Authorize only the original output of a completed take. A replacement at the same
// path, including a symlink, is never offered to the phone after reconnection.
#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Ready {
    pub id: Uuid,
    path: PathBuf,
    device: u64,
    inode: u64,
    len: u64,
    modified: (i64, i64),
}

#[cfg(unix)]
impl Ready {
    pub fn completed(id: Uuid, path: PathBuf) -> Result<Self, String> {
        let metadata = path
            .symlink_metadata()
            .map_err(|_| "Recorded clip is unavailable")?;
        if !metadata.is_file() {
            return Err("Recorded clip is unavailable".into());
        }
        Ok(Self {
            id,
            path,
            device: metadata.dev(),
            inode: metadata.ino(),
            len: metadata.len(),
            modified: (metadata.mtime(), metadata.mtime_nsec()),
        })
    }

    pub async fn open(&self) -> Option<(tokio::fs::File, u64)> {
        let file = tokio::fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(&self.path)
            .await
            .ok()?;
        let metadata = file.metadata().await.ok()?;
        (metadata.is_file()
            && metadata.dev() == self.device
            && metadata.ino() == self.inode
            && metadata.len() == self.len
            && (metadata.mtime(), metadata.mtime_nsec()) == self.modified)
            .then_some((file, self.len))
    }
}

#[cfg(windows)]
impl Ready {
    // Refuse redirected paths and keep the exact handle open while streaming.
    // File IDs survive process restarts and distinguish a replacement with the same name.
    fn checked(id: Uuid, path: PathBuf) -> Option<(Self, std::fs::File)> {
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows_sys::Win32::Storage::FileSystem::*;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(&path)
            .ok()?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        // SAFETY: file owns a live handle. The call writes exactly one BY_HANDLE_FILE_INFORMATION.
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.dwFileAttributes & (FILE_ATTRIBUTE_DIRECTORY | FILE_ATTRIBUTE_REPARSE_POINT)
                != 0
        {
            return None;
        }
        let high_low = |high: u32, low: u32| u64::from(high) << 32 | u64::from(low);
        let written = info.ftLastWriteTime;
        let created = info.ftCreationTime;
        let checked = Self {
            id,
            path,
            device: info.dwVolumeSerialNumber.into(),
            inode: high_low(info.nFileIndexHigh, info.nFileIndexLow),
            len: high_low(info.nFileSizeHigh, info.nFileSizeLow),
            modified: (
                high_low(written.dwHighDateTime, written.dwLowDateTime) as i64,
                high_low(created.dwHighDateTime, created.dwLowDateTime) as i64,
            ),
        };
        Some((checked, file))
    }

    pub fn completed(id: Uuid, path: PathBuf) -> Result<Self, String> {
        Self::checked(id, path)
            .map(|(ready, _)| ready)
            .ok_or_else(|| "Recorded clip is unavailable".into())
    }

    pub async fn open(&self) -> Option<(tokio::fs::File, u64)> {
        let (id, path) = (self.id, self.path.clone());
        let (current, file) = tokio::task::spawn_blocking(move || Self::checked(id, path))
            .await
            .ok()??;
        (current.device == self.device
            && current.inode == self.inode
            && current.len == self.len
            && current.modified == self.modified)
            .then(|| (tokio::fs::File::from_std(file), self.len))
    }
}

#[cfg(all(not(test), windows))]
impl Store {
    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        crate::windows_devices::storage::load(&self.account())
    }

    fn write(&self, bytes: Option<Vec<u8>>) -> Result<(), String> {
        crate::windows_devices::storage::save(&self.account(), bytes.as_deref())
    }
}

pub fn saved() -> Result<Option<Saved>, String> {
    Ok(Store::default().load()?.map(|r| r.saved))
}

pub fn pause() -> Result<(), String> {
    Store::default().pause()
}

pub fn forget() -> Result<(), String> {
    Store::default().delete(None)
}

// Serialize read/check/write, including a revoke racing a restarted listener.
// Each unit test gets its own isolated, byte-for-byte Keychain substitute.
static CHANGE: Mutex<()> = Mutex::new(());

#[derive(Default, Clone)]
pub(super) struct Store {
    pub link: Option<String>,
    #[cfg(test)]
    item: std::sync::Arc<Mutex<Option<Vec<u8>>>>,
}

impl Store {
    pub fn linked(link: &str) -> Result<Self, String> {
        if link.len() != 32
            || !link
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err("Invalid personal device link.".into());
        }
        Ok(Self {
            link: Some(link.to_owned()),
            ..Self::default()
        })
    }

    // Retain the original account name byte for byte, including on upgrades.
    // Keep the private channel identifier out of Keychain's visible labels.
    fn account(&self) -> String {
        match &self.link {
            None => "Paired iPhone".into(),
            Some(id) => format!("My Devices {:x}", Sha256::digest(id.as_bytes())),
        }
    }

    pub fn load(&self) -> Result<Option<Record>, String> {
        let Some(bytes) = self.read()? else {
            return Ok(None);
        };
        let bad = "Saved remote access is damaged. Forget the device and pair again.";
        let record: Record = serde_json::from_slice(&bytes).map_err(|_| bad)?;
        if record.verifier.is_none() || record.saved.port == 0 || !record.saved.address.is_private()
        {
            return Err(bad.into());
        }
        Ok(Some(record))
    }

    pub fn save(&self, record: &Record, expected: Option<Uuid>) -> Result<(), String> {
        let _lock = CHANGE
            .lock()
            .map_err(|_| "Pairing storage is unavailable")?;
        if self.load()?.map(|r| r.generation) != expected || record.verifier.is_none() {
            return Err("Remote access changed. Reopen the remote.".into());
        }
        self.write(Some(
            serde_json::to_vec(record).map_err(|_| "Could not save the pairing")?,
        ))
    }

    pub fn pause(&self) -> Result<(), String> {
        if let Some(mut record) = self.load()? {
            record.saved.enabled = false;
            let previous = record.generation;
            record.generation = Uuid::new_v4();
            self.save(&record, Some(previous))?;
        }
        Ok(())
    }

    pub fn delete(&self, expected: Option<Uuid>) -> Result<(), String> {
        let _lock = CHANGE
            .lock()
            .map_err(|_| "Pairing storage is unavailable")?;
        if expected.is_some() && self.load()?.map(|r| r.generation) != expected {
            return Err("Remote access changed. Reopen the remote.".into());
        }
        self.write(None)
    }
}

#[cfg(all(not(test), target_os = "macos"))]
impl Store {
    const SERVICE: &'static str = "com.horner.pulse-desktop.remote.v1";
    const NOT_FOUND: i32 = -25300; // errSecItemNotFound

    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        match security_framework::passwords::get_generic_password(Self::SERVICE, &self.account()) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.code() == Self::NOT_FOUND => Ok(None),
            Err(e) => Err(format!("Cannot read remote access in Keychain: {e}")),
        }
    }

    fn write(&self, bytes: Option<Vec<u8>>) -> Result<(), String> {
        use security_framework::passwords::{delete_generic_password, set_generic_password};
        match bytes {
            Some(data) => set_generic_password(Self::SERVICE, &self.account(), &data),
            None => match delete_generic_password(Self::SERVICE, &self.account()) {
                Err(e) if e.code() == Self::NOT_FOUND => Ok(()),
                result => result,
            },
        }
        .map_err(|e| format!("Cannot update remote access in Keychain: {e}"))
    }
}

#[cfg(test)]
#[test]
fn personal_accounts_are_separate_from_qr_and_each_other() {
    let a = "a".repeat(32);
    let b = "b".repeat(32);
    let qr = Store::default().account();
    assert_eq!(qr, "Paired iPhone");
    let name = Store::linked(&a).unwrap().account();
    assert_ne!(name, qr);
    assert_ne!(name, Store::linked(&b).unwrap().account());
    assert_eq!(name, Store::linked(&a).unwrap().account());
    assert!(!name.contains(&a));
    assert!(Store::linked("").is_err());
    assert!(Store::linked("Paired iPhone").is_err());
    assert!(Store::linked(&"X".repeat(32)).is_err());
}

#[cfg(test)]
impl Store {
    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        Ok(self.item.lock().unwrap().clone())
    }
    fn write(&self, bytes: Option<Vec<u8>>) -> Result<(), String> {
        *self.item.lock().unwrap() = bytes;
        Ok(())
    }
}
