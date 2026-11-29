use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::media;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelSort {
    Count,
    Name,
    Recent,
    Custom,
}

impl ChannelSort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Count => "count",
            Self::Name => "name",
            Self::Recent => "recent",
            Self::Custom => "custom",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "name" => Self::Name,
            "recent" => Self::Recent,
            "custom" => Self::Custom,
            _ => Self::Count,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageSort {
    Newest,
    Oldest,
}

impl ImageSort {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Newest => "newest",
            Self::Oldest => "oldest",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "oldest" => Self::Oldest,
            _ => Self::Newest,
        }
    }

    pub fn is_chronological(self) -> bool {
        true
    }
}

#[derive(Debug, Clone)]
pub struct Channel {
    pub id: i64,
    pub slug: String,
    pub image_count: i64,
    pub latest_thumb: Option<String>,
    pub last_added: Option<i64>,
    pub local_dir: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ImageRecord {
    pub id: i64,
    pub channel_id: i64,
    pub channel_slug: String,
    pub filename: String,
    pub rel_path: String,
    pub thumb_path: String,
    pub mime_type: String,
    pub width: u32,
    pub height: u32,
    pub size_bytes: u64,
    pub thumb_bytes: u64,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct SyncChannelRow {
    pub id: i64,
    pub slug: String,
    pub remote_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SyncImageRow {
    pub id: i64,
    pub channel_id: i64,
    pub channel_remote_id: Option<String>,
    pub filename: String,
    pub rel_path: String,
    pub mime_type: String,
    pub remote_id: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FolderScanReport {
    pub added: usize,
    pub removed: usize,
    pub unavailable_channels: Vec<i64>,
}

impl FolderScanReport {
    pub fn had_changes(&self) -> bool {
        self.added > 0 || self.removed > 0
    }
}

#[derive(Debug, Clone)]
pub struct SyncTombstone {
    pub id: i64,
    pub kind: String,
    pub remote_id: String,
}

pub struct Store {
    root: PathBuf,
    conn: Connection,
}

pub fn default_data_dir() -> Result<PathBuf, String> {
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        return Ok(PathBuf::from(local).join("koma"));
    }
    if let Some(xdg) = std::env::var_os("XDG_DATA_HOME")
        && !xdg.is_empty()
    {
        return Ok(PathBuf::from(xdg).join("koma"));
    }
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| "neither XDG_DATA_HOME nor HOME is set".to_string())?;
    Ok(PathBuf::from(home).join(".local/share/koma"))
}

pub fn slugify(raw: &str) -> Result<String, String> {
    let mut slug = String::with_capacity(raw.len());
    let mut prev_space = false;

    for ch in raw.chars() {
        let c = ch.to_ascii_lowercase();
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-' {
            if (c == '_' || c == '-') && slug.is_empty() {
                continue;
            }
            slug.push(c);
            prev_space = false;
        } else if c.is_whitespace() && !slug.is_empty() && !prev_space {
            slug.push(' ');
            prev_space = true;
        }
    }

    while slug.ends_with([' ', '_', '-']) {
        slug.pop();
    }

    if slug.is_empty() {
        return Err(format!("invalid empty channel name: {raw:?}"));
    }
    Ok(slug)
}

fn sanitize_filename(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    validate_disk_filename(trimmed)
}

fn validate_disk_filename(raw: &str) -> Result<String, String> {
    if raw.is_empty()
        || raw.contains('/')
        || raw.contains('\\')
        || raw == "."
        || raw == ".."
    {
        return Err(format!("invalid filename: {raw:?}"));
    }
    Ok(raw.to_string())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub fn file_mtime_unix(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or_else(now_unix)
}

pub fn is_supported_image_ext(filename: &str) -> bool {
    let lower = filename.to_ascii_lowercase();
    lower.ends_with(".png")
        || lower.ends_with(".jpg")
        || lower.ends_with(".jpeg")
        || lower.ends_with(".gif")
        || lower.ends_with(".webp")
}

pub fn is_ignored_folder_entry(filename: &str) -> bool {
    if filename.starts_with('.') || filename.ends_with('~') {
        return true;
    }
    let lower = filename.to_ascii_lowercase();
    lower.ends_with(".part")
        || lower.ends_with(".crdownload")
        || lower.ends_with(".tmp")
        || lower.ends_with(".download")
        || lower.ends_with(".partial")
        || lower.ends_with(".swp")
}

fn normalize_linked_dir(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("failed to resolve current dir: {e}"))?
            .join(path)
    };
    let canon = fs::canonicalize(&abs).unwrap_or(abs);
    #[cfg(windows)]
    {
        let s = canon.to_string_lossy();
        if let Some(stripped) = s.strip_prefix(r"\\?\")
            && !stripped.starts_with("UNC\\")
        {
            return Ok(PathBuf::from(stripped));
        }
    }
    Ok(canon)
}

fn canonical_or_clean(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub fn unique_path_in_dir(dir: &Path, filename: &str) -> (String, PathBuf) {
    let base_name = Path::new(filename)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(filename);
    #[cfg(windows)]
    let cleaned_owned: String = base_name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            _ => c,
        })
        .collect();
    #[cfg(windows)]
    let base_name = cleaned_owned.as_str();
    let safe_name = sanitize_filename(base_name).unwrap_or_else(|_| "image.png".to_string());
    let first = dir.join(&safe_name);
    if !first.exists() {
        return (safe_name, first);
    }
    let stem = Path::new(&safe_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("image");
    let ext = Path::new(&safe_name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    for idx in 1..10_000 {
        let candidate_name = if ext.is_empty() {
            format!("{stem} ({idx})")
        } else {
            format!("{stem} ({idx}).{ext}")
        };
        let candidate_path = dir.join(&candidate_name);
        if !candidate_path.exists() {
            return (candidate_name, candidate_path);
        }
    }
    (safe_name, first)
}

fn write_file_atomic(dest: &Path, bytes: &[u8]) -> Result<(), String> {
    let parent = dest
        .parent()
        .ok_or_else(|| format!("invalid destination path: {}", dest.display()))?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = parent.join(format!(".koma-tmp-{}-{nanos}", std::process::id()));
    fs::write(&tmp, bytes).map_err(|e| format!("failed to write {}: {e}", tmp.display()))?;
    if let Err(e) = fs::rename(&tmp, dest) {
        let _ = fs::remove_file(&tmp);
        return Err(format!("failed to finalize {}: {e}", dest.display()));
    }
    Ok(())
}

fn move_file_cross_device(src: &Path, dst: &Path) -> Result<(), String> {
    if fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    fs::copy(src, dst).map_err(|e| {
        format!(
            "failed to copy {} to {}: {e}",
            src.display(),
            dst.display()
        )
    })?;
    if let Err(e) = fs::remove_file(src) {
        let _ = fs::remove_file(dst);
        return Err(format!("failed to remove source {}: {e}", src.display()));
    }
    Ok(())
}

fn map_channel_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Channel> {
    Ok(Channel {
        id: row.get(0)?,
        slug: row.get(1)?,
        image_count: row.get(2)?,
        latest_thumb: row.get(3)?,
        last_added: row.get(4)?,
        local_dir: row.get(5)?,
    })
}

impl Store {
    pub fn open(root: PathBuf) -> Result<Self, String> {
        fs::create_dir_all(root.join("media"))
            .map_err(|e| format!("failed to create media dir: {e}"))?;
        fs::create_dir_all(root.join("thumbs"))
            .map_err(|e| format!("failed to create thumbs dir: {e}"))?;

        let db_path = root.join("koma.db");
        let conn = Connection::open(&db_path)
            .map_err(|e| format!("failed to open {}: {e}", db_path.display()))?;

        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS channels (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                slug       TEXT NOT NULL UNIQUE,
                next_seq   INTEGER NOT NULL DEFAULT 1,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS images (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                channel_id  INTEGER NOT NULL REFERENCES channels(id) ON DELETE CASCADE,
                seq         INTEGER NOT NULL,
                filename    TEXT NOT NULL,
                rel_path    TEXT NOT NULL UNIQUE,
                thumb_path  TEXT NOT NULL,
                mime_type   TEXT NOT NULL,
                width       INTEGER NOT NULL,
                height      INTEGER NOT NULL,
                size_bytes  INTEGER NOT NULL,
                created_at  INTEGER NOT NULL,
                UNIQUE(channel_id, seq)
            );

            CREATE INDEX IF NOT EXISTS idx_images_channel_created
                ON images(channel_id, created_at, id);

            CREATE TABLE IF NOT EXISTS settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sync_tombstones (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                kind       TEXT NOT NULL,
                remote_id  TEXT NOT NULL,
                created_at INTEGER NOT NULL
            );
            ",
        )
        .map_err(|e| format!("failed to initialize schema: {e}"))?;

        ensure_column(&conn, "channels", "remote_id", "TEXT")?;
        ensure_column(&conn, "channels", "position", "INTEGER")?;
        ensure_column(&conn, "channels", "local_dir", "TEXT")?;
        ensure_column(&conn, "images", "remote_id", "TEXT")?;
        ensure_column(&conn, "images", "synced_at", "INTEGER")?;

        Ok(Self { root, conn })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn get_setting(&self, key: &str) -> Option<String> {
        self.conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![key],
                |row| row.get::<_, String>(0),
            )
            .optional()
            .ok()
            .flatten()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(|e| format!("failed to save setting {key}: {e}"))?;
        Ok(())
    }

    #[cfg(test)]
    pub fn list_channels(&self) -> Result<Vec<Channel>, String> {
        self.list_channels_sorted(ChannelSort::Count)
    }

    pub fn list_channels_sorted(&self, sort: ChannelSort) -> Result<Vec<Channel>, String> {
        let order_by = match sort {
            ChannelSort::Count => "img_count DESC, c.slug ASC",
            ChannelSort::Name => "c.slug ASC",
            ChannelSort::Recent => "COALESCE(last_added, 0) DESC, c.slug ASC",
            ChannelSort::Custom => "COALESCE(c.position, 2147483647) ASC, img_count DESC, c.slug ASC",
        };
        let sql = format!(
            "SELECT c.id,
                    c.slug,
                    COUNT(i.id) AS img_count,
                    (SELECT i2.thumb_path
                     FROM images i2
                     WHERE i2.channel_id = c.id
                     ORDER BY i2.created_at DESC, i2.id DESC
                     LIMIT 1) AS latest_thumb,
                    MAX(i.created_at) AS last_added,
                    c.local_dir
             FROM channels c
             LEFT JOIN images i ON i.channel_id = c.id
             GROUP BY c.id
             ORDER BY {order_by}"
        );
        let mut stmt = self
            .conn
            .prepare(&sql)
            .map_err(|e| format!("failed to query channels: {e}"))?;

        let rows = stmt
            .query_map([], map_channel_row)
            .map_err(|e| format!("failed to map channels: {e}"))?;

        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("failed to read channel row: {e}"))
    }

    pub fn get_channel_by_id(&self, channel_id: i64) -> Result<Channel, String> {
        self.conn
            .query_row(
                "SELECT c.id, c.slug, COUNT(i.id),
                        (SELECT i2.thumb_path FROM images i2 WHERE i2.channel_id = c.id ORDER BY i2.created_at DESC, i2.id DESC LIMIT 1),
                        MAX(i.created_at),
                        c.local_dir
                 FROM channels c
                 LEFT JOIN images i ON i.channel_id = c.id
                 WHERE c.id = ?1
                 GROUP BY c.id",
                params![channel_id],
                map_channel_row,
            )
            .map_err(|e| format!("failed to load channel {channel_id}: {e}"))
    }

    pub fn save_channel_order(&mut self, ordered_ids: &[i64]) -> Result<(), String> {
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("failed to start reorder tx: {e}"))?;
        for (idx, &id) in ordered_ids.iter().enumerate() {
            tx.execute(
                "UPDATE channels SET position = ?1 WHERE id = ?2",
                params![idx as i64, id],
            )
            .map_err(|e| format!("failed to update channel position: {e}"))?;
        }
        tx.commit()
            .map_err(|e| format!("failed to commit channel order: {e}"))
    }

