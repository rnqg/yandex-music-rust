//! Яндекс Музыка Rust — неофициальный клиент Яндекс Музыки. Точка входа: один экземпляр
//! на пользователя, выбор рендерера, запуск окна.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anticensor;
mod api;
mod assets;
mod auth;
mod client;
mod config;
mod discord;
mod downloads;
mod eq;
mod crossfade;
mod audio_decoder;
mod flac;
mod gui;
mod history;
mod i18n;
mod images;
mod landing;
#[cfg(any(windows, target_os = "macos"))]
#[cfg_attr(target_os = "macos", path = "sys/macos_media.rs")]
mod media;
#[cfg(target_os = "linux")]
mod mpris;
mod net;
mod palette;
mod player;
mod playback_rules;
#[cfg(not(target_os = "macos"))]
mod secret;
#[cfg(target_os = "macos")]
mod session_file;
#[cfg(any(windows, target_os = "macos"))]
mod spectrum;
mod stream;
#[cfg_attr(windows, path = "sys/windows.rs")]
#[cfg_attr(target_os = "linux", path = "sys/linux.rs")]
#[cfg_attr(target_os = "macos", path = "sys/macos.rs")]
mod sys;
#[cfg(test)]
mod test_server;
mod tags;
#[cfg(not(target_os = "macos"))]
mod tray;
mod update;
mod yandex_id;

fn main() -> Result<(), slint::PlatformError> {
    #[cfg(target_os = "linux")]
    sys::audio_identity();
    // После обновления старая версия ещё закрывается: ждём её до 15 секунд.
    let after_update = std::env::args().any(|a| a == update::AFTER_UPDATE);
    let mut claimed = sys::claim_instance();
    for _ in 0..60 {
        if claimed || !after_update {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        claimed = sys::claim_instance();
    }
    if !claimed {
        // Второй запуск просто показывает уже открытое окно.
        sys::wake_existing();
        return Ok(());
    }
    let result = launch();
    #[cfg(windows)]
    if result.is_err() && after_update {
        if let Ok(exe) = std::env::current_exe() {
            if let Err(e) = update::rollback(&exe) {
                config::log(format!("Ошибка восстановления: {e}"));
            }
        }
    }
    result
}

fn launch() -> Result<(), slint::PlatformError> {
    let cfg = config::Config::load_settings();
    let backend = slint::BackendSelector::new().backend_name("winit".into());
    #[cfg(target_os = "linux")]
    let backend = backend.renderer_name("skia-software".into());
    #[cfg(windows)]
    let backend = windows_backend(backend, std::env::args_os().any(|arg| arg == "--software-rendering"));
    #[cfg(target_os = "macos")]
    let backend = {
        use slint::winit_030::winit::platform::macos::WindowAttributesExtMacOS;

        let mut settings = slint::wgpu_30::WGPUSettings::default();
        settings.backends = wgpu::Backends::METAL;
        settings.device_memory_hints = wgpu::MemoryHints::MemoryUsage;
        backend.renderer_name("skia".into()).require_wgpu_30(slint::wgpu_30::WGPUConfiguration::Automatic(settings))
            .with_winit_window_attributes_hook(|window| {
                window.with_title_hidden(true).with_titlebar_transparent(true).with_fullsize_content_view(true)
            })
    };
    #[cfg(windows)]
    match backend.select() {
        Err(error) if error.to_string().contains("no GPU-backed WGPU adapter") => {
            config::log(format!("Аппаратный рендеринг недоступен: {error}"));
            slint::BackendSelector::new().backend_name("winit".into())
                .renderer_name("skia-software".into()).select()?;
        }
        result => result?,
    }
    #[cfg(not(windows))]
    backend.select()?;
    // По app_id (Wayland) и WM_CLASS (X11) окружение находит .desktop и значок.
    #[cfg(target_os = "linux")]
    slint::set_xdg_app_id(env!("CARGO_PKG_NAME"))?;
    sys::refresh_autostart(cfg.start_in_tray);
    let start_hidden = tray_start_requested(cfg.tray, std::env::args_os());
    gui::run(start_hidden, cfg)
}

fn tray_start_requested(enabled: bool, mut args: impl Iterator<Item = std::ffi::OsString>) -> bool {
    cfg!(any(windows, target_os = "linux")) && enabled && args.any(|arg| arg == "--tray")
}

#[test]
fn tray_start_requires_platform_support_icon_and_explicit_flag() {
    let args = || ["music-rust", "--tray"].into_iter().map(std::ffi::OsString::from);
    assert_eq!(tray_start_requested(true, args()), cfg!(any(windows, target_os = "linux")));
    assert!(!tray_start_requested(false, args()));
    assert!(!tray_start_requested(true, args().take(1)));
}

#[cfg(windows)]
fn windows_backend(backend: slint::BackendSelector, software: bool) -> slint::BackendSelector {
    if software {
        return backend.renderer_name("skia-software".into());
    }
    match futures_lite::future::block_on(async {
        match windows_graphics(wgpu::Backends::DX12).await {
            Ok(config) => Ok(config),
            Err(dx) => windows_graphics(wgpu::Backends::VULKAN)
                .await
                .map_err(|vk| format!("DirectX 12: {dx}, Vulkan: {vk}")),
        }
    }) {
        Ok(config) => backend.renderer_name("skia".into()).require_wgpu_30(config),
        Err(error) => {
            config::log(format!("Аппаратный рендеринг недоступен: {error}"));
            backend.renderer_name("skia-software".into())
        }
    }
}

#[cfg(windows)]
async fn windows_graphics(backends: wgpu::Backends) -> Result<slint::wgpu_30::WGPUConfiguration, String> {
    let settings = slint::wgpu_30::WGPUSettings::default();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: settings.instance_flags,
        backend_options: settings.backend_options,
        memory_budget_thresholds: settings.instance_memory_budget_thresholds,
        display: None,
    });
    let adapter = match wgpu::util::initialize_adapter_from_env(&instance, None).await {
        Ok(adapter) => adapter,
        Err(_) => instance.request_adapter(&wgpu::RequestAdapterOptions {
            power_preference: settings.power_preference,
            ..Default::default()
        }).await.map_err(|e| e.to_string())?,
    };
    if adapter.get_info().device_type == wgpu::DeviceType::Cpu && std::env::var("SLINT_WGPU_CPU").is_err() {
        return Err("нет аппаратного адаптера".into());
    }
    let (device, queue) = adapter.request_device(&wgpu::DeviceDescriptor {
        required_features: settings.device_required_features,
        required_limits: settings.device_required_limits.using_resolution(adapter.limits()),
        experimental_features: settings.device_experimental_features,
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..Default::default()
    }).await.map_err(|e| e.to_string())?;
    Ok(slint::wgpu_30::WGPUConfiguration::Manual { instance, adapter, device, queue })
}
