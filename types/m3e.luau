--!strict

local state = require("./state")
local widgets = require("./ui")
local common = require("../src/sdk/m3e/common")
local sdk = require("../src/sdk/m3e")
local indicators = require("../src/sdk/m3e/indicators")
local search = require("../src/sdk/m3e/search")
local overlays = require("../src/sdk/m3e/overlays")
local navigation = require("../src/sdk/m3e/navigation")
local extras = require("../src/sdk/m3e/extras")
local inputs = require("../src/sdk/m3e/inputs")

export type ItemId = common.ItemId
export type SizeToken = sdk.SizeToken
export type WidthVariant = sdk.WidthVariant
export type ButtonVariant = sdk.ButtonVariant
export type IconButtonVariant = sdk.IconButtonVariant
export type ShapeMode = sdk.ShapeMode
export type ThemeOptions = sdk.ThemeOptions
export type SurfaceProps = sdk.SurfaceProps
export type TextProps = sdk.TextProps
export type IconProps = sdk.IconProps
export type FabProps = sdk.FabProps
export type ChipProps = sdk.ChipProps
export type CardProps = sdk.CardProps
export type BadgeProps = sdk.BadgeProps
export type DividerProps = sdk.DividerProps
export type AppOptions = sdk.AppOptions
export type ButtonProps = sdk.ButtonProps
export type IconButtonProps = sdk.IconButtonProps
export type ListItemProps = sdk.ListItemProps
export type ListProps = sdk.ListProps
export type SwitchProps = sdk.SwitchProps
export type SliderProps = sdk.SliderProps
export type Theme = sdk.Theme
export type ShapeProps = indicators.ShapeProps
export type LoadingIndicatorProps = indicators.LoadingIndicatorProps
export type ProgressProps = indicators.ProgressProps
export type CircularProgressProps = indicators.CircularProgressProps
export type SearchItem = search.SearchItem
export type SearchBarProps = search.SearchBarProps
export type SearchViewProps<T> = search.SearchViewProps<T>
export type MenuItemProps = overlays.MenuItemProps
export type MenuProps = overlays.MenuProps
export type DialogProps = overlays.DialogProps
export type BottomSheetProps = overlays.BottomSheetProps
export type SnackbarProps = overlays.SnackbarProps
export type TooltipProps = overlays.TooltipProps
export type RichTooltipProps = overlays.RichTooltipProps
export type TopAppBarProps = navigation.TopAppBarProps
export type FloatingToolbarProps = navigation.FloatingToolbarProps
export type DockedToolbarProps = navigation.DockedToolbarProps
export type NavigationBarProps = navigation.NavigationBarProps
export type NavigationRailProps = navigation.NavigationRailProps
export type TabsProps = navigation.TabsProps
export type NavigationItem = navigation.NavigationItem
export type DrawerProps = extras.DrawerProps
export type DrawerItem = extras.DrawerItem
export type SideSheetProps = extras.SideSheetProps
export type CarouselProps = extras.CarouselProps
export type CarouselItem = extras.CarouselItem
export type DatePickerProps = extras.DatePickerProps
export type TimePickerProps = extras.TimePickerProps
export type ButtonGroupProps = inputs.ButtonGroupProps
export type ButtonItem = inputs.ButtonItem
export type TextFieldProps = inputs.TextFieldProps
export type SplitButtonProps = inputs.SplitButtonProps
export type CheckboxProps = inputs.CheckboxProps
export type RadioProps = inputs.RadioProps
export type FabMenuProps = inputs.FabMenuProps

export type M3EModule = {
    color: typeof(sdk.color),
    motion: typeof(sdk.motion),
    tokens: typeof(sdk.tokens),
    shapes: typeof(sdk.shapes),
    signal: typeof(state.signal),
    computed: typeof(state.computed),
    box: typeof(widgets.box),
    row: typeof(widgets.row),
    column: typeof(widgets.column),
    stack: typeof(widgets.stack),
    spacer: typeof(widgets.spacer),
    popup: typeof(widgets.popup),
    virtual_list: typeof(widgets.virtual_list),
    app: typeof(sdk.app),
    theme: typeof(sdk.theme),
    setup: typeof(sdk.setup),
    seed_from_image: typeof(sdk.seed_from_image),
    set_theme: typeof(sdk.set_theme),
    get_theme: typeof(sdk.get_theme),
    with_theme: typeof(sdk.with_theme),
    surface: typeof(sdk.surface),
    scroll: typeof(widgets.scroll),
    text: typeof(sdk.text),
    icon: typeof(sdk.icon),
    shape: typeof(sdk.shape),
    button: typeof(sdk.button),
    icon_button: typeof(sdk.icon_button),
    button_group: typeof(sdk.button_group),
    split_button: typeof(sdk.split_button),
    fab: typeof(sdk.fab),
    fab_menu: typeof(sdk.fab_menu),
    switch: typeof(sdk.switch),
    checkbox: typeof(sdk.checkbox),
    radio: typeof(sdk.radio),
    text_field: typeof(sdk.text_field),
    slider: typeof(sdk.slider),
    chip: typeof(sdk.chip),
    card: typeof(sdk.card),
    progress: typeof(sdk.progress),
    circular_progress: typeof(sdk.circular_progress),
    loading_indicator: typeof(sdk.loading_indicator),
    badge: typeof(sdk.badge),
    divider: typeof(sdk.divider),
    list_item: typeof(sdk.list_item),
    list: typeof(sdk.list),
    top_app_bar: typeof(sdk.top_app_bar),
    navigation_bar: typeof(sdk.navigation_bar),
    navigation_rail: typeof(sdk.navigation_rail),
    navigation_drawer: typeof(sdk.navigation_drawer),
    tabs: typeof(sdk.tabs),
    floating_toolbar: typeof(sdk.floating_toolbar),
    docked_toolbar: typeof(sdk.docked_toolbar),
    search_bar: typeof(sdk.search_bar),
    search_view: <T>(props: SearchViewProps<T>?) -> widgets.Node,
    carousel: typeof(sdk.carousel),
    date_picker: typeof(sdk.date_picker),
    time_picker: typeof(sdk.time_picker),
    dialog: typeof(sdk.dialog),
    bottom_sheet: typeof(sdk.bottom_sheet),
    side_sheet: typeof(sdk.side_sheet),
    menu: typeof(sdk.menu),
    snackbar: typeof(sdk.snackbar),
    tooltip: typeof(sdk.tooltip),
    rich_tooltip: typeof(sdk.rich_tooltip),
}

return {} :: M3EModule
