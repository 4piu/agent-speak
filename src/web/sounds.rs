//! The audio folder: uploaded sounds, checked by decoding
//! and stored under names the server chooses, never the uploader's.

use std::{
    fs, io,
    path::{Path, PathBuf},
    time::Duration,
};

use crate::{
    config::{AudioCueConfig, AudioCueKind},
    playback::{AudioFormat, PreparedAudio},
    store::{NewItem, SoundKind, Store, UserId},
};

/// A stored sound: its file name, length and size.
#[derive(Debug, PartialEq, Eq)]
pub struct Stored {
    pub file: String,
    pub duration_ms: u64,
    pub bytes: u64,
}

fn extension(format: AudioFormat) -> &'static str {
    match format {
        AudioFormat::Wav => "wav",
        AudioFormat::Mp3 => "mp3",
        AudioFormat::Flac => "flac",
        AudioFormat::OggVorbis => "ogg",
    }
}

/// Names this module gives files: 32 hex digits and a known extension.
/// Nothing else in the folder is ever opened or deleted by name.
pub fn is_ours(name: &str) -> bool {
    let Some((stem, extension)) = name.split_once('.') else {
        return false;
    };
    stem.len() == 32
        && stem
            .bytes()
            .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase())
        && ["wav", "mp3", "flac", "ogg"].contains(&extension)
}

/// Why a sound wasn't kept.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    /// Larger than the limit, in MB.
    TooBig(u64),
    /// Longer than the limit, in seconds.
    TooLong(u64),
    /// Not WAV, MP3, FLAC or Ogg at all.
    NotAudio,
    /// One of those, but its audio can't be decoded: damaged, or an
    /// encoding this server doesn't play.
    Undecodable,
    /// Decodes, but its length can't be read.
    NoLength,
    /// The audio folder couldn't be written.
    Storage(String),
}

impl Refused {
    /// The Sounds page's code for it.
    pub fn code(&self) -> &'static str {
        match self {
            Self::TooBig(_) => "big",
            Self::TooLong(_) => "long",
            Self::NotAudio => "format",
            Self::Undecodable => "decode",
            Self::NoLength => "length",
            Self::Storage(_) => "error",
        }
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooBig(megabytes) => write!(f, "Larger than {megabytes} MB."),
            Self::TooLong(seconds) => write!(f, "Longer than {seconds} s."),
            Self::NotAudio => f.write_str("Not a WAV, MP3, FLAC or Ogg file."),
            Self::Undecodable => f.write_str(
                "Its audio can't be decoded: the file is damaged or uses an unsupported encoding.",
            ),
            Self::NoLength => f.write_str("Its length can't be read; the file may be damaged."),
            Self::Storage(error) => write!(f, "It couldn't be saved: {error}"),
        }
    }
}

/// The MP3 data inside a WAV file whose format is MP3 (tag 0x55), as
/// some Windows sounds are; `None` for any other file.
fn mp3_in_wav(bytes: &[u8]) -> Option<&[u8]> {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut rest = &bytes[12..];
    let mut is_mp3 = false;
    while rest.len() >= 8 {
        let size = u32::from_le_bytes(rest[4..8].try_into().ok()?) as usize;
        let body = rest.get(8..)?;
        let chunk = &body[..size.min(body.len())];
        match &rest[..4] {
            b"fmt " => is_mp3 = chunk.get(..2) == Some(&[0x55, 0x00][..]),
            b"data" => return is_mp3.then_some(chunk),
            _ => {}
        }
        // Chunks are padded to an even length.
        rest = body.get(size + (size & 1)..)?;
    }
    None
}

/// Check and keep a sound: at most `maximum_bytes`, decodable as WAV, MP3,
/// FLAC or Ogg Vorbis, and at most `maximum_length` long when given. A WAV
/// holding MP3 is kept as the MP3 it holds.
pub fn store(
    folder: &Path,
    bytes: &[u8],
    maximum_bytes: u64,
    maximum_length: Option<Duration>,
) -> Result<Stored, Refused> {
    if bytes.len() as u64 > maximum_bytes {
        return Err(Refused::TooBig(maximum_bytes.div_ceil(1024 * 1024)));
    }
    let storage = |error: io::Error| Refused::Storage(error.to_string());
    // A new folder is private, like the data folder it usually sits in.
    if !folder.exists() {
        crate::engines::private_dir(folder).map_err(|error| Refused::Storage(error.to_string()))?;
    }
    let bytes = mp3_in_wav(bytes).unwrap_or(bytes);
    let id = uuid::Uuid::new_v4().simple().to_string();
    let partial = folder.join(format!(".{id}.partial"));
    fs::write(&partial, bytes).map_err(storage)?;
    let info = match PreparedAudio::open(&partial, maximum_length) {
        Ok(audio) => audio.info(),
        Err(error) => {
            let _ = fs::remove_file(&partial);
            use crate::playback::PlaybackError;
            return Err(match error {
                PlaybackError::AudioTooLong => {
                    Refused::TooLong(maximum_length.map_or(0, |limit| limit.as_secs()))
                }
                PlaybackError::DurationUnknown => Refused::NoLength,
                // A known kind of file that didn't decode.
                PlaybackError::UnsupportedAudio if crate::playback::looks_like_audio(bytes) => {
                    Refused::Undecodable
                }
                PlaybackError::UnsupportedAudio => Refused::NotAudio,
                other => Refused::Storage(other.to_string()),
            });
        }
    };
    let file = format!("{id}.{}", extension(info.format));
    fs::rename(&partial, folder.join(&file)).map_err(storage)?;
    Ok(Stored {
        file,
        duration_ms: info.duration.as_millis() as u64,
        bytes: info.byte_length,
    })
}

