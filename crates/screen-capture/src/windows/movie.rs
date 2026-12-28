//! Windows Media Foundation owns conversion from DIB/PCM to H.264/AAC and
//! writes a single MP4. Local and remote output names may have any extension.
use super::audio::{BLOCK, RATE};
use crate::{AudioSource, RecordingConfig};
use ::windows::{
    core::{Error, Result, GUID, HSTRING, PCWSTR},
    Win32::{Foundation::E_FAIL, Media::MediaFoundation::*, Storage::FileSystem::MoveFileW},
};
use std::{
    path::{Path, PathBuf},
    ptr,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};

pub(super) struct Foundation;

impl Foundation {
    pub fn start() -> Result<Self> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_FULL)?;
        }
        Ok(Self)
    }
}

impl Drop for Foundation {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

/// Read the presentation length of a finalized local movie, including any edit
/// list or audio padding. No decoder or external command is needed.
pub fn video_duration_ms(path: &Path) -> std::result::Result<u64, String> {
    let _com = super::Apartment::open()?;
    let ticks = presentation_duration(path)
        .map_err(|e| format!("Cannot read the movie duration with Media Foundation: {e}"))?;
    // MF_PD_DURATION is in 100 ns units. Reject absent or indefinite lengths
    // instead of storing them in the timeline as a measured duration.
    if ticks == 0 || ticks > i64::MAX as u64 {
        return Err("The movie has no finite presentation duration.".into());
    }
    Ok(((ticks + 5_000) / 10_000).max(1))
}

fn presentation_duration(path: &Path) -> Result<u64> {
    let _mf = Foundation::start()?;
    unsafe {
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
        let duration = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)?;
        u64::try_from(&duration)
    }
}

fn packed(a: u32, b: u32) -> u64 {
    ((a as u64) << 32) | b as u64
}

fn video_type(subtype: GUID, width: u32, height: u32, fps: u32) -> Result<IMFMediaType> {
    unsafe {
        let format = MFCreateMediaType()?;
        format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        format.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        format.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
        format.SetUINT64(&MF_MT_FRAME_SIZE, packed(width, height))?;
        format.SetUINT64(&MF_MT_FRAME_RATE, packed(fps, 1))?;
        format.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, packed(1, 1))?;
        Ok(format)
    }
}

fn audio_type(subtype: GUID) -> Result<IMFMediaType> {
    unsafe {
        let format = MFCreateMediaType()?;
        format.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        format.SetGUID(&MF_MT_SUBTYPE, &subtype)?;
        format.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, RATE)?;
        format.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, 2)?;
        format.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        if subtype == MFAudioFormat_AAC {
            format.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, 16_000)?;
            format.SetUINT32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
        } else {
            format.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, RATE * BLOCK)?;
            format.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, BLOCK)?;
        }
        Ok(format)
    }
}

struct Stage(PathBuf);

