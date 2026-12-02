use super::{create_private_dir_all, now_secs, write_atomic, Cache};
use crate::gateway::identity::key_fingerprint;
use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::fs::OpenOptions;
use std::io;
use std::path::Path;

pub(crate) const MAX_AGE_SECONDS: u64 = 90 * 24 * 60 * 60;
const MAX_SNAPSHOTS: usize = 2048;

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub(crate) observed_at: u64,
    pub(crate) key_spent_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) key_budget_window: Option<KeyBudgetWindow>,
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct KeyBudgetWindow {
    pub(crate) start: u64,
    pub(crate) end: u64,
    pub(crate) budget_usd: f64,
}

impl Snapshot {
    fn is_valid(&self) -> bool {
        self.key_spent_usd.is_finite()
            && self.key_spent_usd >= 0.0
            && self.key_budget_window.is_none_or(|window| {
                window.budget_usd.is_finite()
                    && window.budget_usd > 0.0
                    && window.start <= self.observed_at
                    && self.observed_at < window.end
            })
    }
}

impl Cache {
    pub(crate) fn read_spend_history(
        &self,
        base_url: &str,
        api_key: &str,
    ) -> io::Result<Option<Vec<Snapshot>>> {
        if self.disabled {
            return Ok(None);
        }
        let dir = self.base_dir.join("spend-history");
        let key = key_fingerprint(base_url, api_key);
        read(&dir.join(format!("{key}.json"))).map(Some)
    }

    pub(crate) fn record_spend_snapshot(
        &self,
        base_url: &str,
        api_key: &str,
        snapshot: Snapshot,
    ) -> io::Result<()> {
        if self.disabled || !snapshot.is_valid() {
            return Ok(());
        }
        let dir = self.base_dir.join("spend-history");
        create_private_dir_all(&self.base_dir)?;
        create_private_dir_all(&dir)?;
        let key = key_fingerprint(base_url, api_key);
        let path = dir.join(format!("{key}.json"));

        // Serialize read-modify-write with other aix processes; readers see
        // either complete version because the data file is replaced atomically.
        let mut options = OpenOptions::new();
        options.create(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let lock = options.open(dir.join(format!("{key}.lock")))?;
        FileExt::lock_exclusive(&lock)?;

        let now = now_secs();
        let start = now.saturating_sub(MAX_AGE_SECONDS);
        let mut snapshots = read(&path)?;
        if !snapshots.contains(&snapshot) {
            snapshots.push(snapshot);
        }
        snapshots.retain(|entry| (start..=now).contains(&entry.observed_at));
        snapshots.sort_by_key(|entry| entry.observed_at);
        if snapshots.len() > MAX_SNAPSHOTS {
            snapshots.drain(..snapshots.len() - MAX_SNAPSHOTS);
        }
        let encoded = serde_json::to_string(&snapshots).map_err(io::Error::other)?;
        write_atomic(&path, &encoded)
    }
}

fn read(path: &Path) -> io::Result<Vec<Snapshot>> {
    match std::fs::read(path) {
        Ok(data) => {
            let snapshots: Vec<Snapshot> =
                serde_json::from_slice(&data).map_err(io::Error::other)?;
            if snapshots.iter().any(|entry| !entry.is_valid()) {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "invalid spend history",
                ));
            }
            Ok(snapshots)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use assert_fs::TempDir;

    const URL: &str = "https://gateway.test";
    const KEY: &str = "local-test-key";

    #[test]
    fn history_prunes_old_observations_and_caps_retention() {
        let temp = TempDir::new().unwrap();
        let cache = Cache {
            base_dir: temp.path().to_path_buf(),
            ttl_secs: 3600,
            disabled: false,
        };
        let dir = temp.path().join("spend-history");
        create_private_dir_all(&dir).unwrap();
        let now = now_secs();
        let key = key_fingerprint(URL, KEY);
        let mut snapshots = Vec::new();
        snapshots.push(Snapshot {
            observed_at: now - MAX_AGE_SECONDS - 1,
            key_spent_usd: 0.0,
            key_budget_window: None,
        });
        snapshots.extend((1..=MAX_SNAPSHOTS).rev().map(|age| Snapshot {
            observed_at: now - age as u64,
            key_spent_usd: 1.0,
            key_budget_window: None,
        }));
        write_atomic(
            &dir.join(format!("{key}.json")),
            &serde_json::to_string(&snapshots).unwrap(),
        )
        .unwrap();

        cache
            .record_spend_snapshot(
                URL,
                KEY,
                Snapshot {
                    observed_at: now,
                    key_spent_usd: 2.0,
                    key_budget_window: None,
                },
            )
            .unwrap();
        let snapshots = cache.read_spend_history(URL, KEY).unwrap().unwrap();
        assert_eq!(snapshots.len(), MAX_SNAPSHOTS);
        assert_eq!(snapshots[0].observed_at, now - (MAX_SNAPSHOTS as u64 - 1));
        assert_eq!(snapshots.last().unwrap().key_spent_usd, 2.0);
    }

    #[cfg(unix)]
    #[test]
    fn history_journal_and_lock_are_private() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new().unwrap();
        let cache = Cache {
            base_dir: temp.path().to_path_buf(),
            ttl_secs: 3600,
            disabled: false,
        };
        cache
            .record_spend_snapshot(
                URL,
                KEY,
                Snapshot {
                    observed_at: now_secs(),
                    key_spent_usd: 2.0,
                    key_budget_window: None,
                },
            )
            .unwrap();
        let dir = temp.path().join("spend-history");
        let key = key_fingerprint(URL, KEY);
        assert_eq!(dir.metadata().unwrap().permissions().mode() & 0o777, 0o700);
        for extension in ["json", "lock"] {
            let mode = dir
                .join(format!("{key}.{extension}"))
                .metadata()
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn concurrent_observations_for_the_same_key_are_not_lost() {
        let temp = TempDir::new().unwrap();
        let cache = Cache {
            base_dir: temp.path().to_path_buf(),
            ttl_secs: 3600,
            disabled: false,
        };
        std::thread::scope(|scope| {
            for value in 1..=8 {
                let cache = &cache;
                scope.spawn(move || {
                    cache
                        .record_spend_snapshot(
                            URL,
                            KEY,
                            Snapshot {
                                observed_at: now_secs(),
                                key_spent_usd: f64::from(value),
                                key_budget_window: None,
                            },
                        )
                        .unwrap();
                });
            }
        });
        let snapshots = cache.read_spend_history(URL, KEY).unwrap().unwrap();
        assert_eq!(snapshots.len(), 8);
    }
}
