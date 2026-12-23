--!strict

local native = ...

local wayland = {}

function wayland.available(): boolean
    if not native or not native.wl_wm_available then
        return false
    end
    return native.wl_wm_available() == true
end

function wayland.connect(emit: any): any
    local function sync()
        if not native or not native.wl_wm_state then
            return
        end
        local snap = native.wl_wm_state()
        if type(snap) ~= "table" then
            return
        end
        emit.workspaces(if type(snap.workspaces) == "table" then snap.workspaces else {})
        emit.windows(if type(snap.windows) == "table" then snap.windows else {})
        emit.active_window(if type(snap.active_window) == "table" then snap.active_window else nil)
        emit.snapshot(snap)
    end

    if native and native.wl_wm_on_change then
        native.wl_wm_on_change(sync)
    end
    sync()

    return {
        focus_workspace = function(target: number | string)
            if native and native.wl_wm_focus_workspace then
                native.wl_wm_focus_workspace(tostring(target))
            end
        end,
        focus_window = function(id: string | number)
            local num = tonumber(id)
            if num and native and native.wl_wm_focus_window then
                native.wl_wm_focus_window(math.floor(num))
            end
        end,
        close_window = function(id: string | number)
            local num = tonumber(id)
            if num and native and native.wl_wm_close_window then
                native.wl_wm_close_window(math.floor(num))
            end
        end,
        refresh = sync,
        close = function()
            if native and native.wl_wm_on_change then
                native.wl_wm_on_change(nil)
            end
        end,
    }
end

return wayland
