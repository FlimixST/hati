//! Wayland clipboard backed by SCTK `data_device_manager`.

use std::io;
use std::os::fd::OwnedFd;
use std::time::{Duration, Instant};

use hati_core::fd_io::{DrainStatus, write_all_timeout};
use hati_core::{drain_fd, poll_fd_until, set_nonblock};
use rustix::event::PollFlags;
use smithay_client_toolkit::data_device_manager::data_device::{DataDevice, DataDeviceHandler};
use smithay_client_toolkit::data_device_manager::data_offer::{
    DataOfferHandler, DragOffer, SelectionOffer,
};
use smithay_client_toolkit::data_device_manager::data_source::{
    CopyPasteSource, DataSourceHandler,
};
use smithay_client_toolkit::data_device_manager::{DataDeviceManagerState, WritePipe};
use wayland_client::protocol::wl_data_device::WlDataDevice;
use wayland_client::protocol::wl_data_device_manager::DndAction;
use wayland_client::protocol::wl_data_source::WlDataSource;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::protocol::wl_surface::WlSurface;
use wayland_client::{Connection, Proxy, QueueHandle};

use crate::wayland::WaylandState;

const CLIPBOARD_MAX_BYTES: usize = 4 * 1024 * 1024;
const CLIPBOARD_RECV_TIMEOUT: Duration = Duration::from_millis(500);
const CLIPBOARD_SEND_TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(crate) struct ClipboardState {
    pub data_device_manager: Option<DataDeviceManagerState>,
    data_device: Option<DataDevice>,
    clipboard_offer: Option<SelectionOffer>,
    clipboard_source: Option<CopyPasteSource>,
    clipboard_data: Vec<u8>,
    clipboard_is_image: bool,
}

impl ClipboardState {
    pub fn ensure_data_device(&mut self, seat: Option<&WlSeat>, qh: &QueueHandle<WaylandState>) {
        if self.data_device.is_some() {
            return;
        }
        if let (Some(mgr), Some(seat)) = (&self.data_device_manager, seat) {
            self.data_device = Some(mgr.get_data_device(qh, seat));
        }
    }

    pub fn clear_data_device(&mut self) {
        self.clipboard_offer = None;
        self.data_device = None;
    }

    pub fn set_bytes(
        &mut self,
        conn: &Connection,
        qh: &QueueHandle<WaylandState>,
        serial: u32,
        data: &[u8],
        is_image: bool,
    ) -> bool {
        let (Some(mgr), Some(dev)) = (&self.data_device_manager, &self.data_device) else {
            return false;
        };

        self.clipboard_data = data.to_vec();
        self.clipboard_is_image = is_image;

        let source = if is_image {
            mgr.create_copy_paste_source(qh, ["image/png"])
        } else {
            mgr.create_copy_paste_source(qh, ["text/plain;charset=utf-8", "text/plain"])
        };
        source.set_selection(dev, serial);
        self.clipboard_source = Some(source);

        if let Err(err) = conn.flush()
            && !matches!(
                err,
                wayland_client::backend::WaylandError::Io(ref io_err)
                    if io_err.kind() == io::ErrorKind::WouldBlock
            )
        {
            log::warn!("wayland: clipboard flush failed: {err}");
        }
        true
    }

