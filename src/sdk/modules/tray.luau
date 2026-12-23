--!strict

local native, req = ...
local dbus = req("@hati/dbus")
local state = req("@hati/state")

export type TrayMenuItem = {
    id: number,
    label: string,
    kind: string,
    enabled: boolean,
    visible: boolean,
    icon_name: string,
    toggle_type: string,
    toggle_state: number,
    children: { TrayMenuItem },
}

export type TrayItem = {
    id: string,
    service: string,
    path: string,
    title: string,
    status: string,
    icon_name: string,
    icon_theme_path: string,
    icon_pixmap: string?,
    tooltip: string,
    menu_path: string?,
}

local WATCHER_NAME = "org.kde.StatusNotifierWatcher"
local WATCHER_PATH = "/StatusNotifierWatcher"
local WATCHER_IFACE = "org.kde.StatusNotifierWatcher"
local ITEM_IFACE = "org.kde.StatusNotifierItem"
local MENU_IFACE = "com.canonical.dbusmenu"
local PROPS = "org.freedesktop.DBus.Properties"
local PIXMAP_TARGET_PX = 32
local PIXMAP_DIM_MAX = 2048
local MENU_DEPTH_MAX = 8

local tray = {}

local items_sig = state.signal({} :: { TrayItem })

local bus_ref: any = nil
local registered: { [string]: TrayItem } = {}
local item_watchers: { [string]: { () -> () } } = {}
local started = false

local function pixmap_uri(key: string): string
    return "pixmap://tray/" .. key
end

local function select_pixmap(raw: any): (number?, number?, string?)
    if type(raw) ~= "table" then
        return nil, nil, nil
    end

    local best_w: number? = nil
    local best_h: number? = nil
    local best_data: string? = nil
    local best_dim = -1
    local best_meets = false

    for _, entry in ipairs(raw) do
        if type(entry) == "table" then
            local w = entry[1]
            local h = entry[2]
            local data = entry[3]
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

local function unregister_item_pixmap(key: string)
    if native and native.ui_unregister_pixmap then
        native.ui_unregister_pixmap(pixmap_uri(key))
    end
end

