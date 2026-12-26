--!strict

local ui = require("@hati/ui")
local tokens = require("@hati/m3e/tokens")
local common = require("@hati/m3e/common")

type ItemId = common.ItemId

export type DrawerItem = {
    id: ItemId?,
    key: string?,
    section: string?,
    divider: boolean?,
    selected: boolean?,
    label: string?,
    icon: ui.IconSource?,
    badge: (number | string)?,
    on_click: (() -> ())?,
}

export type DrawerProps = {
    theme: tokens.Theme?,
    key: string?,
    items: { DrawerItem }?,
    header: ui.Node?,
    selected: ItemId?,
    on_select: ((ItemId) -> ())?,
    width: number?,
    height: (string | number)?,
    modal: boolean?,
    open: boolean?,
    on_dismiss: (() -> ())?,
}

export type CarouselItem = {
    id: ItemId?,
    key: string?,
    background: ui.Color?,
    color: ui.Color?,
    title: string?,
    subtitle: string?,
    width: number?,
    on_click: (() -> ())?,
}

export type CarouselProps = {
    theme: tokens.Theme?,
    key: string?,
    items: { CarouselItem }?,
    item_width: number?,
    height: number?,
    width: (number | string)?,
    gap: number?,
    on_select: ((ItemId) -> ())?,
}

export type DatePickerProps = {
    theme: tokens.Theme?,
    key: string?,
    year: number?,
    month: number?,
    day: number?,
    width: (number | string)?,
    on_change: ((number, number, number) -> ())?,
}

export type TimePickerProps = {
    theme: tokens.Theme?,
    key: string?,
    hour: number?,
    minute: number?,
    title: string?,
    on_change: ((number, number) -> ())?,
}

export type SideSheetProps = {
    theme: tokens.Theme?,
    key: string?,
    open: boolean?,
    title: string?,
    width: (number | string)?,
    gap: number?,
    on_dismiss: (() -> ())?,
}

local extras = {}

function extras.navigation_drawer(theme: tokens.Theme, props: DrawerProps?): ui.Node?
    local p: DrawerProps = props or {}
    local key = p.key or ui.next_key("m3_nd")

    local function build_drawer(alpha: number?): ui.Node
        local items = p.items or {}
        local lspec = theme.typography.label_large
        local hspec = theme.typography.title_small

        local rows: { ui.Node } = {}
        if p.header then
            rows[#rows + 1] = ui.box({ padding_x = 16, padding_y = 12 }, p.header)
        end

        for i, item in ipairs(items) do
            if item.section then
                rows[#rows + 1] = ui.text(item.section, {
                    font_size = hspec.size,
                    line_height = hspec.line_height,
                    color = theme.colors.on_surface_variant,
                    padding_x = 16,
                    padding_y = 10,
                    font = theme.font_emphasized or theme.font,
                })
            elseif item.divider then
                rows[#rows + 1] = ui.box({
                    width = "100%",
                    height = 1,
                    margin_y = 6,
                    background = theme.colors.outline_variant,
                })
            else
                local ikey = item.key or (key .. ":i:" .. tostring(i))
                local selected = item.selected == true or (p.selected ~= nil and p.selected == item.id)
                local inter = ui.interaction(ikey)
                local sa = common.state_alpha(theme, inter, false)
                local bg: ui.Color = if selected
                    then theme.colors.secondary_container
                    elseif sa > 0 then ui.with_alpha(theme.colors.on_surface, sa)
                    else { 0, 0, 0, 0 }
                local fg = if selected then theme.colors.on_secondary_container else theme.colors.on_surface_variant

                local row_kids: { ui.Node } = {}
                if item.icon then
                    row_kids[#row_kids + 1] = common.render_icon(theme, item.icon, 22, fg)
                end
                row_kids[#row_kids + 1] = ui.text(item.label or "", {
                    flex_grow = 1,
                    font_size = lspec.size,
                    line_height = lspec.line_height,
                    color = fg,
                    font = if selected then (theme.font_emphasized or theme.font) else theme.font,
                })
                if item.badge then
                    row_kids[#row_kids + 1] = ui.text(tostring(item.badge), {
                        font_size = theme.typography.label_medium.size,
                        color = fg,
                        font = theme.font,
                    })
                end

                rows[#rows + 1] = ui.row({
                    key = ikey,
                    width = "100%",
                    height = 56,
                    padding_x = 16,
                    gap = 12,
                    align = "center",
                    background = bg,
                    radius = 28,
                    ripple_color = fg,
                    focusable = true,
                    interactive = true,
                    on_click = function()
                        if item.on_click then
                            item.on_click()
                        elseif p.on_select then
                            p.on_select(if item.id ~= nil then item.id else i)
                        end
                    end,
                }, row_kids)
            end
        end

        return ui.column({
            key = key,
            width = p.width or 300,
            height = p.height or "100%",
            padding = 12,
            gap = 2,
            margin_left = if alpha ~= nil then -(1 - alpha) * 48 else nil,
            opacity = alpha,
            background = theme.colors.surface_container_low,
            radius = { 0, 16, 16, 0 },
            interactive = true,
        }, rows)
    end

    if p.modal then
        return common.modal_overlay(theme, key, p.open == true, p.on_dismiss, "start", "start", function(alpha)
            return build_drawer(alpha)
        end)
    end
    return build_drawer(nil)
