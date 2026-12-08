use std::{
    fs::File,
    io::{BufReader, Cursor, Read},
    path::Path,
};

use id3::frame::{Picture, PictureType};
use opus_pure::{OggOpusReader, Trim, MAX_PACKET_SAMPLES};
use symphonia::{
    core::{
        audio::SampleBuffer,
        codecs::{DecoderOptions, CODEC_TYPE_NULL},
        errors::Error as SymphoniaError,
        formats::FormatOptions,
        io::{MediaSource, MediaSourceStream},
        meta::{MetadataOptions, MetadataRevision, StandardTagKey},
        probe::{Hint, ProbeResult},
    },
    default::{get_codecs, get_probe},
};

use crate::{
    audio::{detect::InputFormat, metadata::AudioMetadata, pcm::PcmAudio, probe::AudioInfo},
    errors::TranscodeError,
};

pub fn decode_to_pcm(input: &[u8], format: InputFormat) -> Result<PcmAudio, TranscodeError> {
    let mut samples = Vec::new();
    let mut sample_rate = 0u32;
    let mut channels = 0u16;

    let mut collect = |chunk: &[i16], rate: u32, ch: u16| {
        if sample_rate == 0 {
            sample_rate = rate;
            channels = ch;
        } else if sample_rate != rate || channels != ch {
            return Err(TranscodeError::Decode(
                "audio stream changed sample rate or channels mid-stream".to_string(),
            ));
        }
        samples.extend_from_slice(chunk);
        Ok(())
    };

    match format {
        InputFormat::Opus => stream_opus_pcm(Cursor::new(input), &mut collect)?,
        _ => stream_symphonia_pcm(Box::new(Cursor::new(input.to_vec())), format, &mut collect)?,
    }

    if samples.is_empty() {
        return Err(TranscodeError::Decode(
            "audio stream did not contain decodable samples".to_string(),
        ));
    }

    Ok(PcmAudio {
        samples,
        sample_rate,
        channels,
    })
}

pub fn stream_file_pcm(
    path: &Path,
    format: InputFormat,
    on_chunk: &mut impl FnMut(&[i16], u32, u16) -> Result<(), TranscodeError>,
) -> Result<(), TranscodeError> {
    let file = File::open(path).map_err(|err| {
        TranscodeError::Decode(format!(
            "failed to open input file '{}': {err}",
            path.display()
        ))
    })?;

    match format {
        InputFormat::Opus => stream_opus_pcm(BufReader::new(file), on_chunk),
        _ => stream_symphonia_pcm(Box::new(file), format, on_chunk),
    }
}

pub fn extract_metadata_from_bytes(input: &[u8], format: InputFormat) -> Option<AudioMetadata> {
    match format {
        InputFormat::Opus => {
            let reader = OggOpusReader::new(Cursor::new(input)).ok()?;
            opus_tags_to_metadata(reader.tags())
        }
        _ => {
            let mut probed = probe_symphonia(Box::new(Cursor::new(input.to_vec())), format).ok()?;
            extract_symphonia_metadata(&mut probed)
        }
    }
}

pub fn extract_metadata_from_path(path: &Path, format: InputFormat) -> Option<AudioMetadata> {
    let file = File::open(path).ok()?;
    match format {
        InputFormat::Opus => {
            let reader = OggOpusReader::new(BufReader::new(file)).ok()?;
            opus_tags_to_metadata(reader.tags())
        }
        _ => {
            let mut probed = probe_symphonia(Box::new(file), format).ok()?;
            extract_symphonia_metadata(&mut probed)
        }
    }
}

pub fn probe_bytes(input: &[u8], format: InputFormat) -> Result<AudioInfo, TranscodeError> {
    match format {
        InputFormat::Opus => probe_opus(input),
        _ => probe_symphonia_info(input, format),
    }
}