/// Delete sounds no item uses any more. Only names this module gave.
pub fn remove(folder: &Path, files: &[String]) {
    for file in files.iter().filter(|file| is_ours(file)) {
        if let Err(error) = fs::remove_file(folder.join(file))
            && error.kind() != io::ErrorKind::NotFound
        {
            tracing::warn!(%error, file, "an unused sound wasn't deleted");
        }
    }
}

/// The path of one of our sounds, for playing it.
pub fn path(folder: &Path, file: &str) -> Option<PathBuf> {
    is_ours(file).then(|| folder.join(file))
}

/// The profile's audio cues, moved once into an ordinary soundboard named
/// "Imported" that every workspace may play from. Sounds
/// are copied into the audio folder. Returns how many items it holds.
pub fn import_profile_cues(
    store: &Store,
    user: UserId,
    cues: &[AudioCueConfig],
    folder: &Path,
) -> Result<usize, String> {
    if cues.is_empty() {
        return Ok(0);
    }
    let scope = store.user(user);
    let board = scope
        .create_soundboard("Imported", "import")
        .map_err(|error| error.to_string())?;
    let mut added = 0;
    for cue in cues {
        let kind = match cue.kind {
            AudioCueKind::Speech => match &cue.text {
                Some(text) => SoundKind::Phrase(text.clone()),
                None => continue,
            },
            AudioCueKind::AudioFile => {
                let Some(source) = &cue.source else { continue };
                let bytes = match fs::read(source) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        tracing::warn!(%error, cue = cue.id, "an audio cue wasn't imported");
                        continue;
                    }
                };
                match store_sound(folder, &bytes) {
                    Ok(stored) => SoundKind::Sound {
                        file: stored.file,
                        duration_ms: stored.duration_ms,
                        bytes: stored.bytes,
                    },
                    Err(error) => {
                        tracing::warn!(error, cue = cue.id, "an audio cue wasn't imported");
                        continue;
                    }
                }
            }
        };
        let name: String = if cue.description.trim().is_empty() {
            cue.id.clone()
        } else {
            cue.description.trim().chars().take(64).collect()
        };
        let item = NewItem {
            slug: crate::store::valid_slug(&cue.id).then(|| cue.id.clone()),
            name,
            kind,
        };
        match scope.add_sound_item(&board, &item, "import") {
            Ok(_) => added += 1,
            Err(error) => tracing::warn!(%error, cue = cue.id, "an audio cue wasn't imported"),
        }
    }
    // Every workspace keeps playing what its agents could before.
    for workspace in scope.workspaces().map_err(|error| error.to_string())? {
        let mut policy = store
            .workspace_policy(workspace.id)
            .map_err(|error| error.to_string())?;
        policy.boards.push(board.clone());
        scope
            .workspace(&workspace.slug)
            .and_then(|inside| inside.set_policy(&policy, "import"))
            .map_err(|error| error.to_string())?;
    }
    Ok(added)
}

