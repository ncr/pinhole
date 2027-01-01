//! The local library index. The window reads it directly, so the schema is
//! shaped for "the asset at row N" lookups: one row per asset, ordered by
//! capture date. Only what every source has is here; a source keeps the
//! rest in tables of its own beside these (docs/sources.md).

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};

use crate::source::{Asset, Kind};

pub fn open(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.busy_timeout(std::time::Duration::from_secs(10))?;
    // Before anything is written, the journal mode too: a library of a
    // later schema is left exactly as it is.
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > SCHEMA {
        anyhow::bail!("this library was made by a later Pinhole (schema {version}, this one knows {SCHEMA})");
    }
    // Only this account's, as its folder is (storage::private_dir); SQLite
    // gives its -wal and -shm the index's own mode as it makes them.
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        let _ = std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o600));
    }
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "NORMAL")?;
    create(&db)?;
    Ok(db)
}

fn create(db: &Connection) -> Result<()> {
    // A library of another schema is not brought up to this one: it is
    // made again, its source listing it whole at the next round. Nothing
    // is kept there that its source does not have, but what was chosen
    // here (`KEPT`).
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    let made: bool = db.query_row("SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = 'assets'", [], |r| r.get::<_, i64>(0))? > 0;
    if made && version != SCHEMA {
        eprintln!("pinholed: a library of schema {version}, this one's being {SCHEMA}: made again from its source");
        let tables: Vec<String> = db
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?
            .query_map([], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        let tx = db.unchecked_transaction()?;
        for table in tables.iter().filter(|t| !KEPT.contains(&t.as_str())) {
            tx.execute_batch(&format!("DROP TABLE IF EXISTS \"{}\"", table.replace('"', "\"\"")))?;
        }
        tx.commit()?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS assets (
            id TEXT PRIMARY KEY,
            item_type TEXT,
            filename TEXT,
            asset_date INTEGER,
            added_date INTEGER,
            favorite INTEGER NOT NULL DEFAULT 0,
            duration REAL,
            orientation INTEGER,
            has_location INTEGER NOT NULL DEFAULT 0,
            is_video INTEGER NOT NULL DEFAULT 0,
            is_live INTEGER NOT NULL DEFAULT 0,
            -- A Live Photo's effect as set on the iPhone: loop, bounce,
            -- long_exposure, or NULL.
            live_effect TEXT,
            -- The original's, in bytes.
            size INTEGER,
            -- The local thumbnail, relative to the library directory, and
            -- what the grid needs to draw it before it has decoded it.
            thumb_path TEXT,
            thumb_w INTEGER,
            thumb_h INTEGER,
            avg_color INTEGER,
            -- Where it was taken, if it says.
            latitude REAL,
            longitude REAL,
            -- The camera, as the photo's own file says, read where a file
            -- of it is on this computer (sync::read_cameras).
            camera_make TEXT,
            camera_model TEXT,
            lens_model TEXT,
            camera_read INTEGER NOT NULL DEFAULT 0,
            -- What was done to it where its source keeps edits (iCloud),
            -- turn,x,y,width,height (source.rs, Asset::edit).
            edit TEXT,
            -- What kind of picture it is: screenshot.
            subtype TEXT
        );
        CREATE INDEX IF NOT EXISTS assets_by_date ON assets(asset_date);
        CREATE INDEX IF NOT EXISTS assets_with_location ON assets(id) WHERE latitude IS NOT NULL;
        -- The file that serves each kind a window asks for (thumb, medium,
        -- full, original, video, live), as the source chose it.
        CREATE TABLE IF NOT EXISTS renditions (
            asset_id TEXT NOT NULL,
            kind TEXT NOT NULL,
            -- The source's name for it: iCloud's JPEGMed, a folder's file.
            name TEXT NOT NULL,
            -- What its cached file and thumbnail are named by; changes when
            -- the file does.
            key TEXT NOT NULL,
            width INTEGER,
            height INTEGER,
            size INTEGER,
            file_type TEXT,
            PRIMARY KEY (asset_id, kind)
        ) WITHOUT ROWID;
        CREATE INDEX IF NOT EXISTS renditions_by_original ON renditions(key) WHERE kind = 'original';
        CREATE TRIGGER IF NOT EXISTS assets_forget_renditions AFTER DELETE ON assets BEGIN
            DELETE FROM renditions WHERE asset_id = old.id;
        END;
        -- Photos here ahead of their source (a phone's, phone.rs, and those
        -- added from here while they are sent, service.rs), each until the source has an asset with the same original (its key):
        -- then that takes its place (Index::put).
        CREATE TABLE IF NOT EXISTS arrivals (
            asset_id TEXT PRIMARY KEY,
            key TEXT NOT NULL UNIQUE,
            arrived_at INTEGER NOT NULL
        ) WITHOUT ROWID;
        CREATE TRIGGER IF NOT EXISTS assets_forget_arrivals AFTER DELETE ON assets BEGIN
            DELETE FROM arrivals WHERE asset_id = old.id;
        END;
        -- What an arrival's id was before the source's took its place, for a
        -- window showing it then to go on showing it.
        CREATE TABLE IF NOT EXISTS became (
            was TEXT PRIMARY KEY,
            asset_id TEXT NOT NULL,
            at INTEGER NOT NULL DEFAULT (unixepoch())
        ) WITHOUT ROWID;
        -- What was added from here, the only photos that can be taken back
        -- (service.rs, take_back); ahead: the id it was here under before.
        CREATE TABLE IF NOT EXISTS additions (
            asset_id TEXT PRIMARY KEY,
            ahead TEXT
        ) WITHOUT ROWID;
        CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT);",
    )?;
    db.pragma_update(None, "user_version", SCHEMA)?;
    Ok(())
}

