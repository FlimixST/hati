--!strict

local dbus = require("@hati/dbus")
local state = require("@hati/state")
local ui = require("@hati/ui")
local dbus_util = require("./dbus_util")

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

export type TrayState = {
    available: boolean,
    items: { TrayItem },
}

local WATCHER_NAME = "org.kde.StatusNotifierWatcher"
local WATCHER_PATH = "/StatusNotifierWatcher"
local WATCHER_IFACE = "org.kde.StatusNotifierWatcher"
local ITEM_IFACE = "org.kde.StatusNotifierItem"
local MENU_IFACE = "com.canonical.dbusmenu"
local PROPS_IFACE = dbus_util.PROPS_IFACE
local PIXMAP_TARGET_PX = 32
local PIXMAP_DIM_MAX = 2048
local MENU_DEPTH_MAX = 8

-- Explicit property list avoids passing an empty Lua table, which encodes as a D-Bus dict.
local MENU_PROPS = {
    "type",
    "label",
    "enabled",
    "visible",
    "icon-name",
    "toggle-type",
    "toggle-state",
    "children-display",
}

local tray = {}

local items_sig = state.signal({} :: { TrayItem })
local available_sig = state.signal(false)
local state_sig = state.signal({
    available = false,
    items = {},
} :: TrayState)

local get_bus = dbus_util.lazy_bus("session")
local bus_ref: dbus.DbusHandle? = nil
local start_err: string? = nil
local registered: { [string]: TrayItem } = {}
local item_watchers: { [string]: { () -> () } } = {}
local stop_owner_watch: (() -> ())? = nil
local started = false

local function pixmap_key(key: string): string
    return "tray/" .. key
end

local function pixmap_uri(key: string): string
    return "pixmap://tray/" .. key
end

local function select_pixmap(raw: unknown): (number?, number?, string?)
    if type(raw) ~= "table" then
        return nil, nil, nil
    end

    local best_w: number? = nil
    local best_h: number? = nil
    local best_data: string? = nil
    local best_dim = -1
    local best_meets = false

    for _, entry in ipairs(raw :: { unknown }) do
        if type(entry) == "table" then
            local tuple = entry :: { unknown }
            local w = tuple[1]
            local h = tuple[2]
            local data = tuple[3]
            if
                type(w) == "number"
                and type(h) == "number"
                and type(data) == "string"
                and w > 0
                and h > 0
                and w <= PIXMAP_DIM_MAX
                and h <= PIXMAP_DIM_MAX
                and #data >= w * h * 4
            then
                local dim = math.min(w, h)
                local meets = dim >= PIXMAP_TARGET_PX
                local better = false
                if best_data == nil then
                    better = true
                elseif meets and not best_meets then
                    better = true
                elseif meets and best_meets then
                    better = dim < best_dim
                elseif not meets and not best_meets then
                    better = dim > best_dim
                end
                if better then
                    best_w = math.floor(w)
                    best_h = math.floor(h)
                    best_data = data
                    best_dim = dim
                    best_meets = meets
                end
            end
        end
    end

    return best_w, best_h, best_data
end

local function clear_item_watchers(key: string)
    local unsubs = item_watchers[key]
    if unsubs == nil then
        return
    end
    for _, unsub in ipairs(unsubs) do
        pcall(unsub)
    end
    item_watchers[key] = nil
end

