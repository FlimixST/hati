//! Single-frame output screenshot capture over `ext-image-copy-capture-v1`
//! and `zwlr-screencopy-manager-v1`, backed by `hati_core::ShmBuffer`.

use std::io;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use hati_core::{ShmBuffer, poll_fd_until};
use rustix::event::PollFlags;
use thiserror::Error;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, EventQueue, QueueHandle, WEnum};
use wayland_protocols::ext::image_capture_source::v1::client::ext_image_capture_source_v1::ExtImageCaptureSourceV1;
use wayland_protocols::ext::image_capture_source::v1::client::ext_output_image_capture_source_manager_v1::ExtOutputImageCaptureSourceManagerV1;
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_frame_v1::{
    self, ExtImageCopyCaptureFrameV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_manager_v1::{
    self, ExtImageCopyCaptureManagerV1,
};
use wayland_protocols::ext::image_copy_capture::v1::client::ext_image_copy_capture_session_v1::{
    self, ExtImageCopyCaptureSessionV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_frame_v1::{
    self, ZwlrScreencopyFrameV1,
};
use wayland_protocols_wlr::screencopy::v1::client::zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1;

use crate::capture::{MAX_CAPTURE_DIM_PX, ShmFormatInfo, classify_shm_format, swizzle_shm_to_rgba};
use crate::types::CapturedImage;

const MAX_DISPATCH_ITERS: usize = 16_384;
const CAPTURE_TIMEOUT: Duration = Duration::from_secs(2);

#[derive(Debug, Error)]
pub enum OutputCaptureError {
    #[error("output capture protocols unavailable")]
    Unavailable,
    #[error("output not found")]
    OutputNotFound,
    #[error("wayland dispatch failed during output capture")]
    DispatchFailed,
    #[error("output capture failed")]
    CaptureFailed,
}

fn flush_with_deadline(conn: &Connection, deadline: Instant) -> Result<(), OutputCaptureError> {
    for _ in 0..MAX_DISPATCH_ITERS {
        match conn.flush() {
            Ok(()) => return Ok(()),
            Err(wayland_client::backend::WaylandError::Io(ref err))
                if err.kind() == io::ErrorKind::WouldBlock =>
            {
                let ready = poll_fd_until(conn.as_fd(), PollFlags::OUT, deadline)
                    .map_err(|_| OutputCaptureError::DispatchFailed)?;
                if !ready {
                    return Err(OutputCaptureError::CaptureFailed);
                }
            }
            Err(err) => {
                log::warn!("output_capture: wayland flush failed: {err}");
                return Err(OutputCaptureError::DispatchFailed);
            }
        }
    }
    Err(OutputCaptureError::CaptureFailed)
}

fn run_capture_loop<S>(
    conn: &Connection,
    queue: &mut EventQueue<S>,
    state: &mut S,
    is_done: impl Fn(&S) -> bool,
) -> Result<(), OutputCaptureError> {
    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    flush_with_deadline(conn, deadline)?;
    for _ in 0..MAX_DISPATCH_ITERS {
        if is_done(state) || Instant::now() >= deadline {
            break;
        }
        queue
            .dispatch_pending(state)
            .map_err(|_| OutputCaptureError::DispatchFailed)?;
        if is_done(state) {
            break;
        }
        flush_with_deadline(conn, deadline)?;
        if let Some(guard) = queue.prepare_read() {
            let ready = poll_fd_until(guard.connection_fd(), PollFlags::IN, deadline)
                .map_err(|_| OutputCaptureError::DispatchFailed)?;
            if !ready {
                drop(guard);
                return Err(OutputCaptureError::CaptureFailed);
            }
            if let Err(err) = guard.read()
                && !matches!(
                    err,
                    wayland_client::backend::WaylandError::Io(ref io_err)
                        if io_err.kind() == io::ErrorKind::WouldBlock
                )
            {
                return Err(OutputCaptureError::DispatchFailed);
            }
            queue
                .dispatch_pending(state)
                .map_err(|_| OutputCaptureError::DispatchFailed)?;
        }
    }
    if !is_done(state) {
        queue
            .dispatch_pending(state)
            .map_err(|_| OutputCaptureError::DispatchFailed)?;
    }
    Ok(())
}

// --- ext-image-copy-capture-v1 output capture ---

struct ExtCaptureState {
    shm: WlShm,
    source: Option<ExtImageCaptureSourceV1>,
    session: Option<ExtImageCopyCaptureSessionV1>,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    pool: Option<WlShmPool>,
    buffer: Option<WlBuffer>,
    mapped: Option<ShmBuffer>,
    width: u32,
    height: u32,
    stride: u32,
    choice: Option<ShmFormatInfo>,
    done: bool,
    ok: bool,
}

impl ExtCaptureState {
    fn new(shm: WlShm, source: ExtImageCaptureSourceV1) -> Self {
        Self {
            shm,
            source: Some(source),
            session: None,
            frame: None,
            pool: None,
            buffer: None,
            mapped: None,
            width: 0,
            height: 0,
            stride: 0,
            choice: None,
            done: false,
            ok: false,
        }
    }

    fn submit_frame(&mut self, qh: &QueueHandle<Self>) {
        if self.frame.is_some() || self.done {
            return;
        }
        let (Some(session), Some(choice)) = (&self.session, self.choice) else {
            self.done = true;
            return;
        };
        if self.width == 0
            || self.height == 0
            || self.width > MAX_CAPTURE_DIM_PX
            || self.height > MAX_CAPTURE_DIM_PX
        {
            self.done = true;
            return;
        }

        let Some(stride) = self.width.checked_mul(u32::from(choice.bpp)) else {
            self.done = true;
            return;
        };
        let Some(byte_len) = (stride as usize).checked_mul(self.height as usize) else {
            self.done = true;
            return;
        };
        let (Ok(byte_len_i32), Ok(width_i32), Ok(height_i32), Ok(stride_i32)) = (
            i32::try_from(byte_len),
            i32::try_from(self.width),
            i32::try_from(self.height),
            i32::try_from(stride),
        ) else {
            self.done = true;
            return;
        };
        let Ok(mapped) = ShmBuffer::new(c"hati-capture", byte_len) else {
            log::warn!("output_capture: shm allocation failed");
            self.done = true;
            return;
        };

        let pool = self.shm.create_pool(mapped.fd(), byte_len_i32, qh, ());
        let buffer =
            pool.create_buffer(0, width_i32, height_i32, stride_i32, choice.format, qh, ());
        let frame = session.create_frame(qh, ());
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, width_i32, height_i32);
        frame.capture();

        self.stride = stride;
        self.mapped = Some(mapped);
        self.pool = Some(pool);
        self.buffer = Some(buffer);
        self.frame = Some(frame);
    }

    fn cleanup(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(session) = self.session.take() {
            session.destroy();
        }
        if let Some(source) = self.source.take() {
            source.destroy();
        }
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        self.mapped = None;
    }
}

impl Drop for ExtCaptureState {
    fn drop(&mut self) {
        self.cleanup();
    }
}

wayland_client::delegate_noop!(ExtCaptureState: ignore ExtImageCaptureSourceV1);
wayland_client::delegate_noop!(ExtCaptureState: ignore WlShmPool);
wayland_client::delegate_noop!(ExtCaptureState: ignore WlBuffer);

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for ExtCaptureState {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureSessionV1,
        event: ext_image_copy_capture_session_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_session_v1::Event::BufferSize { width, height } => {
                state.width = width;
                state.height = height;
            }
            ext_image_copy_capture_session_v1::Event::ShmFormat { format } => {
                let WEnum::Value(fmt) = format else { return };
                let Some(candidate) = classify_shm_format(fmt, true) else {
                    return;
                };
                if state
                    .choice
                    .is_some_and(|cur| candidate.priority <= cur.priority)
                {
                    return;
                }
                state.choice = Some(candidate);
            }
            ext_image_copy_capture_session_v1::Event::Done => {
                state.submit_frame(qh);
            }
            ext_image_copy_capture_session_v1::Event::Stopped => {
                log::warn!("output_capture: session stopped");
                state.done = true;
            }
            _ => {}
        }
    }
}

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for ExtCaptureState {
    fn event(
        state: &mut Self,
        _: &ExtImageCopyCaptureFrameV1,
        event: ext_image_copy_capture_frame_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_image_copy_capture_frame_v1::Event::Ready => {
                state.ok = true;
                state.done = true;
            }
            ext_image_copy_capture_frame_v1::Event::Failed { reason } => {
                log::warn!("output_capture: frame failed: {reason:?}");
                state.ok = false;
                state.done = true;
            }
            _ => {}
        }
    }
}

