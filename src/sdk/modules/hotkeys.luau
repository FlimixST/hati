--!strict

local native = ...
local state = require("@hati/state")
local time = require("@hati/time")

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

export type BindOptions = RegisterOptions
export type ShortcutOptions = RegisterOptions & { id: string }

export type HotkeyHandle = {
    protocol: string,
    unbind: () -> (),
}

type Entry = {
    mode: "xx" | "shortcut" | "auto",
    opts: RegisterOptions,
    native_id: number?,
    handle: HotkeyHandle,
    unbound: boolean,
}

local hotkeys = {}

local available_sig = state.signal(false)
local by_native_id: { [number]: Entry } = {}
local pending: { Entry } = {}
local flush_scheduled = false
local event_hooked = false

local function query_protocols(): Protocols
    if not native or not native.wl_hotkeys_protocols then
        return { xx_hotkey = false, global_shortcuts = false }
    end
    return native.wl_hotkeys_protocols()
end

local function sync_available()
    local p = query_protocols()
    local avail = p.xx_hotkey or p.global_shortcuts
    if available_sig:peek() ~= avail then
        available_sig:set(avail)
    end
end

hotkeys.available = state.lazy(available_sig, sync_available)

local function ensure_event_hook()
    if event_hooked then return end
    event_hooked = true
    if native and native.wl_hotkeys_on_event then
        native.wl_hotkeys_on_event(function(id: number, kind: string, reason: string?, message: string?)
            local entry = by_native_id[id]
            if not entry or entry.unbound then return end
            local o = entry.opts
            if kind == "pressed" then
                if o.on_press then o.on_press() end
            elseif kind == "released" then
                if o.on_release then o.on_release() end
            elseif kind == "bound" then
                if o.on_bound then o.on_bound() end
            elseif kind == "denied" then
                by_native_id[id] = nil
                entry.native_id = nil
                if o.on_denied then o.on_denied(reason or "denied", message) end
            elseif kind == "revoked" then
                by_native_id[id] = nil
                entry.native_id = nil
                if o.on_revoked then o.on_revoked(message) end
            end
        end)
    end
end

local function activate_entry(entry: Entry)
    if entry.unbound then return end
    ensure_event_hook()

    local mode = entry.mode
    local o = entry.opts
    if mode == "auto" then
        local protos = hotkeys.protocols()
        local has_trigger = o.key ~= nil or o.keysym ~= nil or o.button ~= nil
        local has_id = type(o.id) == "string" and #o.id > 0
        if o.prefer == "global_shortcuts" then
            if protos.global_shortcuts and has_id then
                mode = "shortcut"
            elseif protos.xx_hotkey and has_trigger then
                mode = "xx"
            else
                entry.handle.protocol = "none"
                return
            end
        else
            if protos.xx_hotkey and has_trigger then
                mode = "xx"
            elseif protos.global_shortcuts and has_id then
                mode = "shortcut"
            else
                entry.handle.protocol = "none"
                return
            end
        end
    end

    if mode == "xx" then
        if not native or not native.wl_hotkeys_bind_xx then
            entry.handle.protocol = "none"
            return
        end
        local id, err = native.wl_hotkeys_bind_xx(o)
        if not id then
            entry.handle.protocol = "none"
            if o.on_denied then o.on_denied("unavailable", tostring(err or "ProtocolUnavailable")) end
            return
        end
        entry.native_id = id
        entry.handle.protocol = "xx_hotkey"
        by_native_id[id] = entry
        return
    end

    if not native or not native.wl_hotkeys_bind_shortcut then
        entry.handle.protocol = "none"
        return
    end
    local id, err = native.wl_hotkeys_bind_shortcut({
        id = o.id,
        app_id = o.app_id,
        description = o.description,
        trigger_description = o.trigger_description or o.key or "",
    })
    if not id then
        entry.handle.protocol = "none"
        if o.on_denied then o.on_denied("unavailable", tostring(err or "ProtocolUnavailable")) end
        return
    end
    entry.native_id = id
    entry.handle.protocol = "global_shortcuts"
    by_native_id[id] = entry
end

local function flush_pending()
    flush_scheduled = false
    sync_available()
    if #pending == 0 then return end
    local batch = table.clone(pending)
    table.clear(pending)
    for _, entry in ipairs(batch) do
        if not entry.unbound then
            activate_entry(entry)
        end
    end
end

local function create_entry(mode: "xx" | "shortcut" | "auto", opts: RegisterOptions): HotkeyHandle
    local entry: Entry
    local function unbind()
        if entry.unbound then return end
        entry.unbound = true
        local id = entry.native_id
        if id ~= nil then
            entry.native_id = nil
            by_native_id[id] = nil
            if native and native.wl_hotkeys_unbind then
                native.wl_hotkeys_unbind(id)
            end
        end
    end
    local handle: HotkeyHandle = { protocol = "pending", unbind = unbind }
    local binding: Entry = {
        mode = mode,
        opts = opts,
        handle = handle,
        unbound = false,
    }

    entry = binding
    if native and native.wl_hotkeys_ready and native.wl_hotkeys_ready() then
        sync_available()
        activate_entry(entry)
    else
        pending[#pending + 1] = entry
        if not flush_scheduled then
            flush_scheduled = true
            time.after(1, flush_pending)
        end
    end
    return handle
end

function hotkeys.protocols(): Protocols
    local p = query_protocols()
    local avail = p.xx_hotkey or p.global_shortcuts
    if available_sig:peek() ~= avail then
        available_sig:set(avail)
    end
    return p
end

function hotkeys.bind(opts: BindOptions): HotkeyHandle
    assert(type(opts) == "table", "expected options table")
    return create_entry("xx", opts)
end

function hotkeys.shortcut(opts: ShortcutOptions): HotkeyHandle
    assert(type(opts) == "table", "expected options table")
    assert(type(opts.id) == "string" and #opts.id > 0, "expected non-empty shortcut id")
    return create_entry("shortcut", opts)
end

function hotkeys.register(opts: RegisterOptions): HotkeyHandle
    assert(type(opts) == "table", "expected options table")
    return create_entry("auto", opts)
end

return hotkeys
