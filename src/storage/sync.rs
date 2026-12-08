use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;
use std::time::{Duration, Instant};

use crate::storage::gdrive::{
    GDriveBackend, TransferFile, authorize_interactive, build_clip_description, clear_saved_tokens,
    has_saved_tokens, now_unix_secs,
};
use crate::storage::{RemoteFile, StorageBackend};
use crate::store::{Channel, Store, slugify, unique_path_in_dir};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferBucket {
    Throwaway,
    Files,
}

impl TransferBucket {
    pub fn folder_name(self) -> &'static str {
        match self {
            Self::Throwaway => ".throwaway",
            Self::Files => ".files",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Throwaway => "Throwaway",
            Self::Files => "Files",
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct SyncReport {
    pub uploaded: usize,
    pub downloaded: usize,
    pub updated: usize,
    pub deleted_remote: usize,
    pub deleted_local: usize,
    pub linked: usize,
    pub folder_added: usize,
    pub folder_removed: usize,
}

impl SyncReport {
    pub fn had_local_changes(&self) -> bool {
        self.downloaded > 0
            || self.deleted_local > 0
            || self.folder_added > 0
            || self.folder_removed > 0
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncStatus {
    LocalOnly,
    Syncing,
    Synced(String),
    Offline(String),
}

#[derive(Debug)]
pub enum SyncEvent {
    StatusChanged(SyncStatus),
    SyncFinished(SyncReport),
    AuthFinished(Result<(), String>),
    TransfersUpdated {
        throwaway: Vec<TransferFile>,
        files: Vec<TransferFile>,
    },
    TransferToast(String),
    TransferTextReady(String),
    FolderLinked(Result<(Channel, usize, usize), String>),
}

enum SyncCmd {
    TriggerSync,
    StartOAuth,
    Disconnect,
    RefreshTransfers,
    LinkFolder {
        existing_channel_id: Option<i64>,
        dir: PathBuf,
    },
    UploadTransfers {
        bucket: TransferBucket,
        paths: Vec<PathBuf>,
    },
    UploadTransferBytes {
        bucket: TransferBucket,
        filename: String,
        mime_type: String,
        description: Option<String>,
        bytes: Vec<u8>,
    },
    DownloadTransfer {
        bucket: TransferBucket,
        file: TransferFile,
        dest_dir: PathBuf,
        auto_delete: bool,
    },
    FetchTransferText {
        file: TransferFile,
    },
    DeleteTransfer {
        bucket: TransferBucket,
        remote_id: String,
        filename: String,
    },
    Shutdown,
}

pub struct SyncHandle {
    tx: Sender<SyncCmd>,
    rx: Receiver<SyncEvent>,
}

impl SyncHandle {
    pub fn spawn(data_root: PathBuf) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<SyncCmd>();
        let (evt_tx, evt_rx) = mpsc::channel::<SyncEvent>();

        thread::Builder::new()
            .name("koma-sync".to_string())
            .spawn(move || worker_loop(data_root, cmd_rx, evt_tx))
            .expect("failed to spawn sync worker thread");

        Self {
            tx: cmd_tx,
            rx: evt_rx,
        }
    }

    pub fn trigger_sync(&self) {
        let _ = self.tx.send(SyncCmd::TriggerSync);
    }

    pub fn start_oauth(&self) {
        let _ = self.tx.send(SyncCmd::StartOAuth);
    }

    pub fn disconnect(&self) {
        let _ = self.tx.send(SyncCmd::Disconnect);
    }

    pub fn refresh_transfers(&self) {
        let _ = self.tx.send(SyncCmd::RefreshTransfers);
    }

    pub fn link_folder(&self, existing_channel_id: Option<i64>, dir: PathBuf) {
        let _ = self.tx.send(SyncCmd::LinkFolder {
            existing_channel_id,
            dir,
        });
    }

    pub fn upload_transfers(&self, bucket: TransferBucket, paths: Vec<PathBuf>) {
        let _ = self.tx.send(SyncCmd::UploadTransfers { bucket, paths });
    }

    pub fn upload_transfer_bytes(
        &self,
        bucket: TransferBucket,
        filename: String,
        mime_type: String,
        bytes: Vec<u8>,
    ) {
        let _ = self.tx.send(SyncCmd::UploadTransferBytes {
            bucket,
            filename,
            mime_type,
            description: None,
            bytes,
        });
    }

    pub fn upload_transfer_text(&self, bucket: TransferBucket, text: String) {
        let ts = now_unix_secs();
        let filename = format!("clip_{ts}.txt");
        let description = Some(build_clip_description(&text));
        let _ = self.tx.send(SyncCmd::UploadTransferBytes {
            bucket,
            filename,
            mime_type: "text/plain; charset=utf-8".to_string(),
            description,
            bytes: text.into_bytes(),
        });
    }

    pub fn fetch_transfer_text(&self, file: TransferFile) {
        let _ = self.tx.send(SyncCmd::FetchTransferText { file });
    }

    pub fn download_transfer(
        &self,
        bucket: TransferBucket,
        file: TransferFile,
        dest_dir: PathBuf,
        auto_delete: bool,
    ) {
        let _ = self.tx.send(SyncCmd::DownloadTransfer {
            bucket,
            file,
            dest_dir,
            auto_delete,
        });
    }

    pub fn delete_transfer(&self, bucket: TransferBucket, remote_id: String, filename: String) {
        let _ = self.tx.send(SyncCmd::DeleteTransfer {
            bucket,
            remote_id,
            filename,
        });
    }

    pub fn poll_events(&self) -> Vec<SyncEvent> {
        let mut out = Vec::new();
        while let Ok(evt) = self.rx.try_recv() {
            out.push(evt);
        }
        out
    }
}

impl Drop for SyncHandle {
    fn drop(&mut self) {
        let _ = self.tx.send(SyncCmd::Shutdown);
    }
}

fn worker_loop(data_root: PathBuf, cmd_rx: Receiver<SyncCmd>, evt_tx: Sender<SyncEvent>) {
    let mut store = match Store::open(data_root.clone()) {
        Ok(s) => s,
        Err(e) => {
            let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::Offline(e)));
            return;
        }
    };

    let mut backend: Option<GDriveBackend> = if has_saved_tokens(&data_root) {
        GDriveBackend::open(data_root.clone()).ok()
    } else {
        None
    };

    if let Some(ref b) = backend {
        run_sync_pass(&mut store, b, &evt_tx);
        refresh_transfers_now(b, &evt_tx, None);
    } else {
        let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::LocalOnly));
    }

    let mut last_poll = Instant::now();
    let poll_interval = Duration::from_secs(60);
    let mut queued_cmd: Option<SyncCmd> = None;

    loop {
        let next = if let Some(cmd) = queued_cmd.take() {
            Ok(cmd)
        } else {
            cmd_rx.recv_timeout(Duration::from_secs(5))
        };
        match next {
            Ok(SyncCmd::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Ok(SyncCmd::TriggerSync) => {
                // Coalesce rapid bursts (e.g. pasting 5 images in a row) without dropping other commands.
                while let Ok(extra) = cmd_rx.try_recv() {
                    if !matches!(extra, SyncCmd::TriggerSync) {
                        queued_cmd = Some(extra);
                        break;
                    }
                }
                if backend.is_none() && has_saved_tokens(&data_root) {
                    backend = GDriveBackend::open(data_root.clone()).ok();
                }
                if let Some(ref b) = backend {
                    run_sync_pass(&mut store, b, &evt_tx);
                    refresh_transfers_now(b, &evt_tx, None);
                    last_poll = Instant::now();
                } else {
                    let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::LocalOnly));
                }
            }
            Ok(SyncCmd::StartOAuth) => {
                let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::Syncing));
                match authorize_interactive(&data_root)
                    .and_then(|_| GDriveBackend::open(data_root.clone()))
                {
                    Ok(b) => {
                        backend = Some(b);
                        let _ = evt_tx.send(SyncEvent::AuthFinished(Ok(())));
                        if let Some(ref b) = backend {
                            run_sync_pass(&mut store, b, &evt_tx);
                            refresh_transfers_now(b, &evt_tx, None);
                        }
                        last_poll = Instant::now();
                    }
                    Err(e) => {
                        let _ = evt_tx.send(SyncEvent::AuthFinished(Err(e)));
                        let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::LocalOnly));
                    }
                }
            }
            Ok(SyncCmd::Disconnect) => {
                backend = None;
                let _ = clear_saved_tokens(&data_root);
                let _ = store.clear_all_remote_links();
                let _ = evt_tx.send(SyncEvent::TransfersUpdated {
                    throwaway: Vec::new(),
                    files: Vec::new(),
                });
                let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::LocalOnly));
            }
            Ok(SyncCmd::RefreshTransfers) => {
                if backend.is_none() && has_saved_tokens(&data_root) {
                    backend = GDriveBackend::open(data_root.clone()).ok();
                }
                if let Some(ref b) = backend {
                    refresh_transfers_now(b, &evt_tx, None);
                } else {
                    let _ = evt_tx.send(SyncEvent::TransferToast(
                        "Connect Google Drive in Settings first".to_string(),
                    ));
                }
            }
            Ok(SyncCmd::LinkFolder {
                existing_channel_id,
                dir,
            }) => {
                let res = match existing_channel_id {
                    Some(cid) => store.link_existing_channel_to_folder(cid, &dir),
                    None => store.link_folder_channel(&dir),
                };
                match res {
                    Ok((ch, moved, report)) => {
                        let _ = evt_tx.send(SyncEvent::FolderLinked(Ok((ch, moved, report.added))));
                        if backend.is_none() && has_saved_tokens(&data_root) {
                            backend = GDriveBackend::open(data_root.clone()).ok();
                        }
                        if let Some(ref b) = backend {
                            run_sync_pass(&mut store, b, &evt_tx);
                            last_poll = Instant::now();
                        }
                    }
                    Err(e) => {
                        let _ = evt_tx.send(SyncEvent::FolderLinked(Err(e)));
                    }
                }
            }
            Ok(SyncCmd::UploadTransfers { bucket, paths }) => {
                if backend.is_none() && has_saved_tokens(&data_root) {
                    backend = GDriveBackend::open(data_root.clone()).ok();
                }
                let Some(ref b) = backend else {
                    let _ = evt_tx.send(SyncEvent::TransferToast(
                        "Connect Google Drive in Settings first".to_string(),
                    ));
                    continue;
                };
                let mut ok = 0usize;
                let mut last_err = None;
                for path in &paths {
                    match b.upload_special_file(bucket.folder_name(), path) {
                        Ok(_) => ok += 1,
                        Err(e) => last_err = Some(e),
                    }
                }
                refresh_transfers_now(b, &evt_tx, None);
                if ok > 0 {
                    let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                        "Uploaded {ok} file(s) to {}",
                        bucket.label()
                    )));
                } else if let Some(err) = last_err {
                    let _ = evt_tx.send(SyncEvent::TransferToast(format!("Upload failed: {err}")));
                }
            }
            Ok(SyncCmd::UploadTransferBytes {
                bucket,
                filename,
                mime_type,
                description,
                bytes,
            }) => {
                if backend.is_none() && has_saved_tokens(&data_root) {
                    backend = GDriveBackend::open(data_root.clone()).ok();
                }
                let Some(ref b) = backend else {
                    let _ = evt_tx.send(SyncEvent::TransferToast(
                        "Connect Google Drive in Settings first".to_string(),
                    ));
                    continue;
                };
                match b.upload_special_bytes_with_description(
                    bucket.folder_name(),
                    &filename,
                    &mime_type,
                    description.as_deref(),
                    &bytes,
                ) {
                    Ok(_) => {
                        refresh_transfers_now(b, &evt_tx, None);
                        let label = if description.is_some() {
                            format!("Sent text to {}", bucket.label())
                        } else {
                            format!("Uploaded {filename} to {}", bucket.label())
                        };
                        let _ = evt_tx.send(SyncEvent::TransferToast(label));
                    }
                    Err(e) => {
                        let _ = evt_tx.send(SyncEvent::TransferToast(format!("Upload failed: {e}")));
                    }
                }
            }
            Ok(SyncCmd::FetchTransferText { file }) => {
                let Some(ref b) = backend else {
                    let _ = evt_tx.send(SyncEvent::TransferToast(
                        "Connect Google Drive in Settings first".to_string(),
                    ));
                    continue;
                };
                match b.download_file(&file.remote_id) {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes).into_owned();
                        let _ = evt_tx.send(SyncEvent::TransferTextReady(text));
                    }
                    Err(e) => {
                        let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                            "Could not fetch snippet: {e}"
                        )));
                    }
                }
            }
            Ok(SyncCmd::DownloadTransfer {
                bucket,
                file,
                dest_dir,
                auto_delete,
            }) => {
                let Some(ref b) = backend else {
                    let _ = evt_tx.send(SyncEvent::TransferToast(
                        "Connect Google Drive in Settings first".to_string(),
                    ));
                    continue;
                };
                match b.download_file(&file.remote_id) {
                    Ok(bytes) => {
                        if let Err(e) = fs::create_dir_all(&dest_dir) {
                            let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                                "Could not create {}: {e}",
                                dest_dir.display()
                            )));
                            continue;
                        }
                        let (_, dest_path) = unique_path_in_dir(&dest_dir, &file.filename);
                        match fs::write(&dest_path, &bytes) {
                            Ok(()) => {
                                if auto_delete {
                                    let _ = b.delete_item(&file.remote_id);
                                    refresh_transfers_now(b, &evt_tx, Some(&file.remote_id));
                                    let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                                        "Saved {} and cleared from {}",
                                        dest_path
                                            .file_name()
                                            .and_then(|n| n.to_str())
                                            .unwrap_or(&file.filename),
                                        bucket.label()
                                    )));
                                } else {
                                    let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                                        "Saved to {}",
                                        dest_path.display()
                                    )));
                                }
                            }
                            Err(e) => {
                                let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                                    "Write failed: {e}"
                                )));
                            }
                        }
                    }
                    Err(e) => {
                        let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                            "Download failed: {e}"
                        )));
                    }
                }
            }
            Ok(SyncCmd::DeleteTransfer {
                bucket,
                remote_id,
                filename,
            }) => {
                let Some(ref b) = backend else { continue };
                match b.delete_item(&remote_id) {
                    Ok(()) => {
                        refresh_transfers_now(b, &evt_tx, Some(&remote_id));
                        let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                            "Deleted {filename} from {}",
                            bucket.label()
                        )));
                    }
                    Err(e) => {
                        let _ = evt_tx.send(SyncEvent::TransferToast(format!(
                            "Delete failed: {e}"
                        )));
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(ref b) = backend
                    && last_poll.elapsed() >= poll_interval
                {
                    run_sync_pass(&mut store, b, &evt_tx);
                    refresh_transfers_now(b, &evt_tx, None);
                    last_poll = Instant::now();
                }
            }
        }
    }
}

