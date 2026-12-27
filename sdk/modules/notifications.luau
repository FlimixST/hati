--!strict

local dbus = require("@hati/dbus")
local state = require("@hati/state")
local time = require("@hati/time")
local dbus_util = require("./dbus_util")

export type NotificationAction = {
    key: string,
    label: string,
}

export type Notification = {
    id: number,
    app_name: string,
    icon: string?,
    summary: string,
    body: string?,
    urgency: number,
    actions: { NotificationAction },
    timestamp: number,
    timeout_ms: number,
}

export type NotificationsState = {
    available: boolean,
    dnd: boolean,
    list: { Notification },
    history: { Notification },
}

local BUS_NAME = "org.freedesktop.Notifications"
local OBJ_PATH = "/org/freedesktop/Notifications"
local IFACE = "org.freedesktop.Notifications"
local HISTORY_MAX = 50
local DEFAULT_TIMEOUT_MS = 5000

local notifications = {}

local list_sig = state.signal({} :: { Notification })
local history_sig = state.signal({} :: { Notification })
local dnd_sig = state.signal(false)
local available_sig = state.signal(false)
local state_sig = state.signal({
    available = false,
    dnd = false,
    list = {},
    history = {},
} :: NotificationsState)

local active_items: { Notification } = {}
local history_items: { Notification } = {}
local timers: { [number]: number } = {}
local next_id = 1
local get_bus = dbus_util.lazy_bus("session")
local bus_ref: dbus.DbusHandle? = nil
local start_err: string? = nil
local started = false

local function publish()
    local list_copy = table.clone(active_items)
    local history_copy = table.clone(history_items)
    list_sig:set(list_copy)
    history_sig:set(history_copy)
    state_sig:set({
        available = available_sig:peek(),
        dnd = dnd_sig:peek(),
        list = list_copy,
        history = history_copy,
    })
end

local function cancel_timer(id: number)
    local tid = timers[id]
    if tid ~= nil then
        time.cancel(tid)
        timers[id] = nil
    end
end

local function remove_active(id: number): boolean
    cancel_timer(id)
    for i, item in ipairs(active_items) do
        if item.id == id then
            table.remove(active_items, i)
            publish()
            return true
        end
    end
    return false
end

local function parse_actions(raw: unknown): { NotificationAction }
    local out: { NotificationAction } = {}
    if type(raw) ~= "table" then
        return out
    end
    local list = raw :: { unknown }
    local i = 1
    while i + 1 <= #list do
        out[#out + 1] = {
            key = tostring(list[i]),
            label = tostring(list[i + 1]),
        }
        i += 2
    end
    return out
end

local function start_daemon(): (boolean, string?)
    if started then
        return bus_ref ~= nil, start_err
    end
    started = true
    local bus, err = get_bus()
    if bus == nil then
        start_err = err or "dbus session unavailable"
        return false, start_err
    end
    bus_ref = bus

    local _, export_err = bus:export(OBJ_PATH, IFACE, {
        methods = {
            GetServerInformation = {
                input = "",
                output = "ssss",
                handler = function()
                    return { "hati", "hati", "0.3.0", "1.2" }
                end,
            },
            GetCapabilities = {
                input = "",
                output = "as",
                handler = function()
                    return { "body", "actions", "persistence", "icon-static" }
                end,
            },
            CloseNotification = {
                input = "u",
                output = "",
                handler = function(args: { any })
                    local id = tonumber(args[1])
                    if id ~= nil then
                        remove_active(id)
                    end
                    return nil
                end,
            },
            Notify = {
                input = "susssasa{sv}i",
                output = "u",
                handler = function(args: { any }): number
                    local app_name = tostring(args[1] or "")
                    local replaces_id = tonumber(args[2]) or 0
                    local icon_raw = args[3]
                    local icon: string? = if type(icon_raw) == "string" and #icon_raw > 0 then icon_raw else nil
                    local summary = tostring(args[4] or "")
                    local body_raw = args[5]
                    local body: string? = if type(body_raw) == "string" and #body_raw > 0 then body_raw else nil
                    local actions = parse_actions(args[6])
                    local hints: { [string]: unknown } = if type(args[7]) == "table"
                        then args[7] :: { [string]: unknown }
                        else {}
                    local expire = tonumber(args[8]) or -1

                    local id = if replaces_id > 0 then replaces_id else next_id
                    if id >= next_id then
                        next_id = id + 1
                    end

                    local urgency = tonumber(hints.urgency) or 1
                    local timeout_ms = if expire == 0
                        then 0
                        elseif expire > 0 then expire
                        elseif urgency >= 2 then 0
                        else DEFAULT_TIMEOUT_MS

                    local entry: Notification = {
                        id = id,
                        app_name = app_name,
                        icon = icon,
                        summary = summary,
                        body = body,
                        urgency = urgency,
                        actions = actions,
                        timestamp = os.time(),
                        timeout_ms = timeout_ms,
                    }

                    table.insert(history_items, 1, entry)
                    if #history_items > HISTORY_MAX then
                        table.remove(history_items)
                    end

                    if not dnd_sig:peek() or urgency >= 2 then
                        cancel_timer(id)
                        local replaced = false
                        for i, existing in ipairs(active_items) do
                            if existing.id == id then
                                active_items[i] = entry
                                replaced = true
                                break
                            end
                        end
                        if not replaced then
                            table.insert(active_items, 1, entry)
                        end
                        if timeout_ms > 0 then
                            timers[id] = time.after(timeout_ms, function()
                                timers[id] = nil
                                remove_active(id)
                            end)
                        end
                    end

                    publish()
                    return id
                end,
            },
        },
    })
    if export_err ~= nil then
        start_err = export_err
        bus_ref = nil
        return false, start_err
    end

    local owned, own_err = bus:request_name(BUS_NAME)
    if not owned then
        start_err = own_err or ("failed to own " .. BUS_NAME)
        bus_ref = nil
        return false, start_err
    end

    available_sig:set(true)
    publish()
    return true, nil
end

local function on_lazy()
    start_daemon()
end

notifications.state = state.lazy(state_sig, on_lazy)
notifications.list = state.lazy(list_sig, on_lazy)
notifications.history = state.lazy(history_sig, on_lazy)
notifications.available = state.lazy(available_sig, on_lazy)
notifications.dnd = state.lazy(dnd_sig, function() end)

function notifications.start(): (boolean, string?)
    return start_daemon()
end

function notifications.stop()
    for id, tid in pairs(timers) do
        time.cancel(tid)
        timers[id] = nil
    end
    started = false
    start_err = nil
    bus_ref = nil
    available_sig:set(false)
    publish()
end

function notifications.refresh()
    start_daemon()
    publish()
end

function notifications.dismiss(id: number)
    remove_active(id)
end

function notifications.dismiss_all()
    local copy = table.clone(active_items)
    for _, item in ipairs(copy) do
        remove_active(item.id)
    end
end

function notifications.invoke(id: number, _action_key: string)
    remove_active(id)
end

function notifications.set_dnd(enabled: boolean)
    dnd_sig:set(enabled == true)
    publish()
end

function notifications.remove_history(id: number)
    local removed = false
    for i = #history_items, 1, -1 do
        if history_items[i].id == id then
            table.remove(history_items, i)
            removed = true
        end
    end
    if removed then
        publish()
    end
end

function notifications.clear_history()
    table.clear(history_items)
    publish()
end

return notifications
