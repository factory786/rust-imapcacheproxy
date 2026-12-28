//! Native GUI libraries that the eframe/winit/glutin stack loads at runtime.
//!
//! The stack opens these libraries with `dlopen`, so a package build has to
//! link them itself to make the package store paths reachable. Shared by
//! `build.rs` and `tests/gui_build_config.rs`.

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

/// Whether `IMAPCACHEPROXY_GUI_SYSTEM_LIBS` requests build-time pinning.
///
/// An unset, empty, `0`, `false`, or `no` value leaves the default build
/// unchanged. Any other non-empty value enables pinning.
pub fn pinning_requested(value: Option<&str>) -> bool {
    match value.map(str::trim) {
        None | Some("") | Some("0") | Some("false") | Some("no") => false,
        Some(_) => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn pinning_is_opt_in() {
        for value in [
            None,
            Some(""),
            Some("0"),
            Some("false"),
            Some("no"),
            Some(" no "),
        ] {
            assert!(
                !pinning_requested(value),
                "{value:?} must not enable pinning"
            );
        }
        for value in [Some("1"), Some("true"), Some("yes"), Some("1 ")] {
            assert!(pinning_requested(value), "{value:?} must enable pinning");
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