fn refresh_transfers_now(
    backend: &GDriveBackend,
    evt_tx: &Sender<SyncEvent>,
    exclude_id: Option<&str>,
) {
    let mut throwaway = backend
        .list_special_files(TransferBucket::Throwaway.folder_name())
        .unwrap_or_default();
    let mut files = backend
        .list_special_files(TransferBucket::Files.folder_name())
        .unwrap_or_default();
    if let Some(skip) = exclude_id {
        throwaway.retain(|f| f.remote_id != skip);
        files.retain(|f| f.remote_id != skip);
    }
    let _ = evt_tx.send(SyncEvent::TransfersUpdated { throwaway, files });
}

fn run_sync_pass(store: &mut Store, backend: &dyn StorageBackend, evt_tx: &Sender<SyncEvent>) {
    let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::Syncing));
    match sync_once(store, backend) {
        Ok(report) => {
            let summary = format!(
                "{} · +{} ↑ / +{} ↓",
                backend.backend_name(),
                report.uploaded,
                report.downloaded
            );
            let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::Synced(summary)));
            let _ = evt_tx.send(SyncEvent::SyncFinished(report));
        }
        Err(e) => {
            let _ = evt_tx.send(SyncEvent::StatusChanged(SyncStatus::Offline(e)));
        }
    }
}

