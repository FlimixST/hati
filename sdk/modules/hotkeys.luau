--!strict

local raw = require("@hati/hotkeys")
local state = require("@hati/state")

export type HotkeyEvent = {
    id: number,
    kind: string,
    reason: string?,
    message: string?,
}

export type HotkeyOptions = {
    description: string?,
    app_id: string?,
    on_press: (() -> ())?,
    on_release: (() -> ())?,
    on_bound: (() -> ())?,
    on_denied: ((reason: string, message: string?) -> ())?,
    on_revoked: ((message: string?) -> ())?,
}

export type HotkeyInfo = {
    id: number,
    combo: string,
    description: string?,
    app_id: string?,
    bound: boolean,
}

export type HotkeyHandle = {
    id: number,
    combo: string,
    unbind: (self: HotkeyHandle) -> boolean,
}

export type HotkeysState = {
    bindings: { HotkeyInfo },
}

type BindingRecord = {
    id: number,
    combo: string,
    description: string?,
    app_id: string?,
    bound: boolean,
    opts: HotkeyOptions,
}

local hotkeys = {}

local state_sig = state.signal({ bindings = {} } :: HotkeysState)
local available_sig = state.signal(false)
local records: { [number]: BindingRecord } = {}
local started = false

local function publish_state()
    local list: { HotkeyInfo } = {}
    for _, rec in pairs(records) do
        list[#list + 1] = {
            id = rec.id,
            combo = rec.combo,
            description = rec.description,
            app_id = rec.app_id,
            bound = rec.bound,
        }
    end
    table.sort(list, function(a: HotkeyInfo, b: HotkeyInfo): boolean
        return a.id < b.id
    end)
    state_sig:set({ bindings = list })
end

local function ensure_started()
    if started then
        return
    end
    started = true
    publish_state()
end

hotkeys.state = state.lazy(state_sig, ensure_started)
hotkeys.available = state.lazy(available_sig, ensure_started)

function hotkeys.start(): (boolean, string?)
    ensure_started()
    return true, nil
end

function hotkeys.refresh()
    ensure_started()
    publish_state()
end

function hotkeys.unbind(id: number): boolean
    local existed = records[id] ~= nil
    records[id] = nil
    local ok = raw.unbind(id)
    if existed then
        publish_state()
    end
    return ok
end

function hotkeys.unbind_all()
    local ids: { number } = {}
    for id in pairs(records) do
        ids[#ids + 1] = id
    end
    table.clear(records)
    for _, id in ipairs(ids) do
        raw.unbind(id)
    end
    publish_state()
end

function hotkeys.stop()
    hotkeys.unbind_all()
    started = false
end

function hotkeys.bind(combo: string, opts: HotkeyOptions): (HotkeyHandle?, string?)
    ensure_started()

    local native_opts = {
        description = opts.description,
        app_id = opts.app_id,
    }

    local id, err = raw.bind(combo, native_opts, function(raw_ev: { id: number, kind: string })
        local ev = raw_ev :: HotkeyEvent
        local rec = records[ev.id]
        if rec == nil then
            return
        end
        local kind = ev.kind
        if kind == "pressed" then
            if rec.opts.on_press ~= nil then
                rec.opts.on_press()
            end
        elseif kind == "released" then
            if rec.opts.on_release ~= nil then
                rec.opts.on_release()
            end
        elseif kind == "bound" then
            rec.bound = true
            available_sig:set(true)
            publish_state()
            if rec.opts.on_bound ~= nil then
                rec.opts.on_bound()
            end
        elseif kind == "denied" then
            records[ev.id] = nil
            publish_state()
            if rec.opts.on_denied ~= nil then
                rec.opts.on_denied(ev.reason or "denied", ev.message)
            end
        elseif kind == "revoked" then
            records[ev.id] = nil
            publish_state()
            if rec.opts.on_revoked ~= nil then
                rec.opts.on_revoked(ev.message)
            end
        end
    end)

    if id == nil then
        return nil, err or "hotkey bind failed"
    end

    available_sig:set(true)
    records[id] = {
        id = id,
        combo = combo,
        description = if opts.description ~= nil and #opts.description > 0 then opts.description else nil,
        app_id = if opts.app_id ~= nil and #opts.app_id > 0 then opts.app_id else nil,
        bound = false,
        opts = opts,
    }
    publish_state()

    local handle: HotkeyHandle = {
        id = id,
        combo = combo,
        unbind = function(self: HotkeyHandle): boolean
            return hotkeys.unbind(self.id)
        end,
    }
    return handle, nil
end

return hotkeys
