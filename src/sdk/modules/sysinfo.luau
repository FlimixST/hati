--!strict

local fs = require("@hati/fs")
local state = require("@hati/state")
local time = require("@hati/time")

export type RamInfo = {
    total_mb: number,
    used_mb: number,
    percent: number,
}

export type SysSnapshot = {
    cpu: number,
    cores: { number },
    temp_c: number?,
    ram: number,
    ram_used_gb: number,
    ram_free_gb: number,
    ram_total_gb: number,
    swap: number,
    swap_used_gb: number,
    swap_total_gb: number,
    disk: number,
    disk_used_gb: number,
    disk_free_gb: number,
    disk_total_gb: number,
    net_down: number,
    net_up: number,
    net_peak: number,
    procs: number,
    uptime_s: number,
}

export type SysState = SysSnapshot

local function empty_state(): SysSnapshot
    return {
        cpu = 0,
        cores = {},
        temp_c = nil,
        ram = 0,
        ram_used_gb = 0,
        ram_free_gb = 0,
        ram_total_gb = 0,
        swap = 0,
        swap_used_gb = 0,
        swap_total_gb = 0,
        disk = 0,
        disk_used_gb = 0,
        disk_free_gb = 0,
        disk_total_gb = 0,
        net_down = 0,
        net_up = 0,
        net_peak = 1000000,
        procs = 0,
        uptime_s = 0,
    }
end

local sysinfo = {}

local cpu_sig = state.signal(0)
local ram_sig: state.Signal<RamInfo> = state.signal({ total_mb = 0, used_mb = 0, percent = 0 })
local temp_sig = state.signal(nil :: number?)
local uptime_sig = state.signal(0)
local state_sig = state.signal(empty_state())

local prev_total = 0
local prev_idle = 0
local prev_core_total: { number } = {}
local prev_core_idle: { number } = {}
local prev_rx = 0
local prev_tx = 0
local prev_net_t = 0
local thermal_path: string? = nil
local thermal_probed = false
local disk_tick = 0
local disk_pct = 0
local disk_used_gb = 0
local disk_free_gb = 0
local disk_total_gb = 0
local net_peak = 1000000
local interval_ms = 2000
local timer_id: number? = nil

local function find_temp_path(): string?
    local hwmon_entries = fs.list("/sys/class/hwmon")
    if hwmon_entries ~= nil then
        local wanted = { coretemp = true, k10temp = true, zenpower = true, cpu_thermal = true, acpitz = true }
        for _, entry in ipairs(hwmon_entries) do
            local base = "/sys/class/hwmon/" .. entry
            local name = (fs.read(base .. "/name") or ""):gsub("%s+", "")
            local tpath = base .. "/temp1_input"
            if wanted[name] and fs.exists(tpath) then
                return tpath
            end
        end
    end
    local zones = fs.list("/sys/class/thermal")
    if zones ~= nil then
        local fallback: string? = nil
        for _, name in ipairs(zones) do
            if name:sub(1, 12) == "thermal_zone" then
                local base = "/sys/class/thermal/" .. name
                local ttype = (fs.read(base .. "/type") or ""):lower()
                local tpath = base .. "/temp"
                if fs.exists(tpath) then
                    if ttype:find("x86_pkg_temp", 1, true) or ttype:find("k10temp", 1, true) or ttype:find("cpu", 1, true) then
                        return tpath
                    end
                    if fallback == nil then
                        fallback = tpath
                    end
                end
            end
        end
        return fallback
    end
    return nil
end

