//! One store: server settings, what a workspace's agents may
//! play and how loud, each device's playback, and soundboards.

use std::collections::BTreeMap;

use rusqlite::{OptionalExtension, params};

use super::{
    Result, Store, StoreError, UserId, UserScope, WorkspaceId, WorkspaceScope, append_audit,
    clean_label, now, slug_from, unique_violation, valid_slug,
};

/// What a workspace's agents may play, and how loud. `None`
/// limits fall back to the server's defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct WorkspacePolicy {
    /// Speak any text (`speak_text`).
    pub allow_text: bool,
    /// Play items from the workspace's soundboards.
    pub allow_boards: bool,
    pub maximum_characters: Option<u32>,
    pub default_gain: Option<f64>,
    pub minimum_gain: Option<f64>,
    pub maximum_gain: Option<f64>,
    /// Slugs of the soundboards its agents may play from.
    pub boards: Vec<String>,
    /// Where its agents play when a call names no device or tag, in order.
    /// Saved with [`WorkspaceScope::set_default_order`], not `set_policy`.
    pub default_order: Vec<crate::devices::Selector>,
}

impl Default for WorkspacePolicy {
    fn default() -> Self {
        Self {
            allow_text: true,
            allow_boards: true,
            maximum_characters: None,
            default_gain: None,
            minimum_gain: None,
            maximum_gain: None,
            boards: Vec::new(),
            default_order: Vec::new(),
        }
    }
}

impl WorkspacePolicy {
    /// Gains are 0 to 1, lowest ≤ default ≤ highest; text at least 1.
    pub fn check(&self) -> std::result::Result<(), String> {
        for gain in [self.default_gain, self.minimum_gain, self.maximum_gain]
            .into_iter()
            .flatten()
        {
            if !(0.0..=1.0).contains(&gain) {
                return Err("Volumes are 0 to 100%.".into());
            }
        }
        let low = self.minimum_gain.unwrap_or(0.0);
        let high = self.maximum_gain.unwrap_or(1.0);
        if low > high {
            return Err("The lowest volume is above the highest.".into());
        }
        if let Some(default) = self.default_gain
            && !(low..=high).contains(&default)
        {
            return Err("The default volume is outside the allowed range.".into());
        }
        if self.maximum_characters == Some(0) {
            return Err("Longest text is at least 1 character.".into());
        }
        Ok(())
    }
}

/// One device's playback: a level for everything played
/// there, and its queue. `None` falls back to the server's defaults.
#[derive(Clone, Debug, PartialEq)]
pub struct DevicePlayback {
    /// 0 to 1.
    pub master_volume: f64,
    pub queue_items: Option<u32>,
    pub mix_streams: Option<u32>,
}

impl Default for DevicePlayback {
    fn default() -> Self {
        Self {
            master_volume: 1.0,
            queue_items: None,
            mix_streams: None,
        }
    }
}

impl DevicePlayback {
    pub fn check(&self) -> std::result::Result<(), String> {
        if !(0.0..=1.0).contains(&self.master_volume) {
            return Err("Master volume is 0 to 100%.".into());
        }
        if matches!(self.queue_items, Some(0 | 257..)) {
            return Err("The queue holds 1 to 256 items.".into());
        }
        if matches!(self.mix_streams, Some(0 | 9..)) {
            return Err("Sounds at once is 1 to 8.".into());
        }
        Ok(())
    }
}

/// A soundboard and its items.
#[derive(Clone, Debug, PartialEq)]
pub struct Soundboard {
    pub slug: String,
    pub name: String,
    pub items: Vec<SoundItem>,
    /// Display names of the workspaces that may play from it.
    pub used_by: Vec<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SoundItem {
    /// The ID agents play it by; unique among the user's boards.
    pub slug: String,
    pub name: String,
    pub kind: SoundKind,
}

#[derive(Clone, Debug, PartialEq)]
pub enum SoundKind {
    /// Spoken in the workspace's voice.
    Phrase(String),
    /// An uploaded sound: its file name in the audio folder.
    Sound {
        file: String,
        duration_ms: u64,
        bytes: u64,
    },
}

/// A new item, or new contents for one (`edit`).
#[derive(Clone, Debug, PartialEq)]
pub struct NewItem {
    /// `None`: made from the name.
    pub slug: Option<String>,
    pub name: String,
    pub kind: SoundKind,
}

impl Store {
    /// Every server setting, by dotted key, as TOML values.
    pub fn settings(&self) -> Result<BTreeMap<String, String>> {
        let connection = self.lock();
        let mut statement = connection.prepare("SELECT key, value FROM settings")?;
        let values = statement
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(values)
    }

