use super::{create_private_dir_all, now_secs, write_atomic, Cache};
use crate::config::{Config, Profile, ProfileAuth};
use crate::secrets::SourceKind;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

const MAX_AGE_SECS: u64 = 15 * 60;
const MAX_RECORD_BYTES: u64 = 1024;

/// Reject dynamic credential sources rather than resolving or guessing them.
pub(crate) fn has_stable_sources(config: &Config, profile: &Profile) -> bool {
    matches!(&profile.auth, ProfileAuth::ApiKey { api_key } if matches!(&api_key.0, SourceKind::Direct(_)))
        && profile
            .base_url
            .as_ref()
            .or(config.endpoint.base_url.as_ref())
            .is_some_and(|url| matches!(&url.0, SourceKind::Direct(_)))
}

pub(crate) struct ConfigFile {
    path: PathBuf,
    revision: Revision,
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Revision {
    modified_secs: u64,
    modified_nanos: u32,
    len: u64,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
    #[cfg(unix)]
    changed_secs: i64,
    #[cfg(unix)]
    changed_nanos: i64,
}

impl Revision {
    fn read(path: &Path) -> Option<Self> {
        let metadata = path.metadata().ok()?;
        if !metadata.is_file() {
            return None;
        }
        let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Self {
            modified_secs: modified.as_secs(),
            modified_nanos: modified.subsec_nanos(),
            len: metadata.len(),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
            #[cfg(unix)]
            changed_secs: metadata.ctime(),
            #[cfg(unix)]
            changed_nanos: metadata.ctime_nsec(),
        })
    }
}

impl ConfigFile {
    pub(crate) fn capture(path: &Path) -> Option<Self> {
        let path = path.canonicalize().ok()?;
        let revision = Revision::read(&path)?;
        Some(Self { path, revision })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn bind(self, profile: &str) -> Binding {
        let path = self.path.as_os_str().as_encoded_bytes();
        let mut digest = Sha256::new();
        digest.update((path.len() as u64).to_le_bytes());
        digest.update(path);
        digest.update(profile.as_bytes());
        Binding {
            file: self,
            filename: format!("{:x}.json", digest.finalize()),
        }
    }

    fn is_unchanged(&self) -> bool {
        Revision::read(&self.path).is_some_and(|current| current == self.revision)
    }
}

pub(crate) struct Binding {
    file: ConfigFile,
    filename: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record<T> {
    revision: T,
    sample: Option<Sample>,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sample {
    pub(crate) observed_at: u64,
    pub(crate) resets_at: u64,
    pub(crate) remaining_usd: f64,
}

pub(crate) enum Observation {
    Available(Sample),
    Stale,
    Unavailable,
}

impl Cache {
    pub(crate) fn publish_prompt_budget(
        &self,
        binding: &Binding,
        sample: Option<Sample>,
    ) -> io::Result<()> {
        if self.disabled || !binding.file.is_unchanged() {
            return Err(io::Error::other("prompt budget binding is unavailable"));
        }
        let dir = self.base_dir.join("prompt-budgets");
        create_private_dir_all(&self.base_dir)?;
        create_private_dir_all(&dir)?;
        let record = Record {
            revision: &binding.file.revision,
            sample,
        };
        write_atomic(
            &dir.join(&binding.filename),
            &serde_json::to_string(&record).map_err(io::Error::other)?,
        )
    }

    pub(crate) fn prompt_budget(&self, binding: &Binding) -> Observation {
        if self.disabled {
            return Observation::Unavailable;
        }
        let record = (|| {
            let path = self.base_dir.join("prompt-budgets").join(&binding.filename);
            let mut raw = String::new();
            std::fs::File::open(path)
                .ok()?
                .take(MAX_RECORD_BYTES)
                .read_to_string(&mut raw)
                .ok()?;
            let record: Record<Revision> = serde_json::from_str(&raw).ok()?;
            (record.revision == binding.file.revision && binding.file.is_unchanged())
                .then_some(record.sample)?
        })();
        let Some(sample) = record.filter(|sample| {
            sample.remaining_usd.is_finite() && sample.observed_at < sample.resets_at
        }) else {
            return Observation::Unavailable;
        };
        let now = now_secs();
        if now < sample.observed_at {
            return Observation::Unavailable;
        }
        let ttl = if self.ttl_secs == 0 {
            MAX_AGE_SECS
        } else {
            MAX_AGE_SECS.min(self.ttl_secs)
        };
        if now - sample.observed_at >= ttl || now >= sample.resets_at {
            Observation::Stale
        } else {
            Observation::Available(sample)
        }
    }
}
