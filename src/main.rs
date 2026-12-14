//! Iris binary entry point: creates the GPUI window, installs text-field key
//! bindings, wires quit persistence and dispatches optional CLI files/folders.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod app;
mod doc;
mod i18n;
mod model;
mod search;
mod text_field;
mod theme;
mod ui;

use gpui::{
    App, AppContext, Bounds, KeyBinding, TitlebarOptions, WindowBounds, WindowOptions, px, size,
};
use gpui_platform::application;

use app::IrisApp;

#[cfg(target_os = "linux")]
fn configure_linux_runtime() {
    #[cfg(target_env = "gnu")]
    unsafe {
        unsafe extern "C" {
            fn mallopt(param: std::ffi::c_int, value: std::ffi::c_int) -> std::ffi::c_int;
        }
        const M_MMAP_THRESHOLD: std::ffi::c_int = -3;
        const M_ARENA_MAX: std::ffi::c_int = -8;
        // Keep large page bitmaps (>= 256 KiB) on direct mmap/munmap so freed buffers return to
        // Linux immediately instead of remaining trapped inside per-thread 64 MB glibc arenas.
        let _ = mallopt(M_MMAP_THRESHOLD, 256 * 1024);
        let _ = mallopt(M_ARENA_MAX, 4);
    }

    configure_linux_gpu_env();
}

#[cfg(target_os = "linux")]
fn configure_linux_gpu_env() {
    let user_overrides = [
        "VK_DRIVER_FILES",
        "VK_ICD_FILENAMES",
        "__EGL_VENDOR_LIBRARY_FILENAMES",
        "DRI_PRIME",
        "GPUI_DEVICE_ID",
        "AQ_DRM_DEVICES",
        "WLR_DRM_DEVICES",
        "__NV_PRIME_RENDER_OFFLOAD",
    ];
    if user_overrides
        .iter()
        .any(|name| std::env::var_os(name).is_some_and(|v| !v.is_empty()))
    {
        return;
    }

    let Ok(entries) = std::fs::read_dir("/sys/class/drm") else {
        return;
    };
    let mut primary_vendor: Option<String> = None;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("card") || name_str.contains('-') {
            continue;
        }
        let dev = entry.path().join("device");
        let Ok(boot_vga) = std::fs::read_to_string(dev.join("boot_vga")) else {
            continue;
        };
        if boot_vga.trim() == "1" {
            if let Ok(vendor) = std::fs::read_to_string(dev.join("vendor")) {
                primary_vendor = Some(vendor.trim().to_ascii_lowercase());
            }
            break;
        }
    }

    let icd_candidates: &[&str] = match primary_vendor.as_deref() {
        Some("0x1002") => &[
            "/usr/share/vulkan/icd.d/radeon_icd.x86_64.json",
            "/usr/share/vulkan/icd.d/radeon_icd.json",
        ],
        Some("0x8086") => &[
            "/usr/share/vulkan/icd.d/intel_icd.x86_64.json",
            "/usr/share/vulkan/icd.d/intel_icd.json",
            "/usr/share/vulkan/icd.d/intel_hasvk_icd.x86_64.json",
            "/usr/share/vulkan/icd.d/intel_hasvk_icd.json",
        ],
        _ => return,
    };

    let existing_icds: Vec<&str> = icd_candidates
        .iter()
        .copied()
        .filter(|path| std::path::Path::new(path).is_file())
        .collect();
    if existing_icds.is_empty() {
        return;
    }

    let icd_list = existing_icds.join(":");
    // SAFETY: called at the start of `main` before GPUI or background threads are spawned.
    unsafe {
        std::env::set_var("VK_DRIVER_FILES", &icd_list);
        std::env::set_var("VK_ICD_FILENAMES", &icd_list);
        let mesa_egl = "/usr/share/glvnd/egl_vendor.d/50_mesa.json";
        if std::path::Path::new(mesa_egl).is_file() {
            std::env::set_var("__EGL_VENDOR_LIBRARY_FILENAMES", mesa_egl);
        }
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    configure_linux_runtime();

    application().run(|cx: &mut App| {
        cx.bind_keys([
            KeyBinding::new("backspace", text_field::Backspace, None),
            KeyBinding::new("delete", text_field::Delete, None),
            KeyBinding::new("left", text_field::Left, None),
            KeyBinding::new("right", text_field::Right, None),
            KeyBinding::new("shift-left", text_field::SelectLeft, None),
            KeyBinding::new("shift-right", text_field::SelectRight, None),
            KeyBinding::new("home", text_field::Home, None),
            KeyBinding::new("end", text_field::End, None),
            KeyBinding::new("ctrl-a", text_field::SelectAll, None),
            KeyBinding::new("ctrl-c", text_field::Copy, None),
            KeyBinding::new("ctrl-v", text_field::Paste, None),
            KeyBinding::new("ctrl-x", text_field::Cut, None),
        ]);

        let app_entity = cx.new(IrisApp::new);

        let quit_subscription = cx.on_app_quit({
            let entity = app_entity.clone();
            move |cx| {
                entity.update(cx, |app, _| {
                    app.sync_progress();
                    app.save();
                });
                async {}
            }
        });
        std::mem::forget(quit_subscription);

        let keystroke_subscription = cx.observe_keystrokes({
            let entity = app_entity.clone();
            move |event, window, cx| {
                entity.update(cx, |app, cx| app.on_keystroke(event, window, cx));
            }
        });
        std::mem::forget(keystroke_subscription);

        let close_subscription = cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        });
        std::mem::forget(close_subscription);

        let cli_paths: Vec<std::path::PathBuf> = std::env::args_os()
            .skip(1)
            .map(std::path::PathBuf::from)
            .filter(|path| path.exists())
            .collect();

        let bounds = Bounds::centered(None, size(px(1280.), px(900.)), cx);
        let root = app_entity.clone();
        let opening = cx.open_window(
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(size(px(920.), px(620.))),
                titlebar: Some(TitlebarOptions {
                    title: Some("Iris".into()),
                    ..Default::default()
                }),
                app_id: Some("iris-reader".into()),
                ..Default::default()
            },
            move |_, _| root.clone(),
        );

        cx.spawn(async move |cx| {
            let Ok(handle) = opening.await else {
                return;
            };
            handle
                .update(cx, |app, window, cx| {
                    app.bootstrap(cx);
                    if !cli_paths.is_empty() {
                        app.open_paths(cli_paths, window, cx);
                    }
                })
                .ok();
        })
        .detach();

        cx.activate(true);
    });
}
