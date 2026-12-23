use std::collections::HashMap;

use wayland_client::protocol::wl_output::WlOutput;
use wayland_client::protocol::wl_seat::WlSeat;
use wayland_client::{Proxy, WEnum};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_group_handle_v1::{
    self, ExtWorkspaceGroupHandleV1,
};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_handle_v1::{
    self, ExtWorkspaceHandleV1,
};
use wayland_protocols::ext::workspace::v1::client::ext_workspace_manager_v1::{
    self, ExtWorkspaceManagerV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_handle_v1::{
    self, ZwlrForeignToplevelHandleV1,
};
use wayland_protocols_wlr::foreign_toplevel::v1::client::zwlr_foreign_toplevel_manager_v1::{
    self, ZwlrForeignToplevelManagerV1,
};

use crate::platform::types::{OutputInfo, WmSnapshot, WmWindow, WmWorkspace};

#[derive(Debug, Clone, Copy)]
pub struct WorkspaceGroupData(pub usize);

#[derive(Debug, Clone, Copy)]
pub struct WorkspaceHandleData(pub usize);

#[derive(Debug, Clone, Copy)]
pub struct ForeignToplevelData(pub u32);

struct WorkspaceGroupEntry {
    handle: ExtWorkspaceGroupHandleV1,
    outputs: Vec<WlOutput>,
    workspaces: Vec<usize>,
}

struct WorkspaceEntry {
    handle: ExtWorkspaceHandleV1,
    id: String,
    name: String,
    active: bool,
    urgent: bool,
    hidden: bool,
    coords: Vec<u32>,
}

impl WorkspaceEntry {
    fn label(&self) -> &str {
        if !self.name.is_empty() {
            &self.name
        } else {
            &self.id
        }
    }
}

struct ToplevelEntry {
    id: u32,
    handle: ZwlrForeignToplevelHandleV1,
    title: String,
    app_id: String,
    output: Option<WlOutput>,
    activated: bool,
    fullscreen: bool,
    minimized: bool,
    maximized: bool,
}

/// Wayland compositor state tracker backed by `ext-workspace-v1` and
/// `wlr-foreign-toplevel-management-unstable-v1`.
pub struct WmTracker {
    pub(crate) workspace_mgr: Option<ExtWorkspaceManagerV1>,
    pub(crate) toplevel_mgr: Option<ZwlrForeignToplevelManagerV1>,
    groups: Vec<Option<WorkspaceGroupEntry>>,
    workspaces: Vec<Option<WorkspaceEntry>>,
    toplevels: Vec<ToplevelEntry>,
    next_toplevel_id: u32,
    pub dirty: bool,
}

impl Default for WmTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl WmTracker {
    pub fn new() -> Self {
        Self {
            workspace_mgr: None,
            toplevel_mgr: None,
            groups: Vec::new(),
            workspaces: Vec::new(),
            toplevels: Vec::new(),
            next_toplevel_id: 1,
            dirty: false,
        }
    }

    pub fn bind_workspace_manager(&mut self, mgr: ExtWorkspaceManagerV1) {
        if let Some(old) = self.workspace_mgr.replace(mgr) {
            old.stop();
        }
    }

    pub fn bind_toplevel_manager(&mut self, mgr: ZwlrForeignToplevelManagerV1) {
        if let Some(old) = self.toplevel_mgr.replace(mgr) {
            old.stop();
        }
    }

    pub fn available(&self) -> bool {
        self.workspace_mgr.is_some() || self.toplevel_mgr.is_some()
    }

    pub fn take_dirty(&mut self) -> bool {
        let d = self.dirty;
        self.dirty = false;
        d
    }

    pub fn deinit(&mut self) {
        for group in self.groups.drain(..).flatten() {
            group.handle.destroy();
        }
        for ws in self.workspaces.drain(..).flatten() {
            ws.handle.destroy();
        }
        for tl in self.toplevels.drain(..) {
            tl.handle.destroy();
        }
        if let Some(mgr) = self.workspace_mgr.take() {
            mgr.stop();
        }
        if let Some(mgr) = self.toplevel_mgr.take() {
            mgr.stop();
        }
        self.dirty = false;
    }

    pub fn activate_workspace(&self, target: &str) -> bool {
        let Some(mgr) = &self.workspace_mgr else {
            return false;
        };
        let target_num = target.parse::<usize>().ok();
        let mut visible_idx: usize = 0;

        for ws in self.workspaces.iter().flatten() {
            if ws.hidden {
                continue;
            }
            visible_idx += 1;
            let by_name = ws.label() == target;
            let by_id = !ws.id.is_empty() && ws.id == target;
            let by_idx = target_num == Some(visible_idx);
            if by_name || by_id || by_idx {
                ws.handle.activate();
                mgr.commit();
                return true;
            }
        }
        false
    }

    pub fn activate_toplevel(&self, id: u32, seat: Option<&WlSeat>) -> bool {
        let Some(seat) = seat else {
            return false;
        };
        for tl in &self.toplevels {
            if tl.id == id {
                tl.handle.activate(seat);
                return true;
            }
        }
        false
    }

    pub fn activate_window_id(&self, id: &str, seat: Option<&WlSeat>) -> bool {
        let Ok(num) = id.parse::<u32>() else {
            return false;
        };
        self.activate_toplevel(num, seat)
    }

    pub fn close_toplevel(&self, id: u32) -> bool {
        for tl in &self.toplevels {
            if tl.id == id {
                tl.handle.close();
                return true;
            }
        }
        false
    }

    pub fn close_window_id(&self, id: &str) -> bool {
        let Ok(num) = id.parse::<u32>() else {
            return false;
        };
        self.close_toplevel(num)
    }

    pub fn snapshot(
        &self,
        outputs: &[OutputInfo],
        output_names_by_id: &HashMap<wayland_client::backend::ObjectId, String>,
    ) -> WmSnapshot {
        let mut ws_output: HashMap<usize, String> = HashMap::new();
        for group in self.groups.iter().flatten() {
            let out_name = group
                .outputs
                .first()
                .and_then(|o| output_names_by_id.get(&o.id()))
                .cloned()
                .unwrap_or_default();
            if !out_name.is_empty() {
                for &ws_idx in &group.workspaces {
                    ws_output.insert(ws_idx, out_name.clone());
                }
            }
        }

        let mut workspaces = Vec::new();
        for (idx, slot) in self.workspaces.iter().enumerate() {
            let Some(ws) = slot else { continue };
            workspaces.push(WmWorkspace {
                id: if ws.id.is_empty() {
                    ws.name.clone()
                } else {
                    ws.id.clone()
                },
                name: ws.label().to_string(),
                output: ws_output.get(&idx).cloned().unwrap_or_default(),
                active: ws.active,
                urgent: ws.urgent,
                hidden: ws.hidden,
                coords: ws.coords.clone(),
            });
        }

        let mut windows = Vec::with_capacity(self.toplevels.len());
        for tl in &self.toplevels {
            let out_name = tl
                .output
                .as_ref()
                .and_then(|o| output_names_by_id.get(&o.id()))
                .cloned()
                .unwrap_or_default();
            windows.push(WmWindow {
                id: tl.id.to_string(),
                app_id: tl.app_id.clone(),
                title: tl.title.clone(),
                output: out_name,
                activated: tl.activated,
                maximized: tl.maximized,
                minimized: tl.minimized,
                fullscreen: tl.fullscreen,
            });
        }

        WmSnapshot {
            workspaces,
            windows,
            outputs: outputs.to_vec(),
        }
    }

    pub(crate) fn alloc_or_find_group(&mut self, handle: &ExtWorkspaceGroupHandleV1) -> usize {
        let target_id = handle.id();
        if let Some(pos) = self
            .groups
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|g| g.handle.id() == target_id))
        {
            return pos;
        }
        self.alloc_group_slot(handle.clone())
    }

    pub(crate) fn alloc_or_find_workspace(&mut self, handle: &ExtWorkspaceHandleV1) -> usize {
        if let Some(pos) = self.find_workspace_index(handle) {
            return pos;
        }
        self.alloc_workspace_slot(handle.clone())
    }

    pub(crate) fn find_toplevel_id(&self, handle: &ZwlrForeignToplevelHandleV1) -> Option<u32> {
        let target_id = handle.id();
        self.toplevels
            .iter()
            .find(|t| t.handle.id() == target_id)
            .map(|t| t.id)
    }

    pub(crate) fn alloc_group_slot(&mut self, handle: ExtWorkspaceGroupHandleV1) -> usize {
        for (idx, slot) in self.groups.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(WorkspaceGroupEntry {
                    handle,
                    outputs: Vec::new(),
                    workspaces: Vec::new(),
                });
                return idx;
            }
        }
        let idx = self.groups.len();
        self.groups.push(Some(WorkspaceGroupEntry {
            handle,
            outputs: Vec::new(),
            workspaces: Vec::new(),
        }));
        idx
    }

    pub(crate) fn alloc_workspace_slot(&mut self, handle: ExtWorkspaceHandleV1) -> usize {
        for (idx, slot) in self.workspaces.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(WorkspaceEntry {
                    handle,
                    id: String::new(),
                    name: String::new(),
                    active: false,
                    urgent: false,
                    hidden: false,
                    coords: Vec::new(),
                });
                return idx;
            }
        }
        let idx = self.workspaces.len();
        self.workspaces.push(Some(WorkspaceEntry {
            handle,
            id: String::new(),
            name: String::new(),
            active: false,
            urgent: false,
            hidden: false,
            coords: Vec::new(),
        }));
        idx
    }

    pub(crate) fn alloc_toplevel_id(&mut self, handle: ZwlrForeignToplevelHandleV1) -> u32 {
        let id = self.next_toplevel_id;
        self.next_toplevel_id = self.next_toplevel_id.wrapping_add(1);
        if self.next_toplevel_id == 0 {
            self.next_toplevel_id = 1;
        }
        self.toplevels.push(ToplevelEntry {
            id,
            handle,
            title: String::new(),
            app_id: String::new(),
            output: None,
            activated: false,
            fullscreen: false,
            minimized: false,
            maximized: false,
        });
        id
    }

    pub(crate) fn on_workspace_manager_event(&mut self, event: ext_workspace_manager_v1::Event) {
        match event {
            ext_workspace_manager_v1::Event::Done => {
                self.dirty = true;
            }
            ext_workspace_manager_v1::Event::Finished => {
                self.workspace_mgr = None;
            }
            _ => {}
        }
    }

    pub(crate) fn on_workspace_group_event(
        &mut self,
        group_idx: usize,
        event: ext_workspace_group_handle_v1::Event,
    ) {
        match event {
            ext_workspace_group_handle_v1::Event::OutputEnter { output } => {
                if let Some(Some(group)) = self.groups.get_mut(group_idx) {
                    if !group.outputs.iter().any(|o| o.id() == output.id()) {
                        group.outputs.push(output);
                    }
                }
            }
            ext_workspace_group_handle_v1::Event::OutputLeave { output } => {
                if let Some(Some(group)) = self.groups.get_mut(group_idx) {
                    group.outputs.retain(|o| o.id() != output.id());
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { workspace } => {
                if let Some(ws_idx) = self.find_workspace_index(&workspace) {
                    if let Some(Some(group)) = self.groups.get_mut(group_idx) {
                        if !group.workspaces.contains(&ws_idx) {
                            group.workspaces.push(ws_idx);
                        }
                    }
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => {
                if let Some(ws_idx) = self.find_workspace_index(&workspace) {
                    if let Some(Some(group)) = self.groups.get_mut(group_idx) {
                        group.workspaces.retain(|&idx| idx != ws_idx);
                    }
                }
            }
            ext_workspace_group_handle_v1::Event::Removed => {
                if let Some(slot) = self.groups.get_mut(group_idx) {
                    if let Some(group) = slot.take() {
                        group.handle.destroy();
                    }
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    pub(crate) fn on_workspace_event(
        &mut self,
        ws_idx: usize,
        event: ext_workspace_handle_v1::Event,
    ) {
        match event {
            ext_workspace_handle_v1::Event::Id { id } => {
                if let Some(Some(ws)) = self.workspaces.get_mut(ws_idx) {
                    ws.id = id;
                }
            }
            ext_workspace_handle_v1::Event::Name { name } => {
                if let Some(Some(ws)) = self.workspaces.get_mut(ws_idx) {
                    ws.name = name;
                }
            }
            ext_workspace_handle_v1::Event::Coordinates { coordinates } => {
                if let Some(Some(ws)) = self.workspaces.get_mut(ws_idx) {
                    ws.coords = coordinates
                        .chunks_exact(4)
                        .map(|c| u32::from_ne_bytes([c[0], c[1], c[2], c[3]]))
                        .collect();
                }
            }
            ext_workspace_handle_v1::Event::State { state } => {
                if let Some(Some(ws)) = self.workspaces.get_mut(ws_idx) {
                    if let WEnum::Value(bits) = state {
                        ws.active = bits.contains(ext_workspace_handle_v1::State::Active);
                        ws.urgent = bits.contains(ext_workspace_handle_v1::State::Urgent);
                        ws.hidden = bits.contains(ext_workspace_handle_v1::State::Hidden);
                    }
                }
            }
            ext_workspace_handle_v1::Event::Removed => {
                for group in self.groups.iter_mut().flatten() {
                    group.workspaces.retain(|&idx| idx != ws_idx);
                }
                if let Some(slot) = self.workspaces.get_mut(ws_idx) {
                    if let Some(ws) = slot.take() {
                        ws.handle.destroy();
                    }
                }
                self.dirty = true;
            }
            _ => {}
        }
    }

    pub(crate) fn on_toplevel_manager_event(
        &mut self,
        event: zwlr_foreign_toplevel_manager_v1::Event,
    ) {
        if let zwlr_foreign_toplevel_manager_v1::Event::Finished = event {
            self.toplevel_mgr = None;
        }
    }

    pub(crate) fn on_toplevel_event(
        &mut self,
        id: u32,
        event: zwlr_foreign_toplevel_handle_v1::Event,
    ) {
        match event {
            zwlr_foreign_toplevel_handle_v1::Event::Title { title } => {
                if let Some(tl) = self.toplevels.iter_mut().find(|t| t.id == id) {
                    tl.title = title;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::AppId { app_id } => {
                if let Some(tl) = self.toplevels.iter_mut().find(|t| t.id == id) {
                    tl.app_id = app_id;
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter { output } => {
                if let Some(tl) = self.toplevels.iter_mut().find(|t| t.id == id) {
                    tl.output = Some(output);
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output } => {
                if let Some(tl) = self.toplevels.iter_mut().find(|t| t.id == id) {
                    if tl.output.as_ref().is_some_and(|o| o.id() == output.id()) {
                        tl.output = None;
                    }
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state } => {
                if let Some(tl) = self.toplevels.iter_mut().find(|t| t.id == id) {
                    tl.activated = false;
                    tl.fullscreen = false;
                    tl.minimized = false;
                    tl.maximized = false;
                    for chunk in state.chunks_exact(4) {
                        let raw = u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                        if raw == zwlr_foreign_toplevel_handle_v1::State::Activated as u32 {
                            tl.activated = true;
                        } else if raw == zwlr_foreign_toplevel_handle_v1::State::Fullscreen as u32 {
                            tl.fullscreen = true;
                        } else if raw == zwlr_foreign_toplevel_handle_v1::State::Minimized as u32 {
                            tl.minimized = true;
                        } else if raw == zwlr_foreign_toplevel_handle_v1::State::Maximized as u32 {
                            tl.maximized = true;
                        }
                    }
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::Done => {
                self.dirty = true;
            }
            zwlr_foreign_toplevel_handle_v1::Event::Closed => {
                if let Some(pos) = self.toplevels.iter().position(|t| t.id == id) {
                    let tl = self.toplevels.remove(pos);
                    tl.handle.destroy();
                    self.dirty = true;
                }
            }
            _ => {}
        }
    }

    fn find_workspace_index(&self, handle: &ExtWorkspaceHandleV1) -> Option<usize> {
        let target_id = handle.id();
        self.workspaces
            .iter()
            .position(|slot| slot.as_ref().is_some_and(|ws| ws.handle.id() == target_id))
    }
}
