//! `agent-speak config` and `agent-speak edit`: the server's
//! settings and each workspace, soundboard and device, edited from the
//! command line through the store, as the web UI does. A running server
//! notices and applies the change.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

use clap::ValueEnum;
use serde::Deserialize;

use crate::{
    store::{DevicePlayback, NewItem, SoundKind, Store, StoreError, UserId, WorkspacePolicy},
    web::{
        settings::{WebSettings, is_secret, parse_value},
        sounds,
    },
};

/// Who the activity log says made a change.
const ACTOR: &str = "cli";
/// How a secret is shown; left so, it's kept.
const SAVED: &str = "<saved>";

/// What `edit` opens.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum Kind {
    /// A workspace, by ID: its name, speech control and volume.
    Workspace,
    /// A soundboard, by ID: its name and items.
    Soundboard,
    /// A device, by ID: its tags and playback.
    Device,
    /// The server settings (no ID).
    Server,
}

fn owner(store: &Store) -> Result<UserId, String> {
    Ok(store.ensure_owner().map_err(|error| error.to_string())?.id)
}

fn text(error: StoreError) -> String {
    error.to_string()
}

// ── config get / set / unset / list ────────────────────────────────────

/// `config list`: every saved server setting; secrets as `<saved>`.
pub fn config_list(store: &Store) -> Result<String, String> {
    let keys = store.settings().map_err(text)?;
    if keys.is_empty() {
        return Ok("no server settings saved; the defaults apply\n".into());
    }
    let mut out = String::new();
    for (key, value) in keys {
        let shown = if is_secret(&key) {
            format!("\"{SAVED}\"")
        } else {
            value
        };
        let _ = writeln!(out, "{key} = {shown}");
    }
    Ok(out)
}

/// `config get KEY`: one setting's value. A secret is never printed.
pub fn config_get(store: &Store, key: &str) -> Result<String, String> {
    let keys = store.settings().map_err(text)?;
    match keys.get(key) {
        Some(_) if is_secret(key) => Ok(format!("\"{SAVED}\"\n")),
        Some(value) => Ok(format!("{value}\n")),
        None => {
            check_key(key)?;
            Ok("(not set: the default applies)\n".into())
        }
    }
}

/// `config set KEY VALUE`: VALUE is TOML (`30`, `true`, `"info"`); a bare
/// word is taken as text. Checked as the web UI checks it.
pub fn config_set(store: &Store, key: &str, value: &str) -> Result<String, String> {
    let value = match parse_value(value) {
        Ok(parsed) => parsed.to_string(),
        Err(_) => toml::Value::String(value.to_owned()).to_string(),
    };
    let mut keys = store.settings().map_err(text)?;
    keys.insert(key.to_owned(), value);
    WebSettings::from_keys(&keys)?;
    store.replace_settings(&keys, ACTOR).map_err(text)?;
    Ok(format!("set {key}\n"))
}

/// `config unset KEY`: back to the default.
pub fn config_unset(store: &Store, key: &str) -> Result<String, String> {
    let mut keys = store.settings().map_err(text)?;
    if keys.remove(key).is_none() {
        check_key(key)?;
        return Ok(format!("{key} was not set\n"));
    }
    store.replace_settings(&keys, ACTOR).map_err(text)?;
    Ok(format!("unset {key}\n"))
}

/// A key that names no setting is an error, not silently "not set".
fn check_key(key: &str) -> Result<(), String> {
    let probe = BTreeMap::from([(key.to_owned(), "0".to_owned())]);
    match WebSettings::from_keys(&probe) {
        Err(error) if error.contains("unknown field") => Err(format!("no setting `{key}`")),
        _ => Ok(()),
    }
}

// ── edit: one TOML form per thing ──────────────────────────────────────

/// The form's head: what it is and how to apply it.
fn header(title: &str) -> String {
    format!("# {title}\n# Save and close to apply. Empty the file to cancel.\n\n")
}

