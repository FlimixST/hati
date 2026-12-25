pub const LOADER_SOURCE: &str = include_str!("../sdk/init.luau");

pub const BUILTIN_MODULES: &[(&str, &str)] = &[
    ("state", include_str!("../sdk/state.luau")),
    ("scene", include_str!("../sdk/scene.luau")),
    ("ui", include_str!("../sdk/ui/init.luau")),
    ("ui/color", include_str!("../sdk/ui/color.luau")),
    ("ui/spring", include_str!("../sdk/ui/spring.luau")),
    ("ui/paths", include_str!("../sdk/ui/paths.luau")),
    ("ui/draw", include_str!("../sdk/ui/draw.luau")),
    ("ui/tree", include_str!("../sdk/ui/tree.luau")),
    ("ui/window", include_str!("../sdk/ui/window.luau")),
    ("ui/text_input", include_str!("../sdk/ui/text_input.luau")),
    ("m3e", include_str!("../sdk/m3e/init.luau")),
    ("m3e/common", include_str!("../sdk/m3e/common.luau")),
    ("m3e/color", include_str!("../sdk/m3e/color.luau")),
    ("m3e/motion", include_str!("../sdk/m3e/motion.luau")),
    ("m3e/tokens", include_str!("../sdk/m3e/tokens.luau")),
    ("m3e/shapes", include_str!("../sdk/m3e/shapes.luau")),
    ("m3e/indicators", include_str!("../sdk/m3e/indicators.luau")),
    ("m3e/inputs", include_str!("../sdk/m3e/inputs.luau")),
    ("m3e/navigation", include_str!("../sdk/m3e/navigation.luau")),
    ("m3e/overlays", include_str!("../sdk/m3e/overlays.luau")),
    ("m3e/search", include_str!("../sdk/m3e/search.luau")),
    ("m3e/extras", include_str!("../sdk/m3e/extras.luau")),
    ("modules/dbus_util", include_str!("../sdk/modules/dbus_util.luau")),
    ("audio", include_str!("../sdk/modules/audio.luau")),
    ("mpris", include_str!("../sdk/modules/mpris.luau")),
    ("battery", include_str!("../sdk/modules/battery.luau")),
    ("wm", include_str!("../sdk/modules/wm/init.luau")),
    ("wm/types", include_str!("../sdk/modules/wm/types.luau")),
    ("wm/skoll", include_str!("../sdk/modules/wm/skoll.luau")),
    ("wm/hyprland", include_str!("../sdk/modules/wm/hyprland.luau")),
    ("wm/wayland", include_str!("../sdk/modules/wm/wayland.luau")),
    ("notifications", include_str!("../sdk/modules/notifications.luau")),
    ("brightness", include_str!("../sdk/modules/brightness.luau")),
    ("apps", include_str!("../sdk/modules/apps.luau")),
    ("sysinfo", include_str!("../sdk/modules/sysinfo.luau")),
    ("network", include_str!("../sdk/modules/network.luau")),
    ("bluetooth", include_str!("../sdk/modules/bluetooth.luau")),
    ("power", include_str!("../sdk/modules/power.luau")),
    ("tray", include_str!("../sdk/modules/tray.luau")),
    ("hotkeys", include_str!("../sdk/modules/hotkeys.luau")),
];

pub fn find_builtin(name: &str) -> Option<&'static str> {
    BUILTIN_MODULES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, src)| *src)
}
