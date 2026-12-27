//! Wayland clipboard (`wl_data_device`) send, receive, and offer lifecycle.

use std::io;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use hati_core::fd_io::{DrainStatus, write_all_timeout};
use hati_core::{drain_fd, poll_fd_until, set_nonblock};
use rustix::event::PollFlags;
use rustix::pipe::{PipeFlags, pipe_with};
use wayland_client::protocol::wl_data_device::{self, WlDataDevice};
use wayland_client::protocol::wl_data_device_manager::WlDataDeviceManager;
use wayland_client::protocol::wl_data_offer::{self, WlDataOffer};
use wayland_client::protocol::wl_data_source::{self, WlDataSource};
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};

use crate::wayland::WaylandState;

const CLIPBOARD_MAX_BYTES: usize = 4 * 1024 * 1024;
const CLIPBOARD_RECV_TIMEOUT: Duration = Duration::from_millis(500);
const CLIPBOARD_SEND_TIMEOUT: Duration = Duration::from_millis(200);
const MAX_PENDING_OFFERS: usize = 16;

#[derive(Default)]
pub(crate) struct ClipboardState {
    pub data_device_manager: Option<WlDataDeviceManager>,
    pub data_device: Option<WlDataDevice>,
    pending_offers: Vec<(WlDataOffer, Option<&'static str>)>,
    clipboard_offer: Option<WlDataOffer>,
    clipboard_offer_mime: Option<&'static str>,
    clipboard_source: Option<WlDataSource>,
    clipboard_data: Vec<u8>,
    clipboard_is_image: bool,
}

impl ClipboardState {
    pub fn ensure_data_device(&mut self, seat: Option<&WlSeat>, qh: &QueueHandle<WaylandState>) {
        if self.data_device.is_some() {
            return;
        }
        if let (Some(mgr), Some(seat)) = (&self.data_device_manager, seat) {
            self.data_device = Some(mgr.get_data_device(seat, qh, ()));
        }
    }

    pub fn set_bytes(
        &mut self,
        conn: &Connection,
        qh: &QueueHandle<WaylandState>,
        serial: u32,
        data: &[u8],
        is_image: bool,
    ) -> bool {
        let (Some(mgr), Some(dev)) = (self.data_device_manager.clone(), self.data_device.clone())
        else {
            return false;
        };

        self.clipboard_data = data.to_vec();
        self.clipboard_is_image = is_image;

        if let Some(old) = self.clipboard_source.take() {
            old.destroy();
        }
        let source = mgr.create_data_source(qh, ());
        if is_image {
            source.offer("image/png".to_string());
        } else {
            source.offer("text/plain;charset=utf-8".to_string());
            source.offer("text/plain".to_string());
        }
        dev.set_selection(Some(&source), serial);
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
        let mime = self.clipboard_offer_mime?;

        let (read_fd, write_fd) = pipe_with(PipeFlags::CLOEXEC | PipeFlags::NONBLOCK).ok()?;
        offer.receive(mime.to_string(), write_fd.as_fd());
        // Drop write end immediately so we observe EOF once the sender closes its dup.
        drop(write_fd);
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
            let ready = match poll_fd_until(&read_fd, PollFlags::IN, deadline) {
                Ok(r) => r,
                Err(_) => break,
            };
            if !ready {
                break;
            }
            let remaining = CLIPBOARD_MAX_BYTES - out.len();
            match drain_fd(&read_fd, &mut out, remaining) {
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
        if let Some(src) = self.clipboard_source.take() {
            src.destroy();
        }
        if let Some(offer) = self.clipboard_offer.take() {
            offer.destroy();
        }
        for (offer, _) in self.pending_offers.drain(..) {
            offer.destroy();
        }
        if let Some(dev) = self.data_device.take() {
            dev.release();
        }
        self.data_device_manager = None;
    }
}

impl Dispatch<WlDataDevice, ()> for WaylandState {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wl_data_device::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let clip = &mut state.clipboard;
        match event {
            wl_data_device::Event::DataOffer { id } => {
                if clip.pending_offers.len() >= MAX_PENDING_OFFERS {
                    let (old, _) = clip.pending_offers.remove(0);
                    old.destroy();
                }
                clip.pending_offers.push((id, None));
            }
            wl_data_device::Event::Enter {
                id: Some(dnd_offer),
                ..
            } => {
                // Drag-and-drop offers are not consumed; destroy them immediately to avoid leaks.
                let target_id = dnd_offer.id();
                if let Some(pos) = clip
                    .pending_offers
                    .iter()
                    .position(|(o, _)| o.id() == target_id)
                {
                    let (old, _) = clip.pending_offers.remove(pos);
                    old.destroy();
                } else {
                    dnd_offer.destroy();
                }
            }
            wl_data_device::Event::Selection { id } => {
                let incoming_id = id.as_ref().map(Proxy::id);
                if let Some(old) = clip.clipboard_offer.take()
                    && incoming_id.as_ref() != Some(&old.id())
                {
                    old.destroy();
                }
                clip.clipboard_offer = id;
                if let Some(target_id) = incoming_id {
                    if let Some(pos) = clip
                        .pending_offers
                        .iter()
                        .position(|(o, _)| o.id() == target_id)
                    {
                        let (_, mime) = clip.pending_offers.remove(pos);
                        clip.clipboard_offer_mime = mime;
                    } else {
                        clip.clipboard_offer_mime = None;
                    }
                } else {
                    clip.clipboard_offer_mime = None;
                }
            }
            _ => {}
        }
    }

    wayland_client::event_created_child!(WaylandState, WlDataDevice, [
        wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

impl Dispatch<WlDataOffer, ()> for WaylandState {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wl_data_offer::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let wl_data_offer::Event::Offer { mime_type } = event else {
            return;
        };
        let clip = &mut state.clipboard;
        let offer_id = offer.id();
        let slot = if let Some((_, mime)) = clip
            .pending_offers
            .iter_mut()
            .find(|(o, _)| o.id() == offer_id)
        {
            mime
        } else if clip
            .clipboard_offer
            .as_ref()
            .is_some_and(|o| o.id() == offer_id)
        {
            &mut clip.clipboard_offer_mime
        } else {
            return;
        };
        if mime_type == "text/plain;charset=utf-8" {
            *slot = Some("text/plain;charset=utf-8");
        } else if mime_type == "text/plain" && slot.is_none() {
            *slot = Some("text/plain");
        }
    }
}

impl Dispatch<WlDataSource, ()> for WaylandState {
    fn event(
        state: &mut Self,
        source: &WlDataSource,
        event: wl_data_source::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        let clip = &mut state.clipboard;
        match event {
            wl_data_source::Event::Send { mime_type, fd } => {
                if clip
                    .clipboard_source
                    .as_ref()
                    .is_none_or(|s| s.id() != source.id())
                {
                    return;
                }
                let mime_matches = if clip.clipboard_is_image {
                    mime_type == "image/png"
                } else {
                    mime_type == "text/plain;charset=utf-8" || mime_type == "text/plain"
                };
                if !mime_matches {
                    return;
                }
                // Offload blocking pipe writes so dispatch_pending never stalls the main loop.
                let data = clip.clipboard_data.clone();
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
            wl_data_source::Event::Cancelled => {
                if clip
                    .clipboard_source
                    .as_ref()
                    .is_some_and(|s| s.id() == source.id())
                {
                    clip.clipboard_source = None;
                }
                source.destroy();
            }
            _ => {}
        }
    }
}
