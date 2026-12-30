use std::{ffi::OsString, path::Path, process::Stdio, time::Duration};

use backup_core::{
    artifact::{AudioDescription, M4A_TARGET_BITRATE_BPS},
    backup::CancellationToken,
    error::CoreError,
};
use serde::Deserialize;

use super::priority::{Priority, command_at};

const MAX_TOOL_OUTPUT_BYTES: usize = 4 * 1024 * 1024;
/// How often a running conversion checks for cancellation.
const CONVERSION_POLL: Duration = Duration::from_millis(100);

pub trait AudioTools: Send + Sync {
    fn inspect(&self, path: &Path) -> Result<AudioDescription, CoreError>;
    /// Cancelling stops the conversion midway and may leave an incomplete `output`, which the
    /// caller removes.
    fn convert_aac_lc_128k(
        &self,
        input: &Path,
        output: &Path,
        cancellation: &CancellationToken,
    ) -> Result<(), CoreError>;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct AppleAudioTools;

impl AudioTools for AppleAudioTools {
    fn inspect(&self, path: &Path) -> Result<AudioDescription, CoreError> {
        if !path.is_absolute() {
            return Err(CoreError::InvalidRequest);
        }
        let output = command_at(Priority::Background, "/usr/bin/afinfo")
            .arg("-x")
            .arg(path)
            .output()
            .map_err(|_| CoreError::AudioToolFailed)?;
        if !output.status.success()
            || output.stdout.is_empty()
            || output.stdout.len() > MAX_TOOL_OUTPUT_BYTES
            || output.stderr.len() > MAX_TOOL_OUTPUT_BYTES
        {
            return Err(CoreError::AudioToolFailed);
        }
        parse_afinfo(&output.stdout)
    }

    fn convert_aac_lc_128k(
        &self,
        input: &Path,
        output: &Path,
        cancellation: &CancellationToken,
    ) -> Result<(), CoreError> {
        convert(input, output, afconvert_arguments(input, output), &|| {
            cancellation.is_cancelled()
        })
    }
}

/// Runs `afconvert` in the background until it finishes or `cancelled` turns true.
fn convert(
    input: &Path,
    output: &Path,
    arguments: Vec<OsString>,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), CoreError> {
    if !input.is_absolute() || !output.is_absolute() || output.exists() {
        return Err(CoreError::InvalidRequest);
    }
    let mut child = command_at(Priority::Background, "/usr/bin/afconvert")
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| CoreError::AudioToolFailed)?;
    let status = loop {
        if cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(CoreError::Cancelled);
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(CONVERSION_POLL),
            Err(_) => return Err(CoreError::AudioToolFailed),
        }
    };
    if !status.success() {
        return Err(CoreError::AudioToolFailed);
    }
    let metadata = std::fs::symlink_metadata(output).map_err(CoreError::CopyFailed)?;
    if !metadata.file_type().is_file() || metadata.len() == 0 {
        return Err(CoreError::AudioToolFailed);
    }
    Ok(())
}

pub fn afconvert_arguments(input: &Path, output: &Path) -> Vec<OsString> {
    vec![
        input.as_os_str().to_owned(),
        OsString::from("-o"),
        output.as_os_str().to_owned(),
        OsString::from("-f"),
        OsString::from("m4af"),
        OsString::from("-d"),
        OsString::from("aac"),
        OsString::from("-b"),
        OsString::from(M4A_TARGET_BITRATE_BPS.to_string()),
        OsString::from("-q"),
        OsString::from("127"),
        OsString::from("-s"),
        OsString::from("2"),
    ]
}

/// The sample rate whisper.cpp expects its input at.
pub const TRANSCRIPTION_SAMPLE_RATE_HZ: u32 = 16_000;