/// An imported cue: no upload limits, it was approved in the profile.
fn store_sound(folder: &Path, bytes: &[u8]) -> Result<Stored, String> {
    store(folder, bytes, u64::MAX, None).map_err(|refused| refused.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(seconds: u32) -> Vec<u8> {
        let rate = 8000_u32;
        let samples = rate * seconds;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"RIFF");
        bytes.extend_from_slice(&(36 + samples * 2).to_le_bytes());
        bytes.extend_from_slice(b"WAVEfmt ");
        bytes.extend_from_slice(&16_u32.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&1_u16.to_le_bytes());
        bytes.extend_from_slice(&rate.to_le_bytes());
        bytes.extend_from_slice(&(rate * 2).to_le_bytes());
        bytes.extend_from_slice(&2_u16.to_le_bytes());
        bytes.extend_from_slice(&16_u16.to_le_bytes());
        bytes.extend_from_slice(b"data");
        bytes.extend_from_slice(&(samples * 2).to_le_bytes());
        bytes.resize(bytes.len() + (samples * 2) as usize, 0);
        bytes
    }

    /// The profile's audio cues become an ordinary board, "Imported", that
    /// every workspace plays from, so agents keep what they had.
    #[test]
    fn profile_cues_become_an_ordinary_board() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(&directory.path().join("server")).unwrap();
        let owner = store.ensure_owner().unwrap();
        let source = directory.path().join("ding.wav");
        fs::write(&source, wav(1)).unwrap();
        let cues = [
            AudioCueConfig {
                id: "done".into(),
                kind: AudioCueKind::Speech,
                source: None,
                text: Some("All done.".into()),
                description: "When a task is done".into(),
                default_gain: 0.5,
            },
            AudioCueConfig {
                id: "ding".into(),
                kind: AudioCueKind::AudioFile,
                source: Some(source),
                text: None,
                description: String::new(),
                default_gain: 0.5,
            },
        ];
        let folder = directory.path().join("audio");
        assert_eq!(
            import_profile_cues(&store, owner.id, &cues, &folder).unwrap(),
            2
        );
        let board = store.user(owner.id).soundboard("imported").unwrap();
        assert_eq!(board.name, "Imported");
        let ids: Vec<&str> = board.items.iter().map(|item| item.slug.as_str()).collect();
        assert_eq!(ids, ["done", "ding"]);
        assert_eq!(board.items[0].name, "When a task is done");
        assert_eq!(board.used_by, ["Default"]);
        // The sound is a copy in the audio folder.
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
    }

    /// Uploads: decoded and checked against the server's
    /// limits, and kept under a name the server chose.
    #[test]
    fn an_upload_is_checked_and_named_by_the_server() {
        let folder = tempfile::tempdir().unwrap();
        let stored = store(
            folder.path(),
            &wav(1),
            1 << 20,
            Some(Duration::from_secs(2)),
        )
        .unwrap();
        assert!(is_ours(&stored.file), "{}", stored.file);
        assert!(stored.file.ends_with(".wav"));
        assert_eq!(stored.duration_ms, 1000);
        assert!(folder.path().join(&stored.file).is_file());

        let too_long = store(
            folder.path(),
            &wav(3),
            1 << 20,
            Some(Duration::from_secs(2)),
        );
        assert_eq!(too_long.unwrap_err(), Refused::TooLong(2));
        let too_big = store(folder.path(), &wav(1), 1000, None);
        assert_eq!(too_big.unwrap_err(), Refused::TooBig(1));
        // Each refusal says why: not a sound file at all, or one whose
        // audio can't be decoded.
        assert_eq!(
            store(folder.path(), b"#!/bin/sh\nrm -rf /\n", 1 << 20, None).unwrap_err(),
            Refused::NotAudio
        );
        let mut damaged = wav(1);
        damaged[20] = 0x31; // an encoding no decoder here knows
        assert_eq!(
            store(folder.path(), &damaged, 1 << 20, None).unwrap_err(),
            Refused::Undecodable
        );
        // Refused uploads leave nothing behind.
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);

        // Only names the server gave are ever deleted.
        fs::write(folder.path().join("notes.txt"), "keep").unwrap();
        remove(
            folder.path(),
            &["notes.txt".to_owned(), "../x.wav".to_owned(), stored.file],
        );
        assert_eq!(fs::read_dir(folder.path()).unwrap().count(), 1);
    }

    /// Older Windows sounds are often ADPCM-compressed WAV; they upload
    /// like any other WAV.
    #[test]
    fn an_adpcm_wav_is_accepted() {
        let folder = tempfile::tempdir().unwrap();
        let stored = store(
            folder.path(),
            include_bytes!("../../tests/fixtures/tone-adpcm.wav"),
            1 << 20,
            None,
        )
        .unwrap();
        assert!(stored.file.ends_with(".wav"));
        assert!((450..=550).contains(&stored.duration_ms), "{stored:?}");
    }

    /// Many Windows sounds are MP3 inside a WAV file; the MP3 is kept.
    #[test]
    fn mp3_inside_a_wav_is_kept_as_mp3() {
        let folder = tempfile::tempdir().unwrap();
        let stored = store(
            folder.path(),
            include_bytes!("../../tests/fixtures/tone-mp3-in.wav"),
            1 << 20,
            None,
        )
        .unwrap();
        assert!(stored.file.ends_with(".mp3"), "{stored:?}");
        assert!((400..=650).contains(&stored.duration_ms), "{stored:?}");
        // A plain WAV is left as it is.
        assert!(mp3_in_wav(&wav(1)).is_none());
    }
}
