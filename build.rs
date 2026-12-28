//! Pins the native GUI libraries at build time.
//!
//! eframe/winit/glutin open their X11, Wayland, keyboard, and GL libraries
//! with `dlopen`. The loader only searches the calling object's runtime path
//! and the system cache, never the linker's input paths, so a package store
//! path is unreachable unless it is recorded in the executable. This script
//! links every such library and records its build-time directory as a runtime
//! path entry, so the libraries are mapped before `main` and the later
//! `dlopen` calls resolve to them without any runtime search-path
//! configuration.
//!
//! Pinning is the default on Linux. `IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1` restores
//! runtime loading for builds that cannot supply the development packages, such
//! as cross-compilation.

use std::env;
use std::path::PathBuf;

#[path = "build/gui_libs.rs"]
mod gui_libs;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=build/gui_libs.rs");
    println!("cargo:rerun-if-env-changed=IMAPCACHEPROXY_GUI_SYSTEM_LIBS");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }

    let requested = env::var("IMAPCACHEPROXY_GUI_SYSTEM_LIBS").ok();
    if gui_libs::runtime_loading_requested(requested.as_deref()) {
        println!(
            "cargo:warning=IMAPCACHEPROXY_GUI_SYSTEM_LIBS is set: the GUI libraries are \
             resolved at runtime, so the native window needs them in the system library path"
        );
        return;
    }

    pin_native_gui_libraries();
}

fn pin_native_gui_libraries() {
    let mut link_directories: Vec<PathBuf> = Vec::new();
    let mut libraries: Vec<String> = Vec::new();

    for module in gui_libs::PKG_CONFIG_MODULES {
        let library = pkg_config::Config::new()
            .cargo_metadata(false)
            .probe(module)
            .unwrap_or_else(|error| {
                panic!(
                    "the native GUI needs pkg-config module `{module}`, which is not \
                     available. Add the matching development package to the build inputs, \
                     or set IMAPCACHEPROXY_GUI_SYSTEM_LIBS=1 to resolve the GUI libraries \
                     at runtime instead.\npkg-config error: {error}"
                )
            });
        for directory in library.link_paths {
            push_unique(&mut link_directories, directory);
        }
        for library_name in library.libs {
            push_unique(&mut libraries, library_name);
        }
    }

    println!("cargo:rustc-link-arg=-Wl,--no-as-needed");
    for directory in &link_directories {
        println!("cargo:rustc-link-arg=-L{}", directory.display());
    }
    for directory in &link_directories {
        println!("cargo:rustc-link-arg=-Wl,-rpath,{}", directory.display());
    }
    for library in &libraries {
        println!("cargo:rustc-link-arg=-l{library}");
    }
    println!("cargo:rustc-link-arg=-Wl,--as-needed");
}

fn push_unique<T: PartialEq>(items: &mut Vec<T>, item: T) {
    if !items.contains(&item) {
        items.push(item);
    }
}
