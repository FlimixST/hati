--!strict

local state = require("./state")

export type TrayMenuItem = {
    id: number,
    label: string,
    kind: string,
    enabled: boolean,
    visible: boolean,
    icon: string?,
    toggle_type: string?,
    toggle_state: number,
    children: { TrayMenuItem },
}

export type TrayItem = {
    id: string,
    service: string,
    path: string,
    title: string,
    status: string,
    icon: string?,
    icon_theme_path: string?,
    icon_pixmap: string?,
    tooltip: string?,
    menu_path: string?,
}

export type Tray = {
    items: state.ReadonlySignal<{ TrayItem }>,
    available: state.ReadonlySignal<boolean>,
    start: () -> (boolean, string?),
    activate: (item: TrayItem, x: number?, y: number?) -> (),
    secondary_activate: (item: TrayItem, x: number?, y: number?) -> (),
    context_menu: (item: TrayItem, x: number?, y: number?) -> (),
    scroll: (item: TrayItem, delta: number, orientation: ("vertical" | "horizontal")?) -> (),
    menu: (item: TrayItem, callback: (items: { TrayMenuItem }?) -> ()) -> (),
    menu_activate: (item: TrayItem, menu_id: number) -> (),
}

return {} :: Tray