/// A source's tables of what someone chose, which the source itself does
/// not have and could not list again: kept when the library is made again
/// (`create`). A folder's favourites (plugins/folder), and which photos were
/// added from here.
const KEPT: [&str; 2] = ["folder_favorites", "additions"];

/// The index's schema, kept as `PRAGMA user_version`. A writer never
/// writes one later than its own, and makes one of an earlier again
/// (`create`).
pub const SCHEMA: i64 = 5;

pub fn set_meta(db: &Connection, key: &str, value: &str) -> Result<()> {
    db.execute("INSERT OR REPLACE INTO meta(key, value) VALUES (?1, ?2)", params![key, value])?;
    Ok(())
}

pub fn meta(db: &Connection, key: &str) -> Option<String> {
    db.query_row("SELECT value FROM meta WHERE key = ?1", [key], |r| r.get(0)).ok()
}

/// A new library version: a window would draw something differently.
pub fn new_version(db: &Connection) -> Result<i64> {
    Ok(db.query_row(
        "INSERT INTO meta(key, value) VALUES ('library_version', '1')
         ON CONFLICT(key) DO UPDATE SET value = CAST(CAST(value AS INTEGER) + 1 AS TEXT) RETURNING CAST(value AS INTEGER)",
        [],
        |r| r.get(0),
    )?)
}

/// How long a photo here ahead of its source waits for it. One that never
/// comes was deleted on the phone before iCloud had it.
const ARRIVAL_WAITS_SECS: i64 = 7 * 24 * 3600;

/// A thumbnail made: its path in the library, size and average colour.
pub struct Thumb {
    pub path: String,
    pub width: u32,
    pub height: u32,
    pub colour: u32,
}

/// Put a photo here ahead of its source, whose key for its original is
/// `key`, with its thumbnail. False, and nothing done, when the library has
/// a photo with that original already, or one of that id.
pub fn arrive(db: &mut Connection, asset: &Asset, key: &str, thumb: &Thumb, now: i64) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if has_original(&tx, key)? || tx.query_row("SELECT 1 FROM assets WHERE id = ?1", [&asset.id], |_| Ok(())).optional()?.is_some() {
        return Ok(false);
    }
    put_in(&tx, asset)?;
    tx.execute(
        "UPDATE assets SET thumb_path = ?2, thumb_w = ?3, thumb_h = ?4, avg_color = ?5 WHERE id = ?1",
        params![asset.id, thumb.path, thumb.width, thumb.height, thumb.colour],
    )?;
    tx.execute("INSERT INTO arrivals (asset_id, key, arrived_at) VALUES (?1, ?2, ?3)", params![asset.id, key, now])?;
    new_version(&tx)?;
    tx.commit()?;
    Ok(true)
}

