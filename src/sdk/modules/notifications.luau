--!strict

local _, req = ...
local dbus = req("@hati/dbus")
local state = req("@hati/state")
local time = req("@hati/time")

export type NotificationAction = {
    key: string,
    label: string,
}

export type Notification = {
    id: number,
    app_name: string,
    app_icon: string,
    summary: string,
    body: string,
    urgency: number,
    actions: { NotificationAction },
    timestamp: number,
    timeout_ms: number,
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

local active_items: { Notification } = {}
local history_items: { Notification } = {}
local timers: { [number]: number } = {}
local next_id = 1
local bus_ref: any = nil
local started = false

local function cancel_timer(id: number)
    local tid = timers[id]
    if tid ~= nil then
        time.cancel(tid)
        timers[id] = nil
    end
end

local function emit_closed(id: number, reason: number)
    if bus_ref then
        bus_ref:emit(OBJ_PATH, IFACE, "NotificationClosed", "uu", { id, reason })
    end
end

local function publish()
    list_sig:set(table.clone(active_items))
    history_sig:set(table.clone(history_items))
end

local function remove_active(id: number, reason: number): boolean
    cancel_timer(id)
    for i, item in ipairs(active_items) do
        if item.id == id then
            table.remove(active_items, i)
            publish()
            emit_closed(id, reason)
            return true
        end
    end
    return false
end

local function parse_actions(raw: any): { NotificationAction }
    local out: { NotificationAction } = {}
    if type(raw) ~= "table" then return out end
    local i = 1
    while i + 1 <= #raw do
        out[#out + 1] = {
            key = tostring(raw[i]),
            label = tostring(raw[i + 1]),
        }
        i += 2
    end
    return out
end

local function start_daemon(): boolean
    if started then return bus_ref ~= nil end
    started = true
    local ok, bus = pcall(dbus.session)
    if not ok or not bus then return false end
    bus_ref = bus

    bus:export(OBJ_PATH, IFACE, {
        GetServerInformation = {
            input = "",
            output = "ssss",
            call = function()
                return { "hati", "hati", "0.2.0", "1.2" }
            end,
        },
        GetCapabilities = {
            input = "",
            output = "as",
            call = function()
                return { { "body", "actions", "persistence", "icon-static" } }
            end,
        },
        CloseNotification = {
            input = "u",
            output = "",
            call = function(args: { any })
                local id = tonumber(args[1])
                if id then remove_active(id, 3) end
                return {}
            end,
        },
        Notify = {
            input = "susssasa{sv}i",
            output = "u",
            call = function(args: { any })
                local app_name = tostring(args[1] or "")
                local replaces_id = tonumber(args[2]) or 0
                local app_icon = tostring(args[3] or "")
                local summary = tostring(args[4] or "")
                local body = tostring(args[5] or "")
                local actions = parse_actions(args[6])
                local hints = if type(args[7]) == "table" then args[7] else {}
                local expire = tonumber(args[8]) or -1

                local id = if replaces_id > 0 then replaces_id else next_id
                if id >= next_id then next_id = id + 1 end

                local urgency = tonumber(hints.urgency) or 1
                local timeout_ms = if expire == 0
                    then 0
                    elseif expire > 0 then expire
                    elseif urgency >= 2 then 0
                    else DEFAULT_TIMEOUT_MS

                local entry: Notification = {
                    id = id,
                    app_name = app_name,
                    app_icon = app_icon,
                    summary = summary,
                    body = body,
                    urgency = urgency,
                    actions = actions,
                    timestamp = time.now(),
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
                        local tid = time.after(timeout_ms, function()
                            timers[id] = nil
                            remove_active(id, 1)
                        end)
                        if tid then timers[id] = tid end
                    end
                end

                publish()
                return { id }
            end,
        },
    })

    bus:own(BUS_NAME)
    return true
end

notifications.list = state.lazy(list_sig, start_daemon)
notifications.history = state.lazy(history_sig, start_daemon)
notifications.dnd = dnd_sig

function notifications.start(): boolean
    return start_daemon()
end

function notifications.dismiss(id: number)
    remove_active(id, 2)
end

function notifications.dismiss_all()
    local copy = table.clone(active_items)
    for _, item in ipairs(copy) do
        remove_active(item.id, 2)
    end
end

function notifications.invoke(id: number, action_key: string)
    if bus_ref then
        bus_ref:emit(OBJ_PATH, IFACE, "ActionInvoked", "us", { id, action_key })
    end
    remove_active(id, 2)
end

function notifications.set_dnd(enabled: boolean)
    dnd_sig:set(enabled == true)
end

function notifications.clear_history()
    table.clear(history_items)
    history_sig:set({})
end

return notifications
