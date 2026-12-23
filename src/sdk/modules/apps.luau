--!strict

local _, req = ...
local fs = req("@hati/fs")
local process = req("@hati/process")

export type AppEntry = {
    id: string,
    name: string,
    generic_name: string,
    comment: string,
    exec: string,
    icon: string,
    wm_class: string,
    categories: { string },
    keywords: string,
    terminal: boolean,
    path: string,
    _name_lower: string,
    _generic_lower: string,
    _comment_lower: string,
    _id_lower: string,
}

local apps = {}

local cached_list: { AppEntry }? = nil

function apps.fuzzy_score(needle: string, haystack_lower: string): number
    local n_len = #needle
    local h_len = #haystack_lower
    if n_len == 0 or h_len == 0 then
        return -1
    end
    if haystack_lower == needle then
        return 1000
    end
    local pos = haystack_lower:find(needle, 1, true)
    if pos ~= nil then
        if pos == 1 then
            return 900 - (h_len - n_len)
        end
        local before = haystack_lower:byte(pos - 1)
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
        if haystack_lower:byte(i) == target then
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
    local dirs: { string } = {}
    local home = fs.env("HOME")
    if home and #home > 0 then
        dirs[#dirs + 1] = home .. "/.local/share/applications"
        dirs[#dirs + 1] = home .. "/.local/share/flatpak/exports/share/applications"
    end
    dirs[#dirs + 1] = "/usr/local/share/applications"
    dirs[#dirs + 1] = "/usr/share/applications"
    dirs[#dirs + 1] = "/var/lib/flatpak/exports/share/applications"
    return dirs
end

local function parse_desktop_file(id: string, full_path: string): AppEntry?
    local raw = fs.read(full_path)
    if not raw then return nil end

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
            if eq then
                local k = line:sub(1, eq - 1)
                if fields[k] == nil then
                    fields[k] = line:sub(eq + 1)
                end
            end
        end
    end

    if fields.Type ~= "Application" then return nil end
    if fields.NoDisplay == "true" or fields.Hidden == "true" then return nil end
    local name = fields.Name
    local exec = fields.Exec
    if not name or #name == 0 or not exec or #exec == 0 then return nil end

    local cats: { string } = {}
    if fields.Categories then
        for cat in fields.Categories:gmatch("[^;]+") do
            cats[#cats + 1] = cat
        end
    end

    local generic_name = fields.GenericName or ""
    local comment = fields.Comment or ""
    return {
        id = id,
        name = name,
        generic_name = generic_name,
        comment = comment,
        exec = exec,
        icon = fields.Icon or "",
        wm_class = fields.StartupWMClass or "",
        categories = cats,
        keywords = (fields.Keywords or ""):lower(),
        terminal = fields.Terminal == "true",
        path = full_path,
        _name_lower = name:lower(),
        _generic_lower = generic_name:lower(),
        _comment_lower = comment:lower(),
        _id_lower = id:lower(),
    }
end

local function scan(): { AppEntry }
    local seen: { [string]: boolean } = {}
    local out: { AppEntry } = {}

    for _, dir in ipairs(search_dirs()) do
        local entries = fs.list(dir)
        if entries then
            for _, file in ipairs(entries) do
                if file:sub(-8) == ".desktop" and not seen[file] then
                    seen[file] = true
                    local parsed = parse_desktop_file(file:sub(1, -9), dir .. "/" .. file)
                    if parsed then
                        out[#out + 1] = parsed
                    end
                end
            end
        end
    end

    table.sort(out, function(a, b)
        return a._name_lower < b._name_lower
    end)
    return out
end

function apps.list(): { AppEntry }
    if cached_list == nil then
        cached_list = scan()
    end
    return cached_list :: { AppEntry }
end

function apps.refresh(): { AppEntry }
    cached_list = scan()
    return cached_list :: { AppEntry }
end

function apps.search(query: string, limit: number?): { AppEntry }
    local all = apps.list()
    local max_n = limit or 24
    local q = query:lower():gsub("^%s+", ""):gsub("%s+$", "")
    if #q == 0 then
        local slice: { AppEntry } = {}
        for i = 1, math.min(#all, max_n) do
            slice[i] = all[i]
        end
        return slice
    end

    local scored: { { app: AppEntry, score: number } } = {}
    for _, entry in ipairs(all) do
        local best = apps.fuzzy_score(q, entry._name_lower)
        local g = apps.fuzzy_score(q, entry._generic_lower)
        if g > 0 then
            best = math.max(best, g * 0.8)
        end
        local kw = apps.fuzzy_score(q, entry.keywords)
        if kw > 0 then
            best = math.max(best, kw * 0.7)
        end
        local id_s = apps.fuzzy_score(q, entry._id_lower)
        if id_s > 0 then
            best = math.max(best, id_s * 0.6)
        end
        if best <= 0 and entry._comment_lower:find(q, 1, true) ~= nil then
            best = 120
        end
        if best > 0 then
            scored[#scored + 1] = { app = entry, score = best }
        end
    end

    table.sort(scored, function(a, b)
        if a.score ~= b.score then return a.score > b.score end
        return a.app._name_lower < b.app._name_lower
    end)

    local out: { AppEntry } = {}
    for i = 1, math.min(#scored, max_n) do
        out[i] = scored[i].app
    end
    return out
end

local function split_exec(exec_str: string): { string }
    local cleaned = exec_str:gsub("%%[fFuUdDnNickvm]", "")
    local argv: { string } = {}
    local i = 1
    local len = #cleaned
    while i <= len do
        while i <= len and cleaned:sub(i, i):match("%s") do
            i += 1
        end
        if i > len then break end
        local ch = cleaned:sub(i, i)
        if ch == '"' or ch == "'" then
            local close = cleaned:find(ch, i + 1, true) or (len + 1)
            argv[#argv + 1] = cleaned:sub(i + 1, close - 1)
            i = close + 1
        else
            local next_sp = cleaned:find("%s", i) or (len + 1)
            argv[#argv + 1] = cleaned:sub(i, next_sp - 1)
            i = next_sp + 1
        end
    end
    return argv
end

function apps.launch(entry: AppEntry | string): boolean
    local exec_str = if type(entry) == "string" then entry else entry.exec
    local argv = split_exec(exec_str)
    if #argv == 0 then return false end
    local child = process.spawn(argv, { detached = true })
    return child ~= nil
end

return apps
