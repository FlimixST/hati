--!strict

local state = require("./state")
local wm_types = require("@self/types")

export type Rect = wm_types.Rect
export type LayerInfo = wm_types.LayerInfo
export type Workspace = wm_types.Workspace
export type WindowInfo = wm_types.WindowInfo
export type ActiveWindow = wm_types.ActiveWindow
export type OutputInfo = wm_types.OutputInfo
export type KeyboardInfo = wm_types.KeyboardInfo
export type BellEvent = wm_types.BellEvent
export type OutputConfig = wm_types.OutputConfig
export type Emit = wm_types.Emit
export type WmDriver = wm_types.WmDriver
export type BackendName = wm_types.BackendName

export type Wm = {
    workspaces: state.ReadonlySignal<{ Workspace }>,
    windows: state.ReadonlySignal<{ WindowInfo }>,
    active_window: state.ReadonlySignal<ActiveWindow?>,
    outputs: state.ReadonlySignal<{ OutputInfo }>,
    keyboard: state.ReadonlySignal<KeyboardInfo>,
    cursor: state.ReadonlySignal<{ x: number, y: number }>,
    layers: state.ReadonlySignal<{ LayerInfo }>,
    snapshot: state.ReadonlySignal<{ [string]: unknown }?>,
    previews_revision: state.ReadonlySignal<number>,
    previews_available: () -> boolean,
    start_previews: () -> number,
    stop_previews: () -> (),
    refresh_previews: () -> number,
    backend: () -> BackendName,
    on_bell: (cb: (ev: BellEvent) -> ()) -> () -> (),
    focus_workspace: (target: number | string) -> (),
    focus_window: (id: string | number) -> (),
    close_window: (id: string | number) -> (),
    move_window: (id: string | number, workspace: number | string) -> (),
    set_layout: (index: number) -> (),
    next_layout: () -> (),
    configure_output: (name: string, opts: OutputConfig) -> (),
    reload: () -> (),
    dispatch: (cmd: string, ...unknown) -> (),
    refresh: () -> (),
    close: () -> (),
}

return {} :: Wm