fn quoted(text: &str) -> String {
    toml::Value::String(text.to_owned()).to_string()
}

fn percent(gain: f64) -> u32 {
    (gain * 100.0).round().clamp(0.0, 100.0) as u32
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkspaceForm {
    name: String,
    #[serde(default)]
    default_order: Vec<crate::devices::Selector>,
    speech: SpeechForm,
    volume: VolumeForm,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeechForm {
    allow_any_text: bool,
    longest_text: Option<u32>,
    allow_soundboards: bool,
    #[serde(default)]
    soundboards: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VolumeForm {
    default: Option<u32>,
    range: Option<[u32; 2]>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BoardForm {
    name: String,
    #[serde(default)]
    items: Vec<ItemForm>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ItemForm {
    id: String,
    name: String,
    phrase: Option<String>,
    /// `"<saved>"`: keep this item's sound.
    sound: Option<String>,
    /// A local file to check and copy in.
    file: Option<PathBuf>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DeviceForm {
    #[serde(default)]
    tags: Vec<String>,
    playback: PlaybackForm,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlaybackForm {
    master_volume: u32,
    queue: Option<u32>,
    sounds_at_once: Option<u32>,
}

/// A thing as its form shows it now.
pub fn render(store: &Store, kind: Kind, id: &str) -> Result<String, String> {
    let user = owner(store)?;
    let scope = store.user(user);
    match kind {
        Kind::Workspace => {
            let info = scope.workspace(id).map_err(text)?.info().map_err(text)?;
            let policy = store.workspace_policy(info.id).map_err(text)?;
            let mut out = header(&format!("Workspace `{}`.", info.slug));
            let _ = writeln!(out, "name = {}", quoted(&info.name));
            let order: Vec<String> = policy
                .default_order
                .iter()
                .map(|entry| match entry {
                    crate::devices::Selector::Device(name) => {
                        format!("{{ device = {} }}", quoted(name))
                    }
                    crate::devices::Selector::Tag(tag) => format!("{{ tag = {} }}", quoted(tag)),
                })
                .collect();
            let _ = writeln!(
                out,
                "# Where agents play when they name no device or tag: the first that can play."
            );
            let _ = writeln!(out, "default_order = [{}]", order.join(", "));
            let _ = writeln!(out, "\n[speech]");
            let _ = writeln!(out, "allow_any_text = {}", policy.allow_text);
            match policy.maximum_characters {
                Some(limit) => {
                    let _ = writeln!(out, "longest_text = {limit}  # characters");
                }
                None => {
                    let _ = writeln!(
                        out,
                        "# longest_text = 300  # characters; unset: the server's"
                    );
                }
            }
            let _ = writeln!(out, "allow_soundboards = {}", policy.allow_boards);
            let boards: Vec<String> = policy.boards.iter().map(|slug| quoted(slug)).collect();
            let _ = writeln!(out, "soundboards = [{}]", boards.join(", "));
            let _ = writeln!(out, "\n[volume]  # percent");
            match policy.default_gain {
                Some(gain) => {
                    let _ = writeln!(out, "default = {}", percent(gain));
                }
                None => {
                    let _ = writeln!(out, "# default = 40  # unset: the server's");
                }
            }
            match (policy.minimum_gain, policy.maximum_gain) {
                (None, None) => {
                    let _ = writeln!(out, "# range = [0, 100]  # unset: the server's");
                }
                (low, high) => {
                    let _ = writeln!(
                        out,
                        "range = [{}, {}]",
                        percent(low.unwrap_or(0.0)),
                        percent(high.unwrap_or(1.0))
                    );
                }
            }
            Ok(out)
        }
        Kind::Soundboard => {
            let board = scope.soundboard(id).map_err(text)?;
            let mut out = header(&format!(
                "Soundboard `{}`. Remove an item's block to remove it. A new sound: file = \"path\".",
                board.slug
            ));
            let _ = writeln!(out, "name = {}", quoted(&board.name));
            for item in &board.items {
                let _ = writeln!(out, "\n[[items]]");
                let _ = writeln!(out, "id = {}", quoted(&item.slug));
                let _ = writeln!(out, "name = {}", quoted(&item.name));
                match &item.kind {
                    SoundKind::Phrase(text) => {
                        let _ = writeln!(out, "phrase = {}", quoted(text));
                    }
                    SoundKind::Sound {
                        duration_ms, bytes, ..
                    } => {
                        let seconds = duration_ms.div_ceil(1000);
                        let _ = writeln!(
                            out,
                            "sound = {}  # {}:{:02}, {} KB",
                            quoted(SAVED),
                            seconds / 60,
                            seconds % 60,
                            bytes.div_ceil(1024)
                        );
                    }
                }
            }
            Ok(out)
        }
        Kind::Device => {
            let device = scope
                .devices()
                .map_err(text)?
                .into_iter()
                .find(|device| device.name == id)
                .ok_or_else(|| format!("no saved device `{id}`"))?;
            let playback = store
                .device_playbacks()
                .map_err(text)?
                .remove(id)
                .unwrap_or_default();
            let mut out = header(&format!(
                "Device `{}`{}.",
                device.name,
                device
                    .label
                    .as_deref()
                    .map(|label| format!(" ({label})"))
                    .unwrap_or_default()
            ));
            let tags: Vec<String> = device.tags.iter().map(|tag| quoted(tag)).collect();
            let _ = writeln!(out, "tags = [{}]", tags.join(", "));
            let _ = writeln!(out, "\n[playback]");
            let _ = writeln!(
                out,
                "master_volume = {}  # percent",
                percent(playback.master_volume)
            );
            match playback.queue_items {
                Some(items) => {
                    let _ = writeln!(out, "queue = {items}  # items");
                }
                None => {
                    let _ = writeln!(out, "# queue = 16  # items; unset: the server's");
                }
            }
            match playback.mix_streams {
                Some(streams) => {
                    let _ = writeln!(out, "sounds_at_once = {streams}");
                }
                None => {
                    let _ = writeln!(out, "# sounds_at_once = 2  # unset: the server's");
                }
            }
            Ok(out)
        }
        Kind::Server => {
            let settings = WebSettings::from_keys(&store.settings().map_err(text)?)?;
            let mut keys = settings.to_keys();
            for (key, value) in &mut keys {
                if is_secret(key) {
                    *value = quoted(SAVED);
                }
            }
            let mut table = toml::Table::new();
            for (key, value) in keys {
                let mut level = &mut table;
                let mut parts = key.split('.').peekable();
                while let Some(part) = parts.next() {
                    if parts.peek().is_none() {
                        level.insert(part.to_owned(), parse_value(&value)?);
                    } else {
                        level = level
                            .entry(part.to_owned())
                            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
                            .as_table_mut()
                            .ok_or("not a section")?;
                    }
                }
            }
            let mut out =
                header("Server settings. Secrets show as \"<saved>\"; left so, they're kept.");
            out.push_str(
                "# [server] longest_sound_seconds, upload_seconds, upload_megabytes, log_level\n\
                 # [devices] this_computer, browsers\n\
                 # [engines.openai] base_url, model, api_key; [engines.pocket-tts] hf_token\n\n",
            );
            out.push_str(&toml::to_string(&table).map_err(|error| error.to_string())?);
            Ok(out)
        }
    }
}

/// Apply an edited form. Checked whole first; nothing changes on error.
pub fn apply(
    store: &Store,
    kind: Kind,
    id: &str,
    edited: &str,
    audio_dir: &Path,
) -> Result<String, String> {
    let user = owner(store)?;
    let scope = store.user(user);
    let parse_error = |error: toml::de::Error| error.message().to_owned();
    match kind {
        Kind::Workspace => {
            let form: WorkspaceForm = toml::from_str(edited).map_err(parse_error)?;
            let workspace = scope.workspace(id).map_err(text)?;
            let info = workspace.info().map_err(text)?;
            let gain = |volume: u32| -> Result<f64, String> {
                if volume > 100 {
                    return Err("volumes are 0 to 100".into());
                }
                Ok(f64::from(volume) / 100.0)
            };
            let (minimum_gain, maximum_gain) = match form.volume.range {
                Some([low, high]) => (Some(gain(low)?), Some(gain(high)?)),
                None => (None, None),
            };
            if form.speech.longest_text == Some(0)
                || form
                    .speech
                    .longest_text
                    .is_some_and(|limit| limit > crate::mcp::WORKSPACE_TEXT_CEILING)
            {
                return Err(format!(
                    "longest_text is 1 to {}",
                    crate::mcp::WORKSPACE_TEXT_CEILING
                ));
            }
            let policy = WorkspacePolicy {
                allow_text: form.speech.allow_any_text,
                allow_boards: form.speech.allow_soundboards,
                maximum_characters: form.speech.longest_text,
                default_gain: form.volume.default.map(gain).transpose()?,
                minimum_gain,
                maximum_gain,
                boards: form.speech.soundboards,
                default_order: Vec::new(),
            };
            policy.check()?;
            crate::store::check_default_order(&form.default_order)?;
            let known: Vec<String> = scope
                .soundboards()
                .map_err(text)?
                .into_iter()
                .map(|board| board.slug)
                .collect();
            if let Some(unknown) = policy.boards.iter().find(|slug| !known.contains(slug)) {
                return Err(format!("no soundboard `{unknown}`"));
            }
            if form.name.trim() != info.name {
                workspace.rename(&form.name, ACTOR).map_err(text)?;
            }
            workspace.set_policy(&policy, ACTOR).map_err(text)?;
            if form.default_order != store.workspace_policy(info.id).map_err(text)?.default_order {
                workspace
                    .set_default_order(&form.default_order, ACTOR)
                    .map_err(text)?;
            }
            Ok(format!("saved workspace `{}`\n", info.slug))
        }
        Kind::Soundboard => {
            let form: BoardForm = toml::from_str(edited).map_err(parse_error)?;
            let board = scope.soundboard(id).map_err(text)?;
            let server = crate::web::settings::server();
            let mut items = Vec::new();
            let mut copied = Vec::new();
            let mut ids = Vec::new();
            let result = (|| -> Result<(), String> {
                for item in &form.items {
                    if ids.contains(&item.id) {
                        return Err(format!("two items have the ID `{}`", item.id));
                    }
                    ids.push(item.id.clone());
                    let kind = match (&item.phrase, &item.sound, &item.file) {
                        (Some(phrase), None, None) => SoundKind::Phrase(phrase.clone()),
                        (None, Some(saved), None) if saved == SAVED => board
                            .items
                            .iter()
                            .find(|old| old.slug == item.id)
                            .and_then(|old| match &old.kind {
                                SoundKind::Sound { .. } => Some(old.kind.clone()),
                                SoundKind::Phrase(_) => None,
                            })
                            .ok_or_else(|| {
                                format!(
                                    "`{}`: no saved sound with this ID; use file = \"path\"",
                                    item.id
                                )
                            })?,
                        (None, None, Some(path)) => {
                            let bytes = fs::read(path)
                                .map_err(|error| format!("{}: {error}", path.display()))?;
                            let stored = sounds::store(
                                audio_dir,
                                &bytes,
                                server.upload_bytes(),
                                Some(Duration::from_secs(server.upload_seconds())),
                            )
                            .map_err(|error| format!("{}: {error}", path.display()))?;
                            copied.push(stored.file.clone());
                            SoundKind::Sound {
                                file: stored.file,
                                duration_ms: stored.duration_ms,
                                bytes: stored.bytes,
                            }
                        }
                        _ => {
                            return Err(format!(
                                "`{}`: give one of phrase, sound or file",
                                item.id
                            ));
                        }
                    };
                    items.push(NewItem {
                        slug: Some(item.id.clone()),
                        name: item.name.clone(),
                        kind,
                    });
                }
                Ok(())
            })();
            let replaced = result.and_then(|()| {
                scope
                    .replace_soundboard(&board.slug, &form.name, &items, ACTOR)
                    .map_err(text)
            });
            match replaced {
                Ok(unused) => {
                    sounds::remove(audio_dir, &unused);
                    Ok(format!("saved soundboard `{}`\n", board.slug))
                }
                Err(error) => {
                    sounds::remove(audio_dir, &copied);
                    Err(error)
                }
            }
        }
        Kind::Device => {
            let form: DeviceForm = toml::from_str(edited).map_err(parse_error)?;
            let playback = DevicePlayback {
                master_volume: f64::from(form.playback.master_volume) / 100.0,
                queue_items: form.playback.queue,
                mix_streams: form.playback.sounds_at_once,
            };
            playback.check()?;
            let tags: Vec<String> = form
                .tags
                .iter()
                .map(|tag| tag.trim().to_lowercase())
                .collect();
            if let Some(bad) = tags.iter().find(|tag| {
                tag.is_empty()
                    || tag.len() > 32
                    || !tag.bytes().all(|byte| {
                        byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-'
                    })
            }) {
                return Err(format!(
                    "tag `{bad}`: lowercase letters, digits and hyphens"
                ));
            }
            let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
            scope.set_device_tags(id, &tags).map_err(text)?;
            scope
                .set_device_playback(id, &playback, ACTOR)
                .map_err(text)?;
            Ok(format!("saved device `{id}`\n"))
        }
        Kind::Server => {
            let mut edited: WebSettings = toml::from_str(edited).map_err(parse_error)?;
            let current = WebSettings::from_keys(&store.settings().map_err(text)?)?;
            // "<saved>" keeps the saved secret.
            if let (Some(new), Some(old)) = (&mut edited.engines.openai, &current.engines.openai)
                && new.api_key.as_deref() == Some(SAVED)
            {
                new.api_key = old.api_key.clone();
            }
            if let (Some(new), Some(old)) = (&mut edited.engines.pocket, &current.engines.pocket)
                && new.hf_token == SAVED
            {
                new.hf_token = old.hf_token.clone();
            }
            let keys = edited.to_keys();
            if keys.values().any(|value| value.contains(SAVED)) {
                return Err("a secret says \"<saved>\" but none is saved".into());
            }
            WebSettings::from_keys(&keys)?;
            store.replace_settings(&keys, ACTOR).map_err(text)?;
            Ok("saved the server settings\n".into())
        }
    }
}

/// The editor to open: `$VISUAL`, `$EDITOR`, else Notepad on Windows and
/// vi elsewhere.
fn editor() -> Vec<String> {
    let chosen = std::env::var("VISUAL")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| {
            std::env::var("EDITOR")
                .ok()
                .filter(|value| !value.trim().is_empty())
        })
        .unwrap_or_else(|| {
            if cfg!(windows) {
                "notepad".into()
            } else {
                "vi".into()
            }
        });
    chosen.split_whitespace().map(str::to_owned).collect()
}

/// A private temporary folder for the form, removed when dropped.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn temporary(kind: Kind, id: &str) -> Result<(Scratch, PathBuf), String> {
    let folder = std::env::temp_dir().join(format!(
        "agent-speak-edit-{}",
        uuid::Uuid::new_v4().simple()
    ));
    crate::engines::private_dir(&folder).map_err(|error| error.to_string())?;
    let safe: String = id
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = format!(
        "{}{}{safe}.toml",
        format!("{kind:?}").to_lowercase(),
        if safe.is_empty() { "" } else { "-" }
    );
    let path = folder.join(name);
    Ok((Scratch(folder), path))
}

/// `agent-speak edit KIND ID`: open the form, apply it on save and close,
/// as `crontab -e` does.
pub fn edit(store: &Store, kind: Kind, id: &str, audio_dir: &Path) -> Result<String, String> {
    let mut shown = render(store, kind, id)?;
    let (_folder, path) = temporary(kind, id)?;
    let mut opened = shown.clone();
    loop {
        write_private(&path, &opened)?;
        let command = editor();
        let status = Command::new(&command[0])
            .args(&command[1..])
            .arg(&path)
            .status()
            .map_err(|error| format!("couldn't start the editor `{}`: {error}", command[0]))?;
        if !status.success() {
            return Ok("the editor quit with an error; nothing changed\n".into());
        }
        let edited = fs::read_to_string(&path).map_err(|error| error.to_string())?;
        if edited.trim().is_empty() {
            return Ok("cancelled; nothing changed\n".into());
        }
        if edited == opened {
            return Ok("no changes\n".into());
        }
        // Changed meanwhile (web, another command): reopen on the current.
        let now = render(store, kind, id)?;
        if now != shown {
            opened = format!(
                "# It changed while you were editing; this is the current version.\n# Your edit was not applied.\n{now}"
            );
            shown = now;
            continue;
        }
        let body: String = edited
            .lines()
            .filter(|line| !line.starts_with("# error: "))
            .map(|line| format!("{line}\n"))
            .collect();
        match apply(store, kind, id, &body, audio_dir) {
            Ok(message) => return Ok(message),
            Err(error) => {
                let notes: String = error
                    .lines()
                    .map(|line| format!("# error: {line}\n"))
                    .collect();
                opened = format!("{notes}{body}");
            }
        }
    }
}

fn write_private(path: &Path, text: &str) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::{io::Write, os::unix::fs::OpenOptionsExt};
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)
            .map_err(|error| error.to_string())?;
        file.write_all(text.as_bytes())
            .map_err(|error| error.to_string())
    }
    #[cfg(not(unix))]
    {
        fs::write(path, text).map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opened() -> (tempfile::TempDir, Store) {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("server")).unwrap();
        store.ensure_owner().unwrap();
        (directory, store)
    }

    /// `config set` takes TOML or a bare word, checks it as the web UI
    /// does, and never prints a secret.
    #[test]
    fn config_set_checks_and_never_prints_secrets() {
        let (_directory, store) = opened();
        config_set(&store, "server.longest_sound_seconds", "30").unwrap();
        config_set(&store, "server.log_level", "info").unwrap();
        assert_eq!(
            config_get(&store, "server.log_level").unwrap(),
            "\"info\"\n"
        );
        assert!(config_set(&store, "server.longest_sound_seconds", "99999").is_err());
        assert!(config_set(&store, "server.longest_sound", "3").is_err());
        assert!(config_get(&store, "server.nothing").is_err());
        config_set(&store, "engines.pocket-tts.hf_token", "hf_secret").unwrap();
        assert_eq!(
            config_get(&store, "engines.pocket-tts.hf_token").unwrap(),
            "\"<saved>\"\n"
        );
        assert!(!config_list(&store).unwrap().contains("hf_secret"));
        config_unset(&store, "server.longest_sound_seconds").unwrap();
        assert!(
            config_get(&store, "server.longest_sound_seconds")
                .unwrap()
                .contains("not set")
        );
    }

    /// A workspace's form round-trips, and an edit is checked whole: a bad
    /// value changes nothing.
    #[test]
    fn a_workspace_form_round_trips_and_is_checked() {
        let (directory, store) = opened();
        let audio = directory.path().join("audio");
        let form = render(&store, Kind::Workspace, "default").unwrap();
        assert_eq!(
            apply(&store, Kind::Workspace, "default", &form, &audio).unwrap(),
            "saved workspace `default`\n"
        );
        let edited = form
            .replace("allow_any_text = true", "allow_any_text = false")
            .replace("# range = [0, 100]", "range = [10, 60]");
        apply(&store, Kind::Workspace, "default", &edited, &audio).unwrap();
        let shown = render(&store, Kind::Workspace, "default").unwrap();
        assert!(shown.contains("allow_any_text = false"), "{shown}");
        assert!(shown.contains("range = [10, 60]"), "{shown}");
        let bad = shown.replace("range = [10, 60]", "range = [70, 20]");
        assert!(apply(&store, Kind::Workspace, "default", &bad, &audio).is_err());
        let unknown = shown.replace("soundboards = []", "soundboards = [\"nope\"]");
        assert_eq!(
            apply(&store, Kind::Workspace, "default", &unknown, &audio).unwrap_err(),
            "no soundboard `nope`"
        );
        assert_eq!(render(&store, Kind::Workspace, "default").unwrap(), shown);

        // The default order, in order; a bad entry changes nothing.
        let ordered = shown.replace(
            "default_order = []",
            "default_order = [{ device = \"phone\" }, { tag = \"office\" }]",
        );
        apply(&store, Kind::Workspace, "default", &ordered, &audio).unwrap();
        let shown = render(&store, Kind::Workspace, "default").unwrap();
        assert!(
            shown.contains("default_order = [{ device = \"phone\" }, { tag = \"office\" }]"),
            "{shown}"
        );
        let bad = shown
            .replace("allow_any_text = false", "allow_any_text = true")
            .replace("{ tag = \"office\" }", "{ tag = \"not a tag\" }");
        assert!(apply(&store, Kind::Workspace, "default", &bad, &audio).is_err());
        assert_eq!(render(&store, Kind::Workspace, "default").unwrap(), shown);
    }

    /// A soundboard's form: phrases by text, saved sounds kept by ID,
    /// removed blocks removed with their files.
    #[test]
    fn a_soundboard_form_keeps_sounds_and_removes_blocks() {
        let (directory, store) = opened();
        let audio = directory.path().join("audio");
        let user = store.ensure_owner().unwrap().id;
        let scope = store.user(user);
        let board = scope.create_soundboard("Alerts", "test").unwrap();
        let wav = directory.path().join("ding.wav");
        let mut bytes = b"RIFF".to_vec();
        let samples = 8000_u32;
        bytes.extend_from_slice(&(36 + samples * 2).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&[16, 0, 0, 0, 1, 0, 1, 0]);
        bytes.extend_from_slice(&8000_u32.to_le_bytes());
        bytes.extend_from_slice(&16000_u32.to_le_bytes());
        bytes.extend_from_slice(&[2, 0, 16, 0]);
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(samples * 2).to_le_bytes());
        bytes.resize(bytes.len() + (samples * 2) as usize, 0);
        fs::write(&wav, &bytes).unwrap();

        let form = format!(
            "name = \"Alerts\"\n[[items]]\nid = \"done\"\nname = \"Done\"\nphrase = \"All done.\"\n[[items]]\nid = \"ding\"\nname = \"Ding\"\nfile = {}\n",
            quoted(&wav.display().to_string())
        );
        apply(&store, Kind::Soundboard, &board, &form, &audio).unwrap();
        let shown = render(&store, Kind::Soundboard, &board).unwrap();
        assert!(shown.contains("sound = \"<saved>\""), "{shown}");
        assert_eq!(fs::read_dir(&audio).unwrap().count(), 1);
        // Saved as shown: the sound is kept.
        apply(&store, Kind::Soundboard, &board, &shown, &audio).unwrap();
        assert_eq!(fs::read_dir(&audio).unwrap().count(), 1);
        // Its block removed: the item and its file go.
        let without = shown[..shown.rfind("[[items]]").unwrap()].to_owned();
        apply(&store, Kind::Soundboard, &board, &without, &audio).unwrap();
        assert_eq!(fs::read_dir(&audio).unwrap().count(), 0);
        let board_now = scope.soundboard(&board).unwrap();
        assert_eq!(board_now.items.len(), 1);
    }
}
