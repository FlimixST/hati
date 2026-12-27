--!strict

local state = {}

export type ReadonlySignal<T> = {
    get: (self: ReadonlySignal<T>) -> T,
    peek: (self: ReadonlySignal<T>) -> T,
    watch: (self: ReadonlySignal<T>, cb: (T) -> ()) -> () -> (),
    subscribe: (self: ReadonlySignal<T>, cb: (T) -> ()) -> () -> (),
}

export type Signal<T> = {
    get: (self: Signal<T>) -> T,
    peek: (self: Signal<T>) -> T,
    set: (self: Signal<T>, value: T) -> (),
    update: (self: Signal<T>, fn: (T) -> T) -> (),
    watch: (self: Signal<T>, cb: (T) -> ()) -> () -> (),
    subscribe: (self: Signal<T>, cb: (T) -> ()) -> () -> (),
}

type Notify = () -> ()
type Subscribe = (Notify) -> Notify

local tracker_stack: { { [Subscribe]: boolean } } = {}
local batch_depth = 0
local pending: { [Notify]: boolean } = {}

local function flush_pending()
    local guard = 0
    while next(pending) ~= nil and guard < 64 do
        guard += 1
        local batch = pending
        pending = {}
        for notify in batch do
            notify()
        end
    end
end

function state.signal<T>(initial: T): Signal<T>
    local value = initial
    local watchers: { [(T) -> ()]: Notify } = {}

    local function subscribe(callback: (T) -> ()): Notify
        local function notify()
            if watchers[callback] == notify then
                callback(value)
            end
        end
        watchers[callback] = watchers[callback] or notify
        return function()
            watchers[callback] = nil
        end
    end

    local function track(notify: Notify): Notify
        return subscribe(function()
            notify()
        end)
    end

    local function set(next_value: T)
        if rawequal(value, next_value) then
            return
        end
        value = next_value
        if batch_depth > 0 then
            for _, notify in watchers do
                pending[notify] = true
            end
            return
        end
        for callback, notify in table.clone(watchers) do
            if watchers[callback] == notify then
                callback(next_value)
            end
        end
    end

    return {
        peek = function(_)
            return value
        end,
        get = function(_)
            local deps = tracker_stack[#tracker_stack]
            if deps then
                deps[track] = true
            end
            return value
        end,
        set = function(_, next_value: T)
            set(next_value)
        end,
        update = function(_, fn: (T) -> T)
            set(fn(value))
        end,
        watch = function(_, callback: (T) -> ())
            local dispose = subscribe(callback)
            callback(value)
            return dispose
        end,
        subscribe = function(_, callback: (T) -> ())
            return subscribe(callback)
        end,
    }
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

function state.track<T>(fn: () -> T, on_change: () -> ()): (T, () -> ())
    local deps: { [Subscribe]: boolean } = {}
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

    for subscribe in deps do
        unsubs[#unsubs + 1] = subscribe(notify)
    end

    local function dispose()
        for _, unsub in ipairs(unsubs) do
            unsub()
        end
        table.clear(unsubs)
    end

    return result, dispose
end

function state.computed<T>(fn: () -> T): ReadonlySignal<T>
    local out: Signal<T>
    local dispose: Notify
    local function recompute()
        dispose()
        local value, unsubscribe = state.track(fn, recompute)
        dispose = unsubscribe
        out:set(value)
    end
    local value, unsubscribe = state.track(fn, recompute)
    dispose = unsubscribe
    out = state.signal(value)
    return {
        get = function(_)
            return out:get()
        end,
        peek = function(_)
            return out:peek()
        end,
        watch = function(_, cb: (T) -> ())
            return out:watch(cb)
        end,
        subscribe = function(_, cb: (T) -> ())
            return out:subscribe(cb)
        end,
    }
end

function state.effect(fn: () -> (() -> ())?): () -> ()
    local dispose_track: (() -> ())? = nil
    local cleanup: (() -> ())? = nil
    local stopped = false

    local function teardown()
        if cleanup then
            cleanup()
            cleanup = nil
        end
        if dispose_track then
            dispose_track()
            dispose_track = nil
        end
    end

    local function run()
        if stopped then
            return
        end
        teardown()
        local res, next_dispose = state.track(fn, run)
        dispose_track = next_dispose
        if type(res) == "function" then
            cleanup = res
        end
    end

    run()
    return function()
        stopped = true
        teardown()
    end
end

function state.lazy<T>(inner: Signal<T>, on_access: () -> ()): ReadonlySignal<T>
    return {
        get = function(_)
            on_access()
            return inner:get()
        end,
        peek = function(_)
            on_access()
            return inner:peek()
        end,
        watch = function(_, cb: (T) -> ())
            on_access()
            return inner:watch(cb)
        end,
        subscribe = function(_, cb: (T) -> ())
            on_access()
            return inner:subscribe(cb)
        end,
    }
end

return state