    /// Replace the server settings. The activity log names the keys that
    /// changed, never their values (some are keys and tokens).
    pub fn replace_settings(&self, values: &BTreeMap<String, String>, actor: &str) -> Result<()> {
        let before = self.settings()?;
        let mut changed: Vec<&str> = values
            .iter()
            .filter(|(key, value)| before.get(*key) != Some(value))
            .map(|(key, _)| key.as_str())
            .collect();
        changed.extend(
            before
                .keys()
                .filter(|key| !values.contains_key(*key))
                .map(String::as_str),
        );
        if changed.is_empty() {
            return Ok(());
        }
        let mut connection = self.lock();
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM settings", [])?;
        for (key, value) in values {
            transaction.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)",
                params![key, value],
            )?;
        }
        append_audit(
            &transaction,
            None,
            None,
            actor,
            "settings.change",
            &changed.join(", "),
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Changes whenever another process (the CLI) commits to the database;
    /// a running server compares it to pick such changes up.
    pub fn data_version(&self) -> Result<i64> {
        Ok(self
            .lock()
            .query_row("PRAGMA data_version", [], |row| row.get(0))?)
    }

    pub fn workspace_policy(&self, workspace: WorkspaceId) -> Result<WorkspacePolicy> {
        let connection = self.lock();
        let mut policy = connection
            .query_row(
                "SELECT allow_text, allow_boards, maximum_characters, default_gain,
                        minimum_gain, maximum_gain, default_order
                 FROM workspaces WHERE id = ?1",
                params![workspace.0],
                |row| {
                    Ok(WorkspacePolicy {
                        allow_text: row.get(0)?,
                        allow_boards: row.get(1)?,
                        maximum_characters: row.get(2)?,
                        default_gain: row.get(3)?,
                        minimum_gain: row.get(4)?,
                        maximum_gain: row.get(5)?,
                        boards: Vec::new(),
                        // Written only by this store; a bad value reads as none.
                        default_order: serde_json::from_str(&row.get::<_, String>(6)?)
                            .unwrap_or_default(),
                    })
                },
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound("workspace".into()))?;
        let mut statement = connection.prepare(
            "SELECT b.slug FROM workspace_soundboards ws JOIN soundboards b ON b.id = ws.board_id
             WHERE ws.workspace_id = ?1 ORDER BY b.name",
        )?;
        policy.boards = statement
            .query_map(params![workspace.0], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(policy)
    }

    /// The items a workspace's agents may play: from its boards, when it
    /// allows soundboards at all.
    pub fn workspace_items(&self, workspace: WorkspaceId) -> Result<Vec<SoundItem>> {
        let connection = self.lock();
        let mut statement = connection.prepare(
            "SELECT i.slug, i.name, i.kind, i.text, i.file, i.duration_ms, i.bytes
             FROM workspaces w
             JOIN workspace_soundboards ws ON ws.workspace_id = w.id
             JOIN soundboard_items i ON i.board_id = ws.board_id
             WHERE w.id = ?1 AND w.allow_boards = 1
             ORDER BY i.slug",
        )?;
        let items = statement
            .query_map(params![workspace.0], item_from_row)?
            .collect::<rusqlite::Result<_>>()?;
        Ok(items)
    }

    /// Every device's playback, by device name.
    pub fn device_playbacks(&self) -> Result<BTreeMap<String, DevicePlayback>> {
        let connection = self.lock();
        let mut statement = connection
            .prepare("SELECT name, master_volume, queue_items, mix_streams FROM devices")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    DevicePlayback {
                        master_volume: row.get(1)?,
                        queue_items: row.get(2)?,
                        mix_streams: row.get(3)?,
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }

    /// Mark a one-time import done. True the first time only.
    pub fn mark_imported(&self, name: &str) -> Result<bool> {
        let connection = self.lock();
        let added = connection.execute(
            "INSERT OR IGNORE INTO imports (name, at) VALUES (?1, ?2)",
            params![name, now()],
        )?;
        Ok(added == 1)
    }

    /// An item on any of a user's boards, by its ID.
    pub fn sound_item(&self, user: UserId, slug: &str) -> Result<Option<SoundItem>> {
        let connection = self.lock();
        Ok(connection
            .query_row(
                "SELECT slug, name, kind, text, file, duration_ms, bytes FROM soundboard_items
                 WHERE user_id = ?1 AND slug = ?2",
                params![user.0, slug],
                item_from_row,
            )
            .optional()?)
    }

    /// Every file an item refers to, so the audio folder can be tidied.
    pub fn sound_files(&self) -> Result<Vec<String>> {
        let connection = self.lock();
        let mut statement =
            connection.prepare("SELECT file FROM soundboard_items WHERE file IS NOT NULL")?;
        let files = statement
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(files)
    }
}

fn item_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SoundItem> {
    let kind: String = row.get(2)?;
    Ok(SoundItem {
        slug: row.get(0)?,
        name: row.get(1)?,
        kind: if kind == "phrase" {
            SoundKind::Phrase(row.get(3)?)
        } else {
            SoundKind::Sound {
                file: row.get(4)?,
                duration_ms: row.get::<_, Option<i64>>(5)?.unwrap_or(0) as u64,
                bytes: row.get::<_, Option<i64>>(6)?.unwrap_or(0) as u64,
            }
        },
    })
}

/// An item ID: a slug, like a workspace's.
fn check_item_slug(slug: &str) -> Result<()> {
    if valid_slug(slug) {
        Ok(())
    } else {
        Err(StoreError::InvalidSlug(slug.to_owned()))
    }
}

impl WorkspaceScope<'_> {
    /// Save what this workspace's agents may play and how loud.
    pub fn set_policy(&self, policy: &WorkspacePolicy, actor: &str) -> Result<()> {
        policy.check().map_err(StoreError::Refused)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE workspaces SET allow_text = ?3, allow_boards = ?4, maximum_characters = ?5,
                    default_gain = ?6, minimum_gain = ?7, maximum_gain = ?8
             WHERE id = ?1 AND user_id = ?2",
            params![
                self.workspace.0,
                self.user.0,
                policy.allow_text,
                policy.allow_boards,
                policy.maximum_characters,
                policy.default_gain,
                policy.minimum_gain,
                policy.maximum_gain
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound("workspace".into()));
        }
        transaction.execute(
            "DELETE FROM workspace_soundboards WHERE workspace_id = ?1",
            params![self.workspace.0],
        )?;
        for slug in &policy.boards {
            let board: i64 = transaction
                .query_row(
                    "SELECT id FROM soundboards WHERE user_id = ?1 AND slug = ?2",
                    params![self.user.0, slug],
                    |row| row.get(0),
                )
                .optional()?
                .ok_or_else(|| StoreError::NotFound(format!("soundboard `{slug}`")))?;
            transaction.execute(
                "INSERT INTO workspace_soundboards (workspace_id, board_id) VALUES (?1, ?2)",
                params![self.workspace.0, board],
            )?;
        }
        append_audit(
            &transaction,
            Some(self.user),
            Some(self.workspace),
            actor,
            "workspace.policy",
            &format!(
                "text {}, soundboards {}",
                if policy.allow_text { "on" } else { "off" },
                if policy.allow_boards {
                    policy.boards.join(" ")
                } else {
                    "off".into()
                }
            ),
        )?;
        transaction.commit()?;
        Ok(())
    }
}

/// A default order holds at most 16 entries, each a valid device ID or tag.
pub fn check_default_order(order: &[crate::devices::Selector]) -> std::result::Result<(), String> {
    use crate::devices::Selector;
    if order.len() > crate::devices::MAXIMUM_ENTRIES {
        return Err("At most 16 devices or tags.".into());
    }
    for entry in order {
        let (Selector::Device(value) | Selector::Tag(value)) = entry;
        if !crate::config::valid_entry_id(value) {
            return Err(format!("`{value}` isn't a device ID or tag."));
        }
    }
    Ok(())
}

impl WorkspaceScope<'_> {
    /// Save where this workspace's agents play when a call names no device
    /// or tag. Empty: a call must say where.
    pub fn set_default_order(&self, order: &[crate::devices::Selector], actor: &str) -> Result<()> {
        use crate::devices::Selector;
        check_default_order(order).map_err(StoreError::Refused)?;
        let shown: Vec<String> = order
            .iter()
            .map(|entry| match entry {
                Selector::Device(name) => name.clone(),
                Selector::Tag(tag) => format!("tag {tag}"),
            })
            .collect();
        let json = serde_json::to_string(order)
            .map_err(|error| StoreError::Refused(format!("the order can't be saved: {error}")))?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE workspaces SET default_order = ?3 WHERE id = ?1 AND user_id = ?2",
            params![self.workspace.0, self.user.0, json],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound("workspace".into()));
        }
        append_audit(
            &transaction,
            Some(self.user),
            Some(self.workspace),
            actor,
            "workspace.default_order",
            &if shown.is_empty() {
                "none".to_owned()
            } else {
                shown.join(", ")
            },
        )?;
        transaction.commit()?;
        Ok(())
    }
}

