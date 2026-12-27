--!strict

local fs = require("@hati/fs")
local process = require("@hati/process")
local state = require("@hati/state")

export type AppEntry = {
    id: string,
    name: string,
    generic_name: string?,
    comment: string?,
    exec: string,
    icon: string?,
    wm_class: string?,
    categories: { string },
    keywords: { string },
    terminal: boolean,
    path: string,
}

type IndexedApp = {
    entry: AppEntry,
    name_lower: string,
    generic_lower: string,
    comment_lower: string,
    keywords_lower: string,
    id_lower: string,
}

local apps = {}

local state_sig = state.signal({} :: { AppEntry })
local available_sig = state.signal(false)
local cached_indexed: { IndexedApp }? = nil
local env_cache: { [string]: string }? = nil
local icon_cache: { [string]: string | false } = {}

local function read_env(): { [string]: string }
    if env_cache ~= nil then
        return env_cache
    end
    local env: { [string]: string } = {}
    local raw = fs.read("/proc/self/environ")
    if raw ~= nil then
        for entry in raw:gmatch("[^%z]+") do
            local eq = entry:find("=", 1, true)
            if eq ~= nil then
                env[entry:sub(1, eq - 1)] = entry:sub(eq + 1)
            end
        end
    end
    env_cache = env
    return env
end

local function score_lower(needle: string, haystack: string): number
    local n_len = #needle
    local h_len = #haystack
    if n_len == 0 or h_len == 0 then
        return -1
    end
    if haystack == needle then
        return 1000
    end
    local pos = haystack:find(needle, 1, true)
    if pos ~= nil then
        if pos == 1 then
            return 900 - (h_len - n_len)
        end
        local before = haystack:byte(pos - 1)
        if before == 32 or before == 45 or before == 95 or before == 46 then
            return 700 - pos
        end
        return 500 - pos
    end
    if n_len > h_len then
        return -1
    end
    local j = 1
    local gaps = 0
    local last = 0
    local target = needle:byte(1)
    for i = 1, h_len do
        if haystack:byte(i) == target then
            if last > 0 and i ~= last + 1 then
                gaps += 1
            end
            last = i
            j += 1
            if j > n_len then
                break
            end
            target = needle:byte(j)
        end
    end
    if j <= n_len then
        return -1
    end
    return 300 - gaps * 10 - (h_len - n_len)
end