fn stream_symphonia_pcm(
    source: Box<dyn MediaSource>,
    format: InputFormat,
    on_chunk: &mut impl FnMut(&[i16], u32, u16) -> Result<(), TranscodeError>,
) -> Result<(), TranscodeError> {
    let mut probed = probe_symphonia(source, format)?;
    let (track_id, codec_params) = select_audio_track(&probed)?;

    if let Some(channels) = codec_params.channels {
        let count = channels.count();
        if count == 0 || count > 2 {
            return Err(TranscodeError::Decode(format!(
                "unsupported channel count: {count} (expected mono/stereo)"
            )));
        }
    }

    let mut decoder = get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|err| TranscodeError::Decode(format!("decoder init failed: {err}")))?;

    let mut sample_buf: Option<SampleBuffer<i16>> = None;
    let mut expected_rate = None;
    let mut expected_channels = None;
    let mut total_samples = 0usize;

    loop {
        let packet = match probed.format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                sample_buf = None;
                continue;
            }
            Err(err) => {
                return Err(TranscodeError::Decode(format!(
                    "container read failed: {err}"
                )));
            }
        };

        if packet.track_id() != track_id {
            continue;
        }

        let decoded = match decoder.decode(&packet) {
            Ok(buf) => buf,
            Err(SymphoniaError::DecodeError(_)) => continue,
            Err(SymphoniaError::IoError(err))
                if err.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break;
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                sample_buf = None;
                continue;
            }
            Err(err) => {
                return Err(TranscodeError::Decode(format!(
                    "audio decode failed: {err}"
                )));
            }
        };

        if decoded.frames() == 0 {
            continue;
        }

        let spec = *decoded.spec();
        let channels = spec.channels.count();
        if channels == 0 || channels > 2 {
            return Err(TranscodeError::Decode(format!(
                "unsupported channel count: {channels} (expected mono/stereo)"
            )));
        }
        let channels_u16 = channels as u16;

        let rate = *expected_rate.get_or_insert(spec.rate);
        let ch = *expected_channels.get_or_insert(channels_u16);
        if rate != spec.rate || ch != channels_u16 {
            return Err(TranscodeError::Decode(
                "audio stream changed sample rate or channels mid-stream".to_string(),
            ));
        }

        let needed_frames = decoded.capacity() as u64;
        let recreate = sample_buf
            .as_ref()
            .map(|buf| buf.capacity() < decoded.capacity() * channels)
            .unwrap_or(true);
        if recreate {
            sample_buf = Some(SampleBuffer::<i16>::new(needed_frames, spec));
        }

        let buf = sample_buf.as_mut().unwrap();
        buf.copy_interleaved_ref(decoded);
        let samples = buf.samples();
        if !samples.is_empty() {
            total_samples += samples.len();
            on_chunk(samples, rate, ch)?;
        }
    }

    if total_samples == 0 {
        return Err(TranscodeError::Decode(
            "audio stream did not contain decodable samples".to_string(),
        ));
    }

    Ok(())
}

fn stream_opus_pcm<R: Read>(
    source: R,
    on_chunk: &mut impl FnMut(&[i16], u32, u16) -> Result<(), TranscodeError>,
) -> Result<(), TranscodeError> {
    let mut reader = OggOpusReader::new(source)
        .map_err(|err| TranscodeError::Decode(format!("opus container read failed: {err}")))?;
    let head = reader.head().clone();
    let channels = u16::from(head.channel_count);
    if channels == 0 || channels > 2 {
        return Err(TranscodeError::Decode(format!(
            "unsupported opus channel count: {channels} (expected mono/stereo)"
        )));
    }
    let ch = usize::from(channels);

    let mut decoder = head
        .decoder(48_000)
        .map_err(|err| TranscodeError::Decode(format!("opus decoder init failed: {err}")))?;
    let mut trim = Trim::new(&head, 48_000, ch)
        .map_err(|err| TranscodeError::Decode(format!("opus trim init failed: {err}")))?;
    let mut block = vec![0.0f32; MAX_PACKET_SAMPLES * ch];
    let mut pcm_i16 = Vec::with_capacity(block.len());
    let mut total_samples = 0usize;

    for packet in reader.packets() {
        let packet = packet
            .map_err(|err| TranscodeError::Decode(format!("opus packet read failed: {err}")))?;
        let frames = decoder
            .decode(&packet.data, MAX_PACKET_SAMPLES, &mut block)
            .map_err(|err| TranscodeError::Decode(format!("opus decode failed: {err}")))?;
        let kept = trim.keep(&packet, &block[..frames * ch]);
        if kept.is_empty() {
            continue;
        }
        pcm_i16.clear();
        pcm_i16.extend(kept.iter().map(|&s| {
            let scaled = (s.clamp(-1.0, 1.0) * i16::MAX as f32).round() as i32;
            scaled.clamp(i16::MIN as i32, i16::MAX as i32) as i16
        }));
        total_samples += pcm_i16.len();
        on_chunk(&pcm_i16, 48_000, channels)?;
    }

    if total_samples == 0 {
        return Err(TranscodeError::Decode(
            "opus stream did not contain decodable samples".to_string(),
        ));
    }

    Ok(())
}

fn probe_symphonia(
    source: Box<dyn MediaSource>,
    format: InputFormat,
) -> Result<ProbeResult, TranscodeError> {
    let mss = MediaSourceStream::new(source, Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = hint_extension(format) {
        hint.with_extension(ext);
    }

    get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|err| TranscodeError::Decode(format!("format probe failed: {err}")))
}

