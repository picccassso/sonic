use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::Path,
};

use crate::errors::TranscodeError;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputFormat {
    Mp3,
    Wav,
    Flac,
    M4a,
    Aac,
    Ogg,
    Opus,
    Aiff,
}

pub fn detect_format_from_path(path: &Path) -> Result<InputFormat, TranscodeError> {
    let mut file = File::open(path).map_err(|err| {
        TranscodeError::Decode(format!(
            "failed to open input file '{}': {err}",
            path.display()
        ))
    })?;
    let mut header = [0u8; 64];
    let n = file.read(&mut header).map_err(|err| {
        TranscodeError::Decode(format!(
            "failed to read input header '{}': {err}",
            path.display()
        ))
    })?;
    let slice = &header[..n];

    if let Some(tag_len) = id3v2_len(slice) {
        if file.seek(SeekFrom::Start(tag_len as u64)).is_ok() {
            let mut sync = [0u8; 2];
            if file.read_exact(&mut sync).is_ok() && looks_like_adts_sync(&sync) {
                return Ok(InputFormat::Aac);
            }
        }
        return Ok(InputFormat::Mp3);
    }

    detect_format(slice)
}

pub fn detect_format(input: &[u8]) -> Result<InputFormat, TranscodeError> {
    if input.is_empty() {
        return Err(TranscodeError::EmptyBody);
    }

    if looks_like_wav(input) {
        return Ok(InputFormat::Wav);
    }

    if looks_like_aiff(input) {
        return Ok(InputFormat::Aiff);
    }

    if input.starts_with(b"fLaC") {
        return Ok(InputFormat::Flac);
    }

    if looks_like_isomp4(input) {
        return Ok(InputFormat::M4a);
    }

    if input.starts_with(b"OggS") {
        return Ok(if looks_like_ogg_opus(input) {
            InputFormat::Opus
        } else {
            InputFormat::Ogg
        });
    }

    if input.starts_with(b"ID3") {
        if let Some(tag_len) = id3v2_len(input) {
            if input.get(tag_len..tag_len + 2).is_some_and(looks_like_adts_sync) {
                return Ok(InputFormat::Aac);
            }
        }
        return Ok(InputFormat::Mp3);
    }

    if looks_like_adts_sync(input) {
        return Ok(InputFormat::Aac);
    }

    if looks_like_mp3_frame_sync(input) {
        return Ok(InputFormat::Mp3);
    }

    Err(TranscodeError::UnsupportedFormat)
}

fn id3v2_len(input: &[u8]) -> Option<usize> {
    if input.len() < 10 || !input.starts_with(b"ID3") {
        return None;
    }
    let size = (usize::from(input[6] & 0x7F) << 21)
        | (usize::from(input[7] & 0x7F) << 14)
        | (usize::from(input[8] & 0x7F) << 7)
        | usize::from(input[9] & 0x7F);
    Some(10 + size)
}

fn looks_like_adts_sync(input: &[u8]) -> bool {
    input
        .get(0..2)
        .map(|h| h[0] == 0xFF && (h[1] & 0xF6) == 0xF0)
        .unwrap_or(false)
}

fn looks_like_mp3_frame_sync(input: &[u8]) -> bool {
    input
        .get(0..2)
        .map(|h| h[0] == 0xFF && (h[1] & 0xE0) == 0xE0)
        .unwrap_or(false)
}

fn looks_like_wav(input: &[u8]) -> bool {
    input.len() >= 12 && &input[0..4] == b"RIFF" && &input[8..12] == b"WAVE"
}

fn looks_like_aiff(input: &[u8]) -> bool {
    input.len() >= 12
        && &input[0..4] == b"FORM"
        && (&input[8..12] == b"AIFF" || &input[8..12] == b"AIFC")
}

fn looks_like_isomp4(input: &[u8]) -> bool {
    input.len() >= 12 && &input[4..8] == b"ftyp"
}

fn looks_like_ogg_opus(input: &[u8]) -> bool {
    if input.len() < 28 {
        return false;
    }
    let segments = usize::from(input[26]);
    let payload_start = 27 + segments;
    input
        .get(payload_start..payload_start + 8)
        .map(|magic| magic == b"OpusHead")
        .unwrap_or(false)
}