    pub fn get_text(&self, conn: &Connection) -> Option<String> {
        // Fast-path when we own the current text selection.
        if self.clipboard_source.is_some() && !self.clipboard_is_image {
            return Some(String::from_utf8_lossy(&self.clipboard_data).into_owned());
        }
        let offer = self.clipboard_offer.as_ref()?;
        let mime = offer.with_mime_types(|mimes| {
            if mimes.iter().any(|m| m == "text/plain;charset=utf-8") {
                Some("text/plain;charset=utf-8")
            } else if mimes.iter().any(|m| m == "text/plain") {
                Some("text/plain")
            } else {
                None
            }
        })?;

        let read_pipe = offer.receive(mime.to_string()).ok()?;
        let _ = set_nonblock(&read_pipe);
        if let Err(err) = conn.flush()
            && !matches!(
                err,
                wayland_client::backend::WaylandError::Io(ref io_err)
                    if io_err.kind() == io::ErrorKind::WouldBlock
            )
        {
            log::warn!("wayland: clipboard receive flush failed: {err}");
        }

        let mut out = Vec::new();
        let deadline = Instant::now() + CLIPBOARD_RECV_TIMEOUT;
        let mut got_eof = false;

        while out.len() < CLIPBOARD_MAX_BYTES {
            let ready = match poll_fd_until(&read_pipe, PollFlags::IN, deadline) {
                Ok(r) => r,
                Err(_) => break,
            };
            if !ready {
                break;
            }
            let remaining = CLIPBOARD_MAX_BYTES - out.len();
            match drain_fd(&read_pipe, &mut out, remaining) {
                Ok(DrainStatus::Eof) => {
                    got_eof = true;
                    break;
                }
                Ok(DrainStatus::LimitReached) => break,
                Ok(DrainStatus::WouldBlock) => continue,
                Err(_) => {
                    got_eof = true;
                    break;
                }
            }
        }
        if out.is_empty() && !got_eof {
            return None;
        }
        Some(String::from_utf8_lossy(&out).into_owned())
    }

    pub fn destroy(&mut self) {
        self.clipboard_source = None;
        self.clipboard_offer = None;
        self.data_device = None;
        self.data_device_manager = None;
    }
}

impl DataDeviceHandler for WaylandState {
    fn enter(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataDevice,
        _: f64,
        _: f64,
        _: &WlSurface,
    ) {
    }

    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}

    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice, _: f64, _: f64) {}

    fn selection(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {
        self.clipboard.clipboard_offer = self
            .clipboard
            .data_device
            .as_ref()
            .and_then(|dev| dev.data().selection_offer());
    }

    fn drop_performed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataDevice) {}
}

impl DataOfferHandler for WaylandState {
    fn source_actions(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }

    fn selected_action(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &mut DragOffer,
        _: DndAction,
    ) {
    }
}

impl DataSourceHandler for WaylandState {
    fn accept_mime(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        _: &WlDataSource,
        _: Option<String>,
    ) {
    }

    fn send_request(
        &mut self,
        _: &Connection,
        _: &QueueHandle<Self>,
        source: &WlDataSource,
        mime: String,
        write_pipe: WritePipe,
    ) {
        let clip = &self.clipboard;
        if clip
            .clipboard_source
            .as_ref()
            .is_none_or(|s| s.inner().id() != source.id())
        {
            return;
        }
        let mime_matches = if clip.clipboard_is_image {
            mime == "image/png"
        } else {
            mime == "text/plain;charset=utf-8" || mime == "text/plain"
        };
        if !mime_matches {
            return;
        }
        // Offload blocking pipe writes so dispatch_pending never stalls the main loop.
        let data = clip.clipboard_data.clone();
        let fd = OwnedFd::from(write_pipe);
        if let Err(err) = std::thread::Builder::new()
            .name("hati-clip-send".to_string())
            .spawn(move || {
                if let Err(err) = set_nonblock(&fd) {
                    log::warn!("wayland: failed to set clipboard pipe non-blocking: {err}");
                }
                if let Err(err) = write_all_timeout(&fd, &data, CLIPBOARD_SEND_TIMEOUT) {
                    log::debug!("wayland: clipboard send ended: {err}");
                }
            })
        {
            log::warn!("wayland: failed to spawn clipboard writer thread: {err}");
        }
    }

    fn cancelled(&mut self, _: &Connection, _: &QueueHandle<Self>, source: &WlDataSource) {
        if self
            .clipboard
            .clipboard_source
            .as_ref()
            .is_some_and(|s| s.inner().id() == source.id())
        {
            self.clipboard.clipboard_source = None;
        }
    }

    fn dnd_dropped(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn dnd_finished(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource) {}

    fn action(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &WlDataSource, _: DndAction) {}
}