local function publish()
    local out: { TrayItem } = {}
    for _, item in pairs(registered) do
        if item.status ~= "Passive" then
            out[#out + 1] = item
        end
    end
    table.sort(out, function(a, b)
        return a.id:lower() < b.id:lower()
    end)
    items_sig:set(out)
end

local function parse_service_and_path(raw: string): (string, string)
    if raw:byte(1) == 47 then
        return "", raw
    end
    local slash = raw:find("/", 1, true)
    if slash then
        return raw:sub(1, slash - 1), raw:sub(slash)
    end
    return raw, "/StatusNotifierItem"
end

local probe_item: (service: string, path: string) -> ()

local function watch_item(service: string, path: string, key: string)
    if not bus_ref or item_watchers[key] ~= nil then
        return
    end
    local unsubs: { () -> () } = {}
    local signals = { "NewIcon", "NewAttentionIcon", "NewStatus", "NewTitle" }
    for _, sig_name in ipairs(signals) do
        local unsub = bus_ref:on(service, path, ITEM_IFACE, sig_name, function()
            probe_item(service, path)
        end)
        if type(unsub) == "function" then
            unsubs[#unsubs + 1] = unsub
        end
    end
    item_watchers[key] = unsubs
end

probe_item = function(service: string, path: string)
    if not bus_ref or #service == 0 then return end
    local key = service .. path
    bus_ref:call(service, path, PROPS, "GetAll", { ITEM_IFACE }, function(ok: boolean, res: any)
        if not ok or type(res) ~= "table" or type(res[1]) ~= "table" then return end
        local p = res[1]
        local tip = ""
        if type(p.ToolTip) == "table" then
            tip = tostring(p.ToolTip[3] or p.ToolTip[4] or "")
        end

        local status = tostring(p.Status or "Active")
        local icon_name = tostring(p.IconName or "")
        local pix_list = p.IconPixmap
        if status == "NeedsAttention" then
            if type(p.AttentionIconName) == "string" and #p.AttentionIconName > 0 then
                icon_name = p.AttentionIconName
            end
            if type(p.AttentionIconPixmap) == "table" and #p.AttentionIconPixmap > 0 then
                pix_list = p.AttentionIconPixmap
            end
        end

        local pix_uri: string? = nil
        local pw, ph, pdata = select_pixmap(pix_list)
        if pw ~= nil and ph ~= nil and pdata ~= nil and native and native.ui_register_pixmap then
            local uri = pixmap_uri(key)
            if native.ui_register_pixmap(uri, pw, ph, pdata, "argb") then
                pix_uri = uri
            end
        else
            unregister_item_pixmap(key)
        end

        registered[key] = {
            id = tostring(p.Id or service),
            service = service,
            path = path,
            title = tostring(p.Title or p.Id or service),
            status = status,
            icon_name = icon_name,
            icon_theme_path = tostring(p.IconThemePath or ""),
            icon_pixmap = pix_uri,
            tooltip = tip,
            menu_path = if type(p.Menu) == "string" and #p.Menu > 0 then p.Menu else nil,
        }
        watch_item(service, path, key)
        publish()
    end)
end

local function start_watcher(): boolean
    if started then return bus_ref ~= nil end
    started = true
    local ok, bus = pcall(dbus.session)
    if not ok or not bus then return false end
    bus_ref = bus

    bus:export(WATCHER_PATH, WATCHER_IFACE, {
        RegisterStatusNotifierItem = {
            input = "s",
            output = "",
            call = function(args: { any }, sender: string?)
                local raw = tostring(args[1] or "")
                local service, path = parse_service_and_path(raw)
                if #service == 0 and type(sender) == "string" and #sender > 0 then
                    service = sender
                end
                if #service > 0 then
                    probe_item(service, path)
                    bus:emit(WATCHER_PATH, WATCHER_IFACE, "StatusNotifierItemRegistered", "s", { service .. path })
                end
                return {}
            end,
        },
        RegisterStatusNotifierHost = {
            input = "s",
            output = "",
            call = function()
                return {}
            end,
        },
    }, {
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
            get = function() return true end,
        },
        ProtocolVersion = {
            signature = "i",
            get = function() return 0 end,
        },
    })

    bus:on("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus", "NameOwnerChanged", function(args: any)
        local name, new_owner = args[1], args[3]
        if type(name) ~= "string" or new_owner ~= "" then return end
        local removed = false
        for key, item in pairs(registered) do
            if item.service == name then
                registered[key] = nil
                clear_item_watchers(key)
                unregister_item_pixmap(key)
                removed = true
                bus:emit(WATCHER_PATH, WATCHER_IFACE, "StatusNotifierItemUnregistered", "s", { key })
            end
        end
        if removed then publish() end
    end)

    bus:own(WATCHER_NAME)
    return true
end

tray.items = state.lazy(items_sig, start_watcher)

function tray.start(): boolean
    return start_watcher()
end

function tray.activate(item: TrayItem, x: number?, y: number?)
    if not bus_ref then return end
    bus_ref:call_typed(item.service, item.path, ITEM_IFACE, "Activate", "ii", { x or 0, y or 0 }, function() end)
end

function tray.secondary_activate(item: TrayItem, x: number?, y: number?)
    if not bus_ref then return end
    bus_ref:call_typed(item.service, item.path, ITEM_IFACE, "SecondaryActivate", "ii", { x or 0, y or 0 }, function() end)
end

function tray.context_menu(item: TrayItem, x: number?, y: number?)
    if not bus_ref then return end
    bus_ref:call_typed(item.service, item.path, ITEM_IFACE, "ContextMenu", "ii", { x or 0, y or 0 }, function() end)
end

function tray.scroll(item: TrayItem, delta: number, orientation: ("vertical" | "horizontal")?)
    if not bus_ref then return end
    bus_ref:call_typed(
        item.service,
        item.path,
        ITEM_IFACE,
        "Scroll",
        "is",
        { math.floor(delta), orientation or "vertical" },
        function() end
    )
end

local function strip_mnemonic(raw: string): string
    if raw:find("_", 1, true) == nil then
        return raw
    end
    return (raw:gsub("__", "\0"):gsub("_", ""):gsub("\0", "_"))
end

local function parse_menu_node(node: any, depth: number): TrayMenuItem?
    if depth > MENU_DEPTH_MAX or type(node) ~= "table" then
        return nil
    end
    local id = tonumber(node[1])
    if id == nil then
        return nil
    end
    local props = if type(node[2]) == "table" then node[2] else {}
    local visible = props.visible ~= false
    local enabled = props.enabled ~= false
    local kind = if type(props.type) == "string" and #props.type > 0 then props.type else "standard"
    local label = if type(props.label) == "string" then strip_mnemonic(props.label) else ""
    local icon_name = if type(props["icon-name"]) == "string" then props["icon-name"] else ""
    local toggle_type = if type(props["toggle-type"]) == "string" then props["toggle-type"] else ""
    local toggle_state = if type(props["toggle-state"]) == "number" then props["toggle-state"] else -1

    local children: { TrayMenuItem } = {}
    if type(node[3]) == "table" then
        for _, raw_child in ipairs(node[3]) do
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
        icon_name = icon_name,
        toggle_type = toggle_type,
        toggle_state = toggle_state,
        children = children,
    }
end

function tray.menu(item: TrayItem, callback: (items: { TrayMenuItem }?) -> ())
    local menu_path = item.menu_path
    if not bus_ref or menu_path == nil or #menu_path == 0 then
        callback(nil)
        return
    end

    local function fetch_layout()
        bus_ref:call_typed(
            item.service,
            menu_path,
            MENU_IFACE,
            "GetLayout",
            "iias",
            { 0, -1, {} },
            function(ok: boolean, res: any)
                if not ok or type(res) ~= "table" or type(res[2]) ~= "table" then
                    callback(nil)
                    return
                end
                local root = parse_menu_node(res[2], 0)
                if root == nil then
                    callback(nil)
                    return
                end
                callback(root.children)
            end
        )
    end

    bus_ref:call_typed(item.service, menu_path, MENU_IFACE, "AboutToShow", "i", { 0 }, function()
        fetch_layout()
    end)
end

function tray.menu_activate(item: TrayItem, menu_id: number)
    local menu_path = item.menu_path
    if not bus_ref or menu_path == nil or #menu_path == 0 then
        return
    end
    bus_ref:call_typed(
        item.service,
        menu_path,
        MENU_IFACE,
        "Event",
        "isvu",
        { math.floor(menu_id), "clicked", { signature = "i", value = 0 }, os.time() },
        function() end
    )
end

return tray
