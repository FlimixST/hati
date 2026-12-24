--!strict

local state = require("../state")

export type Hyprland = {
    available: () -> boolean,
    submap: state.ReadonlySignal<string>,
    special_workspaces: state.ReadonlySignal<{ [string]: string }>,
    focused_monitor: state.ReadonlySignal<string>,
    monitors: state.ReadonlySignal<{ any }>,
    clients: state.ReadonlySignal<{ any }>,
    workspaces_raw: state.ReadonlySignal<{ any }>,
    devices: state.ReadonlySignal<any>,
    on_event: (event: string, cb: (data: string, event: string) -> ()) -> () -> (),
    request: (cmd: string, cb: ((response: string?, err: string?) -> ())?) -> (),
    request_json: (cmd: string, cb: (data: any, err: string?) -> ()) -> (),
    batch: (cmds: { string }, cb: ((replies: { string }?, err: string?) -> ())?) -> (),
    eval: (code: string, cb: ((response: string?, err: string?) -> ())?) -> (),
    dispatch: (expr: string, cb: ((response: string?, err: string?) -> ())?) -> (),
    config: (key: string, value: string | number | boolean, cb: ((response: string?, err: string?) -> ())?) -> (),
    get_option: (name: string, cb: (opt: any, err: string?) -> ()) -> (),
    toggle_special: (name: string?, cb: ((response: string?, err: string?) -> ())?) -> (),
    move_to_special: (id: string | number, name: string?, cb: ((response: string?, err: string?) -> ())?) -> (),
    set_submap: (name: string, cb: ((response: string?, err: string?) -> ())?) -> (),
    notify: (icon: number, time_ms: number, color: string, msg: string, cb: ((response: string?, err: string?) -> ())?) -> (),
    reload: (cb: ((response: string?, err: string?) -> ())?) -> (),
}

return (nil :: any) :: Hyprland