pub fn sync_once(store: &mut Store, backend: &dyn StorageBackend) -> Result<SyncReport, String> {
    let mut report = SyncReport::default();

    // 0. Reconcile any PC folders linked as channels so newly saved files upload and
    // externally deleted files queue tombstones in this same sync pass.
    let folder_scan = store.reconcile_all_linked_folders()?;
    report.folder_added = folder_scan.added;
    report.folder_removed = folder_scan.removed;
    let unavailable_channels: HashSet<i64> =
        folder_scan.unavailable_channels.into_iter().collect();

    // 1. Flush file tombstones first; only defer a folder tombstone to Step 6 when
    // local images still reference remote files inside it (e.g. channel merge).
    let referenced_remote_ids: HashSet<String> = store
        .list_images_sync()?
        .into_iter()
        .filter_map(|i| i.remote_id)
        .collect();
    let mut pending_folder_tombstones = Vec::new();
    let mut pending_folder_ids: HashSet<String> = HashSet::new();
    for tomb in store.list_tombstones()? {
        if tomb.kind == "folder" {
            let has_referenced_children = backend
                .list_files(&tomb.remote_id)
                .map(|files| {
                    files
                        .iter()
                        .any(|rf| referenced_remote_ids.contains(&rf.remote_id))
                })
                .unwrap_or(false);
            if has_referenced_children {
                pending_folder_ids.insert(tomb.remote_id.clone());
                pending_folder_tombstones.push(tomb);
            } else {
                backend.delete_item(&tomb.remote_id)?;
                store.clear_tombstone(tomb.id)?;
                report.deleted_remote += 1;
            }
        } else {
            backend.delete_item(&tomb.remote_id)?;
            store.clear_tombstone(tomb.id)?;
            report.deleted_remote += 1;
        }
    }

    // 2. Reconcile channel folders under koma/<channel>.
    let remote_channels = backend.list_channels()?;
    let mut remote_by_id: HashMap<String, String> = HashMap::new();
    let mut remote_by_slug: HashMap<String, String> = HashMap::new();
    for rc in &remote_channels {
        if pending_folder_ids.contains(&rc.remote_id) {
            continue;
        }
        remote_by_id.insert(rc.remote_id.clone(), rc.slug.clone());
        if let Ok(norm) = slugify(&rc.slug) {
            remote_by_slug.insert(norm, rc.remote_id.clone());
        }
    }

    let local_channels = store.list_channels_sync()?;
    let mut known_remote_folder_ids: HashSet<String> = HashSet::new();

    for lc in &local_channels {
        if let Some(ref rid) = lc.remote_id {
            if let Some(remote_slug) = remote_by_id.get(rid) {
                if remote_slug != &lc.slug {
                    backend.rename_folder(rid, &lc.slug)?;
                    report.updated += 1;
                }
                known_remote_folder_ids.insert(rid.clone());
                continue;
            }
            // Previously linked folder vanished remotely; re-ensure by slug.
        }

        let folder_id = if let Some(existing_id) = remote_by_slug.get(&lc.slug) {
            existing_id.clone()
        } else {
            backend.ensure_channel_folder(&lc.slug)?
        };
        if pending_folder_ids.contains(&folder_id) {
            continue;
        }
        store.set_channel_remote_id(lc.id, &folder_id)?;
        known_remote_folder_ids.insert(folder_id);
    }

    // Create local channels for any new remote folders added from another device.
    for rc in &remote_channels {
        if pending_folder_ids.contains(&rc.remote_id) {
            continue;
        }
        if !known_remote_folder_ids.contains(&rc.remote_id)
            && let Ok(ch) = store.create_channel(&rc.slug)
        {
            store.set_channel_remote_id(ch.id, &rc.remote_id)?;
            known_remote_folder_ids.insert(rc.remote_id.clone());
        }
    }

    // Reload synchronized channel map (remote_id -> (channel_id, slug)).
    let channels_after = store.list_channels_sync()?;
    let mut remote_folder_to_channel: HashMap<String, (i64, String)> = HashMap::new();
    for ch in &channels_after {
        if let Some(ref rid) = ch.remote_id {
            remote_folder_to_channel.insert(rid.clone(), (ch.id, ch.slug.clone()));
        }
    }

    // 3. Gather current remote files across active and pending-tombstone channel folders
    // (including pending-tombstone folders lets merged channel images move out cleanly).
    let mut folder_ids_to_scan: HashSet<String> =
        remote_folder_to_channel.keys().cloned().collect();
    folder_ids_to_scan.extend(pending_folder_ids.iter().cloned());

    let mut remote_files_by_id: HashMap<String, RemoteFile> = HashMap::new();
    let mut remote_files_by_key: HashMap<(String, String), RemoteFile> = HashMap::new();
    for folder_id in &folder_ids_to_scan {
        for rf in backend.list_files(folder_id)? {
            remote_files_by_key.insert(
                (rf.channel_remote_id.clone(), rf.filename.clone()),
                rf.clone(),
            );
            remote_files_by_id.insert(rf.remote_id.clone(), rf);
        }
    }

    // 4. Push unsynced local images, propagate renames/moves, and mirror remote deletions.
    let local_images = store.list_images_sync()?;
    let mut claimed_remote_ids: HashSet<String> = local_images
        .iter()
        .filter_map(|img| img.remote_id.clone())
        .collect();
    let mut local_remote_ids: HashSet<String> = HashSet::new();

    for img in &local_images {
        if unavailable_channels.contains(&img.channel_id) {
            if let Some(ref rid) = img.remote_id {
                local_remote_ids.insert(rid.clone());
            }
            continue;
        }
        let Some(ref target_folder) = img.channel_remote_id else {
            continue;
        };

        if let Some(ref rid) = img.remote_id {
            if let Some(rf) = remote_files_by_id.get(rid) {
                local_remote_ids.insert(rid.clone());
                let name_changed = rf.filename != img.filename;
                let folder_changed = &rf.channel_remote_id != target_folder;
                if name_changed || folder_changed {
                    let new_name = name_changed.then_some(img.filename.as_str());
                    let move_parents = folder_changed
                        .then_some((rf.channel_remote_id.as_str(), target_folder.as_str()));
                    backend.update_file(rid, new_name, move_parents)?;
                    report.updated += 1;
                }
            } else {
                // File was synced before, then deleted on Drive / phone -> remove locally.
                if store.delete_image_by_remote_id(rid)? {
                    report.deleted_local += 1;
                }
            }
            continue;
        }

        // Unsynced local file: link if exact filename already exists unclaimed in remote folder, else upload.
        let key = (target_folder.clone(), img.filename.clone());
        if let Some(existing) = remote_files_by_key.get(&key)
            && !claimed_remote_ids.contains(&existing.remote_id)
        {
            store.set_image_remote_id(img.id, &existing.remote_id)?;
            claimed_remote_ids.insert(existing.remote_id.clone());
            local_remote_ids.insert(existing.remote_id.clone());
            report.linked += 1;
        } else {
            let local_abs = store.root().join(&img.rel_path);
            if !local_abs.is_file() {
                continue;
            }
            let uploaded = backend.upload_file(
                target_folder,
                &img.filename,
                &img.mime_type,
                &local_abs,
            )?;
            store.set_image_remote_id(img.id, &uploaded.remote_id)?;
            claimed_remote_ids.insert(uploaded.remote_id.clone());
            local_remote_ids.insert(uploaded.remote_id);
            report.uploaded += 1;
        }
    }

    // 5. Pull any remote-only image files into local disk + SQLite (generating WebP thumbnails).
    for rf in remote_files_by_id.values() {
        if local_remote_ids.contains(&rf.remote_id)
            || pending_folder_ids.contains(&rf.channel_remote_id)
        {
            continue;
        }
        if !looks_like_image(&rf.mime_type, &rf.filename) {
            continue;
        }
        let Some((channel_id, slug)) = remote_folder_to_channel.get(&rf.channel_remote_id) else {
            continue;
        };
        if unavailable_channels.contains(channel_id) {
            continue;
        }
        let bytes = backend.download_file(&rf.remote_id)?;
        store.ingest_remote_bytes(slug, &rf.filename, &bytes, &rf.remote_id, None)?;
        report.downloaded += 1;
    }

    // 6. Now trash any deleted/merged channel folders safely.
    for tomb in pending_folder_tombstones {
        backend.delete_item(&tomb.remote_id)?;
        store.clear_tombstone(tomb.id)?;
        report.deleted_remote += 1;
    }

    Ok(report)
}