    pub fn create_channel(&self, raw_name: &str) -> Result<Channel, String> {
        let slug = slugify(raw_name)?;
        let now = now_unix();
        self.conn
            .execute(
                "INSERT OR IGNORE INTO channels (slug, next_seq, created_at) VALUES (?1, 1, ?2)",
                params![slug, now],
            )
            .map_err(|e| format!("failed to create channel {slug}: {e}"))?;

        self.conn
            .query_row(
                "SELECT c.id, c.slug, COUNT(i.id),
                        (SELECT i2.thumb_path FROM images i2 WHERE i2.channel_id = c.id ORDER BY i2.created_at DESC, i2.id DESC LIMIT 1),
                        MAX(i.created_at),
                        c.local_dir
                 FROM channels c
                 LEFT JOIN images i ON i.channel_id = c.id
                 WHERE c.slug = ?1
                 GROUP BY c.id",
                params![slug],
                map_channel_row,
            )
            .map_err(|e| format!("failed to load channel {slug}: {e}"))
    }

    pub fn link_folder_channel(
        &mut self,
        dir: &Path,
    ) -> Result<(Channel, usize, FolderScanReport), String> {
        if !dir.is_dir() {
            return Err(format!("not a folder: {}", dir.display()));
        }

        let norm_dir = normalize_linked_dir(dir)?;
        let target_canon = canonical_or_clean(&norm_dir);
        let root_canon = canonical_or_clean(&self.root);
        if target_canon.starts_with(&root_canon) || root_canon.starts_with(&target_canon) {
            return Err("cannot link koma's internal storage folder".to_string());
        }

        // Reuse existing linked channel if the exact same directory is picked again.
        let existing_linked: Vec<(i64, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id, local_dir FROM channels WHERE local_dir IS NOT NULL")
                .map_err(|e| format!("failed to query linked channels: {e}"))?;
            let rows = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(|e| format!("failed to map linked channels: {e}"))?;
            rows.filter_map(Result::ok).collect()
        };
        for (cid, existing_dir) in existing_linked {
            if canonical_or_clean(Path::new(&existing_dir)) == target_canon {
                let report = self.reconcile_linked_folder(cid)?;
                return Ok((self.get_channel_by_id(cid)?, 0, report));
            }
        }

        let base_slug = dir
            .file_name()
            .or_else(|| norm_dir.file_name())
            .and_then(|n| n.to_str())
            .and_then(|n| slugify(n).ok())
            .unwrap_or_else(|| "folder".to_string());

        let existing_same_slug: Option<(i64, Option<String>)> = self
            .conn
            .query_row(
                "SELECT id, local_dir FROM channels WHERE slug = ?1",
                params![base_slug],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("failed to check channel {base_slug}: {e}"))?;

        // If an unlinked channel with this name already exists, link and merge the diff into it.
        if let Some((cid, None)) = existing_same_slug {
            return self.link_existing_channel_to_folder(cid, dir);
        }

        let dir_str = norm_dir.to_string_lossy().to_string();
        let now = now_unix();
        let channel_id = match existing_same_slug {
            None => {
                self.conn
                    .execute(
                        "INSERT INTO channels (slug, next_seq, created_at, local_dir) VALUES (?1, 1, ?2, ?3)",
                        params![base_slug, now, dir_str],
                    )
                    .map_err(|e| format!("failed to create folder channel {base_slug}: {e}"))?;
                self.conn.last_insert_rowid()
            }
            Some(_) => {
                let mut picked = None;
                for idx in 2..1000 {
                    let candidate = format!("{base_slug}-{idx}");
                    let taken: Option<i64> = self
                        .conn
                        .query_row(
                            "SELECT id FROM channels WHERE slug = ?1",
                            params![candidate],
                            |row| row.get(0),
                        )
                        .optional()
                        .map_err(|e| format!("failed to check slug {candidate}: {e}"))?;
                    if taken.is_none() {
                        picked = Some(candidate);
                        break;
                    }
                }
                let final_slug = picked
                    .ok_or_else(|| format!("could not find a free channel name for {base_slug}"))?;
                self.conn
                    .execute(
                        "INSERT INTO channels (slug, next_seq, created_at, local_dir) VALUES (?1, 1, ?2, ?3)",
                        params![final_slug, now, dir_str],
                    )
                    .map_err(|e| format!("failed to create folder channel {final_slug}: {e}"))?;
                self.conn.last_insert_rowid()
            }
        };

        let report = self.reconcile_linked_folder(channel_id)?;
        Ok((self.get_channel_by_id(channel_id)?, 0, report))
    }

    pub fn link_existing_channel_to_folder(
        &mut self,
        channel_id: i64,
        dir: &Path,
    ) -> Result<(Channel, usize, FolderScanReport), String> {
        if !dir.is_dir() {
            return Err(format!("not a folder: {}", dir.display()));
        }

        let norm_dir = normalize_linked_dir(dir)?;
        let target_canon = canonical_or_clean(&norm_dir);
        let root_canon = canonical_or_clean(&self.root);
        if target_canon.starts_with(&root_canon) || root_canon.starts_with(&target_canon) {
            return Err("cannot link koma's internal storage folder".to_string());
        }

        let (slug, current_local_dir): (String, Option<String>) = self
            .conn
            .query_row(
                "SELECT slug, local_dir FROM channels WHERE id = ?1",
                params![channel_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| format!("channel not found: {e}"))?;

        if let Some(existing_dir) = current_local_dir {
            if canonical_or_clean(Path::new(&existing_dir)) == target_canon {
                let report = self.reconcile_linked_folder(channel_id)?;
                return Ok((self.get_channel_by_id(channel_id)?, 0, report));
            }
            return Err(format!(
                "channel #{slug} is already linked to {existing_dir}"
            ));
        }

        let other_linked: Vec<(String, String)> = {
            let mut stmt = self
                .conn
                .prepare("SELECT slug, local_dir FROM channels WHERE local_dir IS NOT NULL AND id != ?1")
                .map_err(|e| format!("failed to query linked channels: {e}"))?;
            let rows = stmt
                .query_map(params![channel_id], |r| Ok((r.get(0)?, r.get(1)?)))
                .map_err(|e| format!("failed to map linked channels: {e}"))?;
            rows.filter_map(Result::ok).collect()
        };
        for (other_slug, existing_dir) in other_linked {
            if canonical_or_clean(Path::new(&existing_dir)) == target_canon {
                return Err(format!("folder is already linked to #{other_slug}"));
            }
        }

        // Index existing files in the target folder by size so images already present
        // (even under different filenames, e.g. original vs `<slug>_0001`) are linked
        // in place instead of duplicated into the user's folder.
        let mut existing_by_size: HashMap<u64, Vec<(String, PathBuf)>> = HashMap::new();
        if let Ok(entries) = fs::read_dir(&norm_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if !meta.is_file() || meta.len() == 0 {
                    continue;
                }
                let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                    continue;
                };
                if is_ignored_folder_entry(&name) || !is_supported_image_ext(&name) {
                    continue;
                }
                existing_by_size
                    .entry(meta.len())
                    .or_default()
                    .push((name, path));
            }
        }
        for group in existing_by_size.values_mut() {
            group.sort_by(|a, b| a.0.cmp(&b.0));
        }