impl Drop for Stage {
    fn drop(&mut self) {
        // The stage was created exclusively. Never remove a user's destination.
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

pub(super) struct Writer {
    sink: IMFSinkWriter,
    video: u32,
    audio: Option<u32>,
    stage: Stage,
    destination: PathBuf,
}

impl Writer {
    pub fn new(config: &RecordingConfig, width: u32, height: u32) -> Result<Self> {
        let destination = config.output_path.clone();
        let mut staged = destination.as_os_str().to_os_string();
        // A previous interrupted take remains recoverable and cannot block
        // another recording or be mistaken for our own staging file.
        static NEXT: AtomicU64 = AtomicU64::new(0);
        staged.push(format!(
            ".{}-{}.writing",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        unsafe {
            let stage;
            let file = MFCreateFile(
                MF_ACCESSMODE_WRITE,
                MF_OPENMODE_FAIL_IF_EXIST,
                MF_FILEFLAGS_NONE,
                &HSTRING::from(&staged),
            )?;
            stage = Stage(staged.into());
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 2)?;
            let attributes = attributes.ok_or_else(|| Error::from(E_FAIL))?;
            attributes.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &MFTranscodeContainerType_MPEG4)?;
            attributes.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            let sink = MFCreateSinkWriterFromURL(PCWSTR::null(), &file, &attributes)?;
            drop(file);
            let compressed = video_type(MFVideoFormat_H264, width, height, config.fps)?;
            let bits = (width as u64
                * height as u64
                * config.fps as u64
                * (config.quality.min(100) + 20) as u64
                / 800)
                .clamp(800_000, 40_000_000);
            compressed.SetUINT32(&MF_MT_AVG_BITRATE, bits as u32)?;
            let video = sink.AddStream(&compressed)?;
            let audio = if config.audio_source() != AudioSource::Off {
                Some(sink.AddStream(&audio_type(MFAudioFormat_AAC)?)?)
            } else {
                None
            };
            let raw = video_type(MFVideoFormat_RGB32, width, height, config.fps)?;
            raw.SetUINT32(&MF_MT_DEFAULT_STRIDE, (-(width as i32) * 4) as u32)?;
            sink.SetInputMediaType(video, &raw, None)?;
            if let Some(audio) = audio {
                sink.SetInputMediaType(audio, &audio_type(MFAudioFormat_PCM)?, None)?;
            }
            sink.BeginWriting()?;
            Ok(Self {
                sink,
                video,
                audio,
                stage,
                destination,
            })
        }
    }

    pub fn video(&self, bytes: &[u8], start: Duration, end: Duration) -> Result<()> {
        self.write(
            self.video,
            bytes,
            (start.as_nanos() / 100) as i64,
            (end.as_nanos() / 100) as i64,
        )
    }

    pub fn audio(&self, bytes: &[u8], frame: u64) -> Result<()> {
        let to_ticks = |samples: u64| (samples * 10_000_000 / RATE as u64) as i64;
        let frames = bytes.len() as u64 / BLOCK as u64;
        self.write(
            self.audio.ok_or_else(|| Error::from(E_FAIL))?,
            bytes,
            to_ticks(frame),
            to_ticks(frame + frames),
        )
    }

    fn write(&self, stream: u32, bytes: &[u8], start: i64, end: i64) -> Result<()> {
        unsafe {
            let buffer = MFCreateMemoryBuffer(bytes.len() as u32)?;
            let mut data = ptr::null_mut();
            buffer.Lock(&mut data, None, None)?;
            // An MF-created memory buffer owns exactly this much writable space.
            ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(bytes.len() as u32)?;
            let sample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            sample.SetSampleTime(start)?;
            sample.SetSampleDuration((end - start).max(1))?;
            self.sink.WriteSample(stream, &sample)
        }
    }

    pub fn finish(self) -> Result<()> {
        unsafe {
            self.sink.Finalize()?;
            drop(self.sink);
            // Unlike std::fs::rename on Windows, this fails if another writer
            // claimed our proposed sequential name while we were recording.
            let mut stage = self.stage;
            let finished = std::mem::take(&mut stage.0);
            MoveFileW(
                &HSTRING::from(finished.as_path()),
                &HSTRING::from(self.destination.as_path()),
            )
            .map_err(|e| {
                Error::new(
                    e.code(),
                    format!(
                        "The finished movie is still at {}. {}",
                        finished.display(),
                        e
                    ),
                )
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn synthetic_take_has_half_second_duration_and_decodable_h264_and_aac() {
        let _com = super::super::Apartment::open().expect("Initialize COM");
        let _mf = Foundation::start().expect("Initialize Media Foundation");
        let path = std::env::temp_dir().join(format!("Pulse test-影片-{}.mp4", std::process::id()));
        let config = RecordingConfig {
            output_path: path.clone(),
            capture_microphone: true,
            ..Default::default()
        };
        let writer =
            Writer::new(&config, 320, 180).expect("Create MP4 writer and H.264/AAC encoders");
        let mut image = vec![0; 320 * 180 * 4];
        let sound = vec![0; (RATE * BLOCK / config.fps) as usize];
        for frame in 0..15 {
            image.fill(15 * frame);
            writer
                .video(
                    &image,
                    Duration::from_secs_f64(frame as f64 / 30.),
                    Duration::from_secs_f64((frame + 1) as f64 / 30.),
                )
                .expect("Encode RGB frame as H.264");
            writer
                .audio(&sound, frame as u64 * 1600)
                .expect("Encode PCM as AAC");
        }
        assert!(!path.exists());
        writer.finish().expect("Finalize and publish the MP4");
        let _cleanup = Stage(path.clone());
        // 15 frames at 30 fps. Allow for AAC encoder priming and final samples,
        // but reject the old file-size estimate's one-second minimum.
        let duration = video_duration_ms(&path).expect("Read the finalized presentation duration");
        assert!(
            (480..=580).contains(&duration),
            "Duration was {duration} ms"
        );
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_path()), None)
                .expect("Reopen the encoded MP4");
            let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
            let format = reader
                .GetNativeMediaType(video, 0)
                .expect("Find video stream");
            assert_eq!(
                format.GetGUID(&MF_MT_SUBTYPE).expect("Read video subtype"),
                MFVideoFormat_H264
            );
            assert_eq!(
                format
                    .GetUINT64(&MF_MT_FRAME_SIZE)
                    .expect("Read video dimensions"),
                packed(320, 180)
            );
            assert_eq!(
                reader
                    .GetNativeMediaType(audio, 0)
                    .expect("Find audio stream")
                    .GetGUID(&MF_MT_SUBTYPE)
                    .expect("Read audio subtype"),
                MFAudioFormat_AAC
            );
            for (stream, major, subtype, name) in [
                (video, MFMediaType_Video, MFVideoFormat_NV12, "H.264 video"),
                (audio, MFMediaType_Audio, MFAudioFormat_PCM, "AAC audio"),
            ] {
                let decoded = MFCreateMediaType().expect("Create decoder output format");
                decoded
                    .SetGUID(&MF_MT_MAJOR_TYPE, &major)
                    .expect("Set decoder major type");
                decoded
                    .SetGUID(&MF_MT_SUBTYPE, &subtype)
                    .expect("Set decoder subtype");
                reader
                    .SetCurrentMediaType(stream, None, &decoded)
                    .unwrap_or_else(|err| panic!("Configure {name} decoder: {err}"));
                // Synchronous ReadSample requires both flags and sample outputs.
                // A format change may arrive before the first decoded sample.
                let mut decoded_sample = false;
                for _ in 0..8 {
                    let mut sample = None;
                    let mut flags = 0;
                    reader
                        .ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))
                        .unwrap_or_else(|err| panic!("Decode {name} sample: {err}"));
                    assert_eq!(
                        flags & MF_SOURCE_READERF_ERROR.0 as u32,
                        0,
                        "{name} decoder error"
                    );
                    if let Some(sample) = sample {
                        decoded_sample =
                            sample.GetTotalLength().expect("Measure decoded sample") > 0;
                        break;
                    }
                    if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                        break;
                    }
                }
                assert!(decoded_sample, "No decoded {name} sample");
            }
        }
    }
}
