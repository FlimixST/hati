--!strict

local loader = ...

local loaded_modules: { [string]: unknown } = {}
local loading_modules: { [string]: boolean } = {}
local module_dirs: { string } = {}
local ui_native_cache: unknown = nil

local function get_ui_native(): unknown
    if ui_native_cache == nil then
        ui_native_cache = loader.ui_native()
    end
    return ui_native_cache
end

local function normalize(path: string): string
    local absolute = path:sub(1, 1) == "/"
    local parts = {}
    for part in path:gmatch("[^/]+") do
        if part == ".." then
            if #parts > 0 and parts[#parts] ~= ".." then
                table.remove(parts)
            else
                parts[#parts + 1] = ".."
            end
        elseif part ~= "." then
            parts[#parts + 1] = part
        end
    end
    local joined = table.concat(parts, "/")
    return if absolute then "/" .. joined else joined
end

local function current_dir(): string
    return module_dirs[#module_dirs] or loader.entry_dir()
end

local function module_path(name: string): string
    if name:sub(1, 1) == "/" then
        return normalize(name)
    end
    if name:sub(1, 2) == "./" or name:sub(1, 3) == "../" then
        return normalize(current_dir() .. "/" .. name)
    end
    return normalize(loader.entry_dir() .. "/" .. name:gsub("%.", "/"))
end

local function with_extension(path: string): string
    return if path:sub(-5) == ".luau" then path else path .. ".luau"
end

local function check_cache(cache_key: string, name: string): unknown
    local cached = loaded_modules[cache_key]
    if cached ~= nil then
        return cached
    end
    if loading_modules[cache_key] then
        error("circular require: " .. name, 2)
    end
    return nil
end

local function run_chunk(cache_key: string, dir: string?, chunk: (...any) -> any, ...: any): unknown
    loading_modules[cache_key] = true
    if dir ~= nil then
        module_dirs[#module_dirs + 1] = dir
    end
    local ok, value = pcall(chunk, ...)
    if dir ~= nil then
        module_dirs[#module_dirs] = nil
    end
    loading_modules[cache_key] = nil
    if not ok then
        error(value, 0)
    end
    if value == nil then
        value = true
    end
    loaded_modules[cache_key] = value
    return value
end

local function require_module(name: string): unknown
    assert(type(name) == "string", "expected a module name")
    local builtin = name:match("^@hati/([%w_%-/]+)$")
    if builtin then
        local cache_key = "@hati/" .. builtin
        local cached = check_cache(cache_key, name)
        if cached ~= nil then
            return cached
        end

        local native_mod = loader.load_native(builtin)
        if native_mod ~= nil then
            loaded_modules[cache_key] = native_mod
            return native_mod
        end

        local chunk, err = loader.load_builtin(builtin)
        if chunk == nil then
            error(err, 2)
        end
        return run_chunk(cache_key, nil, chunk, get_ui_native(), require_module)
    end

    local path = with_extension(module_path(name))
    local cached = check_cache(path, name)
    if cached ~= nil then
        return cached
    end

    local chunk, err = loader.load_module(path)
    if chunk == nil and err == "missing" then
        path = path:gsub("%.luau$", "/init.luau")
        cached = check_cache(path, name)
        if cached ~= nil then
            return cached
        end
        chunk, err = loader.load_module(path)
    end
    if chunk == nil then
        if err == "missing" then
            error("module not found: " .. name, 2)
        end
        error(err, 0)
    end

    local dir = path:match("^(.*)/[^/]*$") or "."
    return run_chunk(path, dir, chunk)
end

return require_module
