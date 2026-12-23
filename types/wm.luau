--!strict

local state = require("./state")

export type Workspace = {
    id: number,
    name: string,
    active: boolean,
    focused: boolean,
    occupied: boolean,
    urgent: boolean,
    output: string,
}

export type WindowInfo = {
    id: string,
    app_id: string,
    title: string,
    icon: string?,
    tag: string?,
    workspace: number?,
    output: string,
    floating: boolean,
    fullscreen: boolean,
    pinned: boolean,
    focused: boolean,
    urgent: boolean,
    pid: number?,
    x: number,
    y: number,
    width: number,
    height: number,
}

export type ActiveWindow = {
    id: string?,
    title: string,
    app_id: string,
    icon: string?,
    tag: string?,
    workspace: number?,
    floating: boolean,
    fullscreen: boolean,
}

export type OutputInfo = {
    name: string,
    enabled: boolean,
    active_workspace: number,
    focused: boolean,
    x: number,
    y: number,
    width: number,
    height: number,
    scale: number,
    mode: string,
    modes: { string },
    transform: number,
    usable: any?,
}

export type KeyboardInfo = {
    layouts: { string },
    variants: { string },
    current: number,
    name: string,
}

export type BellEvent = {
    app_id: string?,
    title: string?,
    workspace: number?,
}

export type OutputConfig = {
    enabled: boolean?,
    scale: number?,
    mode: string?,
    position: string?,
    transform: number?,
}

export type Wm = {
    workspaces: state.ReadonlySignal<{ Workspace }>,
    windows: state.ReadonlySignal<{ WindowInfo }>,
    active_window: state.ReadonlySignal<ActiveWindow?>,
    outputs: state.ReadonlySignal<{ OutputInfo }>,
    keyboard: state.ReadonlySignal<KeyboardInfo>,
    cursor: state.ReadonlySignal<{ x: number, y: number }>,
    layers: state.ReadonlySignal<{ any }>,
    snapshot: state.ReadonlySignal<any>,
    preview_revision: state.ReadonlySignal<number>,
    previews_available: () -> boolean,
    start_previews: (max_dim_px: number?) -> number,
    stop_previews: () -> (),
    refresh_previews: (max_dim_px: number?) -> number,
    backend: () -> string,
    on_bell: (cb: (ev: BellEvent) -> ()) -> () -> (),
    focus_workspace: (target: number | string) -> (),
    focus_window: (id: string | number) -> (),
    close_window: (id: string | number) -> (),
    move_window: (id: string | number, workspace: number | string) -> (),
    set_layout: (index: number) -> (),
    next_layout: () -> (),
    configure_output: (name: string, opts: OutputConfig) -> (),
    reload: () -> (),
    dispatch: (cmd: string, ...any) -> (),
    refresh: () -> (),
}

return (nil :: any) :: Wm