local function publish()
    local out: { TrayItem } = {}
    for _, item in pairs(registered) do
        if item.status ~= "Passive" then
            out[#out + 1] = item
        end
    end
    table.sort(out, function(a: TrayItem, b: TrayItem)
        return a.id:lower() < b.id:lower()
    end)
    items_sig:set(out)
    state_sig:set({
        available = available_sig:peek(),
        items = out,
    })
end

local function parse_service_and_path(raw: string): (string, string)
    if raw:byte(1) == 47 then
        return "", raw
    end
    local slash = raw:find("/", 1, true)
    if slash ~= nil then
        return raw:sub(1, slash - 1), raw:sub(slash)
    end
    return raw, "/StatusNotifierItem"
end

local probe_item: (service: string, path: string) -> ()

local function watch_item(service: string, path: string, key: string)
    local bus = bus_ref
    if bus == nil or item_watchers[key] ~= nil then
        return
    end
    local unsubs: { () -> () } = {}
    local signals = { "NewIcon", "NewAttentionIcon", "NewStatus", "NewTitle" }
    for _, sig_name in ipairs(signals) do
        local unsub = bus:subscribe(
            {
                sender = service,
                path = path,
                interface = ITEM_IFACE,
                member = sig_name,
            },
            function()
                probe_item(service, path)
            end
        )
        if unsub ~= nil then
            unsubs[#unsubs + 1] = unsub
        end
    end
    item_watchers[key] = unsubs
end

probe_item = function(service: string, path: string)
    local bus = bus_ref
    if bus == nil or #service == 0 then
        return
    end
    local key = service .. path
    bus:call(
        service,
        path,
        PROPS_IFACE,
        "GetAll",
        { args = { ITEM_IFACE } },
        function(values: { any }?, err: string?)
            local props_raw = dbus_util.first_reply(values, err)
            if type(props_raw) ~= "table" then
                return
            end
            local p = props_raw :: { [string]: unknown }
            local tip: string? = nil
            if type(p.ToolTip) == "table" then
                local tt = p.ToolTip :: { unknown }
                local raw_tip = tt[3] or tt[4]
                if type(raw_tip) == "string" and #raw_tip > 0 then
                    tip = raw_tip
                end
            end

            local status = tostring(p.Status or "Active")
            local icon: string? = if type(p.IconName) == "string" and #p.IconName > 0 then p.IconName else nil
            local pix_list: unknown = p.IconPixmap
            if status == "NeedsAttention" then
                if type(p.AttentionIconName) == "string" and #p.AttentionIconName > 0 then
                    icon = p.AttentionIconName
                end
                if type(p.AttentionIconPixmap) == "table" and #(p.AttentionIconPixmap :: { unknown }) > 0 then
                    pix_list = p.AttentionIconPixmap
                end
            end

            local pix_uri: string? = nil
            local pw, ph, pdata = select_pixmap(pix_list)
            if pw ~= nil and ph ~= nil and pdata ~= nil then
                if ui.pixmap(pixmap_key(key), pw, ph, pdata, "argb") then
                    pix_uri = pixmap_uri(key)
                end
            end

            local theme_raw = p.IconThemePath
            local menu_raw = p.Menu
            registered[key] = {
                id = tostring(p.Id or service),
                service = service,
                path = path,
                title = tostring(p.Title or p.Id or service),
                status = status,
                icon = icon,
                icon_theme_path = if type(theme_raw) == "string" and #theme_raw > 0 then theme_raw else nil,
                icon_pixmap = pix_uri,
                tooltip = tip,
                menu_path = if type(menu_raw) == "string" and #menu_raw > 0 then menu_raw else nil,
            }
            watch_item(service, path, key)
            publish()
        end
    )
end

local function start_watcher(): (boolean, string?)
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

    local _, export_err = bus:export(WATCHER_PATH, WATCHER_IFACE, {
        methods = {
            RegisterStatusNotifierItem = {
                input = "s",
                output = "",
                handler = function(args: { any })
                    local raw = tostring(args[1] or "")
                    local service, path = parse_service_and_path(raw)
                    if #service > 0 then
                        probe_item(service, path)
                    end
                    return nil
                end,
            },
            RegisterStatusNotifierHost = {
                input = "s",
                output = "",
                handler = function()
                    return nil
                end,
            },
        },
        properties = {
            RegisteredStatusNotifierItems = {
                signature = "as",
                get = function()
                    local keys: { string } = {}
                    for k in pairs(registered) do
                        keys[#keys + 1] = k
                    end
                    return keys
                end,
            },
            IsStatusNotifierHostRegistered = {
                signature = "b",
                get = function()
                    return true
                end,
            },
            ProtocolVersion = {
                signature = "i",
                get = function()
                    return 0
                end,
            },
        },
    })
    if export_err ~= nil then
        start_err = export_err
        bus_ref = nil
        return false, start_err
    end

    stop_owner_watch = bus:subscribe(
        {
            sender = dbus_util.DBUS_DEST,
            path = dbus_util.DBUS_PATH,
            interface = dbus_util.DBUS_IFACE,
            member = "NameOwnerChanged",
        },
        function(ev)
            local name = ev.args[1]
            local new_owner = ev.args[3]
            if type(name) ~= "string" or new_owner ~= "" then
                return
            end
            local removed = false
            for key, item in pairs(registered) do
                if item.service == name then
                    registered[key] = nil
                    clear_item_watchers(key)
                    removed = true
                end
            end
            if removed then
                publish()
            end
        end
    )

    local owned, own_err = bus:request_name(WATCHER_NAME)
    if not owned then
        start_err = own_err or ("failed to own " .. WATCHER_NAME)
        if stop_owner_watch ~= nil then
            stop_owner_watch()
            stop_owner_watch = nil
        end
        bus_ref = nil
        return false, start_err
    end

    available_sig:set(true)
    publish()
    return true, nil
end

local function on_lazy()
    start_watcher()
end

tray.state = state.lazy(state_sig, on_lazy)
tray.items = state.lazy(items_sig, on_lazy)
tray.available = state.lazy(available_sig, on_lazy)

function tray.start(): (boolean, string?)
    return start_watcher()
end

function tray.stop()
    if stop_owner_watch ~= nil then
        stop_owner_watch()
        stop_owner_watch = nil
    end
    for key in pairs(item_watchers) do
        clear_item_watchers(key)
    end
    started = false
    start_err = nil
    bus_ref = nil
    available_sig:set(false)
    publish()
end

function tray.refresh()
    start_watcher()
    for _, item in pairs(registered) do
        probe_item(item.service, item.path)
    end
end

local function item_point_action(member: string, item: TrayItem, x: number?, y: number?)
    start_watcher()
    local bus = bus_ref
    if bus == nil then
        return
    end
    bus:call(
        item.service,
        item.path,
        ITEM_IFACE,
        member,
        { signature = "ii", args = { x or 0, y or 0 } },
        function() end
    )
end

function tray.activate(item: TrayItem, x: number?, y: number?)
    item_point_action("Activate", item, x, y)
end

function tray.secondary_activate(item: TrayItem, x: number?, y: number?)
    item_point_action("SecondaryActivate", item, x, y)
end

function tray.context_menu(item: TrayItem, x: number?, y: number?)
    item_point_action("ContextMenu", item, x, y)
end

function tray.scroll(item: TrayItem, delta: number, orientation: ("vertical" | "horizontal")?)
    start_watcher()
    local bus = bus_ref
    if bus == nil then
        return
    end
    bus:call(
        item.service,
        item.path,
        ITEM_IFACE,
        "Scroll",
        { signature = "is", args = { math.floor(delta), orientation or "vertical" } },
        function() end
    )
end

local function strip_mnemonic(raw: string): string
    if raw:find("_", 1, true) == nil then
        return raw
    end
    return (raw:gsub("__", "\0"):gsub("_", ""):gsub("\0", "_"))
end

local function parse_menu_node(node_raw: unknown, depth: number): TrayMenuItem?
    if depth > MENU_DEPTH_MAX or type(node_raw) ~= "table" then
        return nil
    end
    local node = node_raw :: { unknown }
    local id = tonumber(node[1])
    if id == nil then
        return nil
    end
    local props: { [string]: unknown } = if type(node[2]) == "table" then node[2] :: { [string]: unknown } else {}
    local visible = props.visible ~= false
    local enabled = props.enabled ~= false
    local kind_raw = props.type
    local kind = if type(kind_raw) == "string" and #kind_raw > 0 then kind_raw else "standard"
    local label_raw = props.label
    local label = if type(label_raw) == "string" then strip_mnemonic(label_raw) else ""
    local icon_raw = props["icon-name"]
    local icon: string? = if type(icon_raw) == "string" and #icon_raw > 0 then icon_raw else nil
    local toggle_type_raw = props["toggle-type"]
    local toggle_type: string? = if type(toggle_type_raw) == "string" and #toggle_type_raw > 0
        then toggle_type_raw
        else nil
    local toggle_state_raw = props["toggle-state"]
    local toggle_state = if type(toggle_state_raw) == "number" then toggle_state_raw else -1

    local children: { TrayMenuItem } = {}
    if type(node[3]) == "table" then
        for _, raw_child in ipairs(node[3] :: { unknown }) do
            local child = parse_menu_node(raw_child, depth + 1)
            if child ~= nil and child.visible then
                children[#children + 1] = child
            end
        end
    end

    return {
        id = math.floor(id),
        label = label,
        kind = kind,
        enabled = enabled,
        visible = visible,
        icon = icon,
        toggle_type = toggle_type,
        toggle_state = toggle_state,
        children = children,
    }
end

function tray.menu(item: TrayItem, callback: (items: { TrayMenuItem }?) -> ())
    start_watcher()
    local bus = bus_ref
    local menu_path = item.menu_path
    if bus == nil or menu_path == nil or #menu_path == 0 then
        callback(nil)
        return
    end

    local function fetch_layout()
        bus:call(
            item.service,
            menu_path,
            MENU_IFACE,
            "GetLayout",
            { signature = "iias", args = { 0, -1, MENU_PROPS } },
            function(values: { any }?, err: string?)
                local root_raw = if err == nil and type(values) == "table" then values[2] else nil
                if type(root_raw) ~= "table" then
                    callback(nil)
                    return
                end
                local root = parse_menu_node(root_raw, 0)
                if root == nil then
                    callback(nil)
                    return
                end
                callback(root.children)
            end
        )
    end

    bus:call(
        item.service,
        menu_path,
        MENU_IFACE,
        "AboutToShow",
        { signature = "i", args = { 0 } },
        function()
            fetch_layout()
        end
    )
end

function tray.menu_activate(item: TrayItem, menu_id: number)
    start_watcher()
    local bus = bus_ref
    local menu_path = item.menu_path
    if bus == nil or menu_path == nil or #menu_path == 0 then
        return
    end
    bus:call(
        item.service,
        menu_path,
        MENU_IFACE,
        "Event",
        { signature = "isvu", args = { math.floor(menu_id), "clicked", 0, os.time() } },
        function() end
    )
end

return tray
