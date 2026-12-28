//! Native GUI libraries that the eframe/winit/glutin stack loads at runtime.
//!
//! The stack opens these libraries with `dlopen`, so the build links them to
//! make the build-time paths reachable. Shared by `build.rs` and
//! `tests/gui_build_config.rs`.

/// pkg-config modules for every library the GUI stack loads with `dlopen`.
///
/// X11 backend: winit's `x11-dl` and `x11rb` (`dl-libxcb`) plus
/// `xkbcommon-dl`. Wayland backend: `wayland-sys` with its hardcoded `dlopen`
/// feature. Shared: the keyboard and GL/EGL loaders.
pub const PKG_CONFIG_MODULES: &[&str] = &[
    "x11",
    "xcursor",
    "xi",
    "xcb",
    "x11-xcb",
    "xkbcommon",
    "xkbcommon-x11",
    "gl",
    "egl",
    "wayland-client",
    "wayland-egl",
    "wayland-cursor",
];

/// Whether `IMAPCACHEPROXY_GUI_SYSTEM_LIBS` asks for runtime loading instead of
/// build-time pinning.
///
/// Pinning is the default, so only an explicit truthy value selects runtime
/// loading; an unset, empty, `0`, `false`, `no`, or `off` value keeps it.
pub fn runtime_loading_requested(value: Option<&str>) -> bool {
    let Some(value) = value else {
        return false;
    };
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn runtime_loading_is_explicit_opt_out() {
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("no"),
            Some("off"),
        ] {
            assert!(
                !runtime_loading_requested(value),
                "{value:?} must keep build-time pinning"
            );
        }
        for value in [
            Some("1"),
            Some("true"),
            Some("yes"),
            Some("on"),
            Some(" TRUE "),
        ] {
            assert!(
                runtime_loading_requested(value),
                "{value:?} must select runtime loading"
            );
        }
    }

    #[test]
    fn modules_are_unique_and_named() {
        let unique: HashSet<&&str> = PKG_CONFIG_MODULES.iter().collect();
        assert_eq!(unique.len(), PKG_CONFIG_MODULES.len());
        assert!(PKG_CONFIG_MODULES
            .iter()
            .all(|name| !name.trim().is_empty()));
    }

    #[test]
    fn modules_cover_every_dlopened_library() {
        for required in [
            "x11",
            "xcursor",
            "xi",
            "xcb",
            "x11-xcb",
            "xkbcommon",
            "xkbcommon-x11",
            "gl",
            "egl",
            "wayland-client",
            "wayland-egl",
            "wayland-cursor",
        ] {
            assert!(
                PKG_CONFIG_MODULES.contains(&required),
                "missing pkg-config module {required}"
            );
        }
    }
}