/// A photo added from here that its source has given back: gone at once,
/// under its own id and the one it was here under ahead of it.
pub fn taken_back(db: &mut Connection, ids: &[String]) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    for id in ids {
        tx.execute("DELETE FROM assets WHERE id = ?1 OR id = (SELECT ahead FROM additions WHERE asset_id = ?1)", [id])?;
        tx.execute("DELETE FROM additions WHERE asset_id = ?1", [id])?;
    }
    new_version(&tx)?;
    tx.commit()?;
    Ok(())
}

/// Take out a photo put here ahead of its source, which did not take it.
/// False when it is not waiting any more: the source has it.
pub fn take_out(db: &mut Connection, id: &str) -> Result<bool> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    if tx.execute("DELETE FROM assets WHERE id = ?1 AND id IN (SELECT asset_id FROM arrivals)", [id])? == 0 {
        return Ok(false);
    }
    new_version(&tx)?;
    tx.commit()?;
    Ok(true)
}

/// Whether the library has a photo whose original is this one.
pub fn has_original(db: &Connection, key: &str) -> Result<bool> {
    Ok(db.query_row("SELECT 1 FROM renditions WHERE kind = 'original' AND key = ?1", [key], |_| Ok(())).optional()?.is_some())
}

/// Write one asset and its renditions as they are now.
fn put_in(tx: &Connection, a: &Asset) -> Result<()> {
    let (latitude, longitude) = a.location.map(|p| p.degrees())
        .map_or((None, None), |(lat, lon)| (Some(lat), Some(lon)));
    let has_location = a.has_location || a.location.is_some();
    let effect = a.effect.map(|e| e.name());
    // An update in place, not a replace: the thumbnail columns
    // belong to whoever makes thumbnails and survive a re-listing.
    let mut asset_stmt = tx.prepare_cached(
        "INSERT INTO assets
         (id, item_type, filename, asset_date, added_date, favorite, duration, orientation,
          has_location, is_video, is_live, size, live_effect, latitude, longitude, edit, subtype)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
         ON CONFLICT(id) DO UPDATE SET
           item_type = excluded.item_type, filename = excluded.filename,
           asset_date = excluded.asset_date, added_date = excluded.added_date, favorite = excluded.favorite,
           duration = excluded.duration, orientation = excluded.orientation,
           has_location = excluded.has_location, is_video = excluded.is_video, is_live = excluded.is_live,
           size = excluded.size, live_effect = excluded.live_effect,
           latitude = excluded.latitude, longitude = excluded.longitude, edit = excluded.edit,
           subtype = excluded.subtype",
    )?;
    let mut clear = tx.prepare_cached("DELETE FROM renditions WHERE asset_id = ?1")?;
    let mut rendition = tx.prepare_cached(
        "INSERT INTO renditions (asset_id, kind, name, key, width, height, size, file_type)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
    )?;
    asset_stmt.execute(params![
        a.id, a.item_type, a.filename, a.taken, a.added, a.favorite, a.duration, a.orientation,
        has_location, a.kind == Kind::Video, a.kind == Kind::Live, a.size, effect, latitude, longitude, a.edit, a.subtype,
    ])?;
    clear.execute([&a.id])?;
    for r in &a.renditions {
        rendition.execute(params![
            a.id, r.want.name(), r.name, r.key, r.width, r.height, r.size, r.file_type,
        ])?;
    }
    Ok(())
}

/// What putting and removing assets changed, as far as a window cares.
#[derive(Debug, Default)]
pub struct Changes {
    /// Assets the index did not have.
    pub added: Vec<String>,
    /// Assets it had, with something about them changed.
    pub updated: Vec<String>,
    /// For the changed ones, what changed as far as Pinhole cares: counts by
    /// reason (favourite, edited, date, other).
    pub reasons: BTreeMap<&'static str, usize>,
    pub removed: Vec<String>,
}

impl Changes {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty() && self.updated.is_empty() && self.removed.is_empty()
    }

    /// Whether anything a window shows changed: a source's own background
    /// work (Photos' on iCloud) touches many assets in ways Pinhole does
    /// not draw ("other").
    pub fn visible(&self) -> bool {
        !self.added.is_empty() || !self.removed.is_empty() || self.reasons.iter().any(|(r, n)| *r != "other" && *n > 0)
    }
}

