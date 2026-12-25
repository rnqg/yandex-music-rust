use super::*;
use slint::platform::{PointerEventButton, WindowEvent};

#[test]
fn wave_cards_receive_mouse_clicks_on_each_desktop_platform() {
    i_slint_backend_testing::init_no_event_loop();
    for (macos, windows, window_width) in [(false, true), (true, false), (false, false)].into_iter()
        .flat_map(|(macos, windows)| [1280.0, 1920.0, 2560.0].map(|width| (macos, windows, width))) {
        let ui = AppWindow::new().unwrap();
        let app = ui.global::<App>();
        app.set_motion(false);
        app.set_macos(macos);
        app.set_windows(windows);
        app.set_page(Page::Wave);
        app.set_wheel(ModelRc::from(Rc::new(VecModel::from(
            (0..13).map(|i| WheelEntry { name: format!("Назад к привычному — подборка музыки {i}").into(), playable: true, ..Default::default() }).collect::<Vec<_>>(),
        ))));
        let clicked = Rc::new(Cell::new(-1));
        let result = clicked.clone();
        app.on_play_wheel(move |i| result.set(i));
        ui.window().set_size(slint::LogicalSize::new(window_width, 800.0));
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        let height = if macos { 800.0 } else { 780.0 };
        let width = (window_width - 228.0 - 12.0) * 0.4;
        let slide = height / (height / 106.0_f32).floor().clamp(4.0, 9.0);
        for p in -2_i32..=2 {
            let f = std::f32::consts::PI - p.unsigned_abs() as f32 / 4.0 * std::f32::consts::FRAC_PI_2;
            let slot_x = width - (width * 0.8).min(600.0) + 120.0 * (1.0 + f.cos());
            for x_offset in [40.0, 140.0, width - slot_x - 8.0] {
                clicked.set(-1);
                let x = 228.0 + slot_x + x_offset;
                let y = if macos { 0.0 } else { 20.0 } + height / 2.0 + p as f32 * slide;
                let position = slint::LogicalPosition::new(x, y);
                ui.window().dispatch_event(WindowEvent::PointerMoved { position });
                ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
                ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
                assert_eq!(clicked.get(), p.rem_euclid(13), "macos={macos} windows={windows} width={window_width} p={p} offset={x_offset}");
            }
        }
        ui.hide().unwrap();
    }
}

#[test]
fn star_prompt_buttons_dismiss_and_only_the_primary_opens_github() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_motion(false);
    app.set_project_repository(crate::update::REPOSITORY.into());
    app.set_logged_out(true);
    assert!(!ui.get_can_show_star_prompt());
    app.set_logged_out(false);
    app.set_mini(true);
    assert!(!ui.get_can_show_star_prompt());
    app.set_mini(false);
    app.set_update_version("2.0".into());
    assert!(!ui.get_can_show_star_prompt());
    app.set_update_version(SharedString::new());
    app.set_fullscreen(true);
    assert!(!ui.get_can_show_star_prompt());
    app.set_fullscreen(false);
    assert!(ui.get_can_show_star_prompt());
    let clicks = Rc::new(Cell::new(0));
    let count = clicks.clone();
    app.on_setting(move |id| {
        assert_eq!(id.as_str(), "project-repository");
        count.set(count.get() + 1);
    });
    ui.window().set_size(slint::LogicalSize::new(960.0, 640.0));
    ui.show().unwrap();
    for (x, expected) in [(720.0, 0), (580.0, 1)] {
        app.set_star_prompt(true);
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        let position = slint::LogicalPosition::new(x, 88.0);
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
        assert!(!app.get_star_prompt());
        assert_eq!(clicks.get(), expected);
    }
    ui.hide().unwrap();
}