/// Decodes any backed-up artifact to the 16 kHz mono 16-bit WAV whisper.cpp reads.
///
/// `--mix` downmixes rather than dropping channels, so a two-transmitter stereo recording keeps
/// both voices. `afconvert` refuses it for a file that already has this format.
pub fn decode_for_transcription(
    input: &Path,
    output: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<(), CoreError> {
    let mut arguments = transcription_decode_arguments(input, output);
    if AppleAudioTools.inspect(input)?.channels > 1 {
        arguments.push(OsString::from("--mix"));
    }
    convert(input, output, arguments, cancelled)
}

fn transcription_decode_arguments(input: &Path, output: &Path) -> Vec<OsString> {
    vec![
        input.as_os_str().to_owned(),
        OsString::from("-o"),
        output.as_os_str().to_owned(),
        OsString::from("-f"),
        OsString::from("WAVE"),
        OsString::from("-d"),
        OsString::from(format!("LEI16@{TRANSCRIPTION_SAMPLE_RATE_HZ}")),
        OsString::from("--channels"),
        OsString::from("1"),
    ]
}

#[derive(Debug, Deserialize)]
struct AudioInfo {
    audio_file: AudioFile,
}

#[derive(Debug, Deserialize)]
struct AudioFile {
    file_type: String,
    tracks: Tracks,
}

#[derive(Debug, Deserialize)]
struct Tracks {
    track: Vec<Track>,
}

#[derive(Debug, Deserialize)]
struct Track {
    num_channels: u16,
    sample_rate: u32,
    format_type: String,
    audio_bytes: u64,
    audio_packets: u64,
    duration: f64,
    frames_per_packet: Option<u64>,
    packet_table_info: Option<PacketTableInfo>,
}

#[derive(Debug, Deserialize)]
struct PacketTableInfo {
    total_frames: u64,
    valid_frames: u64,
    priming_frames: u64,
    remainder_frames: u64,
}

fn parse_afinfo(xml: &[u8]) -> Result<AudioDescription, CoreError> {
    let info: AudioInfo =
        quick_xml::de::from_reader(xml).map_err(|_| CoreError::ArtifactInvalid)?;
    let track = info
        .audio_file
        .tracks
        .track
        .into_iter()
        .next()
        .ok_or(CoreError::ArtifactInvalid)?;
    let header_only = track.audio_packets == 0 && track.audio_bytes == 0 && track.duration == 0.0;
    if !track.duration.is_finite()
        || track.duration < 0.0
        || (track.duration == 0.0 && !header_only)
    {
        return Err(CoreError::ArtifactInvalid);
    }
    let frames_per_packet = track.frames_per_packet.unwrap_or(1);
    let fallback_frames = track
        .audio_packets
        .checked_mul(frames_per_packet)
        .ok_or(CoreError::ArtifactInvalid)?;
    let (total_frames, valid_frames, priming_frames, remainder_frames) = track
        .packet_table_info
        .map_or((fallback_frames, fallback_frames, 0, 0), |packet| {
            (
                packet.total_frames,
                packet.valid_frames,
                packet.priming_frames,
                packet.remainder_frames,
            )
        });
    let duration_micros = (track.duration * 1_000_000.0).round();
    if duration_micros > u64::MAX as f64
        || duration_micros < 0.0
        || (duration_micros == 0.0 && !header_only)
    {
        return Err(CoreError::ArtifactInvalid);
    }
    Ok(AudioDescription {
        container: info
            .audio_file
            .file_type
            .trim()
            .trim_matches('\'')
            .to_owned(),
        codec: track.format_type.trim().to_owned(),
        sample_rate_hz: track.sample_rate,
        channels: track.num_channels,
        audio_bytes: track.audio_bytes,
        packets: track.audio_packets,
        frames_per_packet,
        valid_frames,
        total_frames,
        priming_frames,
        remainder_frames,
        duration_micros: duration_micros as u64,
    })
}

#[cfg(test)]
mod tests {
    use backup_core::artifact::is_header_only_wave;

    use super::parse_afinfo;

    const HEADER_ONLY_WAVE: &str = r#"<?xml version="1.0" encoding="UTF8"?>
<audio_info xmlns="http://apple.com/core_audio/audio_info">
  <audio_file audio_file_id="0">
    <file_type>'WAVE'</file_type>
    <tracks>
      <track track_id="1">
        <num_channels>1</num_channels>
        <sample_rate units="Hz">48000</sample_rate>
        <format_type>lpcm</format_type>
        <audio_bytes units="bytes">0</audio_bytes>
        <audio_packets>0</audio_packets>
        <duration units="sec">0.000000</duration>
      </track>
    </tracks>
  </audio_file>
</audio_info>
"#;

    #[test]
    fn a_header_only_wave_parses_and_a_zero_duration_packet_does_not() {
        let parsed = parse_afinfo(HEADER_ONLY_WAVE.as_bytes()).expect("header-only wave");
        assert_eq!(parsed.container, "WAVE");
        assert_eq!(parsed.codec, "lpcm");
        assert_eq!(parsed.sample_rate_hz, 48_000);
        assert_eq!(parsed.channels, 1);
        assert_eq!(parsed.audio_bytes, 0);
        assert_eq!(parsed.packets, 0);
        assert_eq!(parsed.valid_frames, 0);
        assert_eq!(parsed.total_frames, 0);
        assert_eq!(parsed.priming_frames, 0);
        assert_eq!(parsed.remainder_frames, 0);
        assert_eq!(parsed.duration_micros, 0);
        assert!(is_header_only_wave(&parsed));

        let mut audible = parsed.clone();
        audible.audio_bytes = 4;
        audible.packets = 1;
        audible.valid_frames = 1;
        audible.total_frames = 1;
        audible.duration_micros = 1;
        assert!(!is_header_only_wave(&audible));

        let with_packets = HEADER_ONLY_WAVE
            .replace(
                "<audio_packets>0</audio_packets>",
                "<audio_packets>1</audio_packets>",
            )
            .replace(
                "<audio_bytes units=\"bytes\">0</audio_bytes>",
                "<audio_bytes units=\"bytes\">4</audio_bytes>",
            );
        assert!(parse_afinfo(with_packets.as_bytes()).is_err());
    }
}