impl UserScope<'_> {
    /// Save one device's playback.
    pub fn set_device_playback(
        &self,
        name: &str,
        playback: &DevicePlayback,
        actor: &str,
    ) -> Result<()> {
        playback.check().map_err(StoreError::Refused)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE devices SET master_volume = ?3, queue_items = ?4, mix_streams = ?5
             WHERE user_id = ?1 AND name = ?2",
            params![
                self.user.0,
                name,
                playback.master_volume,
                playback.queue_items,
                playback.mix_streams
            ],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("device `{name}`")));
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "device.playback",
            name,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// The user's soundboards, by name.
    pub fn soundboards(&self) -> Result<Vec<Soundboard>> {
        let connection = self.store.lock();
        let mut boards: Vec<(i64, Soundboard)> = connection
            .prepare("SELECT id, slug, name FROM soundboards WHERE user_id = ?1 ORDER BY name")?
            .query_map(params![self.user.0], |row| {
                Ok((
                    row.get(0)?,
                    Soundboard {
                        slug: row.get(1)?,
                        name: row.get(2)?,
                        items: Vec::new(),
                        used_by: Vec::new(),
                    },
                ))
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut items = connection.prepare(
            "SELECT slug, name, kind, text, file, duration_ms, bytes FROM soundboard_items
             WHERE board_id = ?1 ORDER BY created_at, id",
        )?;
        let mut used = connection.prepare(
            "SELECT COALESCE(w.label, w.name) FROM workspace_soundboards ws
             JOIN workspaces w ON w.id = ws.workspace_id
             WHERE ws.board_id = ?1 AND w.allow_boards = 1
             ORDER BY COALESCE(w.label, w.name) COLLATE NOCASE",
        )?;
        for (id, board) in &mut boards {
            board.items = items
                .query_map(params![*id], item_from_row)?
                .collect::<rusqlite::Result<_>>()?;
            board.used_by = used
                .query_map(params![*id], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(boards.into_iter().map(|(_, board)| board).collect())
    }

    pub fn soundboard(&self, slug: &str) -> Result<Soundboard> {
        self.soundboards()?
            .into_iter()
            .find(|board| board.slug == slug)
            .ok_or_else(|| StoreError::NotFound(format!("soundboard `{slug}`")))
    }

    /// A new, empty board; its ID is made from the name. Returns the ID.
    pub fn create_soundboard(&self, name: &str, actor: &str) -> Result<String> {
        let name = clean_label(name)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let base = match slug_from(&name) {
            slug if slug == "workspace" => "board".to_owned(),
            slug => slug,
        };
        let taken = |slug: &str| -> rusqlite::Result<bool> {
            transaction.query_row(
                "SELECT EXISTS (SELECT 1 FROM soundboards WHERE user_id = ?1 AND slug = ?2)",
                params![self.user.0, slug],
                |row| row.get(0),
            )
        };
        let mut slug = base.clone();
        let mut number = 2;
        while taken(&slug)? {
            slug = format!("{}-{number}", base.chars().take(28).collect::<String>());
            number += 1;
        }
        transaction
            .execute(
                "INSERT INTO soundboards (user_id, slug, name, created_at) VALUES (?1, ?2, ?3, ?4)",
                params![self.user.0, slug, name, now()],
            )
            .map_err(|error| unique_violation(error, || format!("soundboard `{name}`")))?;
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "soundboard.create",
            &name,
        )?;
        transaction.commit()?;
        Ok(slug)
    }

    pub fn rename_soundboard(&self, slug: &str, name: &str, actor: &str) -> Result<()> {
        let name = clean_label(name)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = transaction.execute(
            "UPDATE soundboards SET name = ?3 WHERE user_id = ?1 AND slug = ?2",
            params![self.user.0, slug, name],
        )?;
        if changed == 0 {
            return Err(StoreError::NotFound(format!("soundboard `{slug}`")));
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "soundboard.rename",
            &name,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Delete a board and its items. Returns the sound files no item uses
    /// any more, for the caller to delete.
    pub fn delete_soundboard(&self, slug: &str, actor: &str) -> Result<Vec<String>> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let (id, name): (i64, String) = transaction
            .query_row(
                "SELECT id, name FROM soundboards WHERE user_id = ?1 AND slug = ?2",
                params![self.user.0, slug],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("soundboard `{slug}`")))?;
        let files: Vec<String> = transaction
            .prepare("SELECT file FROM soundboard_items WHERE board_id = ?1 AND file IS NOT NULL")?
            .query_map(params![id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        transaction.execute("DELETE FROM soundboards WHERE id = ?1", params![id])?;
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "soundboard.delete",
            &name,
        )?;
        transaction.commit()?;
        Ok(files)
    }

    /// Add an item to a board. Returns its ID.
    pub fn add_sound_item(&self, board: &str, item: &NewItem, actor: &str) -> Result<String> {
        let name = clean_label(&item.name)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let board_id: i64 = transaction
            .query_row(
                "SELECT id FROM soundboards WHERE user_id = ?1 AND slug = ?2",
                params![self.user.0, board],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("soundboard `{board}`")))?;
        let slug = match &item.slug {
            Some(slug) => {
                check_item_slug(slug)?;
                slug.clone()
            }
            None => {
                let base = match slug_from(&name) {
                    slug if slug == "workspace" => "sound".to_owned(),
                    slug => slug,
                };
                let taken = |slug: &str| -> rusqlite::Result<bool> {
                    transaction.query_row(
                        "SELECT EXISTS (SELECT 1 FROM soundboard_items WHERE user_id = ?1 AND slug = ?2)",
                        params![self.user.0, slug],
                        |row| row.get(0),
                    )
                };
                let mut slug = base.clone();
                let mut number = 2;
                while taken(&slug)? {
                    slug = format!("{}-{number}", base.chars().take(28).collect::<String>());
                    number += 1;
                }
                slug
            }
        };
        insert_item(&transaction, board_id, self.user, &slug, &name, &item.kind)?;
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "soundboard.item.add",
            &format!("{board}: {slug}"),
        )?;
        transaction.commit()?;
        Ok(slug)
    }

    /// Change an item's name, and a phrase's text.
    pub fn update_sound_item(
        &self,
        slug: &str,
        name: &str,
        text: Option<&str>,
        actor: &str,
    ) -> Result<()> {
        let name = clean_label(name)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let changed = match text {
            Some(text) => transaction.execute(
                "UPDATE soundboard_items SET name = ?3, text = ?4
                 WHERE user_id = ?1 AND slug = ?2 AND kind = 'phrase'",
                params![self.user.0, slug, name, check_phrase(text)?],
            )?,
            None => transaction.execute(
                "UPDATE soundboard_items SET name = ?3 WHERE user_id = ?1 AND slug = ?2",
                params![self.user.0, slug, name],
            )?,
        };
        if changed == 0 {
            return Err(StoreError::NotFound(format!("item `{slug}`")));
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "soundboard.item.edit",
            slug,
        )?;
        transaction.commit()?;
        Ok(())
    }

    /// Remove an item. Returns its sound file, if it had one, for the
    /// caller to delete.
    pub fn remove_sound_item(&self, slug: &str, actor: &str) -> Result<Option<String>> {
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let file: Option<Option<String>> = transaction
            .query_row(
                "DELETE FROM soundboard_items WHERE user_id = ?1 AND slug = ?2 RETURNING file",
                params![self.user.0, slug],
                |row| row.get(0),
            )
            .optional()?;
        let Some(file) = file else {
            return Err(StoreError::NotFound(format!("item `{slug}`")));
        };
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "soundboard.item.remove",
            slug,
        )?;
        transaction.commit()?;
        Ok(file)
    }

    /// Replace a board's name and items at once (`agent-speak edit`).
    /// Items keep their sound files by ID; returns the files no longer used.
    pub fn replace_soundboard(
        &self,
        slug: &str,
        name: &str,
        items: &[NewItem],
        actor: &str,
    ) -> Result<Vec<String>> {
        let name = clean_label(name)?;
        let mut connection = self.store.lock();
        let transaction = connection.transaction()?;
        let board_id: i64 = transaction
            .query_row(
                "SELECT id FROM soundboards WHERE user_id = ?1 AND slug = ?2",
                params![self.user.0, slug],
                |row| row.get(0),
            )
            .optional()?
            .ok_or_else(|| StoreError::NotFound(format!("soundboard `{slug}`")))?;
        let before: Vec<Option<String>> = transaction
            .prepare("SELECT file FROM soundboard_items WHERE board_id = ?1")?
            .query_map(params![board_id], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?;
        transaction.execute(
            "UPDATE soundboards SET name = ?2 WHERE id = ?1",
            params![board_id, name],
        )?;
        transaction.execute(
            "DELETE FROM soundboard_items WHERE board_id = ?1",
            params![board_id],
        )?;
        for item in items {
            let item_slug = item
                .slug
                .clone()
                .ok_or_else(|| StoreError::Refused("every item needs an id".into()))?;
            check_item_slug(&item_slug)?;
            insert_item(
                &transaction,
                board_id,
                self.user,
                &item_slug,
                &clean_label(&item.name)?,
                &item.kind,
            )?;
        }
        append_audit(
            &transaction,
            Some(self.user),
            None,
            actor,
            "soundboard.edit",
            &name,
        )?;
        transaction.commit()?;
        let kept: Vec<&str> = items
            .iter()
            .filter_map(|item| match &item.kind {
                SoundKind::Sound { file, .. } => Some(file.as_str()),
                SoundKind::Phrase(_) => None,
            })
            .collect();
        Ok(before
            .into_iter()
            .flatten()
            .filter(|file| !kept.contains(&file.as_str()))
            .collect())
    }
}

/// A phrase: 1 to 1000 characters, no control characters.
fn check_phrase(text: &str) -> Result<&str> {
    let text = text.trim();
    if text.is_empty() || text.chars().count() > 1000 || text.chars().any(char::is_control) {
        return Err(StoreError::Refused(
            "A phrase is 1 to 1000 characters.".into(),
        ));
    }
    Ok(text)
}

fn insert_item(
    transaction: &rusqlite::Transaction<'_>,
    board_id: i64,
    user: UserId,
    slug: &str,
    name: &str,
    kind: &SoundKind,
) -> Result<()> {
    let (kind_name, text, file, duration, bytes) = match kind {
        SoundKind::Phrase(text) => ("phrase", Some(check_phrase(text)?), None, None, None),
        SoundKind::Sound {
            file,
            duration_ms,
            bytes,
        } => (
            "sound",
            None,
            Some(file.as_str()),
            Some(*duration_ms as i64),
            Some(*bytes as i64),
        ),
    };
    transaction
        .execute(
            "INSERT INTO soundboard_items
             (board_id, user_id, slug, name, kind, text, file, duration_ms, bytes, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                board_id,
                user.0,
                slug,
                name,
                kind_name,
                text,
                file,
                duration,
                bytes,
                now()
            ],
        )
        .map_err(|error| unique_violation(error, || format!("item `{slug}`")))?;
    Ok(())
}