#[test]
fn familiar_card_and_heading_open_the_artist_collection() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_windows(true);
    app.set_motion(false);
    app.set_page(Page::Artist);
    app.set_ar_loading(false);
    app.set_ar_familiar("2 трека • 1 альбом".into());
    let clicks = Rc::new(Cell::new(0));
    let count = clicks.clone();
    app.on_artist_familiar(move || count.set(count.get() + 1));
    ui.window().set_size(slint::LogicalSize::new(1280.0, 800.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
    slint::platform::update_timers_and_animations();
    for x in [282.0, 380.0] {
        let position = slint::LogicalPosition::new(x, 355.0);
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
    }
    assert_eq!(clicks.get(), 2);
    ui.hide().unwrap();
}

#[cfg(windows)]
#[test]
#[ignore = "requires a Windows desktop and DX12"]
fn windows_wave_renders_continuously_and_accepts_native_mouse_clicks() {
    use slint::winit_030::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE};

    assert!(crate::update::AVAILABLE, "official Windows build must check for updates");
    let copied = "Проверка буфера — CUPSIZE 🎵";
    crate::sys::copy_text(copied);
    let clipboard = std::process::Command::new("powershell")
        .args(["-NoProfile", "-STA", "-Command", "[Console]::OutputEncoding=[Text.UTF8Encoding]::new();Get-Clipboard -Raw"])
        .output().unwrap();
    assert!(clipboard.status.success());
    assert_eq!(String::from_utf8(clipboard.stdout).unwrap().trim_end(), copied);
    let software = std::env::var_os("MUSIC_TEST_SOFTWARE").is_some();
    crate::windows_backend(slint::BackendSelector::new().backend_name("winit".into()), software).select().unwrap();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_motion(false);
    app.set_windows(true);
    app.set_page(Page::Wave);
    app.set_wheel(ModelRc::from(Rc::new(VecModel::from(
        (0..13).map(|i| WheelEntry { name: format!("Card {i}").into(), playable: true, ..Default::default() }).collect::<Vec<_>>(),
    ))));
    let clicked = Rc::new(Cell::new(-1));
    let result = clicked.clone();
    app.on_play_wheel(move |i| result.set(i));
    let frames = Rc::new(Cell::new(0_u32));
    let counter = frames.clone();
    ui.window().on_winit_window_event(move |_, event| {
        if matches!(event, winit::event::WindowEvent::RedrawRequested) { counter.set(counter.get() + 1); }
        slint::winit_030::EventResult::Propagate
    });
    let visual = wave_visual::WaveVisual::attach(&ui, Arc::default());
    ui.window().set_size(slint::LogicalSize::new(1280.0, 800.0));
    ui.show().unwrap();
    visual.show(&ui, true, true, Some([91, 144, 158]), 1.0);
    let mut first_pixels = Vec::new();
    let started = Instant::now();
    let step = Rc::new(Cell::new(0));
    let status = step.clone();
    let weak = ui.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(100), move || {
        let ui = weak.upgrade().unwrap();
        if started.elapsed() > Duration::from_secs(20) {
            panic!("wave did not produce a GPU frame: {} redraws", frames.get());
        }
        if status.get() == 0 {
            let frame = ui.global::<App>().get_wave_frame();
            if frame.size().width != if software { 112 } else { 448 } { return; }
            if software { first_pixels = frame.to_rgba8().unwrap().as_bytes().to_vec(); }
            let scale = ui.window().scale_factor();
            ui.window().with_winit_window(|native| {
                let RawWindowHandle::Win32(handle) = native.window_handle().unwrap().as_raw() else { panic!("not a Windows window") };
                let x = (351.2 * scale).round() as i32;
                let y = (410.0 * scale).round() as i32;
                let point = ((y << 16) | (x & 0xffff)) as isize;
                unsafe {
                    PostMessageW(handle.hwnd.get() as _, WM_MOUSEMOVE, 0, point);
                    PostMessageW(handle.hwnd.get() as _, WM_LBUTTONDOWN, 1, point);
                    PostMessageW(handle.hwnd.get() as _, WM_LBUTTONUP, 0, point);
                }
            });
            status.set(1);
        } else if status.get() == 1 && started.elapsed() > Duration::from_secs(3) {
            assert_eq!(clicked.get(), 0, "native Windows mouse input did not activate the wave card");
            assert!(frames.get() >= 3, "wave stopped redrawing after the first frame");
            if software {
                let current = ui.global::<App>().get_wave_frame().to_rgba8().unwrap();
                assert!(first_pixels != current.as_bytes(), "software wave pixels did not change");
            }
            println!("Windows software={software}: {} redraws, wave texture {}px, native card clicked", frames.get(), ui.global::<App>().get_wave_frame().size().width);
            status.set(2);
            slint::quit_event_loop().unwrap();
        }
    });
    slint::run_event_loop().unwrap();
    assert_eq!(step.get(), 2);
    visual.show(&ui, false, true, None, 1.0);
    assert_eq!(ui.global::<App>().get_wave_frame().size().width, 0);
}

#[test]
fn offline_library_accepts_clicks_above_login_on_desktop() {
    i_slint_backend_testing::init_no_event_loop();
    for (mac,win) in [(true,false),(false,true),(false,false)] {
        let ui=AppWindow::new().unwrap();
        let app=ui.global::<App>();
        app.set_macos(mac);
        app.set_windows(win);
        app.set_motion(false);
        app.set_logged_out(true);
        app.set_library_open(true);
        app.set_library_tab(0);
        app.set_library_rows(ModelRc::from(Rc::new(VecModel::from(vec![SharedString::from("A.wav"),SharedString::from("B.wav")]))));
        let clicked=Rc::new(Cell::new(-1));
        let result=clicked.clone();
        app.on_library_pick(move |i,_| result.set(i));
        ui.window().set_size(slint::LogicalSize::new(960.0,640.0));
        ui.show().unwrap();
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        for i in 0..2 {
            let position=slint::LogicalPosition::new(245.0,218.0+i as f32*48.0);
            ui.window().dispatch_event(WindowEvent::PointerMoved{position});
            ui.window().dispatch_event(WindowEvent::PointerPressed{position,button:PointerEventButton::Left});
            ui.window().dispatch_event(WindowEvent::PointerReleased{position,button:PointerEventButton::Left});
            assert_eq!(clicked.get(),i,"mac={mac} windows={win}");
        }
        ui.hide().unwrap();
    }
}