fn hint_extension(format: InputFormat) -> Option<&'static str> {
    match format {
        InputFormat::M4a => Some("m4a"),
        InputFormat::Aac => Some("aac"),
        InputFormat::Ogg => Some("ogg"),
        InputFormat::Aiff => Some("aiff"),
        InputFormat::Mp3 => Some("mp3"),
        InputFormat::Wav => Some("wav"),
        InputFormat::Flac => Some("flac"),
        InputFormat::Opus => Some("opus"),
    }
}

fn select_audio_track(
    probed: &ProbeResult,
) -> Result<(u32, symphonia::core::codecs::CodecParameters), TranscodeError> {
    let track = probed
        .format
        .default_track()
        .filter(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        .or_else(|| {
            probed
                .format
                .tracks()
                .iter()
                .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
        })
        .ok_or_else(|| {
            TranscodeError::Decode("no supported audio track found in container".to_string())
        })?;
    Ok((track.id, track.codec_params.clone()))
}

fn probe_symphonia_info(input: &[u8], format: InputFormat) -> Result<AudioInfo, TranscodeError> {
    let mut probed = probe_symphonia(Box::new(Cursor::new(input.to_vec())), format)?;
    let (track_id, params) = select_audio_track(&probed)?;
    let mut sample_rate = params.sample_rate;
    let mut channels = params
        .channels
        .map(|c| c.count() as u16)
        .or_else(|| params.channel_layout.map(|l| l.into_channels().count() as u16));

    if sample_rate.is_none() || channels.is_none() {
        if let Ok(mut decoder) = get_codecs().make(&params, &DecoderOptions::default()) {
            while let Ok(packet) = probed.format.next_packet() {
                if packet.track_id() != track_id {
                    continue;
                }
                if let Ok(decoded) = decoder.decode(&packet) {
                    let spec = *decoded.spec();
                    sample_rate.get_or_insert(spec.rate);
                    channels.get_or_insert(spec.channels.count() as u16);
                    break;
                }
            }
        }
    }

    let sample_rate = sample_rate.ok_or_else(|| {
        TranscodeError::Decode("audio track missing sample rate".to_string())
    })?;
    let channels = channels.unwrap_or(0);
    let bits_per_sample = params.bits_per_sample.unwrap_or(16) as u16;
    let total_samples = params.n_frames.unwrap_or(0);
    let duration_ms = if sample_rate > 0 {
        total_samples.saturating_mul(1000) / u64::from(sample_rate)
    } else {
        0
    };
    let metadata = extract_symphonia_metadata(&mut probed);

    Ok(AudioInfo {
        input_format: format,
        sample_rate,
        channels,
        bits_per_sample,
        duration_ms,
        total_samples_per_channel: total_samples,
        has_metadata: metadata.as_ref().map(|m| !m.is_empty()).unwrap_or(false),
        has_artwork: metadata.and_then(|m| m.artwork).is_some(),
    })
}

fn probe_opus(input: &[u8]) -> Result<AudioInfo, TranscodeError> {
    let reader = OggOpusReader::new(Cursor::new(input))
        .map_err(|err| TranscodeError::Decode(format!("opus probe failed: {err}")))?;
    let head = reader.head().clone();
    let metadata = opus_tags_to_metadata(reader.tags());
    let total_samples = last_ogg_granule_position(input)
        .map(|g| g.saturating_sub(u64::from(head.pre_skip)))
        .unwrap_or(0);
    let duration_ms = total_samples.saturating_mul(1000) / 48_000;

    Ok(AudioInfo {
        input_format: InputFormat::Opus,
        sample_rate: 48_000,
        channels: u16::from(head.channel_count),
        bits_per_sample: 16,
        duration_ms,
        total_samples_per_channel: total_samples,
        has_metadata: metadata.as_ref().map(|m| !m.is_empty()).unwrap_or(false),
        has_artwork: false,
    })
}

fn last_ogg_granule_position(input: &[u8]) -> Option<u64> {
    let start = input.len().saturating_sub(65_536);
    let tail = &input[start..];
    for idx in (0..tail.len().saturating_sub(14)).rev() {
        if &tail[idx..idx + 4] == b"OggS" {
            let granule = u64::from_le_bytes(tail[idx + 6..idx + 14].try_into().ok()?);
            if granule != u64::MAX {
                return Some(granule);
            }
        }
    }
    None
}

fn extract_symphonia_metadata(probed: &mut ProbeResult) -> Option<AudioMetadata> {
    let mut meta = AudioMetadata::default();

    if let Some(mut container_meta) = probed.metadata.get() {
        if let Some(rev) = container_meta.skip_to_latest() {
            apply_symphonia_revision(&mut meta, rev);
        }
    }
    if let Some(rev) = probed.format.metadata().skip_to_latest() {
        apply_symphonia_revision(&mut meta, rev);
    }

    if meta.is_empty() {
        None
    } else {
        Some(meta)
    }
}

fn apply_symphonia_revision(meta: &mut AudioMetadata, rev: &MetadataRevision) {
    for tag in rev.tags() {
        let val = tag.value.to_string();
        match tag.std_key {
            Some(StandardTagKey::TrackTitle) => meta.title = Some(val),
            Some(StandardTagKey::Artist) => meta.artist = Some(val),
            Some(StandardTagKey::AlbumArtist) if meta.artist.is_none() => meta.artist = Some(val),
            Some(StandardTagKey::Album) => meta.album = Some(val),
            Some(StandardTagKey::Genre) => meta.genre = Some(val),
            Some(StandardTagKey::Date) => {
                meta.year = parse_year(&val);
            }
            Some(StandardTagKey::TrackNumber) => {
                meta.track = parse_track_number(&val);
            }
            _ => {}
        }
    }

    if meta.artwork.is_none() {
        if let Some(visual) = rev.visuals().first() {
            meta.artwork = Some(Picture {
                mime_type: visual.media_type.clone(),
                picture_type: PictureType::CoverFront,
                description: String::new(),
                data: visual.data.to_vec(),
            });
        }
    }
}

fn opus_tags_to_metadata(tags: &opus_pure::OpusTags) -> Option<AudioMetadata> {
    let meta = AudioMetadata {
        title: tags.get("TITLE").map(str::to_owned),
        artist: tags.get("ARTIST").map(str::to_owned),
        album: tags.get("ALBUM").map(str::to_owned),
        genre: tags.get("GENRE").map(str::to_owned),
        year: tags.get("DATE").or_else(|| tags.get("YEAR")).and_then(parse_year),
        track: tags.get("TRACKNUMBER").and_then(parse_track_number),
        artwork: None,
    };
    if meta.is_empty() {
        None
    } else {
        Some(meta)
    }
}

fn parse_year(raw: &str) -> Option<i32> {
    let trimmed = raw.trim();
    trimmed.get(..4)?.parse().ok()
}

fn parse_track_number(raw: &str) -> Option<u32> {
    raw.split('/').next()?.trim().parse().ok()
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use hound::{SampleFormat, WavSpec, WavWriter};

    use crate::audio::{
        detect::{detect_format, InputFormat},
        output::OutputFormat,
        probe::probe,
        transcoder::Transcoder,
    };

    fn tiny_wav() -> Vec<u8> {
        let mut cursor = Cursor::new(Vec::new());
        {
            let spec = WavSpec {
                channels: 2,
                sample_rate: 48_000,
                bits_per_sample: 16,
                sample_format: SampleFormat::Int,
            };
            let mut writer = WavWriter::new(&mut cursor, spec).unwrap();
            for i in 0..4096 {
                let s = ((i as f32 * 0.08).sin() * 10000.0) as i16;
                writer.write_sample::<i16>(s).unwrap();
                writer.write_sample::<i16>(-s).unwrap();
            }
            writer.finalize().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn round_trips_opus_input_to_mp3_and_probes() {
        let transcoder = Transcoder::new(128);
        let opus = transcoder
            .transcode_with_bitrate_and_format(&tiny_wav(), 64, OutputFormat::Opus)
            .unwrap();
        assert_eq!(detect_format(&opus).unwrap(), InputFormat::Opus);

        let info = probe(&opus).unwrap();
        assert_eq!(info.input_format, InputFormat::Opus);
        assert_eq!(info.channels, 2);
        assert_eq!(info.sample_rate, 48_000);

        let mp3 = transcoder
            .transcode_with_bitrate_and_format(&opus, 64, OutputFormat::Mp3)
            .unwrap();
        assert!(!mp3.is_empty());
    }

    #[cfg(feature = "aac-fdk")]
    #[test]
    fn round_trips_m4a_and_aac_inputs_to_opus() {
        let transcoder = Transcoder::new(128);
        let wav = tiny_wav();

        let m4a = transcoder
            .transcode_with_bitrate_and_format(&wav, 128, OutputFormat::M4a)
            .unwrap();
        assert_eq!(detect_format(&m4a).unwrap(), InputFormat::M4a);
        let info = probe(&m4a).unwrap();
        assert_eq!(info.input_format, InputFormat::M4a);
        assert_eq!(info.channels, 2);
        let opus_from_m4a = transcoder
            .transcode_with_bitrate_and_format(&m4a, 64, OutputFormat::Opus)
            .unwrap();
        assert_eq!(&opus_from_m4a[..4], b"OggS");

        let aac = transcoder
            .transcode_with_bitrate_and_format(&wav, 128, OutputFormat::Aac)
            .unwrap();
        assert_eq!(detect_format(&aac).unwrap(), InputFormat::Aac);
        let opus_from_aac = transcoder
            .transcode_with_bitrate_and_format(&aac, 64, OutputFormat::Opus)
            .unwrap();
        assert_eq!(&opus_from_aac[..4], b"OggS");
    }
}