local function sample_cpu_and_cores(): (number, { number })
    local raw = fs.read("/proc/stat")
    if raw == nil then
        local cur = state_sig:peek()
        return cur.cpu, cur.cores
    end
    local cpu_pct = state_sig:peek().cpu
    local cores: { number } = {}
    local core_idx = 0

    for line in raw:gmatch("[^\n]+") do
        if line:sub(1, 3) == "cpu" then
            local c4 = line:sub(4, 4)
            local rest = line:match("^cpu%d*%s+(.+)$")
            local nums: { number } = {}
            if rest ~= nil then
                for n in rest:gmatch("%d+") do
                    nums[#nums + 1] = tonumber(n) or 0
                end
            end
            if #nums >= 4 then
                local idle = nums[4] + (nums[5] or 0)
                local total = 0
                for i = 1, #nums do
                    total += nums[i]
                end
                if c4 == " " or c4 == "\t" then
                    if prev_total > 0 and total > prev_total then
                        local ratio = math.clamp(1.0 - (idle - prev_idle) / (total - prev_total), 0, 1)
                        cpu_pct = math.clamp(math.floor(ratio * 100 + 0.5), 0, 100)
                        cpu_sig:set(cpu_pct)
                    end
                    prev_total = total
                    prev_idle = idle
                elseif c4 >= "0" and c4 <= "9" then
                    core_idx += 1
                    local pt = prev_core_total[core_idx] or 0
                    local pi = prev_core_idle[core_idx] or 0
                    local load = if pt > 0 and total > pt
                        then math.clamp(math.floor((1.0 - (idle - pi) / (total - pt)) * 100 + 0.5), 0, 100)
                        else 0
                    prev_core_total[core_idx] = total
                    prev_core_idle[core_idx] = idle
                    cores[core_idx] = load
                end
            end
        else
            break
        end
    end

    return cpu_pct, cores
end

local function sample_mem(): (number, number, number, number, number, number, number)
    local raw = fs.read("/proc/meminfo")
    if raw == nil then
        return 0, 0, 0, 0, 0, 0, 0
    end
    local total_kb = tonumber(raw:match("MemTotal:%s+(%d+)")) or 0
    local avail_kb = tonumber(raw:match("MemAvailable:%s+(%d+)"))
        or (tonumber(raw:match("MemFree:%s+(%d+)")) or 0)
            + (tonumber(raw:match("Buffers:%s+(%d+)")) or 0)
            + (tonumber(raw:match("Cached:%s+(%d+)")) or 0)
    local swap_total = tonumber(raw:match("SwapTotal:%s+(%d+)")) or 0
    local swap_free = tonumber(raw:match("SwapFree:%s+(%d+)")) or 0

    local ram_pct = 0
    if total_kb > 0 then
        local used_kb = math.max(0, total_kb - avail_kb)
        local total_mb = math.floor(total_kb / 1024 + 0.5)
        local used_mb = math.floor(used_kb / 1024 + 0.5)
        ram_pct = math.clamp(math.floor((used_kb / total_kb) * 100 + 0.5), 0, 100)
        ram_sig:set({ total_mb = total_mb, used_mb = used_mb, percent = ram_pct })
    end

    local ram_total_gb = total_kb / 1048576.0
    local ram_free_gb = avail_kb / 1048576.0
    local ram_used_gb = math.max(0, ram_total_gb - ram_free_gb)
    local swap_pct = if swap_total > 0 then math.clamp(math.floor((1.0 - swap_free / swap_total) * 100 + 0.5), 0, 100) else 0
    local swap_total_gb = swap_total / 1048576.0
    local swap_used_gb = math.max(0, (swap_total - swap_free) / 1048576.0)
    return ram_pct, ram_used_gb, ram_free_gb, ram_total_gb, swap_pct, swap_used_gb, swap_total_gb
end

local function sample_temp(): number?
    if not thermal_probed then
        thermal_probed = true
        thermal_path = find_temp_path()
    end
    if thermal_path == nil then
        temp_sig:set(nil)
        return nil
    end
    local raw = fs.read(thermal_path)
    if raw == nil then
        temp_sig:set(nil)
        return nil
    end
    local milli = tonumber(raw:match("%-?%d+"))
    if milli == nil then
        temp_sig:set(nil)
        return nil
    end
    local deg = math.floor(milli / 1000.0 + 0.5)
    temp_sig:set(deg)
    return deg
end

local function sample_net(): (number, number)
    local raw = fs.read("/proc/net/dev")
    if raw == nil then
        return 0, 0
    end
    local rx_sum = 0
    local tx_sum = 0
    for line in raw:gmatch("[^\n]+") do
        local iface, rest = line:match("^%s*([^:]+):%s*(.+)$")
        if iface ~= nil and iface ~= "lo" and rest ~= nil then
            local cols: { number } = {}
            for n in rest:gmatch("%d+") do
                cols[#cols + 1] = tonumber(n) or 0
            end
            if #cols >= 9 then
                rx_sum += cols[1]
                tx_sum += cols[9]
            end
        end
    end
    local now = os.clock()
    local down = 0
    local up = 0
    if prev_net_t > 0 then
        local dt = now - prev_net_t
        if dt > 0.1 then
            down = if rx_sum >= prev_rx then (rx_sum - prev_rx) / dt else 0
            up = if tx_sum >= prev_tx then (tx_sum - prev_tx) / dt else 0
        end
    end
    prev_rx = rx_sum
    prev_tx = tx_sum
    prev_net_t = now
    net_peak = math.max(1000000, net_peak * 0.985, down, up)
    return down, up
end

local function sample_procs(): number
    local entries = fs.list("/proc")
    if entries == nil then
        return 0
    end
    local count = 0
    for _, name in ipairs(entries) do
        if name:match("^%d+$") ~= nil then
            count += 1
        end
    end
    return count
end

local function sample_uptime(): number
    local raw = fs.read("/proc/uptime")
    if raw == nil then
        return 0
    end
    local secs = math.floor(tonumber(raw:match("^[%d%.]+")) or 0)
    uptime_sig:set(secs)
    return secs
end

local function refresh_disk()
    local vfs = fs.statvfs("/")
    if vfs == nil or vfs.total <= 0 then
        return
    end
    local total_b = vfs.total
    local used_b = vfs.used
    local avail_b = vfs.avail
    local denom = used_b + avail_b
    local ratio = if denom > 0 then math.clamp(used_b / denom, 0, 1) else math.clamp(used_b / total_b, 0, 1)
    disk_pct = math.clamp(math.floor(ratio * 100 + 0.5), 0, 100)
    disk_total_gb = total_b / 1073741824.0
    disk_used_gb = used_b / 1073741824.0
    disk_free_gb = avail_b / 1073741824.0
end

local function sample_all()
    local cpu, cores = sample_cpu_and_cores()
    local ram, ram_used, ram_free, ram_total, swap, swap_used, swap_total = sample_mem()
    local temp_c = sample_temp()
    local net_down, net_up = sample_net()
    local procs = sample_procs()
    local uptime_s = sample_uptime()

    disk_tick += 1
    if disk_tick == 1 or disk_tick % 10 == 0 then
        refresh_disk()
    end

    state_sig:set({
        cpu = cpu,
        cores = cores,
        temp_c = temp_c,
        ram = ram,
        ram_used_gb = ram_used,
        ram_free_gb = ram_free,
        ram_total_gb = ram_total,
        swap = swap,
        swap_used_gb = swap_used,
        swap_total_gb = swap_total,
        disk = disk_pct,
        disk_used_gb = disk_used_gb,
        disk_free_gb = disk_free_gb,
        disk_total_gb = disk_total_gb,
        net_down = net_down,
        net_up = net_up,
        net_peak = net_peak,
        procs = procs,
        uptime_s = uptime_s,
    })
end

local function ensure_running()
    if timer_id ~= nil then return end
    sample_all()
    timer_id = time.every(interval_ms, sample_all)
end

sysinfo.cpu = state.lazy(cpu_sig, ensure_running)
sysinfo.ram = state.lazy(ram_sig, ensure_running)
sysinfo.temp = state.lazy(temp_sig, ensure_running)
sysinfo.uptime = state.lazy(uptime_sig, ensure_running)
sysinfo.state = state.lazy(state_sig, ensure_running)

function sysinfo.set_interval(ms: number)
    interval_ms = math.max(250, math.floor(ms))
    if timer_id ~= nil then
        time.cancel(timer_id)
        timer_id = time.every(interval_ms, sample_all)
    end
end

function sysinfo.refresh()
    sample_all()
end

function sysinfo.start(): (boolean, string?)
    ensure_running()
    return true, nil
end

function sysinfo.stop()
    if timer_id ~= nil then
        time.cancel(timer_id)
        timer_id = nil
    end
end

return sysinfo
