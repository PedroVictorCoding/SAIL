//! The SAIL VPN guard: the third layer after the namespace and the interface binding.
//!
//! Before every add or resume the service asks this module whether the tunnel is green.
//! A watchdog reconciles every ten seconds: on a red VPN it stops every active torrent
//! and records only those hashes; when the VPN returns it resumes only those hashes.
//! The set is persisted in `state.json`, so a SAIL restart does not forget it.
use crate::media::{
    Download, DownloadState, GuardState, JellyfinClient, MediaError, MediaPaths, MediaStateFile,
    QbittorrentClient, VpnState, VpnStatus,
};
use std::sync::Mutex;

const MAX_REFRESH_ATTEMPTS: u32 = 6;

/// Stateless guard operations over the shared service state.
pub struct Guard;

impl Guard {
    /// Green means gluetun says running **and** reports a public IP.
    pub fn is_green(vpn: &VpnState) -> bool {
        vpn.state == VpnStatus::Connected && vpn.public_ip.is_some()
    }

    /// Overlay the guard's own paused set and completed links onto qBittorrent's list.
    pub fn decorate(downloads: &mut [Download], state: &MediaStateFile) {
        for download in downloads {
            if state.guard_paused.contains(&download.id) {
                download.state = DownloadState::GuardPaused;
            }
            if let Some(item) = state.links.get(&download.id) {
                download.library_item_id = Some(item.clone());
            }
        }
    }

    /// One watchdog pass. On a red VPN, stop active torrents and remember only those.
    pub async fn reconcile(
        vpn: &VpnState,
        qbt: &QbittorrentClient,
        state: &Mutex<MediaStateFile>,
        paths: &MediaPaths,
    ) -> Result<GuardState, MediaError> {
        if !Self::is_green(vpn) {
            let downloads = qbt.list().await?;
            let hashes: Vec<String> = downloads
                .iter()
                .filter(|download| is_active(download.state))
                .map(|download| download.id.clone())
                .collect();
            {
                let mut guard = lock(state)?;
                guard.guard_paused.extend(hashes.iter().cloned());
                save(paths, &guard)?;
            }
            if !hashes.is_empty() {
                qbt.stop(&hashes).await?;
            }
            return Ok(GuardState::Paused);
        }

        let hashes: Vec<String> = {
            let mut guard = lock(state)?;
            let hashes: Vec<String> = guard.guard_paused.iter().cloned().collect();
            guard.guard_paused.clear();
            save(paths, &guard)?;
            hashes
        };
        if !hashes.is_empty() {
            // Resume only the torrents this guard stopped. Owner-paused torrents are
            // not in the set and stay paused.
            qbt.start(&hashes).await?;
        }

        // L2: bind qBittorrent to tun0 once, as soon as the tunnel is green. The
        // network namespace alone is not enough for the hard rule.
        let bound = {
            let guard = lock(state)?;
            guard.interface_bound
        };
        if !bound {
            qbt.set_interface().await?;
            let mut guard = lock(state)?;
            guard.interface_bound = true;
            save(paths, &guard)?;
        }

        if let Some(port) = vpn.port_forwarded {
            let changed = {
                let guard = lock(state)?;
                guard.forwarded_port != Some(port)
            };
            if changed {
                qbt.set_listen_port(port).await?;
                let mut guard = lock(state)?;
                guard.forwarded_port = Some(port);
                save(paths, &guard)?;
            }
        }
        Ok(GuardState::Ok)
    }

    /// Refresh Jellyfin for completed downloads and link the new item, retrying for
    /// up to `MAX_REFRESH_ATTEMPTS` watchdog passes (about one minute).
    pub async fn link_completed(
        jellyfin: &JellyfinClient,
        qbt: &QbittorrentClient,
        state: &Mutex<MediaStateFile>,
        paths: &MediaPaths,
    ) -> Result<(), MediaError> {
        let downloads = qbt.list().await?;
        let pending: Vec<(String, String)> = {
            let guard = lock(state)?;
            downloads
                .iter()
                .filter(|download| {
                    download.progress >= 0.999
                        && matches!(download.state, DownloadState::Done | DownloadState::Seeding)
                        && !guard.links.contains_key(&download.id)
                        && guard
                            .refresh_attempts
                            .get(&download.id)
                            .copied()
                            .unwrap_or(0)
                            < MAX_REFRESH_ATTEMPTS
                })
                .map(|download| (download.id.clone(), download.name.clone()))
                .collect()
        };
        if pending.is_empty() {
            return Ok(());
        }
        jellyfin.refresh_library().await?;
        for (hash, name) in pending {
            let found = jellyfin.find_by_name(&name).await?;
            let mut guard = lock(state)?;
            *guard.refresh_attempts.entry(hash.clone()).or_insert(0) += 1;
            if let Some(item) = found {
                guard.links.insert(hash, item);
            }
            save(paths, &guard)?;
        }
        Ok(())
    }
}

fn is_active(state: DownloadState) -> bool {
    matches!(
        state,
        DownloadState::Queued
            | DownloadState::Downloading
            | DownloadState::Stalled
            | DownloadState::Seeding
    )
}

fn lock(
    state: &Mutex<MediaStateFile>,
) -> Result<std::sync::MutexGuard<'_, MediaStateFile>, MediaError> {
    state
        .lock()
        .map_err(|_| MediaError::Upstream("Media state is unavailable.".into()))
}

fn save(paths: &MediaPaths, state: &MediaStateFile) -> Result<(), MediaError> {
    crate::media::settings::save_state(&paths.state_file(), state).map_err(|error| {
        tracing::warn!(%error, "could not save media state");
        MediaError::Upstream("Could not save the media state.".into())
    })
}
