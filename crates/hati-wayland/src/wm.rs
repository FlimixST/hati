//! Compositor workspace and foreign-toplevel state tracking.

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

use crate::types::{OutputInfo, WmSnapshot, WmWindow, WmWorkspace};

/// 4-tier matching priority used to correlate `ext-foreign-toplevel-list-v1`
/// entries with `zwlr-foreign-toplevel-management-v1` or UI queries:
/// `identifier` -> `app_id + title` -> `title` -> `app_id`.
pub fn match_toplevel_index<'a, I>(items: I, id: &str, app_id: &str, title: &str) -> Option<usize>
where
    I: Clone + Iterator<Item = (usize, &'a str, &'a str, &'a str)>,
{
    if !id.is_empty()
        && let Some((idx, _, _, _)) = items.clone().find(|(_, item_id, _, _)| *item_id == id)
    {
        return Some(idx);
    }
    if !app_id.is_empty()
        && !title.is_empty()
        && let Some((idx, _, _, _)) = items.clone().find(|(_, _, item_app, item_title)| {
            item_app.eq_ignore_ascii_case(app_id) && *item_title == title
        })
    {
        return Some(idx);
    }
    if !title.is_empty()
        && let Some((idx, _, _, _)) = items
            .clone()
            .find(|(_, _, _, item_title)| *item_title == title)
    {
        return Some(idx);
    }
    if !app_id.is_empty()
        && let Some((idx, _, _, _)) = items
            .clone()
            .find(|(_, _, item_app, _)| item_app.eq_ignore_ascii_case(app_id))
    {
        return Some(idx);
    }
    None
}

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
    outputs: Vec<WlOutput>,
    activated: bool,
    fullscreen: bool,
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
        self.clear_workspaces();
        if let Some(old) = self.workspace_mgr.replace(mgr) {
            old.stop();
        }
    }

    pub fn bind_toplevel_manager(&mut self, mgr: ZwlrForeignToplevelManagerV1) {
        self.clear_toplevels();
        if let Some(old) = self.toplevel_mgr.replace(mgr) {
            old.stop();
        }
    }

    fn clear_workspaces(&mut self) {
        for group in self.groups.drain(..).flatten() {
            group.handle.destroy();
        }
        for ws in self.workspaces.drain(..).flatten() {
            ws.handle.destroy();
        }
    }

    fn clear_toplevels(&mut self) {
        for tl in self.toplevels.drain(..) {
            tl.handle.destroy();
        }
    }

    pub fn available(&self) -> bool {
        self.workspace_mgr.is_some() || self.toplevel_mgr.is_some()
    }

    pub fn take_dirty(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    pub fn activate_workspace(&self, target: &str) -> bool {
        let Some(mgr) = &self.workspace_mgr else {
            return false;
        };
        let target_num = target.parse::<usize>().ok();
        let mut visible_idx: usize = 0;
        let mut idx_fallback = None;

        for ws in self.workspaces.iter().flatten() {
            if ws.hidden {
                continue;
            }
            visible_idx += 1;
            let by_name = ws.label() == target;
            let by_id = !ws.id.is_empty() && ws.id == target;
            if by_name || by_id {
                ws.handle.activate();
                mgr.commit();
                return true;
            }
            if target_num == Some(visible_idx) && idx_fallback.is_none() {
                idx_fallback = Some(&ws.handle);
            }
        }
        if let Some(handle) = idx_fallback {
            handle.activate();
            mgr.commit();
            return true;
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

    pub fn close_toplevel(&self, id: u32) -> bool {
        for tl in &self.toplevels {
            if tl.id == id {
                tl.handle.close();
                return true;
            }
        }
        false
    }

    pub fn snapshot(
        &self,
        outputs: &[OutputInfo],
        output_names_by_id: &HashMap<u32, String>,
    ) -> WmSnapshot {
        let mut ws_output: HashMap<usize, String> = HashMap::new();
        for group in self.groups.iter().flatten() {
            let out_name = group
                .outputs
                .first()
                .and_then(|o| output_names_by_id.get(&o.id().protocol_id()))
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
            });
        }

        let mut windows = Vec::with_capacity(self.toplevels.len());
        for tl in &self.toplevels {
            let out_name = tl
                .outputs
                .first()
                .and_then(|o| output_names_by_id.get(&o.id().protocol_id()))
                .cloned()
                .unwrap_or_default();
            windows.push(WmWindow {
                id: tl.id.to_string(),
                app_id: tl.app_id.clone(),
                title: tl.title.clone(),
                output: out_name,
                activated: tl.activated,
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

    fn alloc_group_slot(&mut self, handle: ExtWorkspaceGroupHandleV1) -> usize {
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

    fn alloc_workspace_slot(&mut self, handle: ExtWorkspaceHandleV1) -> usize {
        for (idx, slot) in self.workspaces.iter_mut().enumerate() {
            if slot.is_none() {
                *slot = Some(WorkspaceEntry {
                    handle,
                    id: String::new(),
                    name: String::new(),
                    active: false,
                    urgent: false,
                    hidden: false,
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
            outputs: Vec::new(),
            activated: false,
            fullscreen: false,
        });
        id
    }

    pub(crate) fn on_workspace_manager_event(&mut self, event: ext_workspace_manager_v1::Event) {
        match event {
            ext_workspace_manager_v1::Event::WorkspaceGroup { workspace_group } => {
                self.alloc_or_find_group(&workspace_group);
            }
            ext_workspace_manager_v1::Event::Workspace { workspace } => {
                self.alloc_or_find_workspace(&workspace);
            }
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
                if let Some(Some(group)) = self.groups.get_mut(group_idx)
                    && !group.outputs.iter().any(|o| o.id() == output.id())
                {
                    group.outputs.push(output);
                }
            }
            ext_workspace_group_handle_v1::Event::OutputLeave { output } => {
                if let Some(Some(group)) = self.groups.get_mut(group_idx) {
                    group.outputs.retain(|o| o.id() != output.id());
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceEnter { workspace } => {
                // Allocate the workspace slot if the compositor sends WorkspaceEnter before
                // any per-workspace event has populated it.
                let ws_idx = self.alloc_or_find_workspace(&workspace);
                if let Some(Some(group)) = self.groups.get_mut(group_idx)
                    && !group.workspaces.contains(&ws_idx)
                {
                    group.workspaces.push(ws_idx);
                }
            }
            ext_workspace_group_handle_v1::Event::WorkspaceLeave { workspace } => {
                if let Some(ws_idx) = self.find_workspace_index(&workspace)
                    && let Some(Some(group)) = self.groups.get_mut(group_idx)
                {
                    group.workspaces.retain(|&idx| idx != ws_idx);
                }
            }
            ext_workspace_group_handle_v1::Event::Removed => {
                if let Some(slot) = self.groups.get_mut(group_idx)
                    && let Some(group) = slot.take()
                {
                    group.handle.destroy();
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
            ext_workspace_handle_v1::Event::State { state } => {
                if let Some(Some(ws)) = self.workspaces.get_mut(ws_idx)
                    && let WEnum::Value(bits) = state
                {
                    ws.active = bits.contains(ext_workspace_handle_v1::State::Active);
                    ws.urgent = bits.contains(ext_workspace_handle_v1::State::Urgent);
                    ws.hidden = bits.contains(ext_workspace_handle_v1::State::Hidden);
                }
            }
            ext_workspace_handle_v1::Event::Removed => {
                for group in self.groups.iter_mut().flatten() {
                    group.workspaces.retain(|&idx| idx != ws_idx);
                }
                if let Some(slot) = self.workspaces.get_mut(ws_idx)
                    && let Some(ws) = slot.take()
                {
                    ws.handle.destroy();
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
                if let Some(tl) = self.toplevels.iter_mut().find(|t| t.id == id)
                    && !tl.outputs.iter().any(|o| o.id() == output.id())
                {
                    tl.outputs.push(output);
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output } => {
                if let Some(tl) = self.toplevels.iter_mut().find(|t| t.id == id) {
                    tl.outputs.retain(|o| o.id() != output.id());
                }
            }
            zwlr_foreign_toplevel_handle_v1::Event::State { state } => {
                if let Some(tl) = self.toplevels.iter_mut().find(|t| t.id == id) {
                    tl.activated = false;
                    tl.fullscreen = false;
                    for chunk in state.as_chunks::<4>().0 {
                        let raw = u32::from_ne_bytes(*chunk);
                        if raw == zwlr_foreign_toplevel_handle_v1::State::Activated as u32 {
                            tl.activated = true;
                        } else if raw == zwlr_foreign_toplevel_handle_v1::State::Fullscreen as u32 {
                            tl.fullscreen = true;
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

impl Drop for WmTracker {
    fn drop(&mut self) {
        self.clear_workspaces();
        self.clear_toplevels();
        if let Some(mgr) = self.workspace_mgr.take() {
            mgr.stop();
        }
        if let Some(mgr) = self.toplevel_mgr.take() {
            mgr.stop();
        }
        self.dirty = false;
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use wayland_client::protocol::wl_registry::WlRegistry;
    use wayland_client::{Connection, QueueHandle};

    use super::*;

    struct DummyState;

    wayland_client::delegate_noop!(DummyState: ignore WlRegistry);
    wayland_client::delegate_noop!(DummyState: ignore WlOutput);
    wayland_client::delegate_noop!(DummyState: ignore ExtWorkspaceGroupHandleV1);
    wayland_client::delegate_noop!(DummyState: ignore ExtWorkspaceHandleV1);
    wayland_client::delegate_noop!(DummyState: ignore ZwlrForeignToplevelHandleV1);

    fn dummy_registry() -> (
        Connection,
        wayland_client::EventQueue<DummyState>,
        WlRegistry,
        UnixStream,
    ) {
        let (client, server) = UnixStream::pair().expect("unix stream pair");
        let conn = Connection::from_socket(client).expect("wayland connection from socket");
        let queue = conn.new_event_queue::<DummyState>();
        let qh: QueueHandle<DummyState> = queue.handle();
        let reg = conn.display().get_registry(&qh, ());
        (conn, queue, reg, server)
    }

    #[test]
    fn workspace_enter_before_workspace_events_preserves_output_link() {
        let (_conn, queue, reg, _server) = dummy_registry();
        let qh = queue.handle();
        let out = reg.bind::<WlOutput, _, _>(1, 1, &qh, ());
        let group = reg.bind::<ExtWorkspaceGroupHandleV1, _, _>(2, 1, &qh, ());
        let ws = reg.bind::<ExtWorkspaceHandleV1, _, _>(3, 1, &qh, ());

        let mut tracker = WmTracker::new();
        tracker.on_workspace_manager_event(ext_workspace_manager_v1::Event::WorkspaceGroup {
            workspace_group: group.clone(),
        });
        let group_idx = tracker.alloc_or_find_group(&group);
        tracker.on_workspace_group_event(
            group_idx,
            ext_workspace_group_handle_v1::Event::OutputEnter {
                output: out.clone(),
            },
        );
        tracker.on_workspace_group_event(
            group_idx,
            ext_workspace_group_handle_v1::Event::WorkspaceEnter {
                workspace: ws.clone(),
            },
        );
        let ws_idx = tracker.alloc_or_find_workspace(&ws);
        tracker.on_workspace_event(
            ws_idx,
            ext_workspace_handle_v1::Event::Name {
                name: "dev".to_string(),
            },
        );

        let mut names = HashMap::new();
        names.insert(out.id().protocol_id(), "DP-1".to_string());
        let snap = tracker.snapshot(&[], &names);
        assert_eq!(snap.workspaces.len(), 1);
        assert_eq!(snap.workspaces[0].name, "dev");
        assert_eq!(snap.workspaces[0].output, "DP-1");
    }

    #[test]
    fn toplevel_tracks_multiple_outputs_across_enter_and_leave() {
        let (_conn, queue, reg, _server) = dummy_registry();
        let qh = queue.handle();
        let out1 = reg.bind::<WlOutput, _, _>(1, 1, &qh, ());
        let out2 = reg.bind::<WlOutput, _, _>(2, 1, &qh, ());
        let tl = reg.bind::<ZwlrForeignToplevelHandleV1, _, _>(3, 1, &qh, ());

        let mut tracker = WmTracker::new();
        let id = tracker.alloc_toplevel_id(tl);
        tracker.on_toplevel_event(
            id,
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter {
                output: out1.clone(),
            },
        );
        tracker.on_toplevel_event(
            id,
            zwlr_foreign_toplevel_handle_v1::Event::OutputEnter {
                output: out2.clone(),
            },
        );
        tracker.on_toplevel_event(
            id,
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave {
                output: out1.clone(),
            },
        );

        let mut names = HashMap::new();
        names.insert(out1.id().protocol_id(), "DP-1".to_string());
        names.insert(out2.id().protocol_id(), "HDMI-1".to_string());

        let snap = tracker.snapshot(&[], &names);
        assert_eq!(snap.windows.len(), 1);
        assert_eq!(snap.windows[0].output, "HDMI-1");

        tracker.on_toplevel_event(
            id,
            zwlr_foreign_toplevel_handle_v1::Event::OutputLeave { output: out2 },
        );
        let snap = tracker.snapshot(&[], &names);
        assert_eq!(snap.windows[0].output, "");
    }

    #[test]
    fn four_tier_toplevel_matching_respects_priority() {
        let entries = [
            (0usize, "id-1", "Alacritty", "vim"),
            (1usize, "id-2", "firefox", "Docs"),
            (2usize, "id-3", "alacritty", "zsh"),
        ];
        let iter = entries.iter().copied();

        assert_eq!(
            match_toplevel_index(iter.clone(), "id-2", "alacritty", "vim"),
            Some(1)
        );
        assert_eq!(
            match_toplevel_index(iter.clone(), "", "ALACRITTY", "zsh"),
            Some(2)
        );
        assert_eq!(
            match_toplevel_index(iter.clone(), "", "other", "Docs"),
            Some(1)
        );
        assert_eq!(
            match_toplevel_index(iter.clone(), "", "alacritty", "missing"),
            Some(0)
        );
        assert_eq!(match_toplevel_index(iter, "", "none", "none"), None);
    }
}