/// Captures a single frame from a Wayland output via `ext-image-copy-capture-v1`
/// into tightly packed 8-bit RGBA pixels.
pub fn capture_output_rgba(
    conn: &Connection,
    shm: &WlShm,
    output_source_mgr: &ExtOutputImageCaptureSourceManagerV1,
    capture_mgr: &ExtImageCopyCaptureManagerV1,
    output: &WlOutput,
) -> Result<CapturedImage, OutputCaptureError> {
    let mut queue = conn.new_event_queue::<ExtCaptureState>();
    let qh = queue.handle();

    let source = output_source_mgr.create_source(output, &qh, ());
    let session = capture_mgr.create_session(
        &source,
        ext_image_copy_capture_manager_v1::Options::empty(),
        &qh,
        (),
    );
    let mut state = ExtCaptureState::new(shm.clone(), source);
    state.session = Some(session);

    run_capture_loop(conn, &mut queue, &mut state, |s| s.done)?;
    if !state.ok {
        return Err(OutputCaptureError::CaptureFailed);
    }

    let choice = state.choice.ok_or(OutputCaptureError::CaptureFailed)?;
    let mapped = state
        .mapped
        .as_ref()
        .ok_or(OutputCaptureError::CaptureFailed)?;
    let pixels = swizzle_shm_to_rgba(
        mapped.as_slice(),
        state.width,
        state.height,
        state.stride,
        choice,
        false,
    )
    .ok_or(OutputCaptureError::CaptureFailed)?;

    Ok(CapturedImage {
        width: state.width,
        height: state.height,
        pixels,
    })
}

