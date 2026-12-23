--!strict

local state = {}

type SignalRecord = {
    value: any,
    watchers: { [(any) -> ()]: boolean },
}

local records: { [any]: SignalRecord } = setmetatable({}, { __mode = "k" }) :: any
local tracker_stack: { { [any]: boolean } } = {}
local batch_depth = 0
local pending_queue: { [SignalRecord]: { [(any) -> ()]: boolean } } = {}

local function flush_pending()
    local guard = 0
    while next(pending_queue) ~= nil and guard < 64 do
        guard += 1
        local snapshot: { { record: SignalRecord, cb: (any) -> () } } = {}
        for record, cbs in pairs(pending_queue) do
            for cb in pairs(cbs) do
                snapshot[#snapshot + 1] = { record = record, cb = cb }
            end
        end
        table.clear(pending_queue)
        for _, item in ipairs(snapshot) do
            if item.record.watchers[item.cb] then
                item.cb(item.record.value)
            end
        end
    end
end

local Signal = {}
Signal.__index = Signal

function state.signal(initial: any): any
    local sig = setmetatable({}, Signal)
    records[sig] = {
        value = initial,
        watchers = {},
    }
    return sig
end

function Signal:peek(): any
    return records[self].value
end

function Signal:get(): any
    local top = tracker_stack[#tracker_stack]
    if top ~= nil then
        top[self] = true
    end
    return records[self].value
end

function Signal:set(value: any)
    local record = records[self]
    if rawequal(record.value, value) then
        return
    end
    record.value = value

    local snapshot: { (any) -> () } = {}
    for cb in pairs(record.watchers) do
        snapshot[#snapshot + 1] = cb
    end

    if batch_depth > 0 then
        local queued = pending_queue[record]
        if queued == nil then
            queued = {}
            pending_queue[record] = queued
        end
        for _, cb in ipairs(snapshot) do
            if record.watchers[cb] then
                queued[cb] = true
            end
        end
        return
    end

    for _, cb in ipairs(snapshot) do
        if record.watchers[cb] then
            cb(value)
        end
    end
end

function Signal:update(fn: (any) -> any)
    self:set(fn(self:peek()))
end

function Signal:watch(callback: (any) -> ()): () -> ()
    local record = records[self]
    record.watchers[callback] = true
    callback(record.value)
    return function()
        record.watchers[callback] = nil
    end
end

function Signal:subscribe(callback: (any) -> ()): () -> ()
    local record = records[self]
    record.watchers[callback] = true
    return function()
        record.watchers[callback] = nil
    end
end

function state.batch(fn: () -> ())
    batch_depth += 1
    local ok, err = pcall(fn)
    batch_depth -= 1
    if batch_depth == 0 then
        flush_pending()
    end
    if not ok then
        error(err, 0)
    end
end

function state.track(fn: () -> any, on_change: () -> ()): (any, () -> ())
    local deps: { [any]: boolean } = {}
    tracker_stack[#tracker_stack + 1] = deps
    local ok, result = pcall(fn)
    tracker_stack[#tracker_stack] = nil
    if not ok then
        error(result, 0)
    end

    local unsubs: { () -> () } = {}
    local fired = false
    local function notify()
        if fired then
            return
        end
        fired = true
        on_change()
    end

    for sig in pairs(deps) do
        unsubs[#unsubs + 1] = sig:subscribe(notify)
    end

    local function dispose()
        for _, unsub in ipairs(unsubs) do
            unsub()
        end
        table.clear(unsubs)
    end

    return result, dispose
end

function state.computed(fn: () -> any): any
    local out = state.signal(nil)
    local dispose: (() -> ())? = nil
    local function recompute()
        if dispose then
            dispose()
            dispose = nil
        end
        local value, next_dispose = state.track(fn, recompute)
        dispose = next_dispose
        out:set(value)
    end
    recompute()
    return {
        get = function(_)
            return out:get()
        end,
        peek = function(_)
            return out:peek()
        end,
        watch = function(_, cb: (any) -> ())
            return out:watch(cb)
        end,
        subscribe = function(_, cb: (any) -> ())
            return out:subscribe(cb)
        end,
    }
end

function state.effect(fn: () -> (() -> ())?): () -> ()
    local dispose_track: (() -> ())? = nil
    local cleanup: (() -> ())? = nil
    local stopped = false

    local function run()
        if stopped then
            return
        end
        if cleanup then
            cleanup()
            cleanup = nil
        end
        if dispose_track then
            dispose_track()
            dispose_track = nil
        end
        local res, next_dispose = state.track(fn, run)
        dispose_track = next_dispose
        if type(res) == "function" then
            cleanup = res
        end
    end

    run()
    return function()
        stopped = true
        if cleanup then
            cleanup()
            cleanup = nil
        end
        if dispose_track then
            dispose_track()
            dispose_track = nil
        end
    end
end

function state.lazy(inner: any, on_access: () -> ()): any
    return {
        get = function(_)
            on_access()
            return inner:get()
        end,
        peek = function(_)
            on_access()
            return inner:peek()
        end,
        watch = function(_, cb: (any) -> ())
            on_access()
            return inner:watch(cb)
        end,
        subscribe = function(_, cb: (any) -> ())
            on_access()
            return inner:subscribe(cb)
        end,
    }
end

return state