        let dir_str = norm_dir.to_string_lossy().to_string();
        let mut moved_files: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut redundant_internal_files: Vec<PathBuf> = Vec::new();
        let mut claimed_disk_paths: HashSet<PathBuf> = HashSet::new();
        let moved_count = {
            let tx = self
                .conn
                .transaction_with_behavior(TransactionBehavior::Immediate)
                .map_err(|e| format!("failed to start link channel tx: {e}"))?;

            let existing_images: Vec<(i64, String, String)> = {
                let mut stmt = tx
                    .prepare(
                        "SELECT id, filename, rel_path FROM images WHERE channel_id = ?1 ORDER BY id ASC",
                    )
                    .map_err(|e| format!("failed to query channel images: {e}"))?;
                let rows = stmt
                    .query_map(params![channel_id], |r| {
                        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
                    })
                    .map_err(|e| format!("failed to map channel images: {e}"))?;
                rows.collect::<Result<Vec<_>, _>>()
                    .map_err(|e| format!("failed to read channel image: {e}"))?
            };

            let mut updates: Vec<(i64, String, String)> = Vec::with_capacity(existing_images.len());
            let mut actually_moved = 0usize;
            for (img_id, filename, rel_path) in &existing_images {
                let old_abs = self.root.join(rel_path);
                let mut matched: Option<(String, PathBuf)> = None;

                if let Ok(meta) = fs::metadata(&old_abs)
                    && let Some(candidates) = existing_by_size.get(&meta.len())
                    && let Ok(old_bytes) = fs::read(&old_abs)
                {
                    // Prefer an exact filename match before checking other same-size files.
                    let ordered = candidates
                        .iter()
                        .filter(|(n, p)| n == filename && !claimed_disk_paths.contains(p))
                        .chain(
                            candidates
                                .iter()
                                .filter(|(n, p)| n != filename && !claimed_disk_paths.contains(p)),
                        );
                    for (cand_name, cand_path) in ordered {
                        if fs::read(cand_path).ok().as_deref() == Some(old_bytes.as_slice()) {
                            matched = Some((cand_name.clone(), cand_path.clone()));
                            break;
                        }
                    }
                }

                if let Some((cand_name, cand_path)) = matched {
                    claimed_disk_paths.insert(cand_path.clone());
                    redundant_internal_files.push(old_abs);
                    let new_rel = cand_path.to_string_lossy().to_string();
                    updates.push((*img_id, cand_name, new_rel));
                    continue;
                }

                let (new_name, new_abs) = unique_path_in_dir(&norm_dir, filename);
                if let Err(e) = move_file_cross_device(&old_abs, &new_abs) {
                    for (src, dst) in moved_files.into_iter().rev() {
                        let _ = move_file_cross_device(&dst, &src);
                    }
                    return Err(e);
                }
                let new_rel = new_abs.to_string_lossy().to_string();
                moved_files.push((old_abs, new_abs));
                updates.push((*img_id, new_name, new_rel));
                actually_moved += 1;
            }

            let res = (|| -> Result<(), String> {
                tx.execute(
                    "UPDATE channels SET local_dir = ?1 WHERE id = ?2",
                    params![dir_str, channel_id],
                )
                .map_err(|e| format!("failed to set channel local_dir: {e}"))?;
                for (img_id, new_name, new_rel) in &updates {
                    tx.execute(
                        "UPDATE images SET filename = ?1, rel_path = ?2 WHERE id = ?3",
                        params![new_name, new_rel, img_id],
                    )
                    .map_err(|e| format!("failed to update image {img_id} path: {e}"))?;
                }
                tx.commit()
                    .map_err(|e| format!("failed to commit linked channel: {e}"))
            })();

            if let Err(e) = res {
                for (src, dst) in moved_files.into_iter().rev() {
                    let _ = move_file_cross_device(&dst, &src);
                }
                return Err(e);
            }
            actually_moved
        };

        for old_copy in redundant_internal_files {
            let _ = fs::remove_file(old_copy);
        }

        let old_media_dir = self.root.join("media").join(&slug);
        if old_media_dir.is_dir() {
            let _ = fs::remove_dir(&old_media_dir);
        }

