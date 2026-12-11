/*
 * MicYou — Turns your Android device into a high-quality PC microphone.
 * Copyright (C) 2026 LanRhyme <https://github.com/MicYou-Dev/MicYou>
 *
 * This program is free software: you can redistribute it and/or modify
 * it under the terms of the GNU General Public License as published by
 * the Free Software Foundation, either version 3 of the License, or
 * (at your option) any later version, with the MicYou Plugin Exception.
 *
 * This program is distributed in the hope that it will be useful,
 * but WITHOUT ANY WARRANTY; without even the implied warranty of
 * MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE. See the
 * GNU General Public License for more details.
 */

// Added in the MicYou BT fork (2026-12).

//! Captures what the PC is playing, in stereo, for the phone's headphones.
//!
//! Separate from [`crate::LoopbackCapture`], which keeps a mono reference for
//! echo cancellation only.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub const SYSTEM_AUDIO_RATE: usize = 48_000;
pub const SYSTEM_AUDIO_CHANNELS: usize = 2;

/// Bytes in 20 ms of 48 kHz stereo 16-bit PCM.
pub const SYSTEM_AUDIO_BLOCK_BYTES: usize = SYSTEM_AUDIO_RATE / 50 * SYSTEM_AUDIO_CHANNELS * 2;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SystemAudioStatus {
    /// Capturing from the named output device.
    Capturing(String),
    Failed(String),
}

/// A running capture. Dropping it stops the capture thread.
pub struct SystemAudioCapture {
    active: Arc<AtomicBool>,
}

impl SystemAudioCapture {
    /// `on_block` receives [`SYSTEM_AUDIO_BLOCK_BYTES`] at a time. Windows
    /// delivers nothing while no application is playing.
    pub fn start(
        on_block: impl FnMut(Vec<u8>) + Send + 'static,
        on_status: impl Fn(SystemAudioStatus) + Send + 'static,
    ) -> Self {
        let active = Arc::new(AtomicBool::new(true));
        let thread_active = active.clone();
        let spawned = std::thread::Builder::new()
            .name("SystemAudio".into())
            .spawn(move || run(&thread_active, on_block, on_status));
        if let Err(error) = spawned {
            log::error!("[SystemAudio] Failed to start the capture thread: {error}");
        }
        Self { active }
    }
}

impl Drop for SystemAudioCapture {
    fn drop(&mut self) {
        self.active.store(false, Ordering::Relaxed);
    }
}

/// Removes every complete block from `pending`.
#[cfg_attr(not(target_os = "windows"), allow(dead_code))]
fn drain_blocks(
    pending: &mut std::collections::VecDeque<u8>,
    on_block: &mut impl FnMut(Vec<u8>),
) {
    while pending.len() >= SYSTEM_AUDIO_BLOCK_BYTES {
        on_block(pending.drain(..SYSTEM_AUDIO_BLOCK_BYTES).collect());
    }
}

#[cfg(not(target_os = "windows"))]
fn run(
    _active: &AtomicBool,
    _on_block: impl FnMut(Vec<u8>),
    on_status: impl Fn(SystemAudioStatus),
) {
    on_status(SystemAudioStatus::Failed(
        "PC sound is only available on Windows".into(),
    ));
}

