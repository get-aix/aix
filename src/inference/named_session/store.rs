use crate::error::AixError;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const RECORD_VERSION: u8 = 1;
const TTL_SECS: u64 = 24 * 60 * 60;
const MAX_TURNS: usize = 32;
const MAX_SESSIONS: usize = 32;
const MAX_RECORD_BYTES: usize = 2 * 1024 * 1024;
const MAX_TEXT_BYTES: usize = 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Record {
    version: u8,
    updated_at: u64,
    pub(super) binding: String,
    pub(super) messages: Vec<Value>,
}

impl Record {
    pub(super) fn new(binding: String, system: Option<String>) -> Self {
        let messages = system
            .into_iter()
            .map(|s| json!({"role": "system", "content": s}))
            .collect();
        Self {
            version: RECORD_VERSION,
            updated_at: 0,
            binding,
            messages,
        }
    }

    pub(super) fn check_request_limits(&self) -> Result<(), AixError> {
        self.check_message_limits(false)
    }

    fn check_message_limits(&self, complete: bool) -> Result<(), AixError> {
        let mut messages = self.messages.as_slice();
        let mut text_bytes = 0usize;
        if let Some(first) = messages.first().filter(|first| first["role"] == "system") {
            text_bytes = valid_text(first, "system")?.len();
            messages = &messages[1..];
        }
        if messages.is_empty()
            || messages.len() > MAX_TURNS * 2
            || messages.len().is_multiple_of(2) != complete
        {
            return Err(failure("conversation exceeds bounds or has invalid turns"));
        }
        for (index, message) in messages.iter().enumerate() {
            let role = if index % 2 == 0 { "user" } else { "assistant" };
            text_bytes = text_bytes.saturating_add(valid_text(message, role)?.len());
        }
        if text_bytes > MAX_TEXT_BYTES {
            return Err(failure("conversation text exceeds the 1 MiB limit"));
        }
        Ok(())
    }
}

fn valid_text<'a>(message: &'a Value, role: &str) -> Result<&'a str, AixError> {
    if message.as_object().is_some_and(|object| object.len() == 2) && message["role"] == role {
        if let Some(text) = message["content"].as_str() {
            return Ok(text);
        }
    }
    Err(failure("session has invalid message data"))
}

pub(super) struct Store {
    root: PathBuf,
    path: PathBuf,
    _lock: File,
}

impl Store {
    pub(super) fn open(name: &str, create: bool) -> Result<Option<Self>, AixError> {
        if !valid_name(name) {
            return Err(failure("name must be 1–64 lowercase letters, digits, hyphens or underscores, starting with a letter or digit"));
        }
        let base = directories::BaseDirs::new()
            .ok_or_else(|| failure("local data directory unavailable"))?;
        let root = base.data_local_dir().join("aix").join("ask-sessions");
        Self::at(root, name, create)
    }