        let report = self.reconcile_linked_folder(channel_id)?;
        Ok((self.get_channel_by_id(channel_id)?, moved_count, report))
    }

    pub fn reconcile_all_linked_folders(&mut self) -> Result<FolderScanReport, String> {
        let linked_ids: Vec<i64> = {
            let mut stmt = self
                .conn
                .prepare("SELECT id FROM channels WHERE local_dir IS NOT NULL ORDER BY id ASC")
                .map_err(|e| format!("failed to list linked channels: {e}"))?;
            let rows = stmt
                .query_map([], |row| row.get(0))
                .map_err(|e| format!("failed to map linked channel ids: {e}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("failed to read linked channel id: {e}"))?
        };

        let mut total = FolderScanReport::default();
        for cid in linked_ids {
            let part = self.reconcile_linked_folder(cid)?;
            total.added += part.added;
            total.removed += part.removed;
            total.unavailable_channels.extend(part.unavailable_channels);
        }
        Ok(total)
    }

    pub fn reconcile_linked_folder(&mut self, channel_id: i64) -> Result<FolderScanReport, String> {
        let mut report = FolderScanReport::default();
        let row: Option<(String, Option<String>)> = self
            .conn
            .query_row(
                "SELECT slug, local_dir FROM channels WHERE id = ?1",
                params![channel_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("failed to look up channel {channel_id}: {e}"))?;

        let Some((slug, Some(dir_str))) = row else {
            return Ok(report);
        };

        let dir_path = Path::new(&dir_str);
        if !dir_path.is_dir() {
            report.unavailable_channels.push(channel_id);
            return Ok(report);
        }

        let entries = match fs::read_dir(dir_path) {
            Ok(rd) => rd,
            Err(_) => {
                report.unavailable_channels.push(channel_id);
                return Ok(report);
            }
        };

        let mut disk_files: HashMap<String, (PathBuf, i64)> = HashMap::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            if !meta.is_file() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(|s| s.to_string()) else {
                continue;
            };
            if is_ignored_folder_entry(&name) {
                continue;
            }
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map(|d| d.as_secs() as i64)
                .unwrap_or_else(now_unix);
            disk_files.insert(name, (path, mtime));
        }

        let tracked_rows: Vec<(i64, String, String, String, Option<String>)> = {
            let mut stmt = self
                .conn
                .prepare(
                    "SELECT id, filename, rel_path, thumb_path, remote_id
                     FROM images WHERE channel_id = ?1",
                )
                .map_err(|e| format!("failed to query tracked folder images: {e}"))?;
            let rows = stmt
                .query_map(params![channel_id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?))
                })
                .map_err(|e| format!("failed to map tracked folder images: {e}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("failed to read tracked folder image: {e}"))?
        };

        let mut tracked_rel_paths: HashSet<String> = HashSet::new();
        let now = now_unix();
        for (img_id, _filename, rel_path, thumb_path, remote_id) in tracked_rows {
            if Path::new(&rel_path).is_file() {
                tracked_rel_paths.insert(rel_path);
                continue;
            }
            if let Some(rid) = remote_id {
                let _ = self.conn.execute(
                    "INSERT INTO sync_tombstones (kind, remote_id, created_at) VALUES ('file', ?1, ?2)",
                    params![rid, now],
                );
            }
            self.conn
                .execute("DELETE FROM images WHERE id = ?1", params![img_id])
                .map_err(|e| format!("failed to remove deleted folder image {img_id}: {e}"))?;
            let _ = fs::remove_file(self.root.join(thumb_path));
            report.removed += 1;
        }

        let mut new_candidates: Vec<(String, PathBuf, i64)> = disk_files
            .into_iter()
            .filter(|(name, (path, _))| {
                !tracked_rel_paths.contains(path.to_string_lossy().as_ref())
                    && is_supported_image_ext(name)
            })
            .map(|(name, (path, mtime))| (name, path, mtime))
            .collect();
        new_candidates.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));

        for (_, abs_path, _) in new_candidates {
            if let Ok(Some(_)) = self.ingest_linked_disk_file(channel_id, &slug, &abs_path) {
                report.added += 1;
            }
        }

        Ok(report)
    }

    fn ingest_linked_disk_file(
        &mut self,
        channel_id: i64,
        slug: &str,
        abs_path: &Path,
    ) -> Result<Option<ImageRecord>, String> {
        let meta = fs::metadata(abs_path)
            .map_err(|e| format!("failed to stat {}: {e}", abs_path.display()))?;
        if !meta.is_file() || meta.len() == 0 {
            return Err("empty or non-regular file".to_string());
        }
        let filename = abs_path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| "invalid UTF-8 filename".to_string())?;
        let clean_name = validate_disk_filename(filename)?;
        let rel_path = abs_path.to_string_lossy().to_string();

        // Fast check before reading & decoding bytes.
        let already: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM images WHERE rel_path = ?1",
                params![rel_path],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("failed to check existing linked file: {e}"))?;
        if already.is_some() {
            return Ok(None);
        }

        let bytes = fs::read(abs_path)
            .map_err(|e| format!("failed to read {}: {e}", abs_path.display()))?;
        let decoded = media::inspect_and_thumbnail(&bytes)?;
        let ts = file_mtime_unix(abs_path);
        let size_bytes = bytes.len() as u64;
        let thumb_bytes = decoded.thumb_webp.len() as u64;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| format!("failed to start linked ingest tx: {e}"))?;

        let already_in_tx: Option<i64> = tx
            .query_row(
                "SELECT id FROM images WHERE rel_path = ?1",
                params![rel_path],
                |r| r.get(0),
            )
            .optional()
            .map_err(|e| format!("failed to check linked file in tx: {e}"))?;
        if already_in_tx.is_some() {
            return Ok(None);
        }

        let seq: i64 = tx
            .query_row(
                "SELECT next_seq FROM channels WHERE id = ?1",
                params![channel_id],
                |r| r.get(0),
            )
            .map_err(|e| format!("failed to read channel seq: {e}"))?;

        let mut next_seq = seq + 1;
        if let Some(stem) = Path::new(&clean_name).file_stem().and_then(|s| s.to_str())
            && let Some(suffix) = stem.strip_prefix(&format!("{slug}_"))
            && let Ok(parsed) = suffix.parse::<i64>()
            && parsed >= next_seq
        {
            next_seq = parsed + 1;
        }

        tx.execute(
            "UPDATE channels SET next_seq = ?1 WHERE id = ?2",
            params![next_seq, channel_id],
        )
        .map_err(|e| format!("failed to advance next_seq: {e}"))?;

        let thumb_stem = format!("{slug}_{seq:04}");
        let thumb_path = format!("thumbs/{slug}/{thumb_stem}.webp");
        let thumb_abs = self.root.join(&thumb_path);
        if let Some(parent) = thumb_abs.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create channel thumb dir: {e}"))?;
        }
        fs::write(&thumb_abs, &decoded.thumb_webp)
            .map_err(|e| format!("failed to write {}: {e}", thumb_abs.display()))?;

        let insert_res = tx.execute(
            "INSERT INTO images
                (channel_id, seq, filename, rel_path, thumb_path, mime_type, width, height, size_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                channel_id,
                seq,
                clean_name,
                rel_path,
                thumb_path,
                decoded.kind.mime(),
                decoded.width,
                decoded.height,
                size_bytes as i64,
                ts,
            ],
        );
        if let Err(e) = insert_res {
            let _ = fs::remove_file(&thumb_abs);
            return Err(format!("failed to insert linked image row: {e}"));
        }
        let id = tx.last_insert_rowid();
        if let Err(e) = tx.commit() {
            let _ = fs::remove_file(&thumb_abs);
            return Err(format!("failed to commit linked image: {e}"));
        }

        Ok(Some(ImageRecord {
            id,
            channel_id,
            channel_slug: slug.to_string(),
            filename: clean_name,
            rel_path,
            thumb_path,
            mime_type: decoded.kind.mime().to_string(),
            width: decoded.width,
            height: decoded.height,
            size_bytes,
            thumb_bytes,
            created_at: ts,
        }))
    }

    pub fn list_images(&self, channel_id: Option<i64>) -> Result<Vec<ImageRecord>, String> {
        self.list_images_sorted(channel_id, ImageSort::Newest)
    }

    pub fn list_images_sorted(
        &self,
        channel_id: Option<i64>,
        sort: ImageSort,
    ) -> Result<Vec<ImageRecord>, String> {
        let order_by = match sort {
            ImageSort::Newest => "i.created_at DESC, i.id DESC",
            ImageSort::Oldest => "i.created_at ASC, i.id ASC",
        };
        let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<ImageRecord> {
            Ok(ImageRecord {
                id: row.get(0)?,
                channel_id: row.get(1)?,
                channel_slug: row.get(2)?,
                filename: row.get(3)?,
                rel_path: row.get(4)?,
                thumb_path: row.get(5)?,
                mime_type: row.get(6)?,
                width: row.get(7)?,
                height: row.get(8)?,
                size_bytes: row.get::<_, i64>(9)? as u64,
                thumb_bytes: 0,
                created_at: row.get(10)?,
            })
        };

        if let Some(cid) = channel_id {
            let sql = format!(
                "SELECT i.id, i.channel_id, c.slug, i.filename, i.rel_path, i.thumb_path,
                        i.mime_type, i.width, i.height, i.size_bytes, i.created_at
                 FROM images i
                 JOIN channels c ON c.id = i.channel_id
                 WHERE i.channel_id = ?1
                 ORDER BY {order_by}"
            );
            let mut stmt = self
                .conn
                .prepare(&sql)
                .map_err(|e| format!("failed to query channel images: {e}"))?;
            let rows = stmt
                .query_map(params![cid], map_row)
                .map_err(|e| format!("failed to map images: {e}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("failed to read image row: {e}"))
        } else {
            let sql = format!(
                "SELECT i.id, i.channel_id, c.slug, i.filename, i.rel_path, i.thumb_path,
                        i.mime_type, i.width, i.height, i.size_bytes, i.created_at
                 FROM images i
                 JOIN channels c ON c.id = i.channel_id
                 ORDER BY {order_by}"
            );
            let mut stmt = self
                .conn
                .prepare(&sql)
                .map_err(|e| format!("failed to query all images: {e}"))?;
            let rows = stmt
                .query_map([], map_row)
                .map_err(|e| format!("failed to map images: {e}"))?;
            rows.collect::<Result<Vec<_>, _>>()
                .map_err(|e| format!("failed to read image row: {e}"))
        }
    }

    pub fn rename_channel(&mut self, channel_id: i64, new_name: &str) -> Result<Channel, String> {
        let new_slug = slugify(new_name)?;
        let (old_slug, local_dir): (String, Option<String>) = self
            .conn
            .query_row(
                "SELECT slug, local_dir FROM channels WHERE id = ?1",
                params![channel_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| format!("channel not found: {e}"))?;

        if old_slug == new_slug {
            return self.get_channel_by_id(channel_id);
        }

        let exists: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM channels WHERE slug = ?1",
                params![new_slug],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| format!("failed to check channel slug: {e}"))?;
        if exists.is_some() {
            return Err(format!("channel #{new_slug} already exists; use Merge instead"));
        }

        let old_media_dir = self.root.join("media").join(&old_slug);
        let new_media_dir = self.root.join("media").join(&new_slug);
        let old_thumb_dir = self.root.join("thumbs").join(&old_slug);
        let new_thumb_dir = self.root.join("thumbs").join(&new_slug);

        let moved_media = if local_dir.is_none() && old_media_dir.exists() {
            fs::rename(&old_media_dir, &new_media_dir)
                .map_err(|e| format!("failed to rename media folder: {e}"))?;
            true
        } else {
            false
        };
        let moved_thumb = if old_thumb_dir.exists() {
            if let Err(e) = fs::rename(&old_thumb_dir, &new_thumb_dir) {
                if moved_media {
                    let _ = fs::rename(&new_media_dir, &old_media_dir);
                }
                return Err(format!("failed to rename thumbs folder: {e}"));
            }
            true
        } else {
            false
        };

        let old_media_prefix = format!("media/{old_slug}/");
        let new_media_prefix = format!("media/{new_slug}/");
        let old_thumb_prefix = format!("thumbs/{old_slug}/");
        let new_thumb_prefix = format!("thumbs/{new_slug}/");

        let db_res = (|| -> Result<(), String> {
            let tx = self
                .conn
                .transaction()
                .map_err(|e| format!("failed to start rename transaction: {e}"))?;
            tx.execute(
                "UPDATE channels SET slug = ?1 WHERE id = ?2",
                params![new_slug, channel_id],
            )
            .map_err(|e| format!("failed to update channel slug: {e}"))?;
            if local_dir.is_some() {
                tx.execute(
                    "UPDATE images
                     SET thumb_path = ?1 || substr(thumb_path, length(?2) + 1)
                     WHERE channel_id = ?3",
                    params![new_thumb_prefix, old_thumb_prefix, channel_id],
                )
                .map_err(|e| format!("failed to update thumbnail paths: {e}"))?;
            } else {
                tx.execute(
                    "UPDATE images
                     SET rel_path = ?1 || substr(rel_path, length(?2) + 1),
                         thumb_path = ?3 || substr(thumb_path, length(?4) + 1)
                     WHERE channel_id = ?5",
                    params![
                        new_media_prefix,
                        old_media_prefix,
                        new_thumb_prefix,
                        old_thumb_prefix,
                        channel_id
                    ],
                )
                .map_err(|e| format!("failed to update image paths: {e}"))?;
            }
            tx.commit()
                .map_err(|e| format!("failed to commit rename: {e}"))
        })();

        if let Err(e) = db_res {
            if moved_media {
                let _ = fs::rename(&new_media_dir, &old_media_dir);
            }
            if moved_thumb {
                let _ = fs::rename(&new_thumb_dir, &old_thumb_dir);
            }
            return Err(e);
        }

        self.get_channel_by_id(channel_id)
    }

    pub fn merge_channels(&mut self, from_id: i64, into_id: i64) -> Result<usize, String> {
        if from_id == into_id {
            return Err("cannot merge a channel into itself".to_string());
        }
        let images = self.list_images(Some(from_id))?;
        let ids: Vec<i64> = images.iter().rev().map(|i| i.id).collect();
        let moved = if ids.is_empty() {
            0
        } else {
            self.move_images(&ids, into_id)?.len()
        };
        self.delete_channel(from_id)?;
        Ok(moved)
    }

    pub fn delete_channel(&mut self, channel_id: i64) -> Result<(), String> {
        let (slug, remote_id, local_dir): (String, Option<String>, Option<String>) = self
            .conn
            .query_row(
                "SELECT slug, remote_id, local_dir FROM channels WHERE id = ?1",
                params![channel_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| format!("channel not found: {e}"))?;

        let now = now_unix();
        if let Some(rid) = remote_id {
            let _ = self.conn.execute(
                "INSERT INTO sync_tombstones (kind, remote_id, created_at) VALUES ('folder', ?1, ?2)",
                params![rid, now],
            );
        } else {
            // If the folder itself wasn't linked, record tombstones for any synced child images.
            let mut stmt = self
                .conn
                .prepare("SELECT remote_id FROM images WHERE channel_id = ?1 AND remote_id IS NOT NULL")
                .map_err(|e| format!("failed to query synced images before channel delete: {e}"))?;
            let rids: Vec<String> = stmt
                .query_map(params![channel_id], |r| r.get(0))
                .map_err(|e| format!("failed to map synced images: {e}"))?
                .filter_map(Result::ok)
                .collect();
            for rid in rids {
                let _ = self.conn.execute(
                    "INSERT INTO sync_tombstones (kind, remote_id, created_at) VALUES ('file', ?1, ?2)",
                    params![rid, now],
                );
            }
        }

        self.conn
            .execute("DELETE FROM channels WHERE id = ?1", params![channel_id])
            .map_err(|e| format!("failed to delete channel: {e}"))?;

        // Never remove a user-linked PC folder on unlink/delete; only remove koma's internal media dir.
        if local_dir.is_none() {
            let media_dir = self.root.join("media").join(&slug);
            if media_dir.exists() {
                let _ = fs::remove_dir_all(&media_dir);
            }
        }
        let thumb_dir = self.root.join("thumbs").join(&slug);
        if thumb_dir.exists() {
            let _ = fs::remove_dir_all(&thumb_dir);
        }
        Ok(())
    }

    pub fn move_images(
        &mut self,
        image_ids: &[i64],
        target_channel_id: i64,
    ) -> Result<Vec<ImageRecord>, String> {
        if image_ids.is_empty() {
            return Ok(Vec::new());
        }

        let (target_slug, target_local_dir): (String, Option<String>) = self
            .conn
            .query_row(
                "SELECT slug, local_dir FROM channels WHERE id = ?1",
                params![target_channel_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .map_err(|e| format!("target channel not found: {e}"))?;

        if let Some(ref dir) = target_local_dir {
            if !Path::new(dir).is_dir() {
                return Err(format!("linked folder is unavailable: {dir}"));
            }
        } else {
            let target_media_dir = self.root.join("media").join(&target_slug);
            fs::create_dir_all(&target_media_dir)
                .map_err(|e| format!("failed to create media dir: {e}"))?;
        }
        let target_thumb_dir = self.root.join("thumbs").join(&target_slug);
        fs::create_dir_all(&target_thumb_dir)
            .map_err(|e| format!("failed to create thumbs dir: {e}"))?;

        let mut moved_records = Vec::new();
        for &image_id in image_ids {
            let tx = self
                .conn
                .transaction()
                .map_err(|e| format!("failed to start move transaction: {e}"))?;

            let current: Option<(i64, String, String, String, String, u32, u32, i64, i64)> = tx
                .query_row(
                    "SELECT channel_id, filename, rel_path, thumb_path, mime_type, width, height, size_bytes, created_at
                     FROM images WHERE id = ?1",
                    params![image_id],
                    |row| {
                        Ok((
                            row.get(0)?,
                            row.get(1)?,
                            row.get(2)?,
                            row.get(3)?,
                            row.get(4)?,
                            row.get(5)?,
                            row.get(6)?,
                            row.get(7)?,
                            row.get(8)?,
                        ))
                    },
                )
                .optional()
                .map_err(|e| format!("failed to load image {image_id}: {e}"))?;

            let Some((
                cur_cid,
                cur_filename,
                cur_rel,
                cur_thumb,
                mime_type,
                width,
                height,
                size_bytes,
                created_at,
            )) = current
            else {
                continue;
            };

            if cur_cid == target_channel_id {
                continue;
            }

            let seq: i64 = tx
                .query_row(
                    "SELECT next_seq FROM channels WHERE id = ?1",
                    params![target_channel_id],
                    |row| row.get(0),
                )
                .map_err(|e| format!("failed to read target seq: {e}"))?;

            tx.execute(
                "UPDATE channels SET next_seq = ?1 WHERE id = ?2",
                params![seq + 1, target_channel_id],
            )
            .map_err(|e| format!("failed to increment target seq: {e}"))?;

            let ext = Path::new(&cur_filename)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("png");
            let stem = format!("{target_slug}_{seq:04}");
            let (new_filename, new_rel, new_media_abs) = if let Some(ref dir) = target_local_dir {
                let (picked_name, picked_path) = unique_path_in_dir(Path::new(dir), &cur_filename);
                let rel = picked_path.to_string_lossy().to_string();
                (picked_name, rel, picked_path)
            } else {
                let fname = format!("{stem}.{ext}");
                let rel = format!("media/{target_slug}/{fname}");
                let abs = self.root.join(&rel);
                (fname, rel, abs)
            };
            let new_thumb = format!("thumbs/{target_slug}/{stem}.webp");

            let old_media_abs = self.root.join(&cur_rel);
            let old_thumb_abs = self.root.join(&cur_thumb);
            let new_thumb_abs = self.root.join(&new_thumb);

            move_file_cross_device(&old_media_abs, &new_media_abs)?;
            if let Err(e) = fs::rename(&old_thumb_abs, &new_thumb_abs) {
                let _ = move_file_cross_device(&new_media_abs, &old_media_abs);
                return Err(format!("failed to move {}: {e}", old_thumb_abs.display()));
            }

            let update_res = tx.execute(
                "UPDATE images
                 SET channel_id = ?1, seq = ?2, filename = ?3, rel_path = ?4, thumb_path = ?5
                 WHERE id = ?6",
                params![
                    target_channel_id,
                    seq,
                    new_filename,
                    new_rel,
                    new_thumb,
                    image_id
                ],
            );

            if let Err(e) = update_res {
                let _ = move_file_cross_device(&new_media_abs, &old_media_abs);
                let _ = fs::rename(&new_thumb_abs, &old_thumb_abs);
                return Err(format!("failed to update moved image row: {e}"));
            }

            if let Err(e) = tx.commit() {
                let _ = move_file_cross_device(&new_media_abs, &old_media_abs);
                let _ = fs::rename(&new_thumb_abs, &old_thumb_abs);
                return Err(format!("failed to commit move: {e}"));
            }

            moved_records.push(ImageRecord {
                id: image_id,
                channel_id: target_channel_id,
                channel_slug: target_slug.clone(),
                filename: new_filename,
                rel_path: new_rel,
                thumb_path: new_thumb,
                mime_type,
                width,
                height,
                size_bytes: size_bytes as u64,
                thumb_bytes: 0,
                created_at,
            });
        }

        Ok(moved_records)
    }

    pub fn rename_image(&mut self, image_id: i64, raw_filename: &str) -> Result<ImageRecord, String> {
        let mut new_name = sanitize_filename(raw_filename)?;
        let tx = self
            .conn
            .transaction()
            .map_err(|e| format!("failed to start rename image tx: {e}"))?;

        let (channel_id, slug, local_dir, old_filename, old_rel, thumb_path, mime_type, width, height, size_bytes, created_at):
            (i64, String, Option<String>, String, String, String, String, u32, u32, i64, i64) = tx
            .query_row(
                "SELECT i.channel_id, c.slug, c.local_dir, i.filename, i.rel_path, i.thumb_path,
                        i.mime_type, i.width, i.height, i.size_bytes, i.created_at
                 FROM images i
                 JOIN channels c ON c.id = i.channel_id
                 WHERE i.id = ?1",
                params![image_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                        row.get(5)?,
                        row.get(6)?,
                        row.get(7)?,
                        row.get(8)?,
                        row.get(9)?,
                        row.get(10)?,
                    ))
                },
            )
            .map_err(|e| format!("image not found: {e}"))?;

        if Path::new(&new_name).extension().is_none()
            && let Some(ext) = Path::new(&old_filename).extension().and_then(|e| e.to_str())
        {
            new_name = format!("{new_name}.{ext}");
        }

        if new_name == old_filename {
            return Ok(ImageRecord {
                id: image_id,
                channel_id,
                channel_slug: slug,
                filename: old_filename,
                rel_path: old_rel,
                thumb_path,
                mime_type,
                width,
                height,
                size_bytes: size_bytes as u64,
                thumb_bytes: 0,
                created_at,
            });
        }

        let (new_rel, new_abs) = if let Some(ref dir) = local_dir {
            let abs = Path::new(dir).join(&new_name);
            (abs.to_string_lossy().to_string(), abs)
        } else {
            let rel = format!("media/{slug}/{new_name}");
            let abs = self.root.join(&rel);
            (rel, abs)
        };
        let old_abs = self.root.join(&old_rel);
        if new_abs.exists() {
            return Err(format!("file {new_name} already exists in #{slug}"));
        }

        fs::rename(&old_abs, &new_abs)
            .map_err(|e| format!("failed to rename file: {e}"))?;

        let res = tx.execute(
            "UPDATE images SET filename = ?1, rel_path = ?2 WHERE id = ?3",
            params![new_name, new_rel, image_id],
        );
        if let Err(e) = res {
            let _ = fs::rename(&new_abs, &old_abs);
            return Err(format!("failed to update filename in db: {e}"));
        }
        if let Err(e) = tx.commit() {
            let _ = fs::rename(&new_abs, &old_abs);
            return Err(format!("failed to commit filename change: {e}"));
        }

        Ok(ImageRecord {
            id: image_id,
            channel_id,
            channel_slug: slug,
            filename: new_name,
            rel_path: new_rel,
            thumb_path,
            mime_type,
            width,
            height,
            size_bytes: size_bytes as u64,
            thumb_bytes: 0,
            created_at,
        })
    }

    pub fn delete_images(&mut self, image_ids: &[i64]) -> Result<usize, String> {
        let mut deleted = 0usize;
        let now = now_unix();
        for &id in image_ids {
            let row: Option<(String, String, Option<String>)> = self
                .conn
                .query_row(
                    "SELECT rel_path, thumb_path, remote_id FROM images WHERE id = ?1",
                    params![id],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()
                .map_err(|e| format!("failed to look up image {id}: {e}"))?;

            let Some((rel_path, thumb_path, remote_id)) = row else {
                continue;
            };
            if let Some(rid) = remote_id {
                let _ = self.conn.execute(
                    "INSERT INTO sync_tombstones (kind, remote_id, created_at) VALUES ('file', ?1, ?2)",
                    params![rid, now],
                );
            }
            self.conn
                .execute("DELETE FROM images WHERE id = ?1", params![id])
                .map_err(|e| format!("failed to delete image {id}: {e}"))?;
            let _ = fs::remove_file(self.root.join(rel_path));
            let _ = fs::remove_file(self.root.join(thumb_path));
            deleted += 1;
        }
        Ok(deleted)
    }

    pub fn ingest_bytes(
        &mut self,
        channel_name: &str,
        bytes: &[u8],
        created_at: Option<i64>,
    ) -> Result<ImageRecord, String> {
        self.ingest_bytes_named(channel_name, None, bytes, created_at)
    }

    fn ingest_bytes_named(
        &mut self,
        channel_name: &str,
        preferred_filename: Option<&str>,
        bytes: &[u8],
        created_at: Option<i64>,
    ) -> Result<ImageRecord, String> {
        let slug = slugify(channel_name)?;
        let decoded = media::inspect_and_thumbnail(bytes)?;
        let ts = created_at.unwrap_or_else(now_unix);
        let size_bytes = bytes.len() as u64;
        let thumb_bytes = decoded.thumb_webp.len() as u64;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| format!("failed to begin transaction: {e}"))?;

        tx.execute(
            "INSERT OR IGNORE INTO channels (slug, next_seq, created_at) VALUES (?1, 1, ?2)",
            params![slug, ts],
        )
        .map_err(|e| format!("failed to ensure channel {slug}: {e}"))?;

        let (channel_id, seq, local_dir): (i64, i64, Option<String>) = tx
            .query_row(
                "SELECT id, next_seq, local_dir FROM channels WHERE slug = ?1",
                params![slug],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|e| format!("failed to read channel sequence: {e}"))?
            .ok_or_else(|| format!("channel {slug} missing after insert"))?;

        tx.execute(
            "UPDATE channels SET next_seq = ?1 WHERE id = ?2",
            params![seq + 1, channel_id],
        )
        .map_err(|e| format!("failed to increment sequence: {e}"))?;

        let stem = format!("{slug}_{seq:04}");
        let default_name = format!("{stem}.{}", decoded.kind.ext());
        let thumb_path = format!("thumbs/{slug}/{stem}.webp");
        let thumb_abs = self.root.join(&thumb_path);

        let (filename, rel_path, media_abs) = if let Some(ref dir) = local_dir {
            let dir_path = Path::new(dir);
            if !dir_path.is_dir() {
                return Err(format!("linked folder is unavailable: {dir}"));
            }
            let mut base = preferred_filename
                .and_then(|n| sanitize_filename(n).ok())
                .unwrap_or(default_name);
            if Path::new(&base).extension().is_none() {
                base = format!("{base}.{}", decoded.kind.ext());
            }
            let (picked_name, picked_abs) = unique_path_in_dir(dir_path, &base);
            let rel = picked_abs.to_string_lossy().to_string();
            (picked_name, rel, picked_abs)
        } else {
            let rel = format!("media/{slug}/{default_name}");
            let abs = self.root.join(&rel);
            if let Some(parent) = abs.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("failed to create channel media dir: {e}"))?;
            }
            (default_name, rel, abs)
        };

        if let Some(parent) = thumb_abs.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("failed to create channel thumb dir: {e}"))?;
        }

        if local_dir.is_some() {
            write_file_atomic(&media_abs, bytes)?;
        } else {
            fs::write(&media_abs, bytes)
                .map_err(|e| format!("failed to write {}: {e}", media_abs.display()))?;
        }
        if let Err(e) = fs::write(&thumb_abs, &decoded.thumb_webp) {
            let _ = fs::remove_file(&media_abs);
            return Err(format!("failed to write {}: {e}", thumb_abs.display()));
        }

        let insert_res = tx.execute(
            "INSERT INTO images
                (channel_id, seq, filename, rel_path, thumb_path, mime_type, width, height, size_bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                channel_id,
                seq,
                filename,
                rel_path,
                thumb_path,
                decoded.kind.mime(),
                decoded.width,
                decoded.height,
                size_bytes as i64,
                ts
            ],
        );

        if let Err(e) = insert_res {
            let _ = fs::remove_file(&media_abs);
            let _ = fs::remove_file(&thumb_abs);
            return Err(format!("failed to insert image row: {e}"));
        }

        let id = tx.last_insert_rowid();
        if let Err(e) = tx.commit() {
            let _ = fs::remove_file(&media_abs);
            let _ = fs::remove_file(&thumb_abs);
            return Err(format!("failed to commit transaction: {e}"));
        }

        Ok(ImageRecord {
            id,
            channel_id,
            channel_slug: slug,
            filename,
            rel_path,
            thumb_path,
            mime_type: decoded.kind.mime().to_string(),
            width: decoded.width,
            height: decoded.height,
            size_bytes,
            thumb_bytes,
            created_at: ts,
        })
    }

    pub fn ingest_file(&mut self, channel_name: &str, path: &Path) -> Result<ImageRecord, String> {
        let slug = slugify(channel_name)?;
        let linked: Option<(i64, String)> = self
            .conn
            .query_row(
                "SELECT id, local_dir FROM channels WHERE slug = ?1 AND local_dir IS NOT NULL",
                params![slug],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()
            .map_err(|e| format!("failed to look up channel {slug}: {e}"))?;

        if let Some((cid, dir)) = linked {
            let dir_canon = canonical_or_clean(Path::new(&dir));
            if let Some(parent) = path.parent()
                && canonical_or_clean(parent) == dir_canon
                && let Some(fname) = path.file_name()
            {
                let normalized_path = Path::new(&dir).join(fname);
                if let Some(rec) = self.ingest_linked_disk_file(cid, &slug, &normalized_path)? {
                    return Ok(rec);
                }
                return Err("file is already in this folder channel".to_string());
            }
            let bytes =
                fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
            let mtime = file_mtime_unix(path);
            let preferred = path.file_name().and_then(|n| n.to_str());
            return self.ingest_bytes_named(&slug, preferred, &bytes, Some(mtime));
        }

        let bytes =
            fs::read(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
        let mtime = file_mtime_unix(path);
        self.ingest_bytes(&slug, &bytes, Some(mtime))
    }

    pub fn list_channels_sync(&self) -> Result<Vec<SyncChannelRow>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, slug, remote_id FROM channels ORDER BY id ASC")
            .map_err(|e| format!("failed to query sync channels: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SyncChannelRow {
                    id: row.get(0)?,
                    slug: row.get(1)?,
                    remote_id: row.get(2)?,
                })
            })
            .map_err(|e| format!("failed to map sync channels: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("failed to read sync channel: {e}"))
    }

    pub fn set_channel_remote_id(&self, channel_id: i64, remote_id: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE channels SET remote_id = ?1 WHERE id = ?2",
                params![remote_id, channel_id],
            )
            .map_err(|e| format!("failed to update channel remote_id: {e}"))?;
        Ok(())
    }

    pub fn list_images_sync(&self) -> Result<Vec<SyncImageRow>, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT i.id, i.channel_id, c.remote_id, i.filename, i.rel_path, i.mime_type, i.remote_id
                 FROM images i
                 JOIN channels c ON c.id = i.channel_id
                 ORDER BY i.id ASC",
            )
            .map_err(|e| format!("failed to query sync images: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SyncImageRow {
                    id: row.get(0)?,
                    channel_id: row.get(1)?,
                    channel_remote_id: row.get(2)?,
                    filename: row.get(3)?,
                    rel_path: row.get(4)?,
                    mime_type: row.get(5)?,
                    remote_id: row.get(6)?,
                })
            })
            .map_err(|e| format!("failed to map sync images: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("failed to read sync image: {e}"))
    }

    pub fn set_image_remote_id(&self, image_id: i64, remote_id: &str) -> Result<(), String> {
        let now = now_unix();
        self.conn
            .execute(
                "UPDATE images SET remote_id = ?1, synced_at = ?2 WHERE id = ?3",
                params![remote_id, now, image_id],
            )
            .map_err(|e| format!("failed to update image remote_id: {e}"))?;
        Ok(())
    }

    pub fn list_tombstones(&self) -> Result<Vec<SyncTombstone>, String> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, kind, remote_id FROM sync_tombstones ORDER BY id ASC")
            .map_err(|e| format!("failed to query tombstones: {e}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SyncTombstone {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    remote_id: row.get(2)?,
                })
            })
            .map_err(|e| format!("failed to map tombstones: {e}"))?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|e| format!("failed to read tombstone: {e}"))
    }

    pub fn clear_tombstone(&self, id: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM sync_tombstones WHERE id = ?1", params![id])
            .map_err(|e| format!("failed to clear tombstone {id}: {e}"))?;
        Ok(())
    }

    pub fn delete_image_by_remote_id(&mut self, remote_id: &str) -> Result<bool, String> {
        let row: Option<(i64, String, String)> = self
            .conn
            .query_row(
                "SELECT id, rel_path, thumb_path FROM images WHERE remote_id = ?1",
                params![remote_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .optional()
            .map_err(|e| format!("failed to look up remote image {remote_id}: {e}"))?;
        let Some((id, rel_path, thumb_path)) = row else {
            return Ok(false);
        };
        self.conn
            .execute("DELETE FROM images WHERE id = ?1", params![id])
            .map_err(|e| format!("failed to delete remote-removed image {id}: {e}"))?;
        let _ = fs::remove_file(self.root.join(rel_path));
        let _ = fs::remove_file(self.root.join(thumb_path));
        Ok(true)
    }

    pub fn ingest_remote_bytes(
        &mut self,
        channel_name: &str,
        remote_filename: &str,
        bytes: &[u8],
        remote_id: &str,
        created_at: Option<i64>,
    ) -> Result<ImageRecord, String> {
        let slug = slugify(channel_name)?;
        let decoded = media::inspect_and_thumbnail(bytes)?;
        let ts = created_at.unwrap_or_else(now_unix);
        let size_bytes = bytes.len() as u64;
        let thumb_bytes = decoded.thumb_webp.len() as u64;

        let tx = self
            .conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|e| format!("failed to begin remote ingest tx: {e}"))?;

        tx.execute(
            "INSERT OR IGNORE INTO channels (slug, next_seq, created_at) VALUES (?1, 1, ?2)",
            params![slug, ts],
        )
        .map_err(|e| format!("failed to ensure channel {slug}: {e}"))?;

        let (channel_id, mut next_seq, local_dir): (i64, i64, Option<String>) = tx
            .query_row(
                "SELECT id, next_seq, local_dir FROM channels WHERE slug = ?1",
                params![slug],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .map_err(|e| format!("failed to read channel seq: {e}"))?;

        let seq = next_seq;
        next_seq += 1;

        let clean_name = sanitize_filename(remote_filename)
            .unwrap_or_else(|_| format!("{slug}_{seq:04}.{}", decoded.kind.ext()));
        let stem = Path::new(&clean_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("{slug}_{seq:04}"));

        // If remote filename matches `<slug>_NNNN`, advance next_seq past it so local pastes never collide.
        if let Some(suffix) = stem.strip_prefix(&format!("{slug}_"))
            && let Ok(parsed) = suffix.parse::<i64>()
            && parsed >= next_seq
        {
            next_seq = parsed + 1;
        }

        tx.execute(
            "UPDATE channels SET next_seq = ?1 WHERE id = ?2",
            params![next_seq, channel_id],
        )
        .map_err(|e| format!("failed to advance next_seq: {e}"))?;

        let thumb_stem = format!("{slug}_{seq:04}");
        let thumb_path = format!("thumbs/{slug}/{thumb_stem}.webp");
        let thumb_abs = self.root.join(&thumb_path);

        let (final_filename, rel_path, media_abs) = if let Some(ref dir) = local_dir {
            let dir_path = Path::new(dir);
            if !dir_path.is_dir() {
                return Err(format!("linked folder is unavailable: {dir}"));
            }
            let mut base = clean_name;
            if Path::new(&base).extension().is_none() {
                base = format!("{base}.{}", decoded.kind.ext());
            }
            let (picked_name, picked_abs) = unique_path_in_dir(dir_path, &base);
            let rel = picked_abs.to_string_lossy().to_string();
            (picked_name, rel, picked_abs)
        } else {
            let mut fname = clean_name;
            let mut rel = format!("media/{slug}/{fname}");
            if self.root.join(&rel).exists() {
                fname = format!("{slug}_{seq:04}.{}", decoded.kind.ext());
                rel = format!("media/{slug}/{fname}");
            }
            let abs = self.root.join(&rel);
            if let Some(p) = abs.parent() {
                fs::create_dir_all(p).map_err(|e| format!("failed to create media dir: {e}"))?;
            }
            (fname, rel, abs)
        };
        if let Some(p) = thumb_abs.parent() {
            fs::create_dir_all(p).map_err(|e| format!("failed to create thumb dir: {e}"))?;
        }

        if local_dir.is_some() {
            write_file_atomic(&media_abs, bytes)?;
        } else {
            fs::write(&media_abs, bytes)
                .map_err(|e| format!("failed to write {}: {e}", media_abs.display()))?;
        }
        if let Err(e) = fs::write(&thumb_abs, &decoded.thumb_webp) {
            let _ = fs::remove_file(&media_abs);
            return Err(format!("failed to write {}: {e}", thumb_abs.display()));
        }

        let insert_res = tx.execute(
            "INSERT INTO images
                (channel_id, seq, filename, rel_path, thumb_path, mime_type, width, height, size_bytes, created_at, remote_id, synced_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                channel_id,
                seq,
                final_filename,
                rel_path,
                thumb_path,
                decoded.kind.mime(),
                decoded.width,
                decoded.height,
                size_bytes as i64,
                ts,
                remote_id,
                now_unix(),
            ],
        );
        if let Err(e) = insert_res {
            let _ = fs::remove_file(&media_abs);
            let _ = fs::remove_file(&thumb_abs);
            return Err(format!("failed to insert remote image row: {e}"));
        }
        let id = tx.last_insert_rowid();
        if let Err(e) = tx.commit() {
            let _ = fs::remove_file(&media_abs);
            let _ = fs::remove_file(&thumb_abs);
            return Err(format!("failed to commit remote ingest: {e}"));
        }

        Ok(ImageRecord {
            id,
            channel_id,
            channel_slug: slug,
            filename: final_filename,
            rel_path,
            thumb_path,
            mime_type: decoded.kind.mime().to_string(),
            width: decoded.width,
            height: decoded.height,
            size_bytes,
            thumb_bytes,
            created_at: ts,
        })
    }

    pub fn clear_all_remote_links(&self) -> Result<(), String> {
        self.conn
            .execute_batch(
                "UPDATE channels SET remote_id = NULL;
                 UPDATE images SET remote_id = NULL, synced_at = NULL;
                 DELETE FROM sync_tombstones;",
            )
            .map_err(|e| format!("failed to clear remote sync links: {e}"))
    }
}

fn ensure_column(conn: &Connection, table: &str, column: &str, sql_type: &str) -> Result<(), String> {
    let mut stmt = conn
        .prepare(&format!("PRAGMA table_info({table})"))
        .map_err(|e| format!("failed to inspect {table}: {e}"))?;
    let exists = stmt
        .query_map([], |row| row.get::<_, String>(1))
        .map_err(|e| format!("failed to read columns for {table}: {e}"))?
        .filter_map(Result::ok)
        .any(|name| name == column);
    if !exists {
        conn.execute(
            &format!("ALTER TABLE {table} ADD COLUMN {column} {sql_type}"),
            [],
        )
        .map_err(|e| format!("failed to add column {table}.{column}: {e}"))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{ImageBuffer, Rgba};
    use std::io::Cursor;

    fn sample_png_bytes() -> Vec<u8> {
        let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
            ImageBuffer::from_pixel(32, 24, Rgba([80, 120, 220, 255]));
        let mut buf = Cursor::new(Vec::new());
        img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
        buf.into_inner()
    }

    #[test]
    fn channel_and_image_sorting_and_custom_order_persist() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("koma-sort-test-{nanos}"));
        let mut store = Store::open(root.clone()).unwrap();
        let png = sample_png_bytes();

        let a = store.ingest_bytes("zeta", &png, Some(1000)).unwrap();
        let _a2 = store.ingest_bytes("zeta", &png, Some(1500)).unwrap();
        let b = store.ingest_bytes("alpha", &png, Some(3000)).unwrap();

        let by_count = store.list_channels_sorted(ChannelSort::Count).unwrap();
        assert_eq!(by_count[0].slug, "zeta");
        let by_name = store.list_channels_sorted(ChannelSort::Name).unwrap();
        assert_eq!(by_name[0].slug, "alpha");
        let by_recent = store.list_channels_sorted(ChannelSort::Recent).unwrap();
        assert_eq!(by_recent[0].slug, "alpha");

        store.save_channel_order(&[b.channel_id, a.channel_id]).unwrap();
        let by_custom = store.list_channels_sorted(ChannelSort::Custom).unwrap();
        assert_eq!(by_custom[0].slug, "alpha");
        assert_eq!(by_custom[1].slug, "zeta");

        let newest = store.list_images_sorted(None, ImageSort::Newest).unwrap();
        assert_eq!(newest[0].id, b.id);
        let oldest = store.list_images_sorted(None, ImageSort::Oldest).unwrap();
        assert_eq!(oldest[0].id, a.id);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn channel_and_image_mutations_keep_disk_and_db_in_sync() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("koma-store-test-{nanos}"));
        let mut store = Store::open(root.clone()).unwrap();
        let png = sample_png_bytes();

        let img1 = store.ingest_bytes("alpha", &png, Some(1000)).unwrap();
        let img2 = store.ingest_bytes("beta", &png, Some(2000)).unwrap();
        let beta = store.create_channel("beta").unwrap();

        let moved = store.move_images(&[img1.id], beta.id).unwrap();
        assert_eq!(moved.len(), 1);
        assert_eq!(moved[0].filename, "beta_0002.png");
        assert!(root.join(&moved[0].rel_path).exists());
        assert!(!root.join(&img1.rel_path).exists());

        let renamed_img = store.rename_image(img2.id, "custom_shot").unwrap();
        assert_eq!(renamed_img.filename, "custom_shot.png");
        assert!(root.join(&renamed_img.rel_path).exists());

        let renamed_ch = store.rename_channel(beta.id, "Gamma  Squad").unwrap();
        assert_eq!(renamed_ch.slug, "gamma squad");
        assert_eq!(renamed_ch.image_count, 2);
        let gamma_imgs = store.list_images(Some(renamed_ch.id)).unwrap();
        assert!(gamma_imgs.iter().all(|i| root.join(&i.rel_path).exists()));
        assert!(gamma_imgs.iter().all(|i| root.join(&i.thumb_path).exists()));

        let alpha = store.create_channel("alpha").unwrap();
        store.merge_channels(renamed_ch.id, alpha.id).unwrap();
        let alpha_imgs = store.list_images(Some(alpha.id)).unwrap();
        assert_eq!(alpha_imgs.len(), 2);

        let deleted = store.delete_images(&[alpha_imgs[0].id]).unwrap();
        assert_eq!(deleted, 1);
        assert!(!root.join(&alpha_imgs[0].rel_path).exists());
        assert_eq!(store.list_images(Some(alpha.id)).unwrap().len(), 1);

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn folder_channel_links_scans_ingests_renames_and_unlinks_safely() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("koma-folder-store-{nanos}"));
        let folder = std::env::temp_dir().join(format!("koma-pc-wallpapers-{nanos}"));
        fs::create_dir_all(folder.join("nested")).unwrap();
        let png = sample_png_bytes();

        fs::write(folder.join("alpha.png"), &png).unwrap();
        fs::write(folder.join("beta.png"), &png).unwrap();
        fs::write(folder.join("notes.txt"), b"hello").unwrap();
        fs::write(folder.join(".hidden.png"), &png).unwrap();
        fs::write(folder.join("partial.png.crdownload"), &png).unwrap();
        fs::write(folder.join("nested/ignored.png"), &png).unwrap();

        let mut store = Store::open(root.clone()).unwrap();

        // Linking koma's own storage dir must fail.
        assert!(store.link_folder_channel(&root).is_err());

        // Initial link imports only the 2 valid top-level images with original names.
        let (ch, moved_init, scan) = store.link_folder_channel(&folder).unwrap();
        assert_eq!(moved_init, 0);
        assert_eq!(scan.added, 2);
        assert_eq!(ch.image_count, 2);
        assert_eq!(ch.local_dir.as_deref(), Some(folder.to_string_lossy().as_ref()));
        let imgs = store.list_images(Some(ch.id)).unwrap();
        let names: HashSet<String> = imgs.iter().map(|i| i.filename.clone()).collect();
        assert!(names.contains("alpha.png"));
        assert!(names.contains("beta.png"));
        assert!(imgs.iter().all(|i| root.join(&i.thumb_path).is_file()));

        // Re-linking the same folder is idempotent.
        let (ch_again, _, scan_again) = store.link_folder_channel(&folder).unwrap();
        assert_eq!(ch_again.id, ch.id);
        assert_eq!(scan_again.added, 0);

        // Saving a new file to the folder and deleting one externally reconciles cleanly.
        fs::write(folder.join("gamma.png"), &png).unwrap();
        fs::remove_file(folder.join("alpha.png")).unwrap();
        let rec = store.reconcile_linked_folder(ch.id).unwrap();
        assert_eq!(rec.added, 1);
        assert_eq!(rec.removed, 1);

        // Pasting bytes into the linked channel writes directly into the PC folder.
        let pasted = store.ingest_bytes(&ch.slug, &png, None).unwrap();
        assert!(folder.join(&pasted.filename).is_file());

        // Renaming an image renames the real file inside the PC folder.
        let renamed = store.rename_image(pasted.id, "pasted_renamed").unwrap();
        assert_eq!(renamed.filename, "pasted_renamed.png");
        assert!(folder.join("pasted_renamed.png").is_file());
        assert!(!folder.join(&pasted.filename).exists());

        // Renaming the channel updates slug + thumbs without touching the PC folder.
        let renamed_ch = store.rename_channel(ch.id, "Desktop Walls").unwrap();
        assert_eq!(renamed_ch.slug, "desktop walls");
        assert_eq!(
            renamed_ch.local_dir.as_deref(),
            Some(folder.to_string_lossy().as_ref())
        );
        let after_rename = store.list_images(Some(renamed_ch.id)).unwrap();
        assert!(after_rename.iter().all(|i| root.join(&i.rel_path).is_file()));
        assert!(after_rename.iter().all(|i| root.join(&i.thumb_path).is_file()));

        // Moving an image from a normal channel into a linked channel puts the file into the PC folder.
        let normal_img = store.ingest_bytes("inbox", &png, None).unwrap();
        let moved = store.move_images(&[normal_img.id], renamed_ch.id).unwrap();
        assert_eq!(moved.len(), 1);
        assert!(folder.join(&moved[0].filename).is_file());

        // Unlinking (delete_channel) never deletes files from the user's PC folder.
        store.delete_channel(renamed_ch.id).unwrap();
        assert!(folder.join("beta.png").is_file());
        assert!(folder.join("gamma.png").is_file());
        assert!(folder.join("pasted_renamed.png").is_file());
        assert!(folder.join(&moved[0].filename).is_file());

        let _ = fs::remove_dir_all(&root);
        let _ = fs::remove_dir_all(&folder);
    }

    #[test]
    fn folder_channel_handles_symlink_dedup_and_whitespace_filenames() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let base = std::env::temp_dir().join(format!("koma-folder-edge-{nanos}"));
        let root = base.join("root");
        let real = base.join("real");
        fs::create_dir_all(&real).unwrap();
        let png = sample_png_bytes();

        fs::write(real.join(" a.png"), &png).unwrap();
        fs::write(real.join("a.png"), &png).unwrap();

        let mut store = Store::open(root).unwrap();

        #[cfg(unix)]
        let link_target = {
            let link = base.join("link");
            std::os::unix::fs::symlink(&real, &link).unwrap();
            link
        };
        #[cfg(not(unix))]
        let link_target = real.clone();

        let (ch, _, scan) = store.link_folder_channel(&link_target).unwrap();
        assert_eq!(scan.added, 2);

        // Ingesting via canonical real path must not create a duplicate row.
        assert!(store.ingest_file(&ch.slug, &real.join("a.png")).is_err());
        assert_eq!(store.list_images(Some(ch.id)).unwrap().len(), 2);

        // Deleting " a.png" while "a.png" remains must remove exactly the deleted row.
        fs::remove_file(real.join(" a.png")).unwrap();
        let rec = store.reconcile_linked_folder(ch.id).unwrap();
        assert_eq!(rec.removed, 1);
        let remaining = store.list_images(Some(ch.id)).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].filename, "a.png");

        // Picking a folder whose name matches an existing unlinked channel merges the diff into it
        // instead of creating `<slug>-2`.
        let kurisu_dir = base.join("kurisu");
        fs::create_dir_all(&kurisu_dir).unwrap();
        let img_a = sample_png_bytes();
        let img_b: Vec<u8> = {
            let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
                ImageBuffer::from_pixel(32, 24, Rgba([220, 40, 40, 255]));
            let mut buf = Cursor::new(Vec::new());
            img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
            buf.into_inner()
        };
        let img_c: Vec<u8> = {
            let img: ImageBuffer<Rgba<u8>, Vec<u8>> =
                ImageBuffer::from_pixel(32, 24, Rgba([40, 220, 40, 255]));
            let mut buf = Cursor::new(Vec::new());
            img.write_to(&mut buf, image::ImageFormat::Png).unwrap();
            buf.into_inner()
        };
        let k1 = store.ingest_bytes("kurisu", &img_a, Some(1000)).unwrap();
        let _k2 = store.ingest_bytes("kurisu", &img_b, Some(2000)).unwrap();
        fs::write(kurisu_dir.join("orig_a.png"), &img_a).unwrap();
        fs::write(kurisu_dir.join("only_on_disk.png"), &img_c).unwrap();

        let (merged_k, moved_k, scan_k) = store.link_folder_channel(&kurisu_dir).unwrap();
        assert_eq!(merged_k.id, k1.channel_id);
        assert_eq!(merged_k.slug, "kurisu");
        assert_eq!(moved_k, 1); // only img_b moved into folder
        assert_eq!(scan_k.added, 1); // only_on_disk.png imported
        assert_eq!(merged_k.image_count, 3);
        assert!(kurisu_dir.join("orig_a.png").is_file());
        assert!(!kurisu_dir.join("kurisu_0001.png").exists()); // matched orig_a.png, not duplicated
        assert!(kurisu_dir.join("kurisu_0002.png").is_file());
        assert!(kurisu_dir.join("only_on_disk.png").is_file());

        let _ = fs::remove_dir_all(&base);
    }
}