local function search_dirs(): { string }
    local env = read_env()
    local dirs: { string } = {}
    local seen: { [string]: boolean } = {}

    local function add_dir(dir: string)
        if #dir > 0 and not seen[dir] then
            seen[dir] = true
            dirs[#dirs + 1] = dir
        end
    end

    local home = env.HOME
    local data_home = env.XDG_DATA_HOME
    if data_home ~= nil and #data_home > 0 then
        add_dir(data_home .. "/applications")
    elseif home ~= nil and #home > 0 then
        add_dir(home .. "/.local/share/applications")
    end

    if home ~= nil and #home > 0 then
        add_dir(home .. "/.local/share/flatpak/exports/share/applications")
    end

    local data_dirs = env.XDG_DATA_DIRS
    if data_dirs ~= nil and #data_dirs > 0 then
        for base in data_dirs:gmatch("[^:]+") do
            add_dir(base:gsub("/+$", "") .. "/applications")
        end
    else
        add_dir("/usr/local/share/applications")
        add_dir("/usr/share/applications")
    end

    add_dir("/var/lib/flatpak/exports/share/applications")
    return dirs
end

local function non_empty(val: string?): string?
    if val == nil or #val == 0 then
        return nil
    end
    return val
end

local function split_semicolon(val: string?): { string }
    local out: { string } = {}
    if val == nil or #val == 0 then
        return out
    end
    for item in val:gmatch("[^;]+") do
        if #item > 0 then
            out[#out + 1] = item
        end
    end
    return out
end

local function parse_desktop_file(id: string, full_path: string): IndexedApp?
    local raw = fs.read(full_path)
    if raw == nil then
        return nil
    end

    local in_entry = false
    local fields: { [string]: string } = {}
    for line in raw:gmatch("[^\r\n]+") do
        if line:byte(1) == 35 then
            continue
        end
        if line:byte(1) == 91 then
            if line == "[Desktop Entry]" then
                in_entry = true
            elseif in_entry then
                break
            end
            continue
        end
        if in_entry then
            local eq = line:find("=", 1, true)
            if eq ~= nil then
                local k = line:sub(1, eq - 1)
                if fields[k] == nil then
                    fields[k] = line:sub(eq + 1)
                end
            end
        end
    end

    if fields.Type ~= "Application" then
        return nil
    end
    if fields.NoDisplay == "true" or fields.Hidden == "true" then
        return nil
    end

    local name = non_empty(fields.Name)
    local exec = non_empty(fields.Exec)
    if name == nil or exec == nil then
        return nil
    end

    local generic_name = non_empty(fields.GenericName)
    local comment = non_empty(fields.Comment)
    local keywords = split_semicolon(fields.Keywords)

    return {
        entry = {
            id = id,
            name = name,
            generic_name = generic_name,
            comment = comment,
            exec = exec,
            icon = non_empty(fields.Icon),
            wm_class = non_empty(fields.StartupWMClass),
            categories = split_semicolon(fields.Categories),
            keywords = keywords,
            terminal = fields.Terminal == "true",
            path = full_path,
        },
        name_lower = name:lower(),
        generic_lower = if generic_name ~= nil then generic_name:lower() else "",
        comment_lower = if comment ~= nil then comment:lower() else "",
        keywords_lower = table.concat(keywords, " "):lower(),
        id_lower = id:lower(),
    }
end

local function scan(): ({ IndexedApp }, { AppEntry })
    local seen: { [string]: boolean } = {}
    local indexed: { IndexedApp } = {}

    for _, dir in ipairs(search_dirs()) do
        local entries = fs.list(dir)
        if entries ~= nil then
            for _, file in ipairs(entries) do
                if file:sub(-8) == ".desktop" and not seen[file] then
                    seen[file] = true
                    local parsed = parse_desktop_file(file:sub(1, -9), dir .. "/" .. file)
                    if parsed ~= nil then
                        indexed[#indexed + 1] = parsed
                    end
                end
            end
        end
    end

    table.sort(indexed, function(a: IndexedApp, b: IndexedApp): boolean
        if a.name_lower ~= b.name_lower then
            return a.name_lower < b.name_lower
        end
        return a.id_lower < b.id_lower
    end)

    local list: { AppEntry } = {}
    for i, item in ipairs(indexed) do
        list[i] = item.entry
    end
    return indexed, list
end

local function ensure_started()
    if cached_indexed ~= nil then
        return
    end
    local indexed, list = scan()
    cached_indexed = indexed
    state.batch(function()
        state_sig:set(list)
        available_sig:set(#list > 0)
    end)
end

local function split_exec(exec_str: string): { string }
    local cleaned = exec_str:gsub("%%[fFuUdDnNickvm]", "")
    local argv: { string } = {}
    local i = 1
    local len = #cleaned

    while i <= len do
        while i <= len and cleaned:sub(i, i):match("%s") ~= nil do
            i += 1
        end
        if i > len then
            break
        end
        local ch = cleaned:sub(i, i)
        if ch == '"' or ch == "'" then
            local parts: { string } = {}
            i += 1
            while i <= len do
                local c = cleaned:sub(i, i)
                if ch == '"' and c == "\\" and i < len then
                    i += 1
                    parts[#parts + 1] = cleaned:sub(i, i)
                elseif c == ch then
                    i += 1
                    break
                else
                    parts[#parts + 1] = c
                end
                i += 1
            end
            argv[#argv + 1] = table.concat(parts)
        else
            local next_sp = cleaned:find("%s", i) or (len + 1)
            argv[#argv + 1] = cleaned:sub(i, next_sp - 1)
            i = next_sp + 1
        end
    end

    return argv
end

apps.state = state.lazy(state_sig, ensure_started)
apps.items = state.lazy(state_sig, ensure_started)
apps.available = state.lazy(available_sig, ensure_started)

function apps.start(): (boolean, string?)
    ensure_started()
    return true, nil
end

function apps.stop()
    cached_indexed = nil
    table.clear(icon_cache)
    state.batch(function()
        state_sig:set({})
        available_sig:set(false)
    end)
end

function apps.refresh(): { AppEntry }
    local indexed, list = scan()
    cached_indexed = indexed
    table.clear(icon_cache)
    state.batch(function()
        state_sig:set(list)
        available_sig:set(#list > 0)
    end)
    return list
end

function apps.fuzzy_score(needle: string, haystack: string): number
    return score_lower(needle:lower(), haystack:lower())
end

function apps.search(query: string, limit: number?): { AppEntry }
    ensure_started()
    local indexed: { IndexedApp } = cached_indexed or {}
    local max_n = limit or 24
    local q = query:lower():gsub("^%s+", ""):gsub("%s+$", "")
    if #q == 0 then
        local slice: { AppEntry } = {}
        for i = 1, math.min(#indexed, max_n) do
            slice[i] = indexed[i].entry
        end
        return slice
    end

    type Match = { item: IndexedApp, score: number }
    local scored: { Match } = {}
    for _, item in ipairs(indexed) do
        local best = score_lower(q, item.name_lower)
        local g = score_lower(q, item.generic_lower)
        if g > 0 then
            best = math.max(best, g * 0.8)
        end
        local kw = score_lower(q, item.keywords_lower)
        if kw > 0 then
            best = math.max(best, kw * 0.7)
        end
        local id_s = score_lower(q, item.id_lower)
        if id_s > 0 then
            best = math.max(best, id_s * 0.6)
        end
        if best <= 0 and item.comment_lower:find(q, 1, true) ~= nil then
            best = 120
        end
        if best > 0 then
            scored[#scored + 1] = { item = item, score = best }
        end
    end

    table.sort(scored, function(a: Match, b: Match): boolean
        if a.score ~= b.score then
            return a.score > b.score
        end
        return a.item.name_lower < b.item.name_lower
    end)

    local out: { AppEntry } = {}
    for i = 1, math.min(#scored, max_n) do
        out[i] = scored[i].item.entry
    end
    return out
end

function apps.resolve_icon(icon_name: string?): string?
    if icon_name == nil or #icon_name == 0 then
        return nil
    end
    local cached = icon_cache[icon_name]
    if cached ~= nil then
        return if cached == false then nil else cached
    end

    if icon_name:sub(1, 1) == "/" then
        if fs.exists(icon_name) then
            icon_cache[icon_name] = icon_name
            return icon_name
        end
        icon_cache[icon_name] = false
        return nil
    end

    local env = read_env()
    local roots: { string } = {}
    if env.HOME ~= nil and #env.HOME > 0 then
        roots[#roots + 1] = env.HOME .. "/.local/share/icons/hicolor"
    end
    roots[#roots + 1] = "/usr/share/icons/hicolor"

    local sizes = { "scalable", "256x256", "128x128", "64x64", "48x48" }
    local exts = { ".svg", ".png" }
    for _, root in ipairs(roots) do
        for _, size in ipairs(sizes) do
            for _, ext in ipairs(exts) do
                local candidate = root .. "/" .. size .. "/apps/" .. icon_name .. ext
                if fs.exists(candidate) then
                    icon_cache[icon_name] = candidate
                    return candidate
                end
            end
        end
    end

    for _, ext in ipairs(exts) do
        local pixmap = "/usr/share/pixmaps/" .. icon_name .. ext
        if fs.exists(pixmap) then
            icon_cache[icon_name] = pixmap
            return pixmap
        end
    end

    icon_cache[icon_name] = false
    return nil
end

function apps.launch(entry: AppEntry | string): (boolean, string?)
    local exec_str = if type(entry) == "string" then entry else entry.exec
    local argv = split_exec(exec_str)
    if #argv == 0 then
        return false, "empty exec command"
    end
    local cmd = argv[1]
    local args: { string } = {}
    for i = 2, #argv do
        args[i - 1] = argv[i]
    end
    return process.spawn_detached(cmd, args)
end

return apps
