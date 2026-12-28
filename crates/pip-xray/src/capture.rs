// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Arafat Zahan (@kuasha420)

//! Ultra-low-latency GStreamer PipeWire capture pipeline.
//!
//! Avoids software `videorate`, `videocrop`, `videoscale`, and `videoconvert` altogether:
//! pulls native `BGRA`/`BGRx` frames straight from `pipewiresrc`, copies ONLY the cropped
//! PIP sub-rectangle rows into a reusable buffer (skipping copies completely when hidden),
//! and wakes the Wayland renderer immediately via a `Condvar` so the GPU scales via
//! `wp_viewporter`.

use std::os::fd::{AsRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gstreamer_video as gst_video;
use pip_xray_core::{copy_strided_crop_into, NormalizedRect, PerfMetrics, PerfTracker};
use tracing::{info, warn};

/// Cropped native-resolution BGRA/BGRx frame ready for `wp_viewporter` GPU scaling.
#[derive(Debug, Default)]
pub struct CapturedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
    pub arrived_us: u64,
}

/// Event-driven, triple-buffered mailbox bounded to 1 latest frame.
///
/// Both the PipeWire `appsink` thread and the Wayland render thread perform heavy memory
/// copies/compositing completely unlocked into their own reusable `Vec<u8>` buffers,
/// acquiring the mutex only for a ~200 ns pointer swap.
#[derive(Debug)]
pub struct FrameMailbox {
    state: Mutex<MailboxInner>,
    wake: Condvar,
    generation: AtomicU64,
    capture_active: AtomicBool,
    min_interval_us: AtomicU64,
    epoch: Instant,
}

#[derive(Debug, Default)]
struct MailboxInner {
    latest: CapturedFrame,
    perf: PerfTracker,
    event_seq: u64,
}

impl Default for FrameMailbox {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameMailbox {
    #[must_use]
    pub fn new() -> Self {
        Self {
            state: Mutex::new(MailboxInner::default()),
            wake: Condvar::new(),
            generation: AtomicU64::new(0),
            capture_active: AtomicBool::new(true),
            min_interval_us: AtomicU64::new(0),
            epoch: Instant::now(),
        }
    }

    /// Monotonic timestamp in microseconds since mailbox creation.
    #[must_use]
    pub fn now_us(&self) -> u64 {
        self.epoch.elapsed().as_micros() as u64
    }

    /// Enables or disables frame copying in the `appsink` callback (0-byte drops when hidden).
    pub fn set_capture_active(&self, active: bool) {
        self.capture_active.store(active, Ordering::Relaxed);
    }

    /// Returns whether the viewer currently needs pixel frames copied.
    #[must_use]
    pub fn is_capture_active(&self) -> bool {
        self.capture_active.load(Ordering::Relaxed)
    }

    /// Sets minimum microsecond interval between accepted frames (0 = unthrottled `max_fps`).
    /// Used to throttle Ghost Peek idle without adding latency when entering the PIP zone.
    pub fn set_frame_interval_us(&self, interval_us: u64) {
        self.min_interval_us.store(interval_us, Ordering::Relaxed);
    }

    /// Returns current minimum accepted frame interval in microseconds.
    #[must_use]
    pub fn min_interval_us(&self) -> u64 {
        self.min_interval_us.load(Ordering::Relaxed)
    }

    /// Wakes the Wayland main loop immediately (called on cursor events or D-Bus commands).
    pub fn notify_event(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.event_seq = guard.event_seq.wrapping_add(1);
            self.wake.notify_one();
        }
    }

    /// Publishes an already-cropped buffer via an O(1) `Vec` pointer swap under a sub-microsecond
    /// lock, returning the previous mailbox allocation back to `buf` for zero-allocation reuse.
    pub fn publish_cropped(
        &self,
        buf: &mut Vec<u8>,
        crop_w: u32,
        crop_h: u32,
        arrived_us: u64,
        copy_us: u64,
    ) {
        let done_us = self.now_us();
        if let Ok(mut guard) = self.state.lock() {
            let inner = &mut *guard;
            std::mem::swap(&mut inner.latest.bgra, buf);
            inner.latest.width = crop_w;
            inner.latest.height = crop_h;
            inner.latest.arrived_us = arrived_us;
            inner.perf.record_capture(done_us, copy_us, crop_w, crop_h);
            inner.event_seq = inner.event_seq.wrapping_add(1);
            self.generation.fetch_add(1, Ordering::Release);
            self.wake.notify_one();
        }
    }

    /// Swaps the latest published frame into the caller's local `dst` under a sub-microsecond
    /// lock so compositing runs completely unlocked in parallel with PipeWire capture.
    pub fn take_latest(&self, dst: &mut CapturedFrame) -> bool {
        if let Ok(mut guard) = self.state.lock() {
            if guard.latest.width == 0 || guard.latest.height == 0 {
                return false;
            }
            std::mem::swap(&mut dst.bgra, &mut guard.latest.bgra);
            dst.width = guard.latest.width;
            dst.height = guard.latest.height;
            dst.arrived_us = guard.latest.arrived_us;
            true
        } else {
            false
        }
    }

    /// Records render/composite duration and end-to-end latency for the latest frame.
    pub fn record_render(&self, composite_us: u64, frame_arrived_us: Option<u64>) {
        let now_us = self.now_us();
        let e2e = frame_arrived_us.map(|t| now_us.saturating_sub(t));
        if let Ok(mut guard) = self.state.lock() {
            guard.perf.record_render(now_us, composite_us, e2e);
        }
    }

    /// Returns a snapshot of current capture/render/latency performance metrics.
    #[must_use]
    pub fn perf_snapshot(&self) -> PerfMetrics {
        let now_us = self.now_us();
        if let Ok(mut guard) = self.state.lock() {
            guard.perf.decay_if_stale(now_us);
            guard.perf.snapshot()
        } else {
            PerfMetrics::default()
        }
    }

