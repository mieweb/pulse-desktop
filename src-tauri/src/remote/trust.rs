//! The Mac keeps one approved phone. Only its token hash is stored. The TLS identity
//! is part of the same local Keychain item so an unpaired listener cannot inherit it.
use serde::{Deserialize, Serialize};
use std::{net::Ipv4Addr, os::unix::fs::MetadataExt, path::PathBuf, sync::Mutex};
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
    #[cfg(test)]
    item: std::sync::Arc<Mutex<Option<Vec<u8>>>>,
}

impl Store {
    pub fn load(&self) -> Result<Option<Record>, String> {
        let Some(bytes) = self.read()? else {
            return Ok(None);
        };
        let bad = "Saved iPhone pairing is damaged. Forget it and pair again.";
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
            return Err("The iPhone pairing changed. Reopen the remote.".into());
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
            return Err("The iPhone pairing changed. Reopen the remote.".into());
        }
        self.write(None)
    }
}

#[cfg(not(test))]
impl Store {
    const SERVICE: &'static str = "com.horner.pulse-desktop.remote.v1";
    const ACCOUNT: &'static str = "Paired iPhone";
    const NOT_FOUND: i32 = -25300; // errSecItemNotFound

    fn read(&self) -> Result<Option<Vec<u8>>, String> {
        match security_framework::passwords::get_generic_password(Self::SERVICE, Self::ACCOUNT) {
            Ok(data) => Ok(Some(data)),
            Err(e) if e.code() == Self::NOT_FOUND => Ok(None),
            Err(e) => Err(format!("Cannot read the iPhone pairing in Keychain: {e}")),
        }
    }

    fn write(&self, bytes: Option<Vec<u8>>) -> Result<(), String> {
        use security_framework::passwords::{delete_generic_password, set_generic_password};
        match bytes {
            Some(data) => set_generic_password(Self::SERVICE, Self::ACCOUNT, &data),
            None => match delete_generic_password(Self::SERVICE, Self::ACCOUNT) {
                Err(e) if e.code() == Self::NOT_FOUND => Ok(()),
                result => result,
            },
        }
        .map_err(|e| format!("Cannot update the iPhone pairing in Keychain: {e}"))
    }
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