/// The index as a source's catalog writes it: assets put and removed, and
/// the source's own tables beside them, through `conn`.
pub struct Index<'a> {
    pub conn: &'a mut Connection,
    /// Every asset put since this began: after a listing, what is not here
    /// is gone.
    pub seen: HashSet<String>,
    pub changes: Changes,
    /// Asked before each `put`: true gives up with `Stopped`.
    pub stop: Option<&'a (dyn Fn() -> bool + Sync)>,
}

impl<'a> Index<'a> {
    pub fn new(conn: &'a mut Connection) -> Self {
        Index { conn, seen: HashSet::new(), changes: Changes::default(), stop: None }
    }

    /// Whoever listed into this should give up (see `stop`).
    pub fn stopping(&self) -> bool {
        self.stop.is_some_and(|stop| stop())
    }

    pub fn known(&self, id: &str) -> bool {
        self.conn.query_row("SELECT 1 FROM assets WHERE id = ?1", [id], |_| Ok(())).is_ok()
    }

    /// Store assets, new or changed, in one transaction.
    pub fn put(&mut self, assets: &[Asset]) -> Result<()> {
        if self.stopping() {
            return Err(crate::source::Stopped.into());
        }
        // At once: one begun reading and then writing fails outright when a
        // photo from a phone is written between (phone.rs).
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        {
            let mut before = tx.prepare_cached(
                "SELECT a.favorite, a.asset_date, r.key, a.live_effect, a.latitude, a.longitude, a.has_location FROM assets a
                 LEFT JOIN renditions r ON r.asset_id = a.id AND r.kind = 'thumb' WHERE a.id = ?1",
            )?;
            let mut stale_thumb = tx.prepare_cached("UPDATE assets SET thumb_path = NULL WHERE id = ?1")?;
            let arrivals = tx.query_row("SELECT 1 FROM arrivals", [], |_| Ok(())).optional()?.is_some();
            let mut arrived = tx.prepare_cached("SELECT asset_id FROM arrivals WHERE key = ?1")?;
            for a in assets {
                let old = before.query_row([&a.id], |r| {
                    Ok((r.get::<_, bool>(0)?, r.get::<_, Option<i64>>(1)?,
                        r.get::<_, Option<String>>(2)?, r.get::<_, Option<String>>(3)?,
                        (r.get::<_, Option<f64>>(4)?, r.get::<_, Option<f64>>(5)?), r.get::<_, bool>(6)?))
                }).optional()?;
                let (latitude, longitude) = a.location.map(|p| p.degrees())
                    .map_or((None, None), |(lat, lon)| (Some(lat), Some(lon)));
                let has_location = a.has_location || a.location.is_some();
                let effect = a.effect.map(|e| e.name());
                let thumb = a.rendition(crate::source::Want::Thumb).map(|r| r.key.clone());
                match &old {
                    None => self.changes.added.push(a.id.clone()),
                    Some((favorite, date, old_thumb, old_effect, old_location, old_has_location)) => {
                        let reason = if *favorite != a.favorite {
                            "favourite"
                        } else if *old_thumb != thumb || old_effect.as_deref() != effect {
                            "edited"
                        } else if *date != a.taken {
                            "date"
                        } else if *old_location != (latitude, longitude) || *old_has_location != has_location {
                            "location"
                        } else {
                            "other"
                        };
                        self.changes.updated.push(a.id.clone());
                        *self.changes.reasons.entry(reason).or_default() += 1;
                    }
                }
                self.seen.insert(a.id.clone());
                put_in(&tx, a)?;
                // An edit gives the photo a new thumbnail: forget the old one.
                if old.as_ref().is_some_and(|o| o.2.is_some() && o.2 != thumb) {
                    stale_thumb.execute([&a.id])?;
                }
                // Here ahead of its source, and now the source's: under this
                // very id it waits no more, under another that one goes.
                if arrivals {
                    tx.execute("DELETE FROM arrivals WHERE asset_id = ?1", [&a.id])?;
                    let original = a.rendition(crate::source::Want::Original).map(|r| &r.key);
                    let ahead: Option<String> = arrived.query_row([original], |r| r.get(0)).optional()?;
                    if let Some(id) = ahead {
                        tx.execute("DELETE FROM assets WHERE id = ?1", [&id])?;
                        tx.execute("INSERT OR REPLACE INTO became (was, asset_id) VALUES (?1, ?2)", [&id, &a.id])?;
                        self.changes.removed.push(id);
                    }
                }
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Remove assets the source no longer has, with everything kept about
    /// them (the sources' tables follow by trigger).
    pub fn remove(&mut self, ids: &[String]) -> Result<()> {
        // At once: one begun reading and then writing fails outright when a
        // photo from a phone is written between (phone.rs).
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        for id in ids {
            let had = tx.query_row("SELECT 1 FROM assets WHERE id = ?1", [id], |_| Ok(())).is_ok();
            if had && !self.changes.removed.contains(id) {
                self.changes.removed.push(id.clone());
            }
            tx.execute("DELETE FROM assets WHERE id = ?1", [id])?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Photos here ahead of their source that it never came to have.
    pub fn remove_overdue(&mut self, now: i64) -> Result<()> {
        let overdue: Vec<String> = self
            .conn
            .prepare("SELECT asset_id FROM arrivals WHERE arrived_at < ?1")?
            .query_map([now - ARRIVAL_WAITS_SECS], |r| r.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        self.conn.execute("DELETE FROM became WHERE at < ?1", [now - ARRIVAL_WAITS_SECS])?;
        if overdue.is_empty() { Ok(()) } else { self.remove(&overdue) }
    }

    /// Everything not put since this began: after a full listing, what the
    /// source no longer has (not what is here ahead of it).
    pub fn remove_unseen(&mut self) -> Result<usize> {
        let stale: Vec<String> = self
            .conn
            .prepare("SELECT id FROM assets WHERE id NOT IN (SELECT asset_id FROM arrivals)")?
            .query_map([], |r| r.get::<_, String>(0))?
            .filter_map(|r| r.ok())
            .filter(|id| !self.seen.contains(id))
            .collect();
        self.remove(&stale)?;
        Ok(stale.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::source::{Rendition, Want};

    fn temp(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("pinhole-db-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn asset(id: &str, favorite: bool, thumb: &str) -> Asset {
        Asset {
            id: id.into(),
            filename: Some(format!("{id}.jpg")),
            item_type: Some("public.jpeg".into()),
            taken: Some(1000),
            added: Some(2000),
            kind: Kind::Photo,
            favorite,
            duration: None,
            orientation: Some(1),
            has_location: false,
            location: None,
            size: Some(10),
            effect: None,
            renditions: vec![Rendition {
                want: Want::Thumb, name: "t".into(), key: thumb.into(),
                width: None, height: None, size: None, file_type: Some("public.jpeg".into()),
            }],
            edit: None,
            subtype: None,
        }
    }

    #[test]
    fn put_tells_new_from_changed_and_forgets_an_edited_thumbnail() {
        let dir = temp("put");
        let mut conn = open(&dir.join("library.sqlite")).unwrap();
        for file in ["library.sqlite", "library.sqlite-wal", "library.sqlite-shm"] {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(file)).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600, "{file}");
        }
        Index::new(&mut conn).put(&[asset("a", false, "k1"), asset("b", false, "k1")]).unwrap();
        conn.execute("UPDATE assets SET thumb_path = 'thumbs/x.jpg'", []).unwrap();

        let mut index = Index::new(&mut conn);
        index.put(&[asset("a", true, "k1"), asset("b", false, "k2"), asset("c", false, "k3")]).unwrap();
        assert_eq!(index.changes.added, ["c"]);
        assert_eq!(index.changes.updated, ["a", "b"]);
        assert_eq!(index.changes.reasons.get("favourite"), Some(&1));
        assert_eq!(index.changes.reasons.get("edited"), Some(&1));
        let thumbs: Vec<Option<String>> = conn
            .prepare("SELECT thumb_path FROM assets ORDER BY id").unwrap()
            .query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(thumbs, [Some("thumbs/x.jpg".into()), None, None]);

        let mut index = Index::new(&mut conn);
        index.put(&[asset("a", true, "k1")]).unwrap();
        assert_eq!(index.remove_unseen().unwrap(), 2);
        assert_eq!(index.changes.removed, ["b", "c"]);
        let left: i64 = conn.query_row("SELECT count(*) FROM renditions", [], |r| r.get(0)).unwrap();
        assert_eq!(left, 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_photo_ahead_of_its_source_gives_way_to_the_sources_own() {
        let dir = temp("arrive");
        let mut conn = open(&dir.join("library.sqlite")).unwrap();
        let with_original = |id: &str, thumb: &str, original: &str| {
            let mut a = asset(id, false, thumb);
            a.renditions.push(Rendition { want: Want::Original, key: original.into(), ..a.renditions[0].clone() });
            a
        };
        let thumb = |path: &str| Thumb { path: path.into(), width: 4, height: 3, colour: 7 };
        let ids = |conn: &Connection| -> Vec<String> {
            conn.prepare("SELECT id FROM assets ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
        };
        for (id, key) in [("phone-1", "o1"), ("same", "o2"), ("same-edited", "o3"), ("never", "o4")] {
            assert!(arrive(&mut conn, &with_original(id, "p", key), key, &thumb("t"), 1000).unwrap());
        }
        assert!(!arrive(&mut conn, &with_original("again", "p", "o1"), "o1", &thumb("t"), 1000).unwrap());
        assert_eq!(meta(&conn, "library_version").as_deref(), Some("4"));

        // Listed before the source has them: they stay.
        let mut index = Index::new(&mut conn);
        assert_eq!(index.remove_unseen().unwrap(), 0);
        // The source has three: one under an id of its own.
        let mut index = Index::new(&mut conn);
        index.put(&[with_original("cloud-1", "k", "o1"), with_original("same", "k", "o2"), with_original("same-edited", "k", "other")]).unwrap();
        assert_eq!(index.changes.added, ["cloud-1"]);
        assert_eq!(index.changes.removed, ["phone-1"]);
        let became: (String, String) = index.conn.query_row("SELECT was, asset_id FROM became", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(became, ("phone-1".into(), "cloud-1".into()));
        index.remove_overdue(1000 + ARRIVAL_WAITS_SECS).unwrap();
        assert_eq!(ids(index.conn), ["cloud-1", "never", "same", "same-edited"]);
        // Only what never came is given up.
        index.remove_overdue(1001 + ARRIVAL_WAITS_SECS).unwrap();
        assert_eq!(ids(index.conn), ["cloud-1", "same", "same-edited"]);
        assert!(!arrive(&mut conn, &with_original("late", "p", "o1"), "o1", &thumb("t"), 1000).unwrap());
        // One the source did not take goes again, what the source has stays.
        assert!(arrive(&mut conn, &with_original("sending", "p", "o9"), "o9", &thumb("t"), 1000).unwrap());
        assert!(take_out(&mut conn, "sending").unwrap());
        assert!(!take_out(&mut conn, "sending").unwrap());
        assert!(!take_out(&mut conn, "cloud-1").unwrap());
        assert_eq!(ids(&conn), ["cloud-1", "same", "same-edited"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_library_from_before_effects_gets_the_column_and_lists_again() {
        let dir = temp("effects");
        let path = dir.join("library.sqlite");
        {
            let old = Connection::open(&path).unwrap();
            old.execute_batch(
                "CREATE TABLE assets (id TEXT PRIMARY KEY, item_type TEXT, filename TEXT, asset_date INTEGER,
                   added_date INTEGER, favorite INTEGER NOT NULL DEFAULT 0, duration REAL, orientation INTEGER,
                   has_location INTEGER NOT NULL DEFAULT 0, is_video INTEGER NOT NULL DEFAULT 0,
                   is_live INTEGER NOT NULL DEFAULT 0, size INTEGER, thumb_path TEXT, thumb_w INTEGER,
                   thumb_h INTEGER, avg_color INTEGER);
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO meta VALUES ('change_token', 't1');",
            )
            .unwrap();
        }
        let mut conn = open(&path).unwrap();
        assert_eq!(meta(&conn, "change_token"), None);
        let mut bounce = asset("a", false, "k1");
        bounce.kind = Kind::Live;
        bounce.effect = Some(crate::source::Effect::Bounce);
        Index::new(&mut conn).put(&[bounce.clone()]).unwrap();
        set_meta(&conn, "change_token", "t2").unwrap();
        drop(conn);

        // Opened again, the token stays; an effect changed on the iPhone
        // is an edit.
        let mut conn = open(&path).unwrap();
        assert_eq!(meta(&conn, "change_token").as_deref(), Some("t2"));
        let effect: Option<String> = conn.query_row("SELECT live_effect FROM assets", [], |r| r.get(0)).unwrap();
        assert_eq!(effect.as_deref(), Some("bounce"));
        bounce.effect = Some(crate::source::Effect::Loop);
        let mut index = Index::new(&mut conn);
        index.put(&[bounce]).unwrap();
        assert_eq!(index.changes.reasons.get("edited"), Some(&1));
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, SCHEMA);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn location_only_changes_notify_readers_and_can_be_removed() {
        use crate::source::Location;
        let mut conn = Connection::open_in_memory().unwrap();
        create(&conn).unwrap();
        let mut photo = asset("a", false, "k1");
        Index::new(&mut conn).put(&[photo.clone()]).unwrap();
        for point in [Location::new(0.0, -22.5), None] {
            photo.location = point;
            let mut index = Index::new(&mut conn);
            index.put(&[photo.clone()]).unwrap();
            assert!(index.changes.visible());
            assert_eq!(index.changes.reasons.get("location"), Some(&1));
            let stored = conn.query_row("SELECT latitude, longitude, has_location FROM assets", [], |r| {
                Ok((r.get(0)?, r.get(1)?, r.get::<_, bool>(2)?))
            }).unwrap();
            let expected = point.map_or((None, None, false), |p| {
                let (lat, lon) = p.degrees();
                (Some(lat), Some(lon), true)
            });
            assert_eq!(stored, expected);
        }
    }

    #[test]
    fn a_library_of_an_earlier_schema_is_made_again() {
        let dir = temp("earlier");
        let path = dir.join("library.sqlite");
        // As one before the schema had a number, with what its source kept.
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE assets (id TEXT PRIMARY KEY, favorite INTEGER);
                 INSERT INTO assets VALUES ('old', 1);
                 CREATE TABLE icloud_assets (asset_id TEXT);
                 CREATE TABLE folder_favorites (asset_id TEXT PRIMARY KEY);
                 INSERT INTO folder_favorites VALUES ('IMG_1.JPG');
                 CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT);
                 INSERT INTO meta VALUES ('change_token', 'stale');",
            )
            .unwrap();
        let conn = open(&path).unwrap();
        // Nothing of it kept: listed again whole, its token gone.
        let count: i64 = conn.query_row("SELECT count(*) FROM assets", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 0);
        assert_eq!(meta(&conn, "change_token"), None);
        let tables: i64 = conn.query_row("SELECT count(*) FROM sqlite_master WHERE name = 'icloud_assets'", [], |r| r.get(0)).unwrap();
        assert_eq!(tables, 0);
        // But the favourites chosen in a folder, which it has not.
        let kept: String = conn.query_row("SELECT asset_id FROM folder_favorites", [], |r| r.get(0)).unwrap();
        assert_eq!(kept, "IMG_1.JPG");
        // Of this schema, every column of it there.
        conn.query_row("SELECT edit, subtype, camera_make, latitude FROM assets LIMIT 1", [], |_| Ok(())).optional().unwrap();
        let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).unwrap();
        assert_eq!(version, SCHEMA);
        drop(conn);
        // Opened again: kept as it is.
        let conn = open(&path).unwrap();
        Index::new(&mut Connection::open(&path).unwrap()).put(&[asset("a", false, "k1")]).unwrap();
        let count: i64 = conn.query_row("SELECT count(*) FROM assets", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1);
        drop(conn);
        assert_eq!(open(&path).unwrap().query_row("SELECT count(*) FROM assets", [], |r| r.get::<_, i64>(0)).unwrap(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_library_of_a_later_schema_is_not_written() {
        let dir = temp("later");
        let path = dir.join("library.sqlite");
        // A later schema with none of this one's tables, in the journal
        // mode SQLite starts with.
        Connection::open(&path)
            .unwrap()
            .execute_batch(&format!("CREATE TABLE things (x); INSERT INTO things VALUES (1); PRAGMA user_version = {}", SCHEMA + 1))
            .unwrap();
        let before = std::fs::read(&path).unwrap();
        let error = open(&path).unwrap_err().to_string();
        assert!(error.contains("later Pinhole"), "{error}");
        // Not a byte of it changed, and nothing beside it made.
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let check = Connection::open(&path).unwrap();
        let tables: Vec<String> = check
            .prepare("SELECT name FROM sqlite_master ORDER BY name").unwrap()
            .query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        assert_eq!(tables, ["things"]);
        let mode: String = check.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode, "delete");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
