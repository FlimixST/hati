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
    (
        "modules/dbus_util",
        include_str!("../sdk/modules/dbus_util.luau"),
    ),
    ("audio", include_str!("../sdk/modules/audio.luau")),
    ("mpris", include_str!("../sdk/modules/mpris.luau")),
    ("battery", include_str!("../sdk/modules/battery.luau")),
    ("wm", include_str!("../sdk/modules/wm/init.luau")),
    ("wm/types", include_str!("../sdk/modules/wm/types.luau")),
    ("wm/skoll", include_str!("../sdk/modules/wm/skoll.luau")),
    (
        "wm/hyprland",
        include_str!("../sdk/modules/wm/hyprland.luau"),
    ),
    ("wm/wayland", include_str!("../sdk/modules/wm/wayland.luau")),
    (
        "notifications",
        include_str!("../sdk/modules/notifications.luau"),
    ),
    ("brightness", include_str!("../sdk/modules/brightness.luau")),
    ("apps", include_str!("../sdk/modules/apps.luau")),
    ("sysinfo", include_str!("../sdk/modules/sysinfo.luau")),
    ("network", include_str!("../sdk/modules/network.luau")),
    ("bluetooth", include_str!("../sdk/modules/bluetooth.luau")),
    ("power", include_str!("../sdk/modules/power.luau")),
    ("tray", include_str!("../sdk/modules/tray.luau")),
    ("hotkeys", include_str!("../sdk/modules/hotkeys.luau")),
];

pub const TYPE_FILES: &[(&str, &str)] = &[
    ("apps.luau", include_str!("../../types/apps.luau")),
    ("audio.luau", include_str!("../../types/audio.luau")),
    ("battery.luau", include_str!("../../types/battery.luau")),
    ("bluetooth.luau", include_str!("../../types/bluetooth.luau")),
    (
        "brightness.luau",
        include_str!("../../types/brightness.luau"),
    ),
    ("dbus.luau", include_str!("../../types/dbus.luau")),
    ("fs.luau", include_str!("../../types/fs.luau")),
    ("hotkeys.luau", include_str!("../../types/hotkeys.luau")),
    ("ipc.luau", include_str!("../../types/ipc.luau")),
    ("json.luau", include_str!("../../types/json.luau")),
    ("m3e.luau", include_str!("../../types/m3e.luau")),
    ("mpris.luau", include_str!("../../types/mpris.luau")),
    ("net.luau", include_str!("../../types/net.luau")),
    ("network.luau", include_str!("../../types/network.luau")),
    (
        "notifications.luau",
        include_str!("../../types/notifications.luau"),
    ),
    ("power.luau", include_str!("../../types/power.luau")),
    ("process.luau", include_str!("../../types/process.luau")),
    ("scene.luau", include_str!("../../types/scene.luau")),
    ("state.luau", include_str!("../../types/state.luau")),
    ("sysinfo.luau", include_str!("../../types/sysinfo.luau")),
    ("time.luau", include_str!("../../types/time.luau")),
    ("tray.luau", include_str!("../../types/tray.luau")),
    ("ui.luau", include_str!("../../types/ui.luau")),
    (
        "wm/hyprland.luau",
        include_str!("../../types/wm/hyprland.luau"),
    ),
    ("wm/init.luau", include_str!("../../types/wm/init.luau")),
    ("wm/types.luau", include_str!("../../types/wm/types.luau")),
];

pub fn find_builtin(name: &str) -> Option<&'static str> {
    BUILTIN_MODULES
        .iter()
        .find(|(n, _)| *n == name)
        .map(|(_, src)| *src)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::TYPE_FILES;

    fn collect_luau_files(root: &Path, dir: &Path, out: &mut BTreeSet<String>) {
        for entry in fs::read_dir(dir).expect("read types dir") {
            let entry = entry.expect("dir entry");
            let path = entry.path();
            if path.is_dir() {
                collect_luau_files(root, &path, out);
            } else if path.extension().and_then(|s| s.to_str()) == Some("luau") {
                let rel = path
                    .strip_prefix(root)
                    .expect("strip prefix")
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel);
            }
        }
    }

    #[test]
    fn type_bundle_matches_types_dir_and_is_standalone() {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("types");
        let mut on_disk = BTreeSet::new();
        collect_luau_files(&root, &root, &mut on_disk);

        let bundled: BTreeSet<String> = TYPE_FILES.iter().map(|(p, _)| (*p).to_string()).collect();
        assert_eq!(bundled, on_disk);

        for (rel, content) in TYPE_FILES {
            assert!(
                !content.contains("../src/"),
                "types/{rel} must not depend on ../src/"
            );
        }
    }
}