    fn at(root: PathBuf, name: &str, create: bool) -> Result<Option<Self>, AixError> {
        if create {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&root)
                .map_err(|_| failure("cannot create private session directory"))?;
        }
        let metadata = match fs::symlink_metadata(&root) {
            Ok(m) => m,
            Err(error) if error.kind() == io::ErrorKind::NotFound && !create => return Ok(None),
            Err(_) => return Err(failure("cannot inspect session directory")),
        };
        if !metadata.is_dir() || !is_owner_only(&metadata) {
            return Err(failure(
                "session directory must be owned by you and private (0700)",
            ));
        }

        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(root.join(".lock"))
            .map_err(|_| failure("cannot open the session lock"))?;
        verify_private_file(&lock)?;
        FileExt::try_lock_exclusive(&lock)
            .map_err(|_| failure("session store is busy; try again after the other request"))?;
        let path = root.join(format!("{name}.json"));
        Ok(Some(Self {
            root,
            path,
            _lock: lock,
        }))
    }

    pub(super) fn require_available(&self) -> Result<(), AixError> {
        match fs::symlink_metadata(&self.path) {
            Ok(_) => {
                return Err(failure(
                    "session already exists; continue it or clear it first",
                ))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return Err(failure("cannot inspect session")),
        }
        let entries = fs::read_dir(&self.root).map_err(|_| failure("cannot list sessions"))?;
        let mut count = 0;
        for entry in entries {
            let path = entry
                .map_err(|_| failure("cannot inspect a session"))?
                .path();
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                count += 1;
                if count >= MAX_SESSIONS {
                    return Err(failure("session store is full; clear an unused session"));
                }
            }
        }
        Ok(())
    }

    pub(super) fn load(&self) -> Result<Record, AixError> {
        let file = match OpenOptions::new()
            .read(true)
            .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
            .open(&self.path)
        {
            Ok(f) => f,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Err(failure("session not found"))
            }
            Err(_) => return Err(failure("cannot open private session file")),
        };
        let metadata = verify_private_file(&file)?;
        let now = crate::cache::now_secs();
        let mut bytes = zeroize::Zeroizing::new(Vec::new());
        if metadata.len() > MAX_RECORD_BYTES as u64 {
            return Err(failure("session file is over its size limit"));
        }
        file.take(MAX_RECORD_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| failure("cannot read the private session file"))?;
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(failure("session file is over its size limit"));
        }
        let record: Record =
            serde_json::from_slice(&bytes).map_err(|_| failure("saved session is invalid"))?;
        if record.version != RECORD_VERSION || record.updated_at > now {
            return Err(failure("saved session has invalid version or time"));
        }
        if now - record.updated_at >= TTL_SECS {
            self.clear()?;
            return Err(failure(
                "session expired and was cleared; explicitly start a new session",
            ));
        }
        record.check_message_limits(true)?;
        Ok(record)
    }

    pub(super) fn save(&self, mut record: Record) -> Result<(), AixError> {
        record.check_message_limits(true)?;
        record.updated_at = crate::cache::now_secs();
        let bytes = zeroize::Zeroizing::new(
            serde_json::to_vec(&record).map_err(|_| failure("cannot serialize session"))?,
        );
        if bytes.len() > MAX_RECORD_BYTES {
            return Err(failure("serialized session exceeds the 2 MiB limit"));
        }

        let mut temp = tempfile::Builder::new()
            .prefix(".ask-")
            .tempfile_in(&self.root)
            .map_err(|_| failure("cannot create temporary session file"))?;
        temp.as_file()
            .set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|_| failure("cannot enforce private session permissions"))?;
        verify_private_file(temp.as_file())?;
        temp.write_all(&bytes)
            .and_then(|_| temp.as_file().sync_all())
            .map_err(|_| failure("cannot write session file"))?;
        temp.persist(&self.path)
            .map_err(|_| failure("cannot replace session file atomically"))?;
        sync_directory(&self.root)?;
        Ok(())
    }

    pub(super) fn clear(&self) -> Result<bool, AixError> {
        match fs::remove_file(&self.path) {
            Ok(()) => {
                sync_directory(&self.root)?;
                Ok(true)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(failure("cannot clear session file")),
        }
    }
}

fn sync_directory(path: &Path) -> Result<(), AixError> {
    File::open(path)
        .and_then(|directory| directory.sync_all())
        .map_err(|_| failure("cannot sync the session directory"))
}

fn is_owner_only(metadata: &fs::Metadata) -> bool {
    metadata.uid() == nix::unistd::geteuid().as_raw() && metadata.mode() & 0o077 == 0
}

fn verify_private_file(file: &File) -> Result<fs::Metadata, AixError> {
    let metadata = file
        .metadata()
        .map_err(|_| failure("cannot inspect session file"))?;
    if !metadata.is_file() || !is_owner_only(&metadata) || metadata.nlink() != 1 {
        return Err(failure(
            "session file must be a private regular file owned by you (0600)",
        ));
    }
    Ok(metadata)
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.as_bytes()[0].is_ascii_alphanumeric()
        && name.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'-' | b'_')
        })
}

fn failure(message: &'static str) -> AixError {
    AixError::AskNamedSession(message)
}
