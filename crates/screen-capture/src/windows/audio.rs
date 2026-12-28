//! WASAPI shared-mode input. A microphone is never substituted for a missing
//! explicit device, a muted take, or system audio.
use super::movie::Writer;
use crate::{AudioDevice, AudioSource, SYSTEM_AUDIO_ID};
use ::windows::{
    core::{Result, HSTRING, PWSTR},
    Win32::{
        Devices::FunctionDiscovery::PKEY_Device_FriendlyName,
        Media::Audio::*,
        System::{
            Com::{
                StructuredStorage::{PropVariantClear, PropVariantToStringAlloc},
                *,
            },
            Performance::{QueryPerformanceCounter, QueryPerformanceFrequency},
        },
    },
};
use std::{collections::VecDeque, ptr, time::Duration};

pub(super) const RATE: u32 = 48_000;
pub(super) const BLOCK: u32 = 4; // stereo, 16-bit PCM

unsafe fn endpoints() -> Result<IMMDeviceEnumerator> {
    CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_INPROC_SERVER)
}

unsafe fn take_string(text: PWSTR) -> String {
    let result = text.to_string().unwrap_or_default();
    CoTaskMemFree(Some(text.as_ptr().cast()));
    result
}

unsafe fn friendly_name(device: &IMMDevice) -> Result<String> {
    let properties = device.OpenPropertyStore(STGM_READ)?;
    let mut name = properties.GetValue(&PKEY_Device_FriendlyName)?;
    let text = PropVariantToStringAlloc(&name);
    let _ = PropVariantClear(&mut name);
    Ok(take_string(text?))
}

pub(super) fn devices() -> Result<Vec<AudioDevice>> {
    unsafe {
        let enumerator = endpoints()?;
        let default = enumerator
            .GetDefaultAudioEndpoint(eCapture, eConsole)
            .and_then(|m| m.GetId())
            .map(|id| take_string(id))
            .ok();
        let microphones = enumerator.EnumAudioEndpoints(eCapture, DEVICE_STATE_ACTIVE)?;
        let mut devices = vec![];
        for index in 0..microphones.GetCount()? {
            let device = microphones.Item(index)?;
            let id = take_string(device.GetId()?);
            if id.is_empty() {
                continue;
            }
            devices.push(AudioDevice {
                is_default: default.as_ref() == Some(&id),
                id,
                name: friendly_name(&device)
                    .unwrap_or_else(|_| format!("Microphone {}", index + 1)),
                is_builtin: false,
                is_system_audio: false,
            });
        }
        if enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .is_ok()
        {
            devices.push(AudioDevice {
                id: SYSTEM_AUDIO_ID.into(),
                name: "Windows system audio".into(),
                is_default: false,
                is_builtin: false,
                is_system_audio: true,
            });
        }
        Ok(devices)
    }
}

pub(super) struct Input {
    reader: IAudioCaptureClient,
    client: IAudioClient,
    start_ticks: u64,
    queued: VecDeque<u8>,
    sent: u64,
}

impl Input {
    pub fn new(source: AudioSource, id: Option<&str>) -> Result<Self> {
        unsafe {
            let devices = endpoints()?;
            let mut flags =
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            let device = if source == AudioSource::System {
                flags |= AUDCLNT_STREAMFLAGS_LOOPBACK;
                devices.GetDefaultAudioEndpoint(eRender, eConsole)?
            } else if let Some(id) = id {
                devices.GetDevice(&HSTRING::from(id))?
            } else {
                devices.GetDefaultAudioEndpoint(eCapture, eConsole)?
            };
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: 2,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * BLOCK,
                nBlockAlign: BLOCK as u16,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 5_000_000, 0, &format, None)?;
            Ok(Self {
                reader: client.GetService()?,
                client,
                start_ticks: 0,
                queued: VecDeque::new(),
                sent: 0,
            })
        }
    }

    pub fn start(&mut self) -> Result<()> {
        unsafe {
            let (mut ticks, mut frequency) = (0, 0);
            QueryPerformanceFrequency(&mut frequency)?;
            QueryPerformanceCounter(&mut ticks)?;
            // WASAPI timestamps are expressed in 100 ns units on the QPC clock.
            self.start_ticks = (ticks as u128 * 10_000_000 / frequency as u128) as u64;
            self.client.Start()
        }
    }

    fn collect(&mut self, limit: u64) -> Result<()> {
        unsafe {
            while self.reader.GetNextPacketSize()? != 0 {
                let (mut data, mut frames, mut flags, mut ticks) = (ptr::null_mut(), 0, 0, 0);
                self.reader.GetBuffer(
                    &mut data,
                    &mut frames,
                    &mut flags,
                    None,
                    Some(&mut ticks),
                )?;
                if frames == 0 {
                    break;
                }
                // Align discontinuities and loopback silence without compressing
                // the timeline. Keep at most a bounded lead over the video.
                let next = self.sent + self.queued.len() as u64 / BLOCK as u64;
                let position = if flags & AUDCLNT_BUFFERFLAGS_TIMESTAMP_ERROR.0 as u32 != 0 {
                    next
                } else {
                    let elapsed = ticks.saturating_sub(self.start_ticks);
                    let at = (elapsed as u128 * RATE as u128 / 10_000_000) as u64;
                    if at.abs_diff(next) < RATE as u64 / 100 {
                        next
                    } else {
                        at
                    }
                };
                let end = position.saturating_add(frames as u64).min(limit);
                let first = position.max(next);
                if first < end {
                    let gap = (first - next) as usize * BLOCK as usize;
                    let size = (end - first) as usize * BLOCK as usize;
                    self.queued.resize(self.queued.len() + gap, 0);
                    if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                        self.queued.resize(self.queued.len() + size, 0);
                    } else {
                        let offset = (first - position) as usize * BLOCK as usize;
                        // The client was opened with 4 bytes per frame. Copy
                        // only the available packet range before ReleaseBuffer.
                        self.queued
                            .extend(std::slice::from_raw_parts(data.add(offset), size));
                    }
                }
                self.reader.ReleaseBuffer(frames)?;
            }
            Ok(())
        }
    }

    pub fn write(&mut self, writer: &Writer, end: Duration, finish: bool) -> Result<()> {
        if finish {
            unsafe {
                self.client.Stop()?;
            }
        }
        // A short delay allows an endpoint packet to arrive after its capture
        // time. The last drain fills exactly to the video release boundary.
        let target = (end.as_nanos() * RATE as u128 / 1_000_000_000) as u64;
        self.collect(target + RATE as u64 / 2)?;
        let target = if finish {
            target
        } else {
            target.saturating_sub(RATE as u64 / 20)
        };
        while self.sent < target {
            let frames = (target - self.sent).min(RATE as u64 / 10);
            let bytes = (frames * BLOCK as u64) as usize;
            if self.queued.len() < bytes {
                self.queued.resize(bytes, 0);
            }
            writer.audio(&self.queued.make_contiguous()[..bytes], self.sent)?;
            self.queued.drain(..bytes);
            self.sent += frames;
        }
        Ok(())
    }
}