fn looks_like_image(mime: &str, filename: &str) -> bool {
    if mime.starts_with("image/") {
        return true;
    }
    let lower = filename.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::RemoteChannel;
    use image::{ImageBuffer, Rgba};
    use std::io::Cursor;
    use std::path::Path;
    use std::sync::Mutex;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[derive(Default)]
    struct FakeState {
        next_id: usize,
        folders: HashMap<String, String>,              // id -> slug
        files: HashMap<String, (RemoteFile, Vec<u8>)>, // id -> (meta, bytes)
    }

    struct FakeBackend {
        state: Mutex<FakeState>,
    }

    impl FakeBackend {
        fn new() -> Self {
            Self {
                state: Mutex::new(FakeState::default()),
            }
        }

        fn seed_remote_image(&self, slug: &str, filename: &str, bytes: Vec<u8>) -> String {
            let folder_id = self.ensure_channel_folder(slug).unwrap();
            let mut st = self.state.lock().unwrap();
            st.next_id += 1;
            let fid = format!("rf_{}", st.next_id);
            st.files.insert(
                fid.clone(),
                (
                    RemoteFile {
                        remote_id: fid.clone(),
                        channel_remote_id: folder_id,
                        filename: filename.to_string(),
                        mime_type: "image/png".to_string(),
                    },
                    bytes,
                ),
            );
            fid
        }
    }

    impl StorageBackend for FakeBackend {
        fn backend_name(&self) -> &'static str {
            "FakeDrive"
        }

        fn ensure_channel_folder(&self, slug: &str) -> Result<String, String> {
            let mut st = self.state.lock().unwrap();
            if let Some((id, _)) = st.folders.iter().find(|(_, s)| s.as_str() == slug) {
                return Ok(id.clone());
            }
            st.next_id += 1;
            let id = format!("dir_{}", st.next_id);
            st.folders.insert(id.clone(), slug.to_string());
            Ok(id)
        }

        fn list_channels(&self) -> Result<Vec<RemoteChannel>, String> {
            let st = self.state.lock().unwrap();
            Ok(st
                .folders
                .iter()
                .map(|(id, slug)| RemoteChannel {
                    remote_id: id.clone(),
                    slug: slug.clone(),
                })
                .collect())
        }

        fn list_files(&self, channel_remote_id: &str) -> Result<Vec<RemoteFile>, String> {
            let st = self.state.lock().unwrap();
            Ok(st
                .files
                .values()
                .filter(|(f, _)| f.channel_remote_id == channel_remote_id)
                .map(|(f, _)| f.clone())
                .collect())
        }

        fn upload_file(
            &self,
            channel_remote_id: &str,
            filename: &str,
            mime_type: &str,
            local_path: &Path,
        ) -> Result<RemoteFile, String> {
            let bytes = std::fs::read(local_path).map_err(|e| e.to_string())?;
            let mut st = self.state.lock().unwrap();
            st.next_id += 1;
            let id = format!("rf_{}", st.next_id);
            let rf = RemoteFile {
                remote_id: id.clone(),
                channel_remote_id: channel_remote_id.to_string(),
                filename: filename.to_string(),
                mime_type: mime_type.to_string(),
            };
            st.files.insert(id, (rf.clone(), bytes));
            Ok(rf)
        }

        fn download_file(&self, remote_id: &str) -> Result<Vec<u8>, String> {
            let st = self.state.lock().unwrap();
            st.files
                .get(remote_id)
                .map(|(_, b)| b.clone())
                .ok_or_else(|| format!("missing remote file {remote_id}"))
        }

        fn update_file(
            &self,
            remote_id: &str,
            new_filename: Option<&str>,
            move_parents: Option<(&str, &str)>,
        ) -> Result<(), String> {
            let mut st = self.state.lock().unwrap();
            let (rf, _) = st
                .files
                .get_mut(remote_id)
                .ok_or_else(|| format!("missing remote file {remote_id}"))?;
            if let Some(name) = new_filename {
                rf.filename = name.to_string();
            }
            if let Some((_, new_parent)) = move_parents {
                rf.channel_remote_id = new_parent.to_string();
            }
            Ok(())
        }

        fn rename_folder(&self, remote_id: &str, new_slug: &str) -> Result<(), String> {
            let mut st = self.state.lock().unwrap();
            let entry = st
                .folders
                .get_mut(remote_id)
                .ok_or_else(|| format!("missing folder {remote_id}"))?;
            *entry = new_slug.to_string();
            Ok(())
        }

        fn delete_item(&self, remote_id: &str) -> Result<(), String> {
            let mut st = self.state.lock().unwrap();
            st.files.remove(remote_id);
            st.folders.remove(remote_id);
            Ok(())
        }
    }

    fn sample_png() -> Vec<u8> {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(24, 18, Rgba([120, 180, 240, 255]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    #[test]
    fn two_way_sync_handles_push_pull_rename_move_and_deletes() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("koma-sync-test-{nanos}"));
        let mut store = Store::open(root.clone()).unwrap();
        let backend = FakeBackend::new();
        let png = sample_png();

        // 1. Local paste -> push to remote
        let local_img = store.ingest_bytes("rei", &png, Some(1000)).unwrap();
        let r1 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r1.uploaded, 1);
        assert_eq!(r1.downloaded, 0);

        // 2. Idempotent second sync
        let r2 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r2, SyncReport::default());

        // 3. Remote upload from phone -> pulls into local store with WebP thumb
        let remote_id = backend.seed_remote_image("monogatari", "monogatari_0001.png", png.clone());
        let r3 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r3.downloaded, 1);
        let mono = store.create_channel("monogatari").unwrap();
        let mono_imgs = store.list_images(Some(mono.id)).unwrap();
        assert_eq!(mono_imgs.len(), 1);
        assert!(root.join(&mono_imgs[0].thumb_path).exists());

        // 4. Local rename + move propagate to remote
        store.rename_image(local_img.id, "rei_fav.png").unwrap();
        store.move_images(&[local_img.id], mono.id).unwrap();
        let r4 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r4.updated, 1);
        let remote_mono_files = backend
            .list_files(&backend.ensure_channel_folder("monogatari").unwrap())
            .unwrap();
        assert_eq!(remote_mono_files.len(), 2);

        // 5. Local delete propagates via tombstone
        store.delete_images(&[local_img.id]).unwrap();
        let r5 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r5.deleted_remote, 1);

        // 6. Remote delete mirrors back to local
        backend.delete_item(&remote_id).unwrap();
        let r6 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r6.deleted_local, 1);
        assert_eq!(store.list_images(Some(mono.id)).unwrap().len(), 0);

        // 7. Merging a synced channel moves its remote files out before trashing old folder
        let extra = store.ingest_bytes("extra", &png, Some(2000)).unwrap();
        assert_eq!(sync_once(&mut store, &backend).unwrap().uploaded, 1);
        store.merge_channels(extra.channel_id, mono.id).unwrap();
        let r7 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r7.updated, 1);
        assert_eq!(r7.deleted_remote, 1);
        assert_eq!(store.list_images(Some(mono.id)).unwrap().len(), 1);
        let remote_mono_after = backend
            .list_files(&backend.ensure_channel_folder("monogatari").unwrap())
            .unwrap();
        assert_eq!(remote_mono_after.len(), 1);

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn linked_folder_two_way_sync_uploads_downloads_mirrors_deletes_and_handles_missing_dir() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("koma-folder-sync-{nanos}"));
        let folder = std::env::temp_dir().join(format!("koma-folder-pc-{nanos}"));
        let moved_away = std::env::temp_dir().join(format!("koma-folder-unmounted-{nanos}"));
        std::fs::create_dir_all(&folder).unwrap();

        let png = sample_png();
        std::fs::write(folder.join("from_pc.png"), &png).unwrap();

        let mut store = Store::open(root.clone()).unwrap();
        let backend = FakeBackend::new();

        // 1. Link PC folder and sync -> existing file uploads with original filename.
        let (ch, _, scan) = store.link_folder_channel(&folder).unwrap();
        assert_eq!(scan.added, 1);
        let r1 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r1.uploaded, 1);

        // 2. Remote upload from phone -> automatically downloads directly into the PC folder.
        let remote_phone_id =
            backend.seed_remote_image(&ch.slug, "from_phone.png", png.clone());
        let r2 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r2.downloaded, 1);
        assert!(folder.join("from_phone.png").is_file());

        // 3. Immediate follow-up sync is completely idle (no echo re-upload loop).
        let r3 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r3, SyncReport::default());

        // 4. Deleting a file in the PC folder propagates deletion to remote.
        std::fs::remove_file(folder.join("from_pc.png")).unwrap();
        let r4 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r4.folder_removed, 1);
        assert_eq!(r4.deleted_remote, 1);

        // 5. Deleting a file on the phone/Drive removes it from the PC folder.
        backend.delete_item(&remote_phone_id).unwrap();
        let r5 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r5.deleted_local, 1);
        assert!(!folder.join("from_phone.png").exists());

        // 6. Saving a new file into the PC folder auto-uploads on next sync.
        std::fs::write(folder.join("safe.png"), &png).unwrap();
        let r6 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r6.folder_added, 1);
        assert_eq!(r6.uploaded, 1);

        // 7. Temporarily missing/unmounted folder must NOT delete remote or local records.
        std::fs::rename(&folder, &moved_away).unwrap();
        let r7 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r7, SyncReport::default());
        let remote_dir = backend.ensure_channel_folder(&ch.slug).unwrap();
        assert_eq!(backend.list_files(&remote_dir).unwrap().len(), 1);
        assert_eq!(store.list_images(Some(ch.id)).unwrap().len(), 1);

        // Restoring the folder resumes cleanly.
        std::fs::rename(&moved_away, &folder).unwrap();
        let r8 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r8, SyncReport::default());

        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&folder);
    }

    #[test]
    fn unlink_then_relink_before_sync_preserves_pc_files_and_relative_paths_sync() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("koma-folder-relink-{nanos}"));
        let pc = base.join("walls");
        std::fs::create_dir_all(&pc).unwrap();
        let png = sample_png();
        std::fs::write(pc.join("photo.png"), &png).unwrap();

        let mut store = Store::open(base.join("root")).unwrap();
        let backend = FakeBackend::new();

        // Unlink and immediately re-link before sync flushes the folder tombstone.
        let (ch, _, _) = store.link_folder_channel(&pc).unwrap();
        assert_eq!(sync_once(&mut store, &backend).unwrap().uploaded, 1);
        store.delete_channel(ch.id).unwrap();
        let (relinked, _, _) = store.link_folder_channel(&pc).unwrap();
        let pass1 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(pass1.deleted_remote, 1);
        assert_eq!(pass1.uploaded, 1);
        let pass2 = sync_once(&mut store, &backend).unwrap();
        assert_eq!(pass2, SyncReport::default());
        assert!(pc.join("photo.png").is_file());
        assert_eq!(store.list_images(Some(relinked.id)).unwrap().len(), 1);

        // Relative path passed directly to link_folder_channel normalizes and uploads cleanly.
        let rel = PathBuf::from(format!("target/koma-rel-test-{nanos}"));
        std::fs::create_dir_all(&rel).unwrap();
        std::fs::write(rel.join("rel.png"), &png).unwrap();
        store.link_folder_channel(&rel).unwrap();
        let r_rel = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r_rel.uploaded, 1);

        let _ = std::fs::remove_dir_all(&base);
        let _ = std::fs::remove_dir_all(&rel);
    }

    #[test]
    fn link_existing_channel_moves_images_preserves_sync_and_merges_folder_contents() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("koma-link-existing-{nanos}"));
        let pc = base.join("my_refs");
        std::fs::create_dir_all(&pc).unwrap();

        let make_png = |rgba: [u8; 4]| {
            let img: ImageBuffer<Rgba<u8>, Vec<u8>> = ImageBuffer::from_pixel(24, 18, Rgba(rgba));
            let mut buf = Cursor::new(Vec::new());
            img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
            buf.into_inner()
        };
        let png1 = make_png([10, 20, 30, 255]);
        let png2 = make_png([40, 50, 60, 255]);
        let png3 = make_png([70, 80, 90, 255]);
        let png3_other = make_png([200, 10, 10, 255]);
        let png4 = make_png([100, 110, 120, 255]);
        let png_new = make_png([130, 140, 150, 255]);

        let mut store = Store::open(base.join("root")).unwrap();
        let backend = FakeBackend::new();

        // 1. Existing channel #refs already has 4 synced images in koma's internal media dir.
        let img1 = store.ingest_bytes("refs", &png1, Some(1000)).unwrap();
        let img2 = store.ingest_bytes("refs", &png2, Some(2000)).unwrap();
        let img3 = store.ingest_bytes("refs", &png3, Some(3000)).unwrap();
        let img4 = store.ingest_bytes("refs", &png4, Some(4000)).unwrap();
        assert_eq!(sync_once(&mut store, &backend).unwrap().uploaded, 4);

        // 2. Target PC folder already has:
        // - img1's exact bytes under its original filename ("original_art.png") -> must match, no dup!
        // - img2's exact bytes under the same filename ("refs_0002.png") -> must match, no dup!
        // - DIFFERENT bytes under img3's filename ("refs_0003.png") -> must keep both (dedup suffix)!
        // - brand new image ("existing_pc.png") -> must import and upload!
        std::fs::write(pc.join("original_art.png"), &png1).unwrap();
        std::fs::write(pc.join(&img2.filename), &png2).unwrap();
        std::fs::write(pc.join(&img3.filename), &png3_other).unwrap();
        std::fs::write(pc.join("existing_pc.png"), &png_new).unwrap();

        // 3. Link existing #refs to pc folder.
        let (linked, moved, scan) = store
            .link_existing_channel_to_folder(img1.channel_id, &pc)
            .unwrap();
        assert_eq!(moved, 2); // only img3 (different bytes) and img4 (not in folder) moved
        assert_eq!(scan.added, 2); // png3_other at refs_0003.png + existing_pc.png
        assert_eq!(linked.image_count, 6);
        assert!(!pc.join(&img1.filename).exists()); // img1 matched original_art.png, NOT duplicated!
        assert!(pc.join("original_art.png").is_file());
        assert!(pc.join(&img2.filename).is_file());
        assert!(!pc.join("refs_0002 (1).png").exists()); // img2 matched in place, NOT duplicated!
        assert!(pc.join(&img3.filename).is_file());
        assert!(pc.join("refs_0003 (1).png").is_file());
        assert!(pc.join(&img4.filename).is_file());
        assert!(pc.join("existing_pc.png").is_file());
        assert!(!base.join("root/media/refs").exists());

        // Reject linking the same folder to a second channel.
        let other = store.create_channel("other").unwrap();
        assert!(store.link_existing_channel_to_folder(other.id, &pc).is_err());

        // 4. Sync updates the 2 renamed remote filenames (img1 -> original_art.png, img3 -> refs_0003 (1).png)
        // and uploads the 2 genuinely new PC files without re-uploading any of the 4 existing synced images.
        let r_sync = sync_once(&mut store, &backend).unwrap();
        assert_eq!(r_sync.updated, 2);
        assert_eq!(r_sync.uploaded, 2);
        assert_eq!(r_sync.downloaded, 0);
        assert_eq!(sync_once(&mut store, &backend).unwrap(), SyncReport::default());

        let _ = std::fs::remove_dir_all(&base);
    }
}