end

function extras.side_sheet(theme: tokens.Theme, props: SideSheetProps?, children: ui.Children?): ui.Node?
    local p: SideSheetProps = props or {}
    local key = p.key or ui.next_key("m3_ss")

    return common.modal_overlay(theme, key, p.open == true, p.on_dismiss, "end", "start", function(alpha)
        local tspec = theme.typography.title_large
        local kids: { ui.Node } = {
            ui.row({ width = "100%", justify = "space_between", align = "center", padding_bottom = 12 }, {
                ui.text(p.title or "", {
                    font_size = tspec.size,
                    line_height = tspec.line_height,
                    color = theme.colors.on_surface_variant,
                    font = theme.font,
                }),
                if p.on_dismiss then ui.box({
                    key = key .. ":close",
                    width = 40,
                    height = 40,
                    align = "center",
                    justify = "center",
                    radius = 20,
                    cursor = "pointer",
                    interactive = true,
                    on_click = p.on_dismiss,
                }, ui.icon(common.CLOSE_SVG, { size = 20, color = theme.colors.on_surface_variant })) else nil,
            }),
        }
        for _, ch in ipairs(common.normalize_children(children)) do
            kids[#kids + 1] = ch
        end

        return ui.column({
            key = key .. ":sheet",
            width = p.width or 320,
            height = "100%",
            padding = 20,
            gap = p.gap or 12,
            margin_right = -(1 - alpha) * 48,
            opacity = alpha,
            background = theme.colors.surface_container_low,
            radius = { 28, 0, 0, 28 },
            shadow = { blur = 20, offset_x = -4, offset_y = 0, color = { 0, 0, 0, math.floor(80 * alpha) } },
            interactive = true,
        }, kids)
    end)
end

function extras.carousel(theme: tokens.Theme, props: CarouselProps?): ui.Node
    local p: CarouselProps = props or {}
    local items = p.items or {}
    local item_w = p.item_width or 180
    local item_h = p.height or 140
    local key = p.key or ui.next_key("m3_car")
    local tspec = theme.typography.title_medium
    local sspec = theme.typography.body_small

    local cards: { ui.Node } = {}
    for i, item in ipairs(items) do
        local ikey = item.key or (key .. ":c:" .. tostring(i))
        local bg = if item.background then ui.color(item.background) else theme.colors.primary_container
        local fg = if item.color then ui.color(item.color) else theme.colors.on_primary_container
        local clickable = item.on_click ~= nil or p.on_select ~= nil
        local card_kids: { ui.Node } = {}
        if item.title then
            card_kids[#card_kids + 1] = ui.text(item.title, {
                font_size = tspec.size,
                line_height = tspec.line_height,
                color = fg,
                font = theme.font_emphasized or theme.font,
            })
        end
        if item.subtitle then
            card_kids[#card_kids + 1] = ui.text(item.subtitle, {
                font_size = sspec.size,
                line_height = sspec.line_height,
                color = fg,
                font = theme.font,
            })
        end
        cards[#cards + 1] = ui.column({
            key = ikey,
            width = item.width or item_w,
            height = item_h,
            padding = 16,
            justify = "end",
            gap = 4,
            background = bg,
            radius = theme.shape.extra_large,
            ripple_color = if clickable then fg else nil,
            interactive = clickable,
            on_click = if clickable then function()
                if item.on_click then
                    item.on_click()
                elseif p.on_select then
                    p.on_select(if item.id ~= nil then item.id else i)
                end
            end else nil,
        }, card_kids)
    end

    local w: number | string = p.width or "100%"
    return ui.scroll({
        key = key,
        horizontal = true,
        width = w,
        height = item_h,
        gap = p.gap or 8,
    }, cards)