// --- zwlr-screencopy-manager-v1 output capture ---

struct ScreencopyState {
    shm: WlShm,
    frame: Option<ZwlrScreencopyFrameV1>,
    pool: Option<WlShmPool>,
    buffer: Option<WlBuffer>,
    mapped: Option<ShmBuffer>,
    width: u32,
    height: u32,
    stride: u32,
    choice: Option<ShmFormatInfo>,
    y_invert: bool,
    wait_for_buffer_done: bool,
    copied: bool,
    done: bool,
    ok: bool,
}

impl ScreencopyState {
    fn new(shm: WlShm, wait_for_buffer_done: bool) -> Self {
        Self {
            shm,
            frame: None,
            pool: None,
            buffer: None,
            mapped: None,
            width: 0,
            height: 0,
            stride: 0,
            choice: None,
            y_invert: false,
            wait_for_buffer_done,
            copied: false,
            done: false,
            ok: false,
        }
    }

    fn submit_copy(&mut self, qh: &QueueHandle<Self>) {
        if self.copied || self.done {
            return;
        }
        let (Some(frame), Some(choice)) = (&self.frame, self.choice) else {
            self.done = true;
            return;
        };
        if self.width == 0
            || self.height == 0
            || self.width > MAX_CAPTURE_DIM_PX
            || self.height > MAX_CAPTURE_DIM_PX
        {
            self.done = true;
            return;
        }
        let Some(byte_len) = (self.stride as usize).checked_mul(self.height as usize) else {
            self.done = true;
            return;
        };
        let (Ok(byte_len_i32), Ok(width_i32), Ok(height_i32), Ok(stride_i32)) = (
            i32::try_from(byte_len),
            i32::try_from(self.width),
            i32::try_from(self.height),
            i32::try_from(self.stride),
        ) else {
            self.done = true;
            return;
        };
        let Ok(mapped) = ShmBuffer::new(c"hati-screencopy", byte_len) else {
            self.done = true;
            return;
        };

        let pool = self.shm.create_pool(mapped.fd(), byte_len_i32, qh, ());
        let buffer =
            pool.create_buffer(0, width_i32, height_i32, stride_i32, choice.format, qh, ());
        frame.copy(&buffer);

        self.mapped = Some(mapped);
        self.pool = Some(pool);
        self.buffer = Some(buffer);
        self.copied = true;
    }

