use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::{
        fd::AsRawFd,
        unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt},
    },
    path::{Path, PathBuf},
};

use uuid::Uuid;

const MAX_CHECKPOINT_BYTES: usize = 128 * 1024;

pub(crate) struct CheckpointStore {
    directory: PathBuf,
    _lock: File,
}

impl CheckpointStore {
    pub(crate) fn open(directory: &Path) -> io::Result<Self> {
        let metadata = fs::symlink_metadata(directory)?;
        if !metadata.is_dir() || !owned_and_private(&metadata) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "checkpoint directory is not private",
            ));
        }
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(directory.join("mediator.lock"))?;
        let lock_metadata = lock.metadata()?;
        if !lock_metadata.is_file() || !owned_and_private(&lock_metadata) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "checkpoint lock is not private",
            ));
        }
        // Hold the advisory lock for the lifetime of this mediator.
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let mut cleaned = false;
        for item in fs::read_dir(directory)? {
            let item = item?;
            let name = item.file_name();
            let abandoned = name
                .to_str()
                .and_then(|name| name.strip_prefix(".pending-"))
                .is_some_and(|suffix| {
                    Uuid::parse_str(suffix).is_ok_and(|id| id.to_string() == suffix)
                });
            if abandoned && item.file_type()?.is_file() {
                fs::remove_file(item.path())?;
                cleaned = true;
            }
        }
        if cleaned {
            File::open(directory)?.sync_all()?;
        }
        Ok(Self {
            directory: directory.to_owned(),
            _lock: lock,
        })
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }

    pub(crate) fn read(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.directory.join(name))
        {
            Ok(file) => file,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() || !owned_and_private(&metadata) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "checkpoint is not a private file",
            ));
        }
        let mut bytes = Vec::new();
        file.take(MAX_CHECKPOINT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_CHECKPOINT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "checkpoint exceeds its size limit",
            ));
        }
        Ok(Some(bytes))
    }

    pub(crate) fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > MAX_CHECKPOINT_BYTES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "checkpoint exceeds its size limit",
            ));
        }
        let tmp = self.directory.join(format!(".pending-{}", Uuid::new_v4()));
        let written = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&tmp)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            fs::rename(&tmp, self.directory.join(name))?;
            File::open(&self.directory)?.sync_all()
        })();
        if written.is_err() {
            let _ = fs::remove_file(tmp);
        }
        written
    }

    pub(crate) fn remove(&self, name: &str) -> io::Result<()> {
        match fs::remove_file(self.directory.join(name)) {
            Ok(()) => File::open(&self.directory)?.sync_all(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error),
        }
    }
}

fn owned_and_private(metadata: &fs::Metadata) -> bool {
    metadata.uid() == unsafe { libc::geteuid() } && metadata.permissions().mode() & 0o077 == 0
}
