use std::{
    io,
    path::{Path, PathBuf},
};

use tokio::{fs, io::AsyncWriteExt};

use crate::common::session::SessionData;

/// Optional standalone helper for reading and atomically writing [`SessionData`] to a local file.
///
/// Not coupled to [`crate::plugin::SessionPlugin`] or login services — callers decide when and
/// where to persist session snapshots (e.g. inside a `SessionUpdated` handler).
#[derive(Debug, Clone)]
pub struct FileSessionStore {
    path: PathBuf,
}

impl FileSessionStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads a [`SessionData`] snapshot from disk.
    ///
    /// Returns `Ok(None)` if the file does not exist; returns `Err` for I/O errors or invalid /
    /// corrupted session data.
    pub async fn load(&self) -> anyhow::Result<Option<SessionData>> {
        match fs::read(&self.path).await {
            Ok(bytes) => Ok(Some(SessionData::decode_bytes(&bytes)?)),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(err) => Err(err.into()),
        }
    }

    /// Atomically persists a [`SessionData`] snapshot via a sibling temp file + rename.
    pub async fn save(&self, data: &SessionData) -> anyhow::Result<()> {
        let encoded = data.encode_bytes()?;

        if let Some(parent) = self.path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).await?;
        }

        let file_name = self
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("session");
        let tmp_name = format!(".{file_name}.{:016x}.tmp", rand::random::<u64>());
        let tmp_path = self.path.with_file_name(tmp_name);

        let write_result: anyhow::Result<()> = async {
            let mut file = fs::File::create(&tmp_path).await?;
            file.write_all(&encoded).await?;
            file.sync_all().await?;
            drop(file);
            fs::rename(&tmp_path, &self.path).await?;
            Ok(())
        }
        .await;

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp_path).await;
            return Err(err);
        }

        Ok(())
    }

    /// Loads an existing [`SessionData`] from disk, or initializes and saves a fresh random one
    /// when the file does not yet exist.
    pub async fn load_or_init(&self) -> anyhow::Result<SessionData> {
        if let Some(existing) = self.load().await? {
            return Ok(existing);
        }
        let fresh = SessionData::new();
        self.save(&fresh).await?;
        Ok(fresh)
    }
}