    fn cleanup(&mut self) {
        if let Some(frame) = self.frame.take() {
            frame.destroy();
        }
        if let Some(buffer) = self.buffer.take() {
            buffer.destroy();
        }
        if let Some(pool) = self.pool.take() {
            pool.destroy();
        }
        self.mapped = None;
    }
}

impl Drop for ScreencopyState {
    fn drop(&mut self) {
        self.cleanup();
    }
}

wayland_client::delegate_noop!(ScreencopyState: ignore WlShmPool);
wayland_client::delegate_noop!(ScreencopyState: ignore WlBuffer);

impl Dispatch<ZwlrScreencopyFrameV1, ()> for ScreencopyState {
    fn event(
        state: &mut Self,
        _: &ZwlrScreencopyFrameV1,
        event: zwlr_screencopy_frame_v1::Event,
        _: &(),
        _: &Connection,
        qh: &QueueHandle<Self>,
    ) {
        match event {
            zwlr_screencopy_frame_v1::Event::Buffer {
                format,
                width,
                height,
                stride,
            } => {
                let WEnum::Value(fmt) = format else { return };
                let Some(candidate) = classify_shm_format(fmt, true) else {
                    return;
                };
                if state
                    .choice
                    .is_none_or(|cur| candidate.priority > cur.priority)
                {
                    state.width = width;
                    state.height = height;
                    state.stride = stride;
                    state.choice = Some(candidate);
                }
                if !state.wait_for_buffer_done {
                    state.submit_copy(qh);
                }
            }
            zwlr_screencopy_frame_v1::Event::BufferDone => {
                state.submit_copy(qh);
            }
            zwlr_screencopy_frame_v1::Event::Flags {
                flags: WEnum::Value(bits),
            } => {
                state.y_invert = bits.contains(zwlr_screencopy_frame_v1::Flags::YInvert);
            }
            zwlr_screencopy_frame_v1::Event::Ready { .. } => {
                state.ok = true;
                state.done = true;
            }
            zwlr_screencopy_frame_v1::Event::Failed => {
                state.ok = false;
                state.done = true;
            }
            _ => {}
        }
    }
}

/// Captures a single frame from a Wayland output via `zwlr-screencopy-manager-v1`
/// into tightly packed 8-bit RGBA pixels.
pub fn capture_output_rgba_screencopy(
    conn: &Connection,
    shm: &WlShm,
    screencopy_mgr: &ZwlrScreencopyManagerV1,
    output: &WlOutput,
    manager_version: u32,
) -> Result<CapturedImage, OutputCaptureError> {
    let mut queue = conn.new_event_queue::<ScreencopyState>();
    let qh = queue.handle();

    let frame = screencopy_mgr.capture_output(0, output, &qh, ());
    let mut state = ScreencopyState::new(shm.clone(), manager_version >= 3);
    state.frame = Some(frame);

    run_capture_loop(conn, &mut queue, &mut state, |s| s.done)?;
    if !state.ok {
        return Err(OutputCaptureError::CaptureFailed);
    }

    let choice = state.choice.ok_or(OutputCaptureError::CaptureFailed)?;
    let mapped = state
        .mapped
        .as_ref()
        .ok_or(OutputCaptureError::CaptureFailed)?;
    let pixels = swizzle_shm_to_rgba(
        mapped.as_slice(),
        state.width,
        state.height,
        state.stride,
        choice,
        state.y_invert,
    )
    .ok_or(OutputCaptureError::CaptureFailed)?;

    Ok(CapturedImage {
        width: state.width,
        height: state.height,
        pixels,
    })
}
