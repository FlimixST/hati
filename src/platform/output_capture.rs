use std::io;
use std::os::fd::{AsFd, AsRawFd};
use std::time::{Duration, Instant};

use thiserror::Error;
use wayland_client::protocol::wl_buffer::WlBuffer;
use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_shm::WlShm;
use wayland_client::protocol::wl_shm_pool::WlShmPool;
use wayland_client::{Connection, Dispatch, QueueHandle, WEnum};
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

use crate::platform::capture::{
    classify_shm_format, MappedShm, ShmFormatInfo, MAX_CAPTURE_DIM_PX,
};
use crate::platform::types::CapturedImage;

const MAX_DISPATCH_ITERS: usize = 256;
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

struct CaptureState {
    shm: WlShm,
    source: Option<ExtImageCaptureSourceV1>,
    session: Option<ExtImageCopyCaptureSessionV1>,
    frame: Option<ExtImageCopyCaptureFrameV1>,
    pool: Option<WlShmPool>,
    buffer: Option<WlBuffer>,
    mapped: Option<MappedShm>,
    width: u32,
    height: u32,
    stride: u32,
    choice: Option<ShmFormatInfo>,
    done: bool,
    ok: bool,
}

impl CaptureState {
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

        let stride = self.width * u32::from(choice.bpp);
        let byte_len = (stride as usize) * (self.height as usize);
        let Some(mapped) = MappedShm::create(c"hati-capture", byte_len) else {
            log::warn!("output_capture: shm allocation failed");
            self.done = true;
            return;
        };

        let pool = self.shm.create_pool(mapped.fd().as_fd(), byte_len as i32, qh, ());
        let buffer = pool.create_buffer(
            0,
            self.width as i32,
            self.height as i32,
            stride as i32,
            choice.format,
            qh,
            (),
        );
        let frame = session.create_frame(qh, ());
        frame.attach_buffer(&buffer);
        frame.damage_buffer(0, 0, self.width as i32, self.height as i32);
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

impl Drop for CaptureState {
    fn drop(&mut self) {
        self.cleanup();
    }
}

wayland_client::delegate_noop!(CaptureState: ignore ExtImageCaptureSourceV1);
wayland_client::delegate_noop!(CaptureState: ignore WlShmPool);
wayland_client::delegate_noop!(CaptureState: ignore WlBuffer);

impl Dispatch<ExtImageCopyCaptureSessionV1, ()> for CaptureState {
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

impl Dispatch<ExtImageCopyCaptureFrameV1, ()> for CaptureState {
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

/// Captures a single frame from a Wayland output into tightly packed 8-bit RGBA pixels.
pub fn capture_output_rgba(
    conn: &Connection,
    shm: &WlShm,
    output_source_mgr: &ExtOutputImageCaptureSourceManagerV1,
    capture_mgr: &ExtImageCopyCaptureManagerV1,
    output: &WlOutput,
) -> Result<CapturedImage, OutputCaptureError> {
    let mut queue = conn.new_event_queue::<CaptureState>();
    let qh = queue.handle();

    let source = output_source_mgr.create_source(output, &qh, ());
    let session = capture_mgr.create_session(
        &source,
        ext_image_copy_capture_manager_v1::Options::empty(),
        &qh,
        (),
    );
    let mut state = CaptureState::new(shm.clone(), source);
    state.session = Some(session);

    let deadline = Instant::now() + CAPTURE_TIMEOUT;
    let _ = conn.flush();
    for _ in 0..MAX_DISPATCH_ITERS {
        if state.done {
            break;
        }
        queue
            .dispatch_pending(&mut state)
            .map_err(|_| OutputCaptureError::DispatchFailed)?;
        if state.done {
            break;
        }
        let _ = conn.flush();
        if let Some(guard) = queue.prepare_read() {
            let mut pfd = libc::pollfd {
                fd: guard.connection_fd().as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            };
            let ready = loop {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    break 0;
                }
                let timeout_ms = remaining.as_millis().min(i32::MAX as u128) as i32;
                // SAFETY: pfd points to a valid pollfd for 1 descriptor.
                let rc = unsafe { libc::poll(&mut pfd, 1, timeout_ms) };
                if rc < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                break rc;
            };
            if ready <= 0 {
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
        }
    }

    if !state.ok {
        return Err(OutputCaptureError::CaptureFailed);
    }

    let choice = state.choice.ok_or(OutputCaptureError::CaptureFailed)?;
    let mapped = state.mapped.as_ref().ok_or(OutputCaptureError::CaptureFailed)?;
    let src = mapped.as_slice();
    let src_len = (state.stride as usize) * (state.height as usize);
    let pixel_count = (state.width as usize) * (state.height as usize);
    if src.len() < src_len {
        return Err(OutputCaptureError::CaptureFailed);
    }

    let mut pixels = vec![0u8; pixel_count * 4];
    if choice.bpp == 4 {
        for i in (0..pixel_count * 4).step_by(4) {
            if choice.bgra {
                pixels[i] = src[i + 2];
                pixels[i + 1] = src[i + 1];
                pixels[i + 2] = src[i];
            } else {
                pixels[i] = src[i];
                pixels[i + 1] = src[i + 1];
                pixels[i + 2] = src[i + 2];
            }
            pixels[i + 3] = if choice.force_opaque { 255 } else { src[i + 3] };
        }
    } else {
        for px in 0..pixel_count {
            let s = px * 3;
            let d = px * 4;
            if choice.bgra {
                pixels[d] = src[s + 2];
                pixels[d + 1] = src[s + 1];
                pixels[d + 2] = src[s];
            } else {
                pixels[d] = src[s];
                pixels[d + 1] = src[s + 1];
                pixels[d + 2] = src[s + 2];
            }
            pixels[d + 3] = 255;
        }
    }

    Ok(CapturedImage {
        width: state.width,
        height: state.height,
        pixels,
    })
}