    /// Current monotonically increasing frame generation counter.
    #[must_use]
    pub fn generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }

    /// Waits up to `timeout` for a new video frame, cursor event, or D-Bus control command.
    pub fn wait_for_update(&self, last_seq: &mut u64, timeout: Duration) {
        if let Ok(guard) = self.state.lock() {
            if guard.event_seq != *last_seq {
                *last_seq = guard.event_seq;
                return;
            }
            if let Ok((guard_after, _)) = self.wake.wait_timeout(guard, timeout) {
                *last_seq = guard_after.event_seq;
            }
        }
    }
}

/// Running zero-scaler GStreamer PipeWire capture pipeline.
pub struct CapturePipeline {
    pipeline: gst::Pipeline,
    active_rect: Arc<Mutex<NormalizedRect>>,
    _pipewire_fd: OwnedFd,
}

impl CapturePipeline {
    /// Starts capturing native `BGRA`/`BGRx` frames from PipeWire `node_id`, cropping
    /// directly in the `appsink` callback with zero software scaling or `videorate` delay.
    pub fn start(
        pipewire_fd: OwnedFd,
        node_id: u32,
        rect: NormalizedRect,
        max_fps: u32,
        mailbox: Arc<FrameMailbox>,
    ) -> Result<Self, String> {
        gst::init().map_err(|e| format!("gstreamer init failed: {e}"))?;

        let pipeline = gst::Pipeline::new();
        let src = gst::ElementFactory::make("pipewiresrc")
            .property("fd", pipewire_fd.as_raw_fd())
            .property("path", node_id.to_string())
            .property("always-copy", false)
            .property("do-timestamp", true)
            .build()
            .map_err(|e| format!("failed to build pipewiresrc: {e}"))?;

        // Ask PipeWire directly for BGRA or BGRx (native Wayland SHM byte order) at max_fps
        let capsfilter = gst::ElementFactory::make("capsfilter")
            .build()
            .map_err(|e| format!("failed to build capsfilter: {e}"))?;
        let formats = gst::List::new(["BGRA", "BGRx"]);
        let mut caps_builder = gst::Caps::builder("video/x-raw").field("format", formats);
        if max_fps > 0 {
            caps_builder =
                caps_builder.field("max-framerate", gst::Fraction::new(max_fps as i32, 1));
        }
        capsfilter.set_property("caps", caps_builder.build());

        let appsink = gst_app::AppSink::builder()
            .drop(true)
            .max_buffers(1)
            .sync(false)
            .build();

        let active_rect = Arc::new(Mutex::new(rect.clamped()));
        let rect_cb = Arc::clone(&active_rect);
        let mut cap_scratch: Vec<u8> = Vec::new();
        let mut last_accepted_us: u64 = 0;

        appsink.set_callbacks(
            gst_app::AppSinkCallbacks::builder()
                .new_sample(move |sink| {
                    let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                    if !mailbox.is_capture_active() {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    let start_us = mailbox.now_us();
                    let min_iv = mailbox.min_interval_us();
                    if min_iv > 0
                        && last_accepted_us > 0
                        && start_us.saturating_sub(last_accepted_us) < min_iv
                    {
                        return Ok(gst::FlowSuccess::Ok);
                    }
                    last_accepted_us = start_us;

                    let caps = sample.caps().ok_or(gst::FlowError::Error)?;
                    let vinfo =
                        gst_video::VideoInfo::from_caps(caps).map_err(|_| gst::FlowError::Error)?;
                    let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                    let map = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;

                    let stream_w = vinfo.width();
                    let stream_h = vinfo.height();
                    let stride = vinfo.stride()[0] as usize;
                    let rect = rect_cb.lock().map_or(
                        NormalizedRect {
                            x: 0.5,
                            y: 0.5,
                            width: 0.5,
                            height: 0.5,
                        },
                        |g| *g,
                    );
                    let px = rect.to_pixel_rect(stream_w, stream_h);
                    copy_strided_crop_into(
                        &mut cap_scratch,
                        map.as_slice(),
                        stride,
                        px.x.max(0) as usize,
                        px.y.max(0) as usize,
                        px.width,
                        px.height,
                    );
                    let copy_us = mailbox.now_us().saturating_sub(start_us);
                    mailbox.publish_cropped(&mut cap_scratch, px.width, px.height, start_us, copy_us);
                    Ok(gst::FlowSuccess::Ok)
                })
                .build(),
        );

        let elements: [&gst::Element; 3] = [&src, &capsfilter, appsink.upcast_ref()];
        pipeline
            .add_many(elements)
            .map_err(|e| format!("failed to add GStreamer elements: {e}"))?;
        gst::Element::link_many(elements)
            .map_err(|e| format!("failed to link GStreamer pipeline: {e}"))?;

        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| format!("failed to start GStreamer pipeline: {e}"))?;

        info!(
            node_id,
            max_fps, "Direct zero-scaler PipeWire BGRA capture pipeline PLAYING"
        );

        Ok(Self {
            pipeline,
            active_rect,
            _pipewire_fd: pipewire_fd,
        })
    }

    /// Updates the cropped region live (e.g., when switching occlusion profiles).
    pub fn update_crop(&self, rect: NormalizedRect) {
        if let Ok(mut guard) = self.active_rect.lock() {
            *guard = rect.clamped();
        }
    }
}

impl Drop for CapturePipeline {
    fn drop(&mut self) {
        if let Err(e) = self.pipeline.set_state(gst::State::Null) {
            warn!("failed to stop GStreamer pipeline cleanly: {e}");
        }
    }
}