end

local MONTH_NAMES = {
    "January", "February", "March", "April", "May", "June",
    "July", "August", "September", "October", "November", "December",
}
local WEEKDAYS = { "M", "T", "W", "T", "F", "S", "S" }

local function days_in_month(year: number, month: number): number
    local t = { 31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31 }
    if month == 2 and ((year % 4 == 0 and year % 100 ~= 0) or (year % 400 == 0)) then
        return 29
    end
    return t[month] or 30
end

-- Sakamoto's algorithm: returns 1=Mon .. 7=Sun.
local function first_weekday(year: number, month: number): number
    local t = { 0, 3, 2, 5, 0, 3, 5, 1, 4, 6, 2, 4 }
    local y = if month < 3 then year - 1 else year
    local sun0 = (y + math.floor(y / 4) - math.floor(y / 100) + math.floor(y / 400) + t[month] + 1) % 7
    return if sun0 == 0 then 7 else sun0
end

function extras.date_picker(theme: tokens.Theme, props: DatePickerProps?): ui.Node
    local p: DatePickerProps = props or {}
    local key = p.key or ui.next_key("m3_dp")
    local now = os.date("*t")
    local init_y = p.year or (if type(now) == "table" and now.year then now.year else 2026)
    local init_m = math.clamp(p.month or (if type(now) == "table" and now.month then now.month else 1), 1, 12)
    local st = ui.local_state(key .. ":ym", {
        year = init_y,
        month = init_m,
    })
    st.month = math.clamp(st.month, 1, 12)
    local sel_year = p.year or st.year
    local sel_month = p.month or st.month
    local sel_day = p.day or 1

    local view_y = st.year
    local view_m = st.month
    local total_days = days_in_month(view_y, view_m)
    local offset = first_weekday(view_y, view_m) - 1
    local lspec = theme.typography.label_large
    local bspec = theme.typography.body_small

    local header = ui.row({ width = "100%", justify = "space_between", align = "center" }, {
        ui.box({
            key = key .. ":prev",
            width = 36,
            height = 36,
            align = "center",
            justify = "center",
            radius = 18,
            interactive = true,
            on_click = function()
                if st.month == 1 then
                    st.month = 12
                    st.year -= 1
                else
                    st.month -= 1
                end
            end,
        }, ui.text("<", { font_size = 16, color = theme.colors.on_surface_variant, font = theme.font })),
        ui.text(MONTH_NAMES[view_m] .. " " .. tostring(view_y), {
            font_size = lspec.size,
            line_height = lspec.line_height,
            color = theme.colors.on_surface,
            font = theme.font_emphasized or theme.font,
        }),
        ui.box({
            key = key .. ":next",
            width = 36,
            height = 36,
            align = "center",
            justify = "center",
            radius = 18,
            interactive = true,
            on_click = function()
                if st.month == 12 then
                    st.month = 1
                    st.year += 1
                else
                    st.month += 1
                end
            end,
        }, ui.text(">", { font_size = 16, color = theme.colors.on_surface_variant, font = theme.font })),
    })

    local wd_cells: { ui.Node } = {}
    for i = 1, 7 do
        wd_cells[i] = ui.box({ flex_grow = 1, height = 28, align = "center", justify = "center" }, ui.text(WEEKDAYS[i], {
            font_size = bspec.size,
            color = theme.colors.on_surface_variant,
            font = theme.font,
        }))
    end

    local grid_rows: { ui.Node } = { header, ui.row({ width = "100%" }, wd_cells) }
    local day = 1 - offset
    for _ = 1, 6 do
        if day > total_days then
            break
        end
        local cells: { ui.Node } = {}
        for col = 1, 7 do
            local d = day
            day += 1
            if d < 1 or d > total_days then
                cells[col] = ui.box({ flex_grow = 1, height = 36 })
            else
                local is_sel = (view_y == sel_year and view_m == sel_month and d == sel_day)
                local dkey = key .. ":d:" .. tostring(d)
                cells[col] = ui.box({
                    key = dkey,
                    flex_grow = 1,
                    height = 36,
                    align = "center",
                    justify = "center",
                    interactive = true,
                    on_click = function()
                        if p.on_change then
                            p.on_change(view_y, view_m, d)
                        end
                    end,
                }, ui.box({
                    width = 34,
                    height = 34,
                    align = "center",
                    justify = "center",
                    background = if is_sel then theme.colors.primary else { 0, 0, 0, 0 },
                    radius = 17,
                }, ui.text(tostring(d), {
                    font_size = bspec.size,
                    color = if is_sel then theme.colors.on_primary else theme.colors.on_surface,
                    font = theme.font,
                })))
            end
        end
        grid_rows[#grid_rows + 1] = ui.row({ width = "100%" }, cells)
    end

    return ui.column({
        key = key,
        width = p.width or 296,
        padding = 16,
        gap = 4,
        background = theme.colors.surface_container_high,
        radius = theme.shape.extra_large,
    }, grid_rows)
end

function extras.time_picker(theme: tokens.Theme, props: TimePickerProps?): ui.Node
    local p: TimePickerProps = props or {}
    local key = p.key or ui.next_key("m3_tp")
    local hour = math.clamp(p.hour or 12, 0, 23)
    local minute = math.clamp(p.minute or 0, 0, 59)
    local dspec = theme.typography.display_small

    local function emit(h: number, m: number)
        if p.on_change then
            p.on_change(h % 24, m % 60)
        end
    end

    local function stepper(id: string, val: number, on_inc: () -> (), on_dec: () -> ())
        return ui.column({ align = "center", gap = 6 }, {
            ui.box({
                key = key .. ":" .. id .. ":up",
                width = 76,
                height = 28,
                align = "center",
                justify = "center",
                background = theme.colors.surface_container_highest,
                radius = 14,
                interactive = true,
                on_click = on_inc,
            }, ui.text("+", { font_size = 16, color = theme.colors.on_surface, font = theme.font })),
            ui.box({
                width = 76,
                height = 64,
                align = "center",
                justify = "center",
                background = theme.colors.primary_container,
                radius = theme.shape.small,
            }, ui.text(string.format("%02d", val), {
                font_size = dspec.size,
                line_height = dspec.line_height,
                color = theme.colors.on_primary_container,
                font = theme.font_emphasized or theme.font,
            })),
            ui.box({
                key = key .. ":" .. id .. ":dn",
                width = 76,
                height = 28,
                align = "center",
                justify = "center",
                background = theme.colors.surface_container_highest,
                radius = 14,
                interactive = true,
                on_click = on_dec,
            }, ui.text("-", { font_size = 16, color = theme.colors.on_surface, font = theme.font })),
        })
    end

    return ui.column({
        key = key,
        padding = 20,
        gap = 12,
        align = "center",
        background = theme.colors.surface_container_high,
        radius = theme.shape.extra_large,
    }, {
        ui.text(p.title or "Select time", {
            font_size = theme.typography.label_medium.size,
            color = theme.colors.on_surface_variant,
            font = theme.font,
        }),
        ui.row({ gap = 10, align = "center", justify = "center" }, {
            stepper("h", hour, function() emit((hour + 1) % 24, minute) end, function() emit((hour + 23) % 24, minute) end),
            ui.text(":", { font_size = dspec.size, color = theme.colors.on_surface, font = theme.font }),
            stepper("m", minute, function() emit(hour, (minute + 1) % 60) end, function() emit(hour, (minute + 59) % 60) end),
        }),
    })
end

return extras
