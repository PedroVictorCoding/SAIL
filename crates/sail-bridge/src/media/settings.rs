//! Where SAIL Media keeps its files, and the small state file shared by the guard,
//! settings and completed-download links.
//!
//! Media, configuration and secrets live under the HDD media directory (default
//! `/srv/sail-data/media`). Secrets are separate 0600 files under `secrets/`; they are
//! never written into `state.json`.
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// The media root and the fixed paths under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaPaths {
    root: PathBuf,
}

impl MediaPaths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `SAIL_MEDIA_DIR`, defaulting to the owner's HDD directory.
    pub fn from_env() -> Self {
        Self::new(
            std::env::var("SAIL_MEDIA_DIR")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or_else(|| "/srv/sail-data/media".to_owned()),
        )
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn secrets_dir(&self) -> PathBuf {
        self.root.join("secrets")
    }

    pub fn state_file(&self) -> PathBuf {
        self.root.join("state.json")
    }

    pub fn jellyfin_key_file(&self) -> PathBuf {
        self.secrets_dir().join("jellyfin.key")
    }

    pub fn qbittorrent_key_file(&self) -> PathBuf {
        self.secrets_dir().join("qbittorrent.key")
    }

    pub fn proton_key_file(&self) -> PathBuf {
        self.secrets_dir().join("protonvpn.key")
    }

    /// The API key for gluetun's control server (`scripts/media-stack.sh up` writes it).
    pub fn gluetun_key_file(&self) -> PathBuf {
        self.secrets_dir().join("gluetun-control.key")
    }

    /// Create the media root and a 0700 secrets directory.
    pub fn ensure(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        let secrets = self.secrets_dir();
        if !secrets.exists() {
            let mut builder = fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&secrets)?;
        }
        Ok(())
    }

    /// Read a credential file, trimmed. A missing or empty file is `None`.
    pub fn read_secret(&self, path: &Path) -> Option<String> {
        fs::read_to_string(path)
            .ok()
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }
}

fn default_ratio() -> f64 {
    1.0
}

fn default_seed_hours() -> i32 {
    24
}

fn default_active() -> i32 {
    3
}

/// The owner-editable settings returned by `GET /settings`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MediaSettings {
    #[serde(default)]
    pub jellyfin_url: Option<String>,
    #[serde(default = "default_ratio")]
    pub seed_ratio_limit: f64,
    #[serde(default = "default_seed_hours")]
    pub seed_time_limit_h: i32,
    #[serde(default = "default_active")]
    pub max_active: i32,
}

impl Default for MediaSettings {
    fn default() -> Self {
        Self {
            jellyfin_url: None,
            seed_ratio_limit: default_ratio(),
            seed_time_limit_h: default_seed_hours(),
            max_active: default_active(),
        }
    }
}

/// `state.json`: guard bookkeeping and settings. No credentials.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MediaStateFile {
    #[serde(default)]
    pub settings: MediaSettings,
    /// Torrents the guard stopped; only these are resumed when the VPN returns.
    #[serde(default)]
    pub guard_paused: BTreeSet<String>,
    /// Torrent hash → Jellyfin item id, after a completed download was linked.
    #[serde(default)]
    pub links: BTreeMap<String, String>,
    /// Torrents whose completion refresh was attempted, with the attempt count.
    #[serde(default)]
    pub refresh_attempts: BTreeMap<String, u32>,
    /// The last forwarded port pushed into qBittorrent.
    #[serde(default)]
    pub forwarded_port: Option<i32>,
}

/// Load `state.json`; a missing or unreadable file is a fresh state.
pub fn load_state(path: &Path) -> MediaStateFile {
    let Ok(bytes) = fs::read(path) else {
        return MediaStateFile::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        tracing::warn!(%error, path = %path.display(), "media state is unreadable; starting fresh");
        MediaStateFile::default()
    })
}

/// Write `state.json` atomically with 0600 permissions.
pub fn save_state(path: &Path, state: &MediaStateFile) -> io::Result<()> {
    let body = serde_json::to_vec_pretty(state)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_private(path, &body)
}

/// Write a credential file with 0600 permissions.
pub fn write_secret(path: &Path, value: &str) -> io::Result<()> {
    write_private(path, value.trim().as_bytes())
}

fn write_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temporary = path.with_extension("tmp");
    let mut options = fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temporary)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    fs::rename(&temporary, path)?;
    Ok(())
}