#[cfg(target_os = "windows")]
fn run(
    active: &AtomicBool,
    mut on_block: impl FnMut(Vec<u8>),
    on_status: impl Fn(SystemAudioStatus),
) {
    use std::time::Duration;

    let _ = wasapi::initialize_mta();
    while active.load(Ordering::Relaxed) {
        // Returns Ok when stopped or when Windows switched to another device.
        if let Err(error) = capture_default_device(active, &mut on_block, &on_status) {
            log::error!("[SystemAudio] Capture failed: {error}");
            on_status(SystemAudioStatus::Failed(error.to_string()));
            for _ in 0..20 {
                if !active.load(Ordering::Relaxed) {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    wasapi::deinitialize();
    log::info!("[SystemAudio] Capture stopped");
}

#[cfg(target_os = "windows")]
fn capture_default_device(
    active: &AtomicBool,
    on_block: &mut impl FnMut(Vec<u8>),
    on_status: &impl Fn(SystemAudioStatus),
) -> Result<(), Box<dyn std::error::Error>> {
    use std::collections::VecDeque;
    use std::time::{Duration, Instant};
    use wasapi::{DeviceEnumerator, Direction, SampleType, StreamMode, WasapiError, WaveFormat};

    const DEVICE_CHECK_INTERVAL: Duration = Duration::from_secs(1);

    let enumerator = DeviceEnumerator::new()?;
    let device = enumerator.get_default_device(&Direction::Render)?;
    let device_id = device.get_id()?;
    let device_name = device.get_friendlyname().unwrap_or_default();

    let mut client = device.get_iaudioclient()?;
    let format = WaveFormat::new(
        16,
        16,
        &SampleType::Int,
        SYSTEM_AUDIO_RATE,
        SYSTEM_AUDIO_CHANNELS,
        None,
    );
    // Capture on a render device is loopback; autoconvert lets Windows bring
    // any device format to ours.
    client.initialize_client(
        &format,
        &Direction::Capture,
        &StreamMode::EventsShared {
            autoconvert: true,
            buffer_duration_hns: 2_000_000,
        },
    )?;
    let event = client.set_get_eventhandle()?;
    let capture = client.get_audiocaptureclient()?;
    client.start_stream()?;
    log::info!("[SystemAudio] Capturing from '{device_name}'");
    on_status(SystemAudioStatus::Capturing(device_name));

    let mut pending: VecDeque<u8> = VecDeque::new();
    let mut device_checked = Instant::now();
    while active.load(Ordering::Relaxed) {
        while capture.get_next_packet_size()?.unwrap_or(0) > 0 {
            let start = pending.len();
            let info = capture.read_from_device_to_deque(&mut pending)?;
            if info.flags.silent {
                // Windows leaves the contents of a silent packet undefined.
                pending.range_mut(start..).for_each(|byte| *byte = 0);
            }
        }
        drain_blocks(&mut pending, on_block);

        match event.wait_for_event(100) {
            // No event while nothing is playing.
            Ok(()) | Err(WasapiError::EventTimeout) => {}
            Err(error) => return Err(error.into()),
        }
        if device_checked.elapsed() >= DEVICE_CHECK_INTERVAL {
            device_checked = Instant::now();
            let current = enumerator.get_default_device(&Direction::Render)?.get_id()?;
            if current != device_id {
                log::info!("[SystemAudio] The default output device changed");
                break;
            }
        }
    }
    client.stop_stream()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    #[test]
    fn blocks_are_complete_and_in_order() {
        let total = SYSTEM_AUDIO_BLOCK_BYTES * 2 + 10;
        let mut pending: VecDeque<u8> = (0..total).map(|i| (i % 251) as u8).collect();
        let mut blocks = Vec::new();
        drain_blocks(&mut pending, &mut |block| blocks.push(block));

        assert_eq!(blocks.len(), 2);
        assert!(blocks.iter().all(|b| b.len() == SYSTEM_AUDIO_BLOCK_BYTES));
        assert_eq!(blocks[1][0], (SYSTEM_AUDIO_BLOCK_BYTES % 251) as u8);
        assert_eq!(pending.len(), 10);
    }

    /// Opens the machine's real output device. Run by hand or in CI, where a
    /// missing sound card is reported rather than failed.
    #[test]
    #[cfg(target_os = "windows")]
    fn reports_a_status_for_the_default_device() {
        let (tx, rx) = std::sync::mpsc::channel();
        let capture = SystemAudioCapture::start(|_| {}, move |status| {
            let _ = tx.send(status);
        });
        let status = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        println!("system audio status: {status:?}");
        drop(capture);
    }
}
