--!strict

export type Modifiers = {
    shift: boolean?,
    ctrl: boolean?,
    alt: boolean?,
    super: boolean?,
}

export type Protocols = {
    xx_hotkey: boolean,
    global_shortcuts: boolean,
}

export type BindOptions = {
    key: string?,
    keysym: number?,
    button: number?,
    modifiers: Modifiers?,
    description: string?,
    app_id: string?,
    on_press: (() -> ())?,
    on_release: (() -> ())?,
    on_bound: (() -> ())?,
    on_denied: ((reason: string, message: string?) -> ())?,
    on_revoked: ((message: string?) -> ())?,
}

export type ShortcutOptions = {
    id: string,
    app_id: string?,
    description: string?,
    trigger_description: string?,
    on_press: (() -> ())?,
    on_release: (() -> ())?,
}

export type RegisterOptions = {
    id: string?,
    key: string?,
    keysym: number?,
    button: number?,
    modifiers: Modifiers?,
    app_id: string?,
    description: string?,
    trigger_description: string?,
    prefer: ("xx_hotkey" | "global_shortcuts")?,
    on_press: (() -> ())?,
    on_release: (() -> ())?,
    on_bound: (() -> ())?,
    on_denied: ((reason: string, message: string?) -> ())?,
    on_revoked: ((message: string?) -> ())?,
}

export type HotkeyHandle = {
    protocol: string,
    unbind: () -> (),
}

export type Hotkeys = {
    available: () -> boolean,
    protocols: () -> Protocols,
    bind: (opts: BindOptions) -> HotkeyHandle,
    shortcut: (opts: ShortcutOptions) -> HotkeyHandle,
    register: (opts: RegisterOptions) -> HotkeyHandle,
}

return (nil :: any) :: Hotkeys
