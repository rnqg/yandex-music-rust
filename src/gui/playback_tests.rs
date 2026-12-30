use super::*;
use slint::platform::{PointerEventButton, WindowEvent};

#[test]
fn the_player_bar_animates_visible_motion_and_pointer_interaction() {
    use i_slint_backend_testing::{TestingBackend, TestingBackendOptions};
    slint::platform::set_platform(Box::new(TestingBackend::new(TestingBackendOptions {
        mock_time: true,
        threading: false,
        renderer_name: Some("skia".into()),
    }))).unwrap();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    register_extra(&app);
    app.set_page(Page::Search);
    app.set_logged_out(false);
    app.set_has_track(true);
    app.set_playing(true);
    app.set_motion(true);
    app.set_smooth_progress(true);
    ui.window().set_size(slint::LogicalSize::new(1200.0, 760.0));
    ui.show().unwrap();
    let draw = |ms| {
        view_time(ms);
        ui.window().take_snapshot().unwrap();
        ui.window().has_active_animations()
    };
    for (duration, speed, hover, animated) in [
        (240.0, 1, false, false),
        (240.0, 1, true, true),
        (240.0, 1, false, false),
        (240.0, 4, false, true),
        (45.0, 1, false, true),
        (900.0, 1, false, false),
    ] {
        let position = slint::LogicalPosition::new(635.0, if hover { 716.0 } else { 200.0 });
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        show_speed(&app, speed, crate::player::SPEEDS[speed]);
        app.set_duration(duration);
        app.set_position(20.0);
        draw(16);
        draw(600);
        app.set_position(20.0 + 0.25 * app.get_playback_speed());
        draw(16);
        assert_eq!(draw(50), animated, "{duration} {speed} {hover}");
    }
    ui.hide().unwrap();
}

#[test]
fn offline_controls_are_visible_before_any_network_or_login() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    set_icons(&ui, &Sprite::default());
    let icons = ui.global::<Icons>();
    for image in [
        icons.get_play_filled(), icons.get_pause_filled(), icons.get_play_small(),
        icons.get_next_small(), icons.get_prev_small(), icons.get_volume(), icons.get_volume_off(),
        icons.get_download_small(), icons.get_m_play_next(), icons.get_search(), icons.get_close_small(),
        icons.get_queue(), icons.get_settings(), icons.get_shuffle(), icons.get_repeat(), icons.get_repeat_one(),
    ] {
        assert!(image.size().width > 0 && image.size().height > 0);
    }
}

#[test]
fn caption_mini_player_and_system_close_share_the_tray_preference() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_windows(true);
    app.set_macos(false);
    app.set_motion(false);
    app.set_page(Page::Wave);
    let actions = Rc::new(RefCell::new(Vec::new()));
    let result = actions.clone();
    let available = Rc::new(Cell::new(false));
    let icon = available.clone();
    bind_close(&ui, move || icon.get(), move |_, action| result.borrow_mut().push(action));
    ui.show().unwrap();
    for mini in [false, true] {
        app.set_mini(mini);
        let (width, height, x) = if mini { (400., 120., 18.) } else { (1280., 800., 1257.) };
        ui.window().set_size(slint::LogicalSize::new(width, height));
        i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
        slint::platform::update_timers_and_animations();
        for playing in [false, true] {
            app.set_playing(playing);
            for (tray, enabled, working, expected) in [
                (true, false, true, CloseAction::Quit),
                (true, true, true, CloseAction::Hide),
                (true, true, false, CloseAction::Minimize),
                (true, false, false, CloseAction::Quit),
                (false, true, true, CloseAction::Quit),
            ] {
                app.set_tray(tray);
                app.set_close_to_tray(enabled);
                available.set(working);
                let position = slint::LogicalPosition::new(x, 16.);
                let button = PointerEventButton::Left;
                ui.window().dispatch_event(WindowEvent::PointerMoved { position });
                ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
                ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
                ui.window().dispatch_event(WindowEvent::CloseRequested);
                let received = actions.take();
                assert_eq!(received.len(), 2, "mini={mini} playing={playing}");
                assert!(received.iter().all(|a| a == &expected));
            }
        }
    }
    ui.hide().unwrap();
}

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
    show_update_settings(&app, &Config::default());
    assert!(app.get_updates_available(), "official Windows build must check for updates");
    assert!(app.get_check_updates());
    assert_eq!(app.get_project_repository().as_str(), crate::update::REPOSITORY);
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
fn large_grids_request_only_their_viewport_and_open_absolute_card_indices() {
    i_slint_backend_testing::init_no_event_loop();
    for (page, create, n, block, bottom) in [
        (Page::Grid, false, 500, "grid", 496),
        (Page::Grid, true, 500, "grid", 499),
        (Page::Artists, false, 1000, "my-artists", 995),
    ] {
        let ui = AppWindow::new().unwrap();
        let app = ui.global::<App>();
        app.set_windows(true);
        app.set_macos(false);
        app.set_motion(false);
        app.set_has_track(true);
        app.set_grid_create(create);
        app.set_page(page);
        let view = Rc::new(Cell::new((0, 0)));
        let visible = view.clone();
        app.on_visible_cards(move |kind, a, b| {
            assert_eq!(block, kind.as_str());
            assert!(a <= b && b - a <= 30, "{kind} {a}..{b}");
            visible.set((a, b));
        });
        let result = Rc::new(Cell::new(-1));
        let opened = result.clone();
        app.on_open_card(move |kind, index| {
            assert_eq!(block, kind.as_str());
            opened.set(index);
        });
        let model = ModelRc::from(Rc::new(VecModel::from(vec![CardItem::default(); n])));
        if page == Page::Grid {
            app.set_grid_cards(model);
        } else {
            app.set_my_artists(model);
        }
        app.set_cards_revision(1);
        ui.window().set_size(slint::LogicalSize::new(1280.0, 800.0));
        ui.show().unwrap();
        let tick = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
        };
        let click = |x, y| {
            let position = slint::LogicalPosition::new(x, y);
            let button = PointerEventButton::Left;
            ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
            ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        };
        tick();
        assert_eq!(view.get().0, 0);
        assert!(view.get().1 > 0);
        click(if create { 612.0 } else { 335.0 }, 250.0);
        assert_eq!(result.replace(-1), 0);
        let position = slint::LogicalPosition::new(335.0, 476.0);
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.0,
            delta_y: -100_000.0,
        });
        tick();
        assert_eq!(view.get().1 as usize, n, "{block} {:?}", view.get());
        click(position.x, position.y);
        assert_eq!(result.replace(-1), bottom, "{block} {:?}", view.get());
        if page == Page::Grid {
            app.set_grid_cards(ModelRc::from(Rc::new(VecModel::from(vec![CardItem::default(); 2]))));
            app.set_cards_revision(2);
            tick();
            assert_eq!(view.get(), (0, 2));
            click(if create { 612.0 } else { 335.0 }, 250.0);
            assert_eq!(result.get(), 0);
        }
        ui.hide().unwrap();
    }
}

#[test]
fn playback_shortcuts_respect_focus_modifiers_and_playback_mode() {
    use winit::event::Ime;
    use winit::keyboard::{KeyCode::*, ModifiersState, PhysicalKey};

    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_windows(true);
    app.set_macos(false);
    app.set_page(Page::Downloads);
    app.set_has_track(true);
    app.set_can_prev(true);
    app.set_motion(false);
    app.set_downloads(ModelRc::from(Rc::new(VecModel::from(vec![TrackItem::default()]))));
    let calls = Rc::new(RefCell::new(Vec::new()));
    let record = |name| {
        let calls = calls.clone();
        move || calls.borrow_mut().push(name)
    };
    app.on_play_pause(record("play"));
    app.on_like(record("like"));
    app.on_dislike(record("dislike"));
    app.on_prev(record("prev"));
    app.on_next(record("next"));
    app.on_cycle_repeat(record("repeat"));
    app.on_toggle_shuffle(record("shuffle"));
    let moves = Rc::new(RefCell::new(Vec::new()));
    let offsets = moves.clone();
    app.on_seek_by(move |offset| offsets.borrow_mut().push(offset));
    let weak = ui.as_weak();
    app.on_set_volume(move |v| weak.unwrap().global::<App>().set_volume(v));
    let weak = ui.as_weak();
    app.on_open_fullscreen(move |_| weak.unwrap().global::<App>().set_fullscreen(true));
    ui.window().set_size(slint::LogicalSize::new(960.0, 640.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
    slint::platform::update_timers_and_animations();
    let keys = shortcuts::Shortcuts::default();
    let press = |key| keys.pressed(&ui, PhysicalKey::Code(key), false);
    assert!(!ui.get_editing_text());
    for key in [KeyK, KeyN, KeyP, KeyF, KeyS, KeyR] {
        assert!(press(key));
        assert!(keys.pressed(&ui, PhysicalKey::Code(key), true));
    }
    assert_eq!(calls.take(), ["play", "next", "prev", "like", "shuffle", "repeat"]);
    assert!(!press(KeyD));
    app.set_is_wave(true);
    assert!(press(KeyD));
    assert!(!press(KeyR) && !press(KeyS));
    assert_eq!(calls.take(), ["dislike"]);
    app.set_local_track(true);
    assert!(!press(KeyD) && !press(KeyF));
    app.set_can_prev(false);
    assert!(!press(KeyP));
    for key in [KeyJ, KeyL, ArrowLeft, ArrowRight] {
        assert!(press(key));
    }
    assert_eq!(moves.take(), [-2.0, 2.0, -2.0, 2.0]);
    app.set_volume(0.98);
    assert!(press(ArrowUp) && app.get_volume() == 1.0);
    assert!(press(ArrowDown) && app.get_volume() == 0.95);
    assert!(press(KeyM) && app.get_volume() == 0.0);
    assert!(press(KeyM) && app.get_volume() == 0.95);
    assert!(press(KeyW) && app.get_fullscreen());
    assert!(press(Escape) && !app.get_fullscreen());
    for modifier in [ModifiersState::CONTROL, ModifiersState::SUPER, ModifiersState::SHIFT, ModifiersState::ALT] {
        keys.modifiers.set(modifier);
        assert!(!press(KeyK));
    }
    keys.reset();
    assert!(!keys.pressed(&ui, PhysicalKey::Code(KeyK), true));
    keys.ime(&Ime::Preedit("т".to_string(), Some((0, 0))));
    assert!(!press(KeyN));
    keys.ime(&Ime::Commit("т".to_string()));
    app.set_list_edit(1);
    assert!(!press(KeyN));
    app.set_list_edit(0);
    app.set_quick_open(true);
    assert!(!press(ArrowDown));
    app.set_quick_open(false);
    app.set_menu_open(true);
    assert!(!press(KeyM));
    app.set_menu_open(false);
    app.set_folder_open(true);
    assert!(!press(KeyK));
    app.set_folder_open(false);
    assert!(calls.take().is_empty());
    assert!(press(KeyK));
    assert_eq!(calls.take(), ["play"]);
    let position = slint::LogicalPosition::new(665., 150.);
    let button = PointerEventButton::Left;
    ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    slint::platform::update_timers_and_animations();
    assert!(ui.get_editing_text());
    for (key, text) in [(KeyK, "л"), (KeyN, "n"), (KeyJ, "о")] {
        assert!(!press(key));
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.into() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text: text.into() });
    }
    assert_eq!(app.get_download_query().as_str(), "лnо");
    assert!(calls.take().is_empty() && moves.take().is_empty());
    let frame = || {
        slint::platform::update_timers_and_animations();
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
    };
    app.set_page(Page::Wave);
    frame();
    assert!(!ui.get_editing_text());
    assert!(press(KeyK));
    assert_eq!(calls.take(), ["play"]);
    for mini in [false, true] {
        app.set_page(Page::Downloads);
        frame();
        ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
        assert!(ui.get_editing_text());
        app.set_mini(mini);
        app.set_fullscreen(!mini);
        frame();
        assert!(!ui.get_editing_text(), "mini={mini}");
        assert!(press(KeyK));
        assert_eq!(calls.take(), ["play"]);
        app.set_mini(false);
        app.set_fullscreen(false);
        frame();
    }
    ui.hide().unwrap();
}

#[test]
fn offline_folder_editor_selects_the_old_path_and_cancels_without_changes() {
    use slint::platform::Key;
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_macos(false);
    app.set_windows(false);
    app.set_motion(false);
    app.set_logged_out(true);
    app.set_page(Page::Downloads);
    app.set_download_dir("/original".into());
    app.set_folder_path(app.get_download_dir());
    app.set_folder_open(true);
    ui.window().set_size(slint::LogicalSize::new(960.0, 640.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
    slint::platform::update_timers_and_animations();
    let send = |text: SharedString| {
        ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
        ui.window().dispatch_event(WindowEvent::KeyReleased { text });
    };
    assert!(ui.get_editing_text());
    app.set_folder_error("Ошибка".into());
    send("/".into());
    send("k".into());
    assert_eq!(app.get_folder_path().as_str(), "/k");
    assert!(app.get_folder_error().is_empty());
    send(Key::Escape.into());
    slint::platform::update_timers_and_animations();
    assert!(!app.get_folder_open());
    assert_eq!(app.get_download_dir().as_str(), "/original");
    assert!(!ui.get_editing_text());
    ui.hide().unwrap();
}

#[test]
fn download_scrollbar_and_navigation_keys_reach_the_last_row_without_triggering_playback() {
    use winit::keyboard::{KeyCode::*, PhysicalKey};
    i_slint_backend_testing::init_no_event_loop();
    for (mac, win, offline) in [(true, false, false), (false, true, true), (false, false, false)] {
        let ui = AppWindow::new().unwrap();
        let app = ui.global::<App>();
        app.set_motion(false);
        app.set_macos(mac);
        app.set_windows(win);
        app.set_logged_out(offline);
        app.set_page(Page::Downloads);
        app.set_downloads(ModelRc::from(Rc::new(VecModel::from(vec![TrackItem::default(); 720]))));
        let clicked = Rc::new(RefCell::new(Vec::new()));
        let target = clicked.clone();
        app.on_download_pick(move |i, action| target.borrow_mut().push((i, action.to_string())));
        let rows = Rc::new(std::cell::Cell::new((0, 0)));
        let visible = rows.clone();
        app.on_visible_downloads(move |first, last| visible.set((first, last)));
        ui.window().set_size(slint::LogicalSize::new(960.0, 640.0));
        ui.show().unwrap();
        let frame = || {
            i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(150));
            slint::platform::update_timers_and_animations();
        };
        frame();
        let keys = shortcuts::Shortcuts::default();
        let key = |k| keys.pressed(&ui, PhysicalKey::Code(k), false);
        assert!(key(PageDown));
        frame();
        assert!(app.get_download_offset() <= -56.0 && rows.get().0 > 0);
        assert!(key(PageUp));
        frame();
        assert_eq!(app.get_download_offset(), 0.0);
        assert!(key(End));
        frame();
        let bottom = app.get_download_offset();
        assert!(bottom < -39000.0 && rows.get().1 == 720);
        assert!(key(Home));
        frame();
        let top = if mac { 166.0 } else { 186.0 };
        let button = PointerEventButton::Left;
        let point = |y| slint::LogicalPosition::new(940.0, y);
        let drag = |from, to| {
            let position = point(from);
            ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(WindowEvent::PointerPressed { button, position });
            let position = point(to);
            ui.window().dispatch_event(WindowEvent::PointerMoved { position });
            ui.window().dispatch_event(WindowEvent::PointerReleased { button, position });
            frame();
        };
        drag(top + 6.0, 550.0);
        assert_eq!(app.get_download_offset(), bottom);
        assert_eq!(rows.get().1, 720);
        assert!(clicked.take().is_empty());
        let position = slint::LogicalPosition::new(421.0, top + app.get_download_viewport() - 13.0);
        ui.window().dispatch_event(WindowEvent::PointerPressed { button, position });
        ui.window().dispatch_event(WindowEvent::PointerReleased { button, position });
        assert_eq!(clicked.take(), [(719, "play".into())]);
        drag(top + 165.0, top + 165.0);
        assert!(bottom + 56.0 < app.get_download_offset() && app.get_download_offset() < -56.0);
        app.set_fullscreen(true);
        assert!(!key(Home));
        app.set_fullscreen(false);
        app.set_mini(true);
        assert!(!key(End));
        app.set_mini(false);
        app.set_downloads(ModelRc::from(Rc::new(VecModel::from(vec![TrackItem::default()]))));
        frame();
        assert_eq!(app.get_download_offset(), 0.0);
        assert!(!key(PageDown));
        ui.hide().unwrap();
    }
}

#[test]
fn download_search_releases_playback_shortcuts_after_selection_or_escape() {
    use slint::platform::Key;
    use winit::keyboard::{KeyCode, PhysicalKey};
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_macos(false);
    app.set_windows(true);
    app.set_motion(false);
    app.set_logged_out(true);
    app.set_page(Page::Downloads);
    app.set_downloads(ModelRc::from(Rc::new(VecModel::from(vec![TrackItem::default(); 20]))));
    let plays = Rc::new(std::cell::Cell::new(0));
    let count = plays.clone();
    app.on_download_pick(move |_, a| if a == "play" || a == "all" { count.set(count.get() + 1); });
    ui.window().set_size(slint::LogicalSize::new(960.0, 640.0));
    ui.show().unwrap();
    i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
    slint::platform::update_timers_and_animations();
    let keys = shortcuts::Shortcuts::default();
    let pause = || keys.pressed(&ui, PhysicalKey::Code(KeyCode::KeyK), false);
    let click = |x, y| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window().dispatch_event(WindowEvent::PointerMoved { position });
        ui.window().dispatch_event(WindowEvent::PointerPressed { button, position });
        ui.window().dispatch_event(WindowEvent::PointerReleased { button, position });
        slint::platform::update_timers_and_animations();
    };
    let mut available = Vec::new();
    for target in [0, 1, 2, 3] {
        click(490.0, 150.0);
        assert!(ui.get_editing_text() && !pause());
        let send = |text: SharedString| {
            ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
            ui.window().dispatch_event(WindowEvent::KeyReleased { text });
        };
        send("л".into());
        match target {
            0 => click(405.0, 214.0),
            1 => click(72.0, 152.0),
            2 => send(Key::Escape.into()),
            _ => send(Key::Return.into()),
        }
        slint::platform::update_timers_and_animations();
        available.push(pause());
    }
    assert_eq!(plays.get(), 2);
    assert_eq!(available, [true; 4]);
    ui.hide().unwrap();
}

#[test]
fn failed_device_verification_keeps_the_previous_login_and_only_retries_transient_errors() {
    let (ctx, ui, _, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    app.set_logged_out(true);
    ctx.st.borrow_mut().cfg.token = Some("previous-fixture".into());
    for (error, retry) in [
        (AccountError::Unavailable("offline".into()), true),
        (AccountError::Unauthorized, false),
        (AccountError::Forbidden, false),
    ] {
        let login = DeviceLogin {
            token: crate::auth::Token {
                access: "pending-fixture".into(),
                refresh: None,
                expires_in: Some(3600),
            },
            received: 123,
        };
        app.set_restoring_login(true);
        ctx.login_failed(error, Some(login));
        let state = ctx.st.borrow();
        assert_eq!(state.cfg.token.as_deref(), Some("previous-fixture"));
        assert_eq!(
            state.pending_login.as_ref().map(|login| login.received),
            retry.then_some(123)
        );
        assert_eq!(app.get_login_retry(), retry);
        assert!(app.get_logged_out() && !app.get_restoring_login());
        assert!(!app.get_login_error().is_empty());
        assert!(commands().iter().all(|c| !matches!(c, Cmd::Login { .. })));
    }
}

#[test]
fn retrying_saved_login_and_requesting_a_new_code_are_distinct() {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    let app = ui.global::<App>();
    app.set_page(Page::Search);
    app.set_motion(false);
    app.set_logged_out(true);
    app.set_login_retry(true);
    app.set_login_error("Ошибка входа".into());
    let actions = Rc::new(RefCell::new(Vec::new()));
    let calls = actions.clone();
    app.on_login_start(move |fresh| calls.borrow_mut().push(fresh));
    ui.window().set_size(slint::LogicalSize::new(960.0, 640.0));
    ui.show().unwrap();
    let click = |x: i32, y: i32| {
        let position = slint::LogicalPosition::new(x as f32, y as f32);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        let hits = actions.take();
        assert!(hits.len() <= 1, "{x} {y} {hits:?}");
        hits.first().copied()
    };
    let button_row = |first| {
        let rows: Vec<_> = (320..430)
            .step_by(5)
            .filter(|&y| click(304, y) == Some(first))
            .collect();
        assert!(rows.len() >= 7, "{rows:?}");
        rows[rows.len() / 2]
    };
    view_time(50);
    let y = button_row(false);
    let mut retry = Vec::new();
    let mut fresh = Vec::new();
    for x in (288..672).step_by(5) {
        match click(x, y) {
            Some(false) => retry.push(x),
            Some(true) => fresh.push(x),
            None => (),
        }
    }
    assert!(retry.len() >= 6 && fresh.len() >= 6, "{retry:?} {fresh:?}");
    assert!(retry.last().unwrap() < fresh.first().unwrap());
    let left = retry[retry.len() / 2];
    let right = fresh[fresh.len() / 2];
    assert_eq!(click(left, y), Some(false));
    assert_eq!(click(right, y), Some(true));
    app.set_restoring_login(true);
    view_time(50);
    assert_eq!(click(left, y), None);
    assert_eq!(click(right, y), None);
    app.set_restoring_login(false);
    app.set_login_retry(false);
    view_time(50);
    let y = button_row(true);
    assert_eq!(click(304, y), Some(true));
    let single = (293..672)
        .step_by(5)
        .map(|x| click(x, y))
        .collect::<Vec<_>>();
    let width = single.iter().take_while(|hit| **hit == Some(true)).count();
    assert!(width >= 6 && width < single.len(), "{single:?}");
    assert!(single[width..].iter().all(Option::is_none));
    ui.hide().unwrap();
}

#[test]
fn offline_library_accepts_clicks_above_login_on_desktop() {
    i_slint_backend_testing::init_no_event_loop();
    for (mac, win) in [(true, false), (false, true), (false, false)] {
        for offline in [true, false] {
            let ui = AppWindow::new().unwrap();
            let app = ui.global::<App>();
            app.set_macos(mac);
            app.set_windows(win);
            app.set_motion(false);
            app.set_logged_out(offline);
            app.set_page(Page::Downloads);
            app.set_downloads(ModelRc::from(Rc::new(VecModel::from(
                (0..120).map(|i| TrackItem {
                    id: format!("local-{i}").into(),
                    title: format!("Запись {i}").into(),
                    available: true,
                    ..Default::default()
                }).collect::<Vec<_>>(),
            ))));
            let clicked = Rc::new(RefCell::new(Vec::new()));
            let result = clicked.clone();
            app.on_download_pick(move |i, action| result.borrow_mut().push((i, action.to_string())));
            let menus = Rc::new(RefCell::new(Vec::new()));
            let target = menus.clone();
            app.on_download_menu(move |i, x, y| target.borrow_mut().push((i, x, y)));
            ui.window().set_size(slint::LogicalSize::new(960.0, 640.0));
            ui.show().unwrap();
            i_slint_backend_testing::mock_elapsed_time(Duration::from_secs(1));
            slint::platform::update_timers_and_animations();
            let top = if mac { 12.0 } else { 32.0 };
            let x = if offline { 245.0 } else { 387.0 };
            let click = |x, y| {
                let position = slint::LogicalPosition::new(x, y);
                let button = PointerEventButton::Left;
                ui.window().dispatch_event(WindowEvent::PointerMoved { position });
                ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
                ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
            };
            for i in 0..2 {
                click(x, top + 182.0 + i as f32 * 56.0);
                assert_eq!(clicked.take(), [(i, "play".into())], "mac={mac} windows={win} offline={offline}");
            }
            app.set_has_track(true);
            app.set_transfer_active(true);
            slint::platform::update_timers_and_animations();
            click(x, top + 232.0);
            click(800.0, top + 232.0);
            click(888.0, top + 232.0);
            assert_eq!(clicked.take(), [(0, "play".into()), (0, "next".into()), (0, "folder".into())]);
            app.set_download_offset(-56.0 * 80.0);
            app.set_download_revision(1);
            slint::platform::update_timers_and_animations();
            click(x, top + 232.0);
            assert_eq!(clicked.take(), [(80, "play".into())]);
            let button = PointerEventButton::Right;
            let position = slint::LogicalPosition::new(x, top + 232.0);
            ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
            ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
            assert_eq!(menus.take(), [(80, x, top + 232.0)]);
            assert!(clicked.take().is_empty());
            app.set_downloads(ModelRc::from(Rc::new(VecModel::from(vec![TrackItem::default()]))));
            app.set_download_revision(2);
            slint::platform::update_timers_and_animations();
            assert_eq!(app.get_download_offset(), 0.0);
            click(x, top + 232.0);
            assert_eq!(clicked.take(), [(0, "play".into())]);
            ui.hide().unwrap();
        }
    }
}

fn test_view(api: Api) -> (Rc<Ctx>, AppWindow, Net, impl Fn() -> Vec<Cmd>) {
    i_slint_backend_testing::init_no_event_loop();
    let ui = AppWindow::new().unwrap();
    ui.show().unwrap();
    let (player, commands) = Player::recording();
    let ctx = context(&ui, &player, Images::isolated(), Default::default(), Config::default(), true, false);
    let app = ui.global::<App>();
    register_extra(&app);
    let net = Net::new(api, "42".into(), Arc::new(|| {}));
    net.seed("search-landing", Some(Ok(Data::SearchLanding(Default::default()))));
    net.seed("search-suggestions", Some(Ok(Data::SearchSuggestions(Vec::new()))));
    {
        let mut st = ctx.st.borrow_mut();
        st.net = Some(net.clone());
        st.uid = net.uid.clone();
        st.started = true;
    }
    app.set_page(Page::Search);
    app.set_logged_out(false);
    (ctx, ui, net, commands)
}

fn view_time(ms: u64) {
    i_slint_backend_testing::mock_elapsed_time(Duration::from_millis(ms));
    slint::platform::update_timers_and_animations();
}

fn view_track(id: usize) -> Track {
    crate::api::parse_track(&serde_json::json!({"id": id, "title": format!("Трек {id}")})).unwrap()
}

#[test]
fn profile_icons_keep_cached_items_when_another_is_missing_or_invalid() {
    let server = crate::test_server::Server::new();
    let (_ctx, ui, _net, _cmd) = test_view(server.api());
    let icons = ui.global::<Icons>();
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="22" height="22" viewBox="0 0 22 22"><path d="M1 1L11 9L18 17Z"/></svg>"#;
    let mut files = crate::yandex_id::names()
        .map(|name| (name.to_string(), svg.to_owned()))
        .collect::<crate::yandex_id::Svgs>();
    files.remove("check");
    assert_eq!(apply_id_icons(&ui, &files), ["check"]);
    assert_eq!(icons.get_id_logo().size().width, 22);
    assert_eq!(icons.get_id_check().size().width, 0);
    files.insert("check".into(), "broken".into());
    assert_eq!(apply_id_icons(&ui, &files), ["check"]);
    let repaired = crate::yandex_id::Svgs::from([("check".into(), svg.to_owned())]);
    apply_id_icons(&ui, &repaired);
    assert_eq!(icons.get_id_check().size().width, 22);
    assert_eq!(icons.get_id_logo().size().width, 22);
    files.extend(repaired);
    assert!(apply_id_icons(&ui, &files).is_empty());
    server.assert_idle();
}

#[test]
fn replacing_a_pending_clip_query_cancels_the_old_search_and_ignores_repeated_enter() {
    let server = crate::test_server::Server::new();
    let (_ctx, ui, _, _) = test_view(server.api());
    let app = ui.global::<App>();
    app.set_search_text("first".into());
    app.invoke_library(1);
    let first = server.request();
    assert!(first.path.contains("text=first"));
    app.set_library_query("second".into());
    app.invoke_library_action("search".into());
    first.expect_closed();
    let second = server.request();
    assert!(second.path.contains("text=second"));
    app.invoke_library_action("search".into());
    server.assert_idle();
    app.invoke_library(-1);
    second.expect_closed();
    server.assert_idle();
}

#[test]
fn closing_the_library_aborts_pending_clip_wave_and_preference_reads() {
    let server = crate::test_server::Server::new();
    let (_ctx, ui, _, _) = test_view(server.api());
    let app = ui.global::<App>();
    for (tab, query, path) in [
        (1, "", "/users/42/likes/clips?"),
        (1, "clip", "/search/instant/mixed?"),
        (2, "wave", "/search/instant/mixed?"),
        (3, "", "/feed/wizard2-new/get-genres"),
        (5, "", "/feed/wizard2-new/get-artists-by-genre"),
    ] {
        app.set_search_text(query.into());
        app.invoke_library(tab);
        assert!(app.get_library_busy());
        let pending = server.request();
        assert!(pending.path.starts_with(path), "{}", pending.path);
        app.invoke_library(-1);
        pending.expect_closed();
        assert!(!app.get_library_open() && !app.get_library_busy());
        assert_eq!(app.get_library_rows().row_count(), 0);
    }
    server.assert_idle();
}

#[test]
fn disabling_updates_cancels_the_timer_and_discards_late_releases() {
    let (ctx, ui, _, _) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let checks = &ctx.updates;
    let found = || {
        Ok(Some(crate::update::Release {
            version: "2.0.0".into(),
            page: crate::update::releases_url(),
            exe: None,
        }))
    };
    app.set_updates_available(true);
    app.set_check_updates(true);
    checks.configure(&app, Duration::from_secs(10));
    assert!(checks.timer.running());
    view_time(9_900);
    assert!(!checks.in_flight.get());
    app.set_check_updates(false);
    checks.configure(&app, UpdatePoll::RECHECK);
    view_time(31 * 60 * 1000);
    assert!(!checks.timer.running() && !checks.in_flight.get());
    app.set_check_updates(true);
    checks.configure(&app, UpdatePoll::RECHECK);
    assert!(checks.timer.running());
    checks.timer.stop();
    checks.in_flight.set(true);
    let stale = checks.revision.get();
    for _ in 0..5 {
        for enabled in [false, true] {
            app.set_check_updates(enabled);
            checks.configure(&app, UpdatePoll::RECHECK);
            assert!(!checks.timer.running() && checks.in_flight.get());
        }
    }
    checks.finish(&app, stale, found());
    assert!(app.get_update_version().is_empty() && checks.release.borrow().is_none());
    assert!(checks.timer.running() && !checks.in_flight.get());
    checks.timer.stop();
    checks.in_flight.set(true);
    checks.finish(&app, checks.revision.get(), found());
    assert_eq!(app.get_update_version().as_str(), "2.0.0");
    assert!(checks.release.borrow().is_some() && checks.timer.running());
    view_time(29 * 60 * 1000);
    assert!(!checks.in_flight.get());
    app.set_check_updates(false);
    checks.configure(&app, UpdatePoll::RECHECK);
    assert!(app.get_update_version().is_empty() && checks.release.borrow().is_none());
    assert!(!checks.timer.running());
    app.set_updates_available(false);
    app.set_check_updates(true);
    checks.configure(&app, UpdatePoll::RECHECK);
    assert!(!checks.timer.running());
}

#[test]
fn audio_settings_notify_playback_only_when_changed() {
    let (ctx, ui, _, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let quality = ctx.st.borrow().cfg.quality as i32;
    let seconds = ctx.st.borrow().cfg.crossfade_seconds as i32;
    for _ in 0..5 {
        app.invoke_set_crossfade_seconds(seconds);
        app.invoke_set_quality(quality);
    }
    assert!(commands().is_empty() && !ctx.eq_save.running());
    for _ in 0..5 {
        app.invoke_set_quality((quality + 1) % 3);
    }
    assert!(matches!(commands().as_slice(), [Cmd::StreamQualityChanged]));
    assert_eq!(app.get_quality(), (quality + 1) % 3);
    app.invoke_set_quality(quality);
    assert!(matches!(commands().as_slice(), [Cmd::StreamQualityChanged]));
    ctx.eq_save.stop();
}

#[test]
fn unchanged_equalizer_controls_keep_the_preset_and_skip_writes() {
    let (ctx, ui, _, _) = test_view(Api::new(""));
    let app = ui.global::<App>();
    assert!(!ctx.eq_save.running());
    app.invoke_eq_toggle();
    app.invoke_eq_select_preset(3);
    assert!(ctx.eq_save.running());
    ctx.eq_save.stop();
    let first = app.get_eq_gains().row_data(0).unwrap();
    let freq = app.get_eq_frequencies().row_data(0).unwrap();
    let q = app.get_eq_q().row_data(0).unwrap();
    for _ in 0..20 {
        app.invoke_eq_set_band(0, first + 0.12);
        app.invoke_eq_shape(0, freq + 0.1, q);
        app.invoke_eq_set_preamp(1.01);
    }
    app.invoke_eq_set_band(-1, 9.0);
    app.invoke_eq_set_band(10, -5.0);
    app.invoke_eq_set_band(0, f32::NAN);
    app.invoke_eq_shape(0, f32::INFINITY, 0.6);
    app.invoke_eq_select_preset(-1);
    app.invoke_eq_set_preamp(f32::NAN);
    assert_eq!(app.get_eq_gains().row_data(0), Some(first));
    assert_eq!(app.get_eq_preset(), 3);
    assert_eq!(app.get_eq_preamp(), 1.0);
    assert!(!ctx.eq_save.running());
    app.invoke_eq_set_band(0, 40.0);
    app.invoke_eq_shape(0, 12.0, 80.0);
    app.invoke_eq_set_preamp(3.0);
    assert_eq!(app.get_eq_gains().row_data(0), Some(12.0));
    assert_eq!(app.get_eq_frequencies().row_data(0), Some(20.0));
    assert_eq!(app.get_eq_q().row_data(0), Some(8.0));
    assert_eq!(app.get_eq_preset(), 0);
    assert_eq!(app.get_eq_preamp(), 1.5);
    assert!(ctx.eq_save.running());
    ctx.eq_save.stop();
}

#[test]
fn closing_the_window_releases_the_network_owner_before_thread_teardown() {
    let (ctx, ui, net, _) = test_view(Api::new(""));
    let owner = Rc::downgrade(&ctx);
    drop(net);
    drop(ui);
    drop(ctx);
    assert!(owner.upgrade().is_none());
    with_ctx(|_| panic!("closed window received an event"));
}

#[test]
fn track_menu_and_ratings_stay_on_the_song_the_listener_saw() {
    let (ctx, ui, _, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let show = |id| {
        ctx.player.set_snapshot(|s| {
            s.uid = "42".into();
            s.status = crate::player::Status::Ready;
            s.track = Some(view_track(id));
            s.source = Source::List {
                kind: ListKind::Album,
                id: "18".into(),
                title: "Тест".into(),
            };
        });
        ctx.sync_player();
    };
    show(10);
    ctx.open_track_menu(48.0, 65.0);
    assert!(app
        .get_menu_items()
        .iter()
        .any(|entry| entry.id == "dislike"));
    show(11);
    let intent = ctx.player.select();
    app.invoke_menu_action("dislike".into());
    assert!(matches!(commands().as_slice(), [Cmd::Dislike(t)] if t.id == "10"));
    assert!(ctx.player.selected(intent));
    ctx.player.set_snapshot(|s| s.track = Some(view_track(12)));
    ctx.rate_displayed_track(false);
    ctx.rate_displayed_track(true);
    assert!(
        matches!(commands().as_slice(), [Cmd::Dislike(a), Cmd::LikeTrack(b)] if a.id == "11" && b.id == "11")
    );
    assert_eq!(app.get_track_id(), "11");
    assert!(ctx.player.selected(intent));
}

#[test]
fn space_toggles_playback_once_and_keeps_spaces_in_the_search_field() {
    use winit::event::Ime;
    use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

    let (_ctx, ui, _, _) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    app.set_page(Page::Wave);
    app.set_has_track(true);
    app.set_motion(false);
    let plays = Rc::new(Cell::new(0));
    let count = plays.clone();
    app.on_play_pause(move || count.set(count.get() + 1));
    ui.window().set_size(slint::LogicalSize::new(1170., 756.));
    ui.show().unwrap();
    view_time(200);
    let keys = shortcuts::Shortcuts::default();
    let space = |repeat| keys.pressed(&ui, PhysicalKey::Code(KeyCode::Space), repeat);
    assert!(space(false));
    for _ in 0..15 {
        assert!(space(true));
    }
    assert_eq!(plays.get(), 1);
    keys.modifiers.set(ModifiersState::CONTROL);
    assert!(!space(false));
    keys.reset();
    keys.ime(&Ime::Preedit("т".to_string(), Some((0, 0))));
    assert!(!space(false));
    keys.reset();
    app.set_quick_open(true);
    assert!(!space(false));
    app.set_quick_open(false);
    app.set_fullscreen(true);
    assert!(space(false));
    assert_eq!(plays.get(), 2);
    app.set_fullscreen(false);
    app.set_macos(true);
    app.set_windows(false);
    app.set_page(Page::Search);
    view_time(240);
    let position = slint::LogicalPosition::new(628., 44.);
    let button = PointerEventButton::Left;
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window()
        .dispatch_event(WindowEvent::PointerPressed { position, button });
    ui.window()
        .dispatch_event(WindowEvent::PointerReleased { position, button });
    view_time(50);
    assert!(ui.get_editing_text());
    assert!(!space(false));
    for text in ["а", " ", "б"] {
        ui.window()
            .dispatch_event(WindowEvent::KeyPressed { text: text.into() });
        ui.window()
            .dispatch_event(WindowEvent::KeyReleased { text: text.into() });
    }
    assert_eq!(app.get_search_text(), "а б");
    assert_eq!(plays.get(), 2);
    ui.hide().unwrap();
}

#[test]
fn search_replaces_actions_immediately_and_allows_retrying_the_same_query() {
    let (ctx, ui, net, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let edit = |s: &str| {
        app.set_search_text(s.into());
        app.invoke_search_edited(s.into());
    };
    let ready = |start| Some(Ok(Data::Search(crate::api::Search {
        tracks: (start..start + 18).map(view_track).collect(),
        artists: vec![crate::api::Artist {
            id: "4".into(), name: "Артист".into(), cover: None, color: None,
        }],
        ..Default::default()
    })));
    net.seed("search:all:a", ready(100));
    edit("a");
    view_time(351);
    assert_eq!(app.get_sr_tracks().row_count(), 8);
    app.invoke_play_result(2);
    assert!(matches!(commands().first(), Some(Cmd::TrackWave(track)) if track.id == "102"));
    net.seed("search:all:b", None);
    edit("b");
    for ms in [0, 301, 100] {
        view_time(ms);
        ctx.refresh();
        assert!(app.get_results_loading());
        assert_eq!(app.get_sr_tracks().row_count(), 0);
        assert_eq!(app.get_sr_artists().row_count(), 0);
        assert!(!ctx.st.borrow().cards.contains_key("sr-artists"));
        app.invoke_play_result(0);
        app.invoke_like_result(0);
        assert!(commands().is_empty());
    }
    net.seed("search:all:b", Some(Err("offline".into())));
    ctx.refresh();
    assert!(app.get_results_failed());
    assert!(!app.get_results_loading());
    app.invoke_play_result(0);
    assert!(commands().is_empty());
    net.seed("search:all:b", ready(200));
    app.invoke_search_submitted("b".into());
    assert!(!app.get_results_failed());
    app.invoke_play_result(0);
    assert!(matches!(commands().first(), Some(Cmd::TrackWave(track)) if track.id == "200"));
    edit(" ");
    assert!(!app.get_searching());
    assert_eq!(app.get_sr_tracks().row_count(), 0);
    edit("a");
    ctx.navigate(Page::Wave, None, true);
    view_time(400);
    assert!(ctx.st.borrow().results_key.is_none());
    assert!(ctx.st.borrow().results.is_empty());
    ctx.go_back();
    assert_eq!(ctx.st.borrow().results[0].id, "100");
}

#[test]
fn replacing_a_playlist_interrupts_its_track_lookup_but_retains_a_play_request() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, net, commands) = test_view(server.api());
    let visible = "playlist:42:11";
    ctx.navigate(Page::List, Some(visible.into()), true);
    let list = server.request();
    assert_eq!(list.path, "/users/42/playlists/11");
    list.respond(200,r#"{"result":{"uid":42,"kind":11,"title":"Test","revision":4,"tracks":[{"id":"7"},{"id":"8"}]}}"#);
    let details = server.request();
    assert_eq!(details.path, "/tracks");
    assert_eq!(details.body, "track-ids=7%2C8");
    ctx.navigate(Page::List, Some("album:12".into()), true);
    details.expect_closed();
    assert!(net.peek(visible).is_none());
    let album = server.request();
    assert_eq!(album.path, "/albums/12/with-tracks");
    let requested = "playlist:42:19";
    ctx.request_list(requested.into(), Some("72".into()));
    let other = server.request();
    assert_eq!(other.path, "/users/42/playlists/19");
    ctx.navigate(Page::Settings, None, true);
    album.expect_closed();
    assert!(net.is_loading(requested));
    other.respond(200,r#"{"result":{"uid":42,"kind":19,"title":"Test","revision":3,"tracks":[{"track":{"id":71,"title":"A","available":true}},{"track":{"id":72,"title":"B","available":true}}]}}"#);
    let limit = Instant::now() + Duration::from_secs(8);
    while net.is_loading(requested) {
        assert!(Instant::now() < limit);
        std::thread::sleep(Duration::from_millis(1));
    }
    ctx.refresh();
    assert_eq!(ui.global::<App>().get_page(), Page::Settings);
    assert!(commands()
        .iter()
        .any(|c| matches!(c,Cmd::PlayList{tracks,start:1,..} if tracks[1].id=="72")));
    server.assert_idle();
}

#[test]
fn closing_the_artist_history_or_search_cancels_their_additional_reads() {
    let server = crate::test_server::Server::new();
    let (ctx, _ui, net, _) = test_view(server.api());
    ctx.navigate(Page::Artist, Some("artist:5".into()), true);
    let info = server.request();
    assert_eq!(info.path, "/artists/5/info");
    info.respond(200, r#"{"result":{"artist":{"id":5,"name":"A"}}}"#);
    let pending: Vec<_> = (0..4).map(|_| server.request()).collect();
    ctx.navigate(Page::History, None, true);
    for r in pending {
        r.expect_closed();
    }
    let history = server.request();
    assert_eq!(history.path, "/music-history?fullModelsCount=50");
    history.respond(200,r#"{"result":{"historyTabs":[{"items":[{"tracks":[{"type":"track","data":{"itemId":"14"}}]}]}]}}"#);
    let tracks = server.request();
    assert_eq!(tracks.path, "/music-history/items");
    net.invalidate_idle("search-suggestions");
    net.invalidate_idle("search-landing");
    ctx.navigate(Page::Search, Some("".into()), true);
    tracks.expect_closed();
    let search: Vec<_> = (0..2).map(|_| server.request()).collect();
    ctx.search("query", true);
    for r in search {
        r.expect_closed();
    }
    assert!(net.peek("search-suggestions").is_none());
    assert!(net.peek("search-landing").is_none());
    ctx.navigate(Page::Settings, None, true);
    server.assert_idle();
}

#[test]
fn a_new_player_selection_cancels_a_list_no_longer_needed_for_playback() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, net, commands) = test_view(server.api());
    ctx.request_list("likes".into(), None);
    let first = server.request();
    assert_eq!(first.path, "/users/42/likes/tracks");
    first.respond(200, r#"{"result":{"library":{"tracks":[{"id":11}]}}}"#);
    let details = server.request();
    assert_eq!(details.path, "/tracks");
    ctx.player.select();
    ctx.sync_player();
    details.expect_closed();
    assert_eq!(ui.global::<App>().get_page(), Page::Search);
    assert!(ctx.st.borrow().pending_list.is_none());
    assert!(net.peek("likes").is_none());
    assert!(!commands().iter().any(|v| matches!(v, Cmd::PlayList { .. })));
    server.assert_idle();
}

#[test]
fn opening_likes_reuses_the_current_collection_cover_and_preserves_track_order() {
    let server = crate::test_server::Server::new();
    let (ctx, _ui, net, _) = test_view(server.api());
    net.seed(
        "collection",
        Some(Ok(Data::Collection(Collection {
            likes_cover: Some("liked-%%".into()),
            ..Default::default()
        }))),
    );
    ctx.navigate(Page::List, Some("likes".into()), true);
    let index = server.request();
    index.respond(
        200,
        r#"{"result":{"library":{"tracks":[{"id":"84"},{"id":17}]}}}"#,
    );
    let tracks = server.request();
    assert_eq!(tracks.body, "track-ids=84%2C17");
    tracks.respond(200,r#"{"result":[{"id":17,"title":"A","available":true},{"id":84,"title":"B","available":true}]}"#);
    let limit = Instant::now() + Duration::from_secs(8);
    while net.is_loading("likes") {
        assert!(Instant::now() < limit);
        std::thread::sleep(Duration::from_millis(1));
    }
    let data = net.get("likes").unwrap().unwrap();
    let Data::List(list) = data.as_ref() else {
        panic!()
    };
    assert_eq!(list.covers, ["liked-%%"]);
    assert_eq!(
        list.tracks
            .iter()
            .map(|t| t.id.as_str())
            .collect::<Vec<_>>(),
        ["84", "17"]
    );
    server.assert_idle();
}

#[test]
fn retrying_an_artist_shows_the_profile_and_music_before_the_last_section() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, net, commands) = test_view(server.api());
    let app = ui.global::<App>();
    app.set_motion(false);
    app.set_windows(true);
    app.set_has_track(false);
    ui.window().set_size(slint::LogicalSize::new(1200.0, 760.0));
    ui.show().unwrap();
    app.set_ar_liked(true);
    app.set_ar_pinned(true);
    app.set_ar_current(1);
    ctx.navigate(Page::Artist, Some("artist:23".into()), true);
    let req = server.request();
    assert_eq!(req.path, "/artists/23/info");
    req.respond(503, "{}");
    let deadline = Instant::now() + Duration::from_secs(8);
    while net.is_loading("artist:23") {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(1));
    }
    ctx.refresh_artist();
    assert!(app.get_ar_failed() && !app.get_ar_loading());
    assert!(!app.get_ar_liked() && !app.get_ar_pinned());
    assert_eq!(app.get_ar_current(), -1);
    assert!(app.get_ar_name().is_empty() && app.get_toast().is_empty());
    view_time(500);
    let position = slint::LogicalPosition::new(708.0, 372.0);
    ui.window()
        .dispatch_event(WindowEvent::PointerMoved { position });
    ui.window().dispatch_event(WindowEvent::PointerPressed {
        position,
        button: PointerEventButton::Left,
    });
    ui.window().dispatch_event(WindowEvent::PointerReleased {
        position,
        button: PointerEventButton::Left,
    });
    assert!(app.get_ar_loading() && !app.get_ar_failed());
    app.invoke_artist_retry();
    let second = server.request();
    assert_eq!(second.path, "/artists/23/info");
    second.respond(200, r#"{"result":{"artist":{"id":23,"name":"Artist"}}}"#);
    let mut pending = (0..4).map(|_| server.request()).collect::<Vec<_>>();
    ctx.refresh_artist();
    assert_eq!(app.get_ar_name(), "Artist");
    assert_eq!(app.get_ar_popular().row_count(), 0);
    assert!(net.is_loading("artist:23"));
    let pos = pending
        .iter()
        .position(|r| r.path == "/artists/23/tracks")
        .unwrap();
    pending
        .swap_remove(pos)
        .respond(200, r#"{"result":{"tracks":[{"id":"11","title":"A"}]}}"#);
    let familiar = server.request();
    assert!(familiar.path.contains("/familiar-you/"));
    pending.push(familiar);
    ctx.refresh_artist();
    assert_eq!(app.get_ar_popular().row_count(), 1);
    assert!(net.is_loading("artist:23"));
    ctx.navigate(Page::Search, None, true);
    for req in pending {
        req.expect_closed();
    }
    assert!(net.peek("artist:23").is_none());
    assert!(app.get_ar_name().is_empty());
    assert!(commands().is_empty());
    server.assert_idle();
    ui.hide().unwrap();
}

#[test]
fn replacing_a_grid_or_artist_page_cancels_the_old_request() {
    let server = crate::test_server::Server::new();
    let (ctx, _ui, net, _) = test_view(server.api());
    net.seed("collection", Some(Err("offline".into())));
    for (key, path) in [
        ("ar-albums:42", "/artists/42/direct-albums?"),
        ("ar-studio:42", "/artists/42/direct-albums?"),
        ("ar-compilations:42", "/artists/42/also-albums?"),
        ("ar-similar:42", "/artists/42/similar"),
        ("albums", "/landing-blocks/collection/albums-"),
        ("playlists", "/landing-blocks/collection/playlists-"),
    ] {
        ctx.navigate(Page::Grid, Some(key.into()), true);
        let first = server.request();
        assert!(first.path.starts_with(path));
        ctx.navigate(Page::Grid, Some(key.into()), true);
        first.expect_closed();
        let second = server.request();
        assert!(second.path.starts_with(path));
        ctx.navigate(Page::Search, None, true);
        second.expect_closed();
    }
    ctx.navigate(Page::Artists, None, true);
    let list = server.request();
    assert!(list.path.starts_with("/users/42/likes/artists/page?"));
    let artists: Vec<_> = (0..100)
        .map(|i| serde_json::json!({"id":i+1, "name":format!("Имя {i}")}))
        .collect();
    list.respond(200, &serde_json::json!({"artists":artists}).to_string());
    let next = server.request();
    assert!(next.path.contains("page=1"));
    ctx.navigate(Page::Search, None, true);
    next.expect_closed();
    server.assert_idle();
}

#[test]
fn closing_shared_wave_cancels_the_pending_room_list_before_a_new_request() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use winit::keyboard::{KeyCode, PhysicalKey};
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let (ctx, ui, _, _) = test_view(Api::local(server.local_addr().unwrap()));
    let app = ui.global::<App>();
    multivibe::register(&app);
    let (sent, received) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut client, _) = server.accept().unwrap();
            client.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            let mut reader = BufReader::new(&client);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.starts_with("GET /wave/rooms "));
            for line in reader.lines() {
                if line.unwrap().is_empty() { break; }
            }
            client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8192\r\nConnection: close\r\n\r\n[").unwrap();
            sent.send("started").unwrap();
            match client.read(&mut [0]) {
                Ok(n) => assert_eq!(n, 0),
                Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::ConnectionReset),
            }
            sent.send("closed").unwrap();
        }
    });
    for escape in [true, false] {
        app.invoke_open_wave_rooms();
        assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), "started");
        assert!(app.get_wave_rooms_busy());
        if escape {
            assert!(ctx.quick_key(PhysicalKey::Code(KeyCode::Escape), false, Default::default()));
        } else {
            app.invoke_wave_room_action("close".into(), "".into(), "".into());
        }
        assert!(!app.get_wave_rooms_open() && !app.get_wave_rooms_busy());
        assert_eq!(received.recv_timeout(Duration::from_secs(10)).unwrap(), "closed");
    }
    worker.join().unwrap();
}

#[test]
fn normal_and_quick_search_release_the_socket_only_after_both_leave_the_query() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let (ctx, ui, net, _) = test_view(Api::local(server.local_addr().unwrap()));
    let app = ui.global::<App>();
    let (sent, received) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        for name in ["first", "last"] {
            let (mut client, _) = server.accept().unwrap();
            client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(&client);
            let mut first = String::new();
            reader.read_line(&mut first).unwrap();
            assert!(first.starts_with(&format!("GET /search?text={name}&type=all&")));
            for h in reader.lines() {
                let h = h.unwrap();
                if h.is_empty() { break; }
                assert!(!h.to_ascii_lowercase().starts_with("authorization:"));
            }
            if name == "first" {
                client.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8192\r\nConnection: close\r\n\r\n{}").unwrap();
                sent.send("started").unwrap();
                let mut byte = [0];
                assert!(match client.read(&mut byte) {
                    Ok(n) => n == 0,
                    Err(e) => e.kind() == std::io::ErrorKind::ConnectionReset,
                });
                sent.send("closed").unwrap();
            } else {
                let body = r#"{"result":{"tracks":{"results":[{"id":7,"title":"Seven"}]}}}"#;
                write!(client, "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                sent.send("finished").unwrap();
            }
        }
    });
    app.set_search_text("first".into());
    app.invoke_search_submitted("first".into());
    assert_eq!(received.recv_timeout(Duration::from_secs(3)).unwrap(), "started");
    app.invoke_quick_toggle();
    app.invoke_quick_edited("first".into());
    view_time(230);
    app.set_search_text("".into());
    app.invoke_search_edited("".into());
    assert!(net.is_loading("search:all:first"));
    app.invoke_quick_edited("last".into());
    assert_eq!(received.recv_timeout(Duration::from_secs(3)).unwrap(), "closed");
    assert!(net.peek("search:all:first").is_none());
    view_time(230);
    assert_eq!(received.recv_timeout(Duration::from_secs(3)).unwrap(), "finished");
    worker.join().unwrap();
    let start = Instant::now();
    while net.is_loading("search:all:last") {
        assert!(start.elapsed() < Duration::from_secs(3));
        std::thread::sleep(Duration::from_millis(2));
    }
    ctx.refresh();
    assert_eq!(app.get_quick_items().row_count(), 1);
    app.invoke_quick_toggle();
    app.set_search_text("last".into());
    app.invoke_search_submitted("last".into());
    assert_eq!(ctx.st.borrow().results[0].id, "7");
}

#[test]
fn landing_artist_tabs_keep_independent_selections_and_grid_history() {
    use crate::landing::{BlockDef, LBlock as DataBlock, LCard, Skeleton, Tab};
    let (ctx, ui, net, _) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    landing_ui::register(&app);
    let tabs = ["a", "b"]
        .into_iter()
        .map(|name| {
            let artists = (1..=2)
                .map(|k| {
                    let title = format!("{name}{k}");
                    let card = LCard {
                        title: title.clone(),
                        target: format!("artist:{title}"),
                        covers: vec![format!("avatars.mds.yandex.net/test/{title}/%%")],
                        ..Default::default()
                    };
                    (title, None, vec![card])
                })
                .collect();
            net.seed(
                &format!("lblock:IN_STYLE|/{name}"),
                Some(Ok(Data::Block(DataBlock {
                    tabs: artists,
                    ..Default::default()
                }))),
            );
            Tab {
                title: name.into(),
                subtitle: String::new(),
                covers: vec![],
                blocks: vec![BlockDef {
                    id: "same".into(),
                    kind: "IN_STYLE".into(),
                    title: name.into(),
                    desc: String::new(),
                    uri: Some(format!("/{name}")),
                    more: true,
                }],
            }
        })
        .collect();
    net.seed(
        "skeleton:main",
        Some(Ok(Data::Skeleton(Skeleton {
            tabs,
            ..Default::default()
        }))),
    );
    let title = || {
        app.get_landing_blocks()
            .row_data(1)
            .unwrap()
            .cards
            .row_data(0)
            .unwrap()
            .title
    };
    let grid = || ctx.st.borrow().grid[0].1[0].title.clone();
    ctx.navigate(Page::Trends, None, true);
    assert_eq!(title(), "a1");
    app.invoke_landing_subtab(1, 1);
    assert_eq!(title(), "a2");
    let previous = app.get_landing_blocks().row_data(1).unwrap().revision;
    app.invoke_landing_more(1);
    assert_eq!(grid(), "a2");
    ctx.navigate(Page::Trends, None, true);
    app.invoke_landing_select_tab(1);
    assert_eq!(title(), "b1");
    app.invoke_visible_landing(1, previous, 0, 1);
    ctx.images.paint_pending();
    let row = || app.get_landing_blocks().row_data(1).unwrap();
    assert_eq!(row().cards.row_data(0).unwrap().cover.size().width, 0);
    app.invoke_visible_landing(1, row().revision, 0, 1);
    ctx.images.paint_pending();
    assert_eq!(row().cards.row_data(0).unwrap().cover.size().width, 1);
    app.invoke_landing_more(1);
    assert_eq!(grid(), "b1");
    ctx.go_back();
    ctx.go_back();
    assert_eq!(grid(), "a2");
    ctx.go_forward();
    ctx.go_forward();
    assert_eq!(grid(), "b1");
}

#[test]
fn landing_carousel_releases_skipped_covers_and_keeps_artist_and_album_images_together() {
    use crate::landing::{BlockDef, LBlock as DataBlock, LCard, Skeleton};
    let (ctx, ui, net, _) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    landing_ui::register(&app);
    let mut head = Vec::new();
    for (i, kind) in [
        "RECOMMENDED_PLAYLISTS",
        "NEW_RELEASES",
        "CHART_ALBUMS",
        "PERSONAL_ARTISTS",
    ]
    .into_iter()
    .enumerate()
    {
        head.push(BlockDef {
            id: format!("b{i}"),
            kind: kind.into(),
            title: format!("Блок {i}"),
            desc: String::new(),
            uri: Some(format!("/art{i}")),
            more: false,
        });
        let cards = (0..27)
            .map(|id| LCard {
                title: format!("Карточка {i} - {id}"),
                target: format!("album:{i}{id}"),
                covers: vec![
                    format!("avatars.mds.yandex.net/test/b{i}/card{id}/%%"),
                    format!("avatars.mds.yandex.net/test/b{i}/second{id}/%%"),
                ],
                ..Default::default()
            })
            .collect::<Vec<_>>();
        let block = DataBlock {
            cards,
            ..Default::default()
        };
        net.seed(
            &format!("lblock:{kind}|/art{i}"),
            Some(Ok(Data::Block(block))),
        );
    }
    net.seed(
        "skeleton:main",
        Some(Ok(Data::Skeleton(Skeleton {
            head,
            ..Default::default()
        }))),
    );
    app.set_motion(false);
    app.set_windows(true);
    ui.window().set_size(slint::LogicalSize::new(1170., 756.));
    ctx.navigate(Page::Trends, None, true);
    ui.show().unwrap();
    let position = slint::LogicalPosition::new(1108., 119.);
    let frame = || {
        for _ in 0..4 {
            view_time(22);
            ui.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
            slint::platform::update_timers_and_animations();
        }
    };
    let painted = |i, k| {
        let c = app
            .get_landing_blocks()
            .row_data(i)
            .unwrap()
            .cards
            .row_data(k)
            .unwrap();
        (c.cover.size().width > 0, c.cover2.size().width > 0)
    };
    frame();
    ctx.images.paint_pending();
    assert_eq!(painted(0, 0), (true, false));
    assert_eq!(painted(0, 15), (false, false));
    assert_eq!(painted(1, 0), (true, true));
    assert_eq!(painted(1, 20), (false, false));
    assert_eq!(painted(3, 0), (false, false));
    for _ in 0..8 {
        frame();
        ui.window().dispatch_event(WindowEvent::PointerPressed {
            position,
            button: PointerEventButton::Left,
        });
        view_time(44);
        ui.window().dispatch_event(WindowEvent::PointerReleased {
            position,
            button: PointerEventButton::Left,
        });
        view_time(360);
    }
    frame();
    ctx.images.paint_pending();
    assert_eq!(painted(0, 0), (false, false));
    assert_eq!(painted(0, 26), (true, false));
    ui.window().dispatch_event(WindowEvent::PointerScrolled {
        position,
        delta_x: 0.,
        delta_y: -2500.,
    });
    view_time(300);
    frame();
    ctx.images.paint_pending();
    assert_eq!(painted(0, 26), (false, false));
    assert_eq!(painted(3, 0), (true, false));
    ui.hide().unwrap();
}

#[test]
fn visible_feed_covers_follow_scrolling_and_clear_when_the_page_changes() {
    use crate::landing::{LBlock as DataBlock, LCard};
    let (ctx, ui, net, _) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    landing_ui::register(&app);
    net.seed(
        landing_ui::CHART,
        Some(Ok(Data::Block(DataBlock {
            tracks: (1..=100)
                .map(|id| {
                    let mut t = view_track(id);
                    t.cover = Some(format!("avatars.mds.yandex.net/test/h/{id}/%%"));
                    t
                })
                .collect(),
            chart: (1..=100).map(|i| (i, 0)).collect(),
            ..Default::default()
        }))),
    );
    net.seed(
        "lblock:CONCERTS_BIG|/concerts/feed",
        Some(Ok(Data::Block(DataBlock {
            cards: (1..=185)
                .map(|id| LCard {
                    title: format!("Афиша {id}"),
                    target: format!("concert:{id}"),
                    covers: vec![format!("avatars.mds.yandex.net/test/g/{id}/%%")],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }))),
    );
    app.set_motion(false);
    app.set_windows(true);
    ui.window().set_size(slint::LogicalSize::new(1170., 756.));
    ctx.navigate(Page::Chart, None, true);
    ui.show().unwrap();
    let scroll = |dy| {
        let position = slint::LogicalPosition::new(688.0, 458.0);
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y: dy,
        });
        view_time(300);
        for _ in 0..4 {
            view_time(22);
            ui.window()
                .dispatch_event(WindowEvent::PointerMoved { position });
            slint::platform::update_timers_and_animations();
        }
        ctx.images.paint_pending();
    };
    for (dy, head, tail) in [
        (0., true, false),
        (-1160., false, false),
        (-6500., false, true),
        (6700., true, false),
    ] {
        scroll(dy);
        let rows = app.get_chart_rows();
        let painted = |i| rows.row_data(i).unwrap().item.cover.size().width > 0;
        assert_eq!(rows.row_count(), 100);
        assert_eq!((painted(0), painted(99)), (head, tail));
        assert!((8..30).contains(&(0..100).filter(|&i| painted(i)).count()));
    }
    ctx.navigate(Page::Concerts, None, true);
    for (dy, head, tail) in [
        (0., true, false),
        (-3000., false, false),
        (-21200., false, true),
        (26000., true, false),
    ] {
        scroll(dy);
        let rows = app.get_landing_blocks().row_data(1).unwrap().cards;
        let painted = |i| rows.row_data(i).unwrap().cover.size().width > 0;
        assert_eq!(rows.row_count(), 180);
        assert_eq!((painted(0), painted(179)), (head, tail));
        assert!((1..30).contains(&(0..180).filter(|&i| painted(i)).count()));
        assert_eq!(app.get_chart_rows().row_count(), 0);
    }
    ui.hide().unwrap();
}

#[test]
fn landing_switches_identical_block_ids_and_forgets_hidden_tracks_and_chart_actions() {
    use crate::landing::{BlockDef, LBlock as DataBlock, Skeleton, Tab};
    let (ctx, ui, net, commands) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    landing_ui::register(&app);
    let tabs = ["a", "b"]
        .into_iter()
        .map(|name| Tab {
            title: name.into(),
            subtitle: String::new(),
            covers: Vec::new(),
            blocks: vec![BlockDef {
                id: "shared".into(),
                kind: "CHART_TRACKS".into(),
                title: name.into(),
                uri: Some(format!("/{name}")),
                desc: String::new(),
                more: true,
            }],
        })
        .collect();
    net.seed(
        "skeleton:main",
        Some(Ok(Data::Skeleton(Skeleton {
            tabs,
            ..Default::default()
        }))),
    );
    let chart = |id| {
        Some(Ok(Data::Block(DataBlock {
            tracks: vec![view_track(id)].into(),
            chart: vec![(1, 0)],
            ..Default::default()
        })))
    };
    net.seed("lblock:CHART_TRACKS|/a", chart(10));
    net.seed("lblock:CHART_TRACKS|/b", None);
    net.seed(landing_ui::CHART, chart(30));
    ctx.navigate(Page::Trends, None, true);
    assert_eq!(ctx.landing_track("L1", 0).unwrap().id, "10");
    net.invalidate_idle("skeleton:main");
    net.invalidate_idle("lblock:CHART_TRACKS|/a");
    ctx.refresh_landing();
    assert!(net.peek("skeleton:main").is_none());
    assert!(net.peek("lblock:CHART_TRACKS|/a").is_none());
    assert_eq!(ctx.landing_track("L1", 0).unwrap().id, "10");
    app.invoke_landing_select_tab(1);
    assert_eq!(app.get_landing_tab(), 1);
    assert!(ctx.landing_track("L1", 0).is_none());
    app.invoke_landing_play(1, 0);
    assert!(commands().is_empty());
    net.seed("lblock:CHART_TRACKS|/b", chart(20));
    ctx.refresh_landing();
    app.invoke_landing_select_tab(-1);
    app.invoke_landing_play(1, 0);
    assert!(matches!(commands().as_slice(), [Cmd::PlayList { tracks, .. }] if tracks[0].id=="20"));
    net.seed(
        "lblock:CHART_TRACKS|/b",
        Some(Ok(Data::Block(DataBlock::default()))),
    );
    ctx.refresh_landing();
    app.invoke_landing_play(1, 0);
    app.invoke_landing_like(1, 0);
    assert!(commands().is_empty());
    ctx.navigate(Page::Chart, None, true);
    app.invoke_chart_play(-1);
    assert!(commands().is_empty());
    app.invoke_chart_play(0);
    assert!(matches!(commands().as_slice(), [Cmd::PlayList { tracks, .. }] if tracks[0].id=="30"));
    ctx.navigate(Page::Wave, None, true);
    app.invoke_chart_play(0);
    app.invoke_chart_like(0);
    assert!(ctx.landing_track("chart-page", 0).is_none());
    assert!(commands().is_empty());
}

#[test]
fn separate_searches_keep_their_own_cards_and_query_in_navigation_history() {
    let (ctx, ui, net, _) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let open = |name: &str, id: &str| {
        net.seed(&format!("search:all:{name}"), Some(Ok(Data::Search(crate::api::Search {
            artists: vec![crate::api::Artist {
                id: id.into(), name: name.into(), cover: None, color: None,
            }],
            ..Default::default()
        }))));
        ctx.open_target("tag:genre", name);
        app.invoke_open_grid("sr-artists".into(), "Исполнители".into());
        assert_eq!(app.get_page(), Page::Grid);
        assert_eq!(app.get_grid_cards().row_count(), 1);
        assert_eq!(app.get_grid_cards().row_data(0).unwrap().title, name);
    };
    open("A:1", "501");
    open("B:2", "502");
    ctx.go_back();
    assert_eq!(app.get_search_text(), "B:2");
    ctx.go_back();
    assert_eq!(app.get_grid_cards().row_data(0).unwrap().title, "A:1");
    ctx.go_back();
    assert_eq!(app.get_search_text(), "A:1");
    ctx.go_forward();
    assert_eq!(ctx.st.borrow().tiles.as_ref().unwrap().get("grid", 0).unwrap().target, "artist:501");
    ctx.navigate(Page::Wave, None, true);
    assert_eq!(ctx.st.borrow().grids.len(), 1);
    ctx.go_back();
    ctx.go_back();
    ctx.navigate(Page::Wave, None, true);
    assert!(ctx.st.borrow().grids.is_empty());
}

fn tracks_page(kind: ListKind, tracks: Vec<Track>) -> Data {
    Data::List(ListData {
        kind,
        title: "Музыка".into(),
        covers: Vec::new(),
        tracks: tracks.into(),
        familiar_albums: Vec::new(),
        playlist: None,
        album: (kind == ListKind::Album).then(|| {
            crate::api::parse_album(&serde_json::json!({"id": 42, "title": "Альбом"})).unwrap()
        }),
        artist: matches!(kind, ListKind::Artist | ListKind::Familiar).then(|| {
            crate::api::parse_artist(&serde_json::json!({"id": 42, "name": "Артист"})).unwrap()
        }),
    })
}

fn show_test_playlist(ctx: &Rc<Ctx>, net: &Net, kind: &str) -> Playlist {
    let key = format!("playlist:42:{kind}");
    let playlist = crate::api::parse_playlist(&serde_json::json!({
        "uid":42, "kind":kind, "title":format!("Плейлист {kind}"), "visibility":"private"
    }))
    .unwrap();
    let Data::List(mut list) = tracks_page(ListKind::Playlist, vec![view_track(11)]) else {
        unreachable!()
    };
    list.title = playlist.title.clone();
    list.playlist = Some(playlist.clone());
    net.seed(&key, Some(Ok(Data::List(list))));
    net.seed(
        "playlists",
        Some(Ok(Data::Playlists(vec![playlist.clone()]))),
    );
    ctx.navigate(Page::List, Some(key), true);
    playlist
}

#[test]
fn playlist_menu_cannot_apply_a_delayed_action_to_the_new_page_or_a_return_visit() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, net, _) = test_view(server.api());
    let app = ui.global::<App>();
    show_test_playlist(&ctx, &net, "5");
    app.invoke_open_list_menu(8., 10.);
    assert!(app.get_menu_open());
    assert_eq!(app.get_menu_playlists().row_count(), 1);
    show_test_playlist(&ctx, &net, "9");
    assert!(!app.get_menu_open());
    assert_eq!(app.get_menu_playlists().row_count(), 0);
    app.invoke_menu_action("list-delete".into());
    app.invoke_menu_action("list-rename".into());
    app.invoke_menu_playlist(0);
    assert_eq!(app.get_list_edit_request(), 0);
    assert!(ctx.st.borrow().playlist_edits.deleting.is_empty());
    ctx.go_back();
    assert_eq!(app.get_list_title(), "Плейлист 5");
    app.invoke_menu_action("list-rename".into());
    assert_eq!(app.get_list_edit_request(), 0);
    app.invoke_open_list_menu(8., 10.);
    app.set_menu_open(false);
    app.invoke_menu_action("list-rename".into());
    assert_eq!(app.get_list_edit_request(), 1);
    server.assert_idle();
}

#[test]
fn deleted_playlist_leaves_no_stale_pin_forward_entry_or_collection_row() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, net, _) = test_view(server.api());
    let app = ui.global::<App>();
    let target = "playlist:42:5";
    let p = show_test_playlist(&ctx, &net, "5");
    let other =
        crate::api::parse_playlist(&serde_json::json!({"uid":42, "kind":50, "title":"Другой"}))
            .unwrap();
    net.seed(
        "collection",
        Some(Ok(Data::Collection(Collection {
            playlist_tabs: vec![
                ("Все".into(), vec![p.clone(), other.clone()]),
                ("Мои".into(), vec![p.clone()]),
            ],
            ..Default::default()
        }))),
    );
    net.seed("playlists", Some(Ok(Data::Playlists(vec![p, other]))));
    ctx.set_pins(vec![Pin {
        target: target.into(),
        title: "Тест".into(),
        subtitle: String::new(),
        cover: None,
        round: false,
    }]);
    assert!(app.get_pinned());
    ctx.navigate(Page::Collection, None, true);
    assert_eq!(app.get_playlists().row_count(), 2);
    ctx.go_back();
    ctx.go_back();
    assert_eq!(app.get_page(), Page::Search);
    assert!(app.get_can_forward());
    ctx.go_forward();
    net.forget_playlist(target);
    ctx.playlist_deleted(target, "42", "5");
    assert_eq!(app.get_page(), Page::Search);
    assert!(!app.get_can_back());
    assert_eq!(app.get_pins().row_count(), 0);
    assert!(net.peek(target).is_none());
    assert_eq!(ctx.st.borrow().forward.len(), 1);
    ctx.go_forward();
    assert_eq!(app.get_page(), Page::Collection);
    assert_eq!(app.get_playlists().row_count(), 1);
    assert_eq!(app.get_playlists().row_data(0).unwrap().title, "Другой");
    assert_eq!(ctx.st.borrow().playlists[0].kind, "50");
    let data = net.get("playlists").unwrap().unwrap();
    assert!(matches!(data.as_ref(), Data::Playlists(v) if v.len()==1 && v[0].kind=="50"));
    server.assert_idle();
}

#[test]
fn lists_check_the_source_the_filtered_row_and_duplicate_occurrences_before_toggling() {
    let (ctx, ui, net, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let tracks = vec![view_track(1), view_track(2), view_track(3), view_track(2)];
    net.seed("album:42", Some(Ok(tracks_page(ListKind::Album, tracks))));
    ctx.navigate(Page::List, Some("album:42".into()), true);
    let filter = |text: &str| {
        app.set_list_filter(text.into());
        ctx.apply_filter();
    };
    filter("нет совпадений");
    assert_eq!(app.get_tracks().row_count(), 0);
    ctx.play_list(-1);
    ctx.play_list(0);
    assert!(commands().is_empty());
    filter("");
    let source = |kind| Source::List {
        kind,
        id: "42".into(),
        title: "Музыка".into(),
    };
    ctx.player.set_snapshot(|s| {
        s.source = source(ListKind::Artist);
        s.track = Some(view_track(2));
    });
    ctx.update_list_current();
    assert_eq!(app.get_list_current(), -1);
    ctx.play_list(1);
    assert!(matches!(
        commands().first(),
        Some(Cmd::PlayList { start: 1, .. })
    ));
    ctx.player.set_snapshot(|s| {
        s.source = source(ListKind::Album);
        s.track.as_mut().unwrap().queue_index = Some(3);
    });
    ctx.sync_player();
    assert_eq!(app.get_list_current(), 3);
    filter("Трек 2");
    assert_eq!(app.get_list_current(), 1);
    ctx.play_list(1);
    assert!(matches!(commands().as_slice(), [Cmd::PlayPause]));
    ctx.play_list(0);
    assert!(matches!(
        commands().first(),
        Some(Cmd::PlayList { start: 1, .. })
    ));
    ctx.player
        .set_snapshot(|s| s.track.as_mut().unwrap().queue_index = Some(1));
    ctx.sync_player();
    assert_eq!(app.get_list_current(), 0);
    ctx.player.set_snapshot(|s| s.track = None);
    ctx.sync_player();
    assert_eq!(app.get_list_current(), -1);
}

#[test]
fn artist_preview_plays_the_full_list_and_an_older_selection_cannot_replace_the_next_one() {
    let (ctx, ui, net, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let artist = crate::api::ArtistFull {
        id: "42".into(),
        name: "Артист".into(),
        popular: (11..16).map(view_track).collect(),
        familiar_tracks: 2,
        ..Default::default()
    };
    net.seed("artist:42", Some(Ok(Data::Artist(artist))));
    let list = || {
        Some(Ok(tracks_page(
            ListKind::Artist,
            (10..35).map(view_track).collect(),
        )))
    };
    net.seed("artist-tracks:42", list());
    net.seed(
        "familiar:42",
        Some(Ok(tracks_page(
            ListKind::Familiar,
            vec![view_track(15), view_track(20)],
        ))),
    );
    ctx.player.set_snapshot(|s| {
        s.track = Some(view_track(15));
        s.source = Source::Wave;
    });
    ctx.navigate(Page::Artist, Some("artist:42".into()), true);
    assert_eq!(app.get_ar_current(), -1);
    app.invoke_artist_play_track(4);
    let messages = commands();
    let Some(Cmd::PlayList {
        tracks,
        start,
        after: After::Loop,
        ..
    }) = messages.first()
    else {
        panic!()
    };
    assert_eq!(tracks.len(), 25);
    assert_eq!(tracks[*start].id, "15");
    assert_eq!(tracks[*start + 1].id, "16");
    net.seed("artist-tracks:42", None);
    app.invoke_artist_play_track(0);
    ctx.player.send(Cmd::Next);
    net.seed("artist-tracks:42", list());
    ctx.refresh();
    assert!(matches!(commands().as_slice(), [Cmd::Next]));
    ctx.player.set_snapshot(|s| {
        s.source = Source::List {
            kind: ListKind::Artist,
            id: "42".into(),
            title: "Артист".into(),
        };
    });
    ctx.sync_player();
    assert_eq!(app.get_ar_current(), 4);
    app.invoke_artist_play_track(4);
    assert!(matches!(commands().as_slice(), [Cmd::PlayPause]));
    app.invoke_artist_familiar();
    assert_eq!(app.get_list_kind(), "familiar");
    assert_eq!(app.get_tracks().row_count(), 2);
    assert_eq!(app.get_list_current(), -1);
    assert!(commands().is_empty());
    ctx.play_list(0);
    assert!(matches!(
        commands().first(),
        Some(Cmd::PlayList {
            source: Source::List {
                kind: ListKind::Familiar,
                ..
            },
            ..
        })
    ));
}

#[test]
fn artists_reuse_the_monthly_top_without_loading_the_album_tab() {
    use crate::api::{Artist, TopArtist};
    let (ctx, ui, net, _) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let catalogue = |id: &str| {
        Data::Collection(Collection {
            top_artists: vec![TopArtist {
                artist: Artist {
                    id: id.into(),
                    name: id.into(),
                    cover: Some(format!("test/top/{id}/%%")),
                    color: None,
                },
                seconds: 1250,
                position: 1,
                progress: "same".into(),
            }],
            album_tabs: vec![(
                "Альбомы".into(),
                vec![crate::api::parse_album(
                    &serde_json::json!({"id":33,"title":"Альбом","coverUri":"test/album/33/%%"}),
                )
                .unwrap()],
            )],
            ..Default::default()
        })
    };
    net.seed("collection", Some(Ok(catalogue("12"))));
    app.set_page(Page::Artists);
    ctx.show_my_top();
    let top = app.get_top_artists();
    for _ in 0..15 {
        ctx.refresh();
    }
    assert!(std::ptr::eq(top.as_any(), app.get_top_artists().as_any()));
    assert_eq!(app.get_albums().row_count(), 0);
    net.seed("collection", Some(Ok(catalogue("19"))));
    ctx.refresh();
    ctx.images.paint_pending();
    let shown = app.get_top_artists().row_data(0).unwrap();
    assert_eq!(shown.name, "19");
    assert!(shown.cover.size().width > 0);
    assert_eq!(top.row_data(0).unwrap().cover.size().width, 0);
    ctx.navigate(Page::Collection, None, true);
    ctx.images.paint_pending();
    assert_eq!(app.get_albums().row_data(0).unwrap().title, "Альбом");
    assert!(app.get_albums().row_data(0).unwrap().cover.size().width > 0);
}

fn shelf_cards(name: &str, covers: usize) -> Vec<Card> {
    (0..54)
        .map(|id| Card {
            title: format!("{name}-{id}"),
            target: format!("album:{name}-{id}"),
            subtitle: String::new(),
            year: String::new(),
            likes: None,
            covers: (0..covers)
                .map(|s| format!("avatars.mds.yandex.net/test/b{name}/card{id}/a{s}/%%"))
                .collect(),
            round: false,
            explicit: false,
        })
        .collect()
}

fn paint_shelves(ctx: &Ctx, ui: &AppWindow) {
    for _ in 0..6 {
        view_time(60);
        ui.window().dispatch_event(WindowEvent::PointerMoved {
            position: slint::LogicalPosition::new(737., 470.),
        });
    }
    ctx.images.paint_pending();
    view_time(60);
}

#[test]
fn artist_shelves_load_the_viewport_and_open_absolute_indices_after_scrolling() {
    let (ctx, ui, net, _) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    let artist = |block: &str| {
        Data::Artist(crate::api::ArtistFull {
            id: "42".into(),
            name: "Тест".into(),
            studio: shelf_cards(block, 1),
            albums: shelf_cards("albums", 1),
            compilations: shelf_cards("comp", 1),
            playlists: shelf_cards("pls", 1),
            similar: shelf_cards("sim", 1),
            ..Default::default()
        })
    };
    net.seed("artist:42", Some(Ok(artist("studio"))));
    app.set_motion(true);
    app.set_macos(false);
    app.set_windows(true);
    ui.window().set_size(slint::LogicalSize::new(1170., 756.));
    ctx.navigate(Page::Artist, Some("artist:42".into()), true);
    ui.show().unwrap();
    let paint = || paint_shelves(&ctx, &ui);
    let visible = |m: ModelRc<CardItem>, i| m.row_data(i).unwrap().cover.size().width > 0;
    paint();
    assert!(visible(app.get_ar_studio(), 0));
    assert!(!visible(app.get_ar_studio(), 16));
    assert!(!visible(app.get_ar_similar(), 0));
    let scroll = |delta_y| {
        let position = slint::LogicalPosition::new(654., 460.);
        ui.window().dispatch_event(WindowEvent::PointerScrolled {
            position,
            delta_x: 0.,
            delta_y,
        });
        view_time(530);
        paint();
    };
    scroll(-2300.);
    assert!(!visible(app.get_ar_studio(), 0));
    assert!(visible(app.get_ar_similar(), 0));
    scroll(2350.);
    let click = |x, y| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window()
            .dispatch_event(WindowEvent::PointerMoved { position });
        ui.window()
            .dispatch_event(WindowEvent::PointerPressed { position, button });
        view_time(44);
        ui.window()
            .dispatch_event(WindowEvent::PointerReleased { position, button });
        paint();
    };
    click(1108., 365.);
    assert!(!visible(app.get_ar_studio(), 0));
    net.seed("artist:42", Some(Ok(artist("reloaded"))));
    ctx.refresh_artist();
    paint();
    assert_eq!(app.get_ar_studio().row_data(0).unwrap().title, "reloaded-0");
    assert!(visible(app.get_ar_studio(), 0));
    for _ in 0..4 {
        click(1108., 365.);
    }
    assert!(visible(app.get_ar_studio(), 16));
    assert!(!visible(app.get_ar_studio(), 0));
    net.seed("album:reloaded-16", None);
    click(360., 467.);
    assert_eq!(ctx.here(), (Page::List, Some("album:reloaded-16".into())));
    ui.hide().unwrap();
}

#[test]
fn search_shelves_release_hidden_tabs_and_restore_all_three_layers_and_the_full_grid() {
    let (ctx, ui, net, _) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    net.seed(
        "search-landing",
        Some(Ok(Data::SearchLanding(crate::api::SearchLanding {
            mixes: shelf_cards("mix", 3),
            missed: shelf_cards("missed", 1),
            new_playlists: shelf_cards("newpl", 1),
            history: shelf_cards("old", 1),
            ..Default::default()
        }))),
    );
    app.set_motion(false);
    ui.window().set_size(slint::LogicalSize::new(1170., 756.));
    ctx.refresh_search();
    ui.show().unwrap();
    let layers = |i| {
        let row = app.get_search_mixes().row_data(i).unwrap();
        [row.cover, row.cover2, row.cover3].map(|image| image.size().width > 0)
    };
    let paint = || paint_shelves(&ctx, &ui);
    paint();
    assert_eq!(layers(0), [true; 3]);
    assert_eq!(layers(8), [false; 3]);
    assert_eq!(
        app.get_search_history()
            .row_data(0)
            .unwrap()
            .cover
            .size()
            .width,
        0
    );
    app.set_search_tab(1);
    paint();
    assert_eq!(layers(0), [false; 3]);
    assert!(
        app.get_search_history()
            .row_data(0)
            .unwrap()
            .cover
            .size()
            .width
            > 0
    );
    app.set_searching(true);
    paint();
    assert_eq!(
        app.get_search_history()
            .row_data(0)
            .unwrap()
            .cover
            .size()
            .width,
        0
    );
    app.set_search_tab(0);
    app.set_searching(false);
    ui.window().set_size(slint::LogicalSize::new(1780., 956.));
    paint();
    assert_eq!(layers(0), [true; 3]);
    assert_eq!(layers(8), [true; 3]);
    app.invoke_open_grid("search-mixes".into(), "Подборки музыки".into());
    assert_eq!(app.get_grid_cards().row_count(), 54);
    assert_eq!(app.get_grid_cards().row_data(53).unwrap().title, "mix-53");
    ui.hide().unwrap();
}

#[test]
fn search_chart_previews_eight_rows_but_continues_through_the_entire_list() {
    use crate::api::{ChartTrack, SearchLanding};
    let (ctx, ui, net, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let chart = (1..=100)
        .map(|id| {
            let mut track = view_track(id);
            track.cover = Some(format!("test/chart/{id}/%%"));
            ChartTrack {
                track,
                position: id as u32,
                progress: "up".into(),
            }
        })
        .collect();
    net.seed(
        "search-landing",
        Some(Ok(Data::SearchLanding(SearchLanding {
            chart,
            ..Default::default()
        }))),
    );
    ctx.refresh_search();
    ctx.images.paint_pending();
    let rows = app.get_search_chart();
    assert_eq!(rows.row_count(), 8);
    assert!(rows.iter().all(|r| r.item.cover.size().width > 0));
    app.invoke_play_chart(7);
    let Some(Cmd::PlayList {
        tracks, start: 7, ..
    }) = commands().pop()
    else {
        panic!()
    };
    assert_eq!(tracks.len(), 100);
    assert_eq!(tracks[8].id, "9");
    ctx.release_page(Page::Search);
    assert!(ctx.st.borrow().chart.is_empty());
    assert_eq!(app.get_search_chart().row_count(), 0);
}

#[test]
fn history_reusing_one_song_in_different_groups_loads_the_chosen_queue() {
    use crate::history::{Day, Group, Kind};
    let (ctx, ui, net, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    history_ui::register(&app);
    let list = |id| Arc::<[Track]>::from([view_track(5), view_track(id)]);
    let a = list(6);
    let b = list(7);
    let group = |tracks| Group {
        kind: Kind::Wave,
        target: "user:onyourwave".into(),
        title: "Моя волна".into(),
        subtitle: String::new(),
        cover: None,
        bg: None,
        tracks,
    };
    net.seed(
        "history",
        Some(Ok(Data::History(vec![Day {
            date: "2026-03-16".into(),
            groups: vec![group(a.clone()), group(b.clone())],
        }]))),
    );
    app.set_page(Page::History);
    ctx.refresh_history();
    app.invoke_hist_play(2);
    let Some(Cmd::PlayList { source, tracks, .. }) = commands().pop() else {
        panic!()
    };
    assert!(Arc::ptr_eq(&tracks, &a));
    ctx.player.set_snapshot(|s| {
        s.track = Some(tracks[0].clone());
        s.source = source;
        s.list_origin = Some(Arc::downgrade(&tracks));
    });
    app.invoke_hist_play(2);
    assert!(matches!(commands().as_slice(), [Cmd::PlayPause]));
    app.invoke_hist_play(5);
    assert!(
        matches!(commands().as_slice(),[Cmd::PlayList {tracks,start:0,..}] if Arc::ptr_eq(tracks,&b)&&tracks[1].id=="7")
    );
    ctx.release_history();
}

#[test]
fn history_keeps_only_visible_artwork_and_reopens_the_selected_group() {
    use crate::history::{Day, Group, Kind};
    let (ctx, ui, net, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    history_ui::register(&app);
    let mut tracks = (0..400).map(view_track).collect::<Vec<_>>();
    for t in &mut tracks {
        t.cover = Some(format!("test/{}/%%", t.id));
    }
    let group = Group {
        kind: Kind::Artist,
        target: "artist:17".into(),
        title: "Артист".into(),
        subtitle: String::new(),
        cover: Some("test/artist/%%".into()),
        bg: None,
        tracks: tracks.into(),
    };
    net.seed(
        "history",
        Some(Ok(Data::History(vec![Day {
            date: "2026-02-01".into(),
            groups: vec![group],
        }]))),
    );
    net.seed(
        "artist:17",
        Some(Ok(Data::Artist(crate::api::ArtistFull {
            id: "17".into(),
            name: "Артист".into(),
            ..Default::default()
        }))),
    );
    app.set_page(Page::History);
    ctx.refresh_history();
    for first in [0, 80, 199, 215, 380, 201, 85] {
        app.invoke_hist_scrolled(176.0 + 56.0 * first as f32, 590.0);
        ctx.images.paint_pending();
        let initial = app.get_hist_first() as usize;
        let len = app.get_hist_count() as usize;
        assert!(len > 8 && len < 26);
        for (i, r) in app.get_hist_rows().iter().enumerate() {
            let has_image = r.cover.size().width > 0 || r.item.cover.size().width > 0;
            assert_eq!(has_image, i > 0 && (initial..initial + len).contains(&i));
            if i >= 2 {
                let visible = (initial..initial + len).contains(&i);
                assert_eq!(!r.item.id.is_empty(), visible);
                if visible {
                    assert_eq!(r.item.id.as_str(), (i - 2).to_string());
                }
            }
        }
    }
    ctx.player.set_snapshot(|s| s.track = Some(view_track(88)));
    app.invoke_hist_play(90);
    assert!(
        matches!(commands().first(), Some(Cmd::PlayList{start:88, tracks,..}) if tracks.len()==400)
    );
    app.invoke_hist_open(1);
    assert_eq!(ctx.here(), (Page::Artist, Some("artist:17".into())));
    assert_eq!(app.get_hist_rows().row_count(), 0);
}

#[test]
fn choosing_a_search_result_after_playing_the_same_track_in_an_album_sets_the_station() {
    let (ctx, ui, _, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    ctx.st.borrow_mut().results = vec![view_track(5)];
    ctx.player.set_snapshot(|s| {
        s.track = Some(view_track(5));
        s.source = Source::List {
            kind: ListKind::Album,
            id: "3".into(),
            title: "Альбом".into(),
        };
    });
    app.invoke_play_result(-1);
    assert!(commands().is_empty());
    app.invoke_play_result(0);
    assert!(matches!(commands().first(),Some(Cmd::TrackWave(t)) if t.id=="5"));
    ctx.player.set_snapshot(|s| {
        s.source = Source::Seed {
            station: "track:5".into(),
            title: String::new(),
            header: String::new(),
        }
    });
    app.invoke_play_result(0);
    assert!(matches!(commands().as_slice(), [Cmd::PlayPause]));
}

#[test]
fn quick_actions_show_navigation_and_respect_the_selected_tracks_station() {
    use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};
    let (ctx, ui, net, commands) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    net.seed("collection", Some(Ok(Data::Collection(Default::default()))));
    let playlist =
        crate::api::parse_playlist(&serde_json::json!({"uid":42,"kind":5,"title":"Новинки"}))
            .unwrap();
    net.seed(
        "playlist:42:5",
        Some(Ok(tracks_page(ListKind::Playlist, vec![view_track(17)]))),
    );
    net.seed(
        "search:all:a",
        Some(Ok(Data::Search(crate::api::Search {
            tracks: vec![view_track(17)],
            playlists: vec![playlist],
            ..Default::default()
        }))),
    );
    let key = |code, mods| assert!(ctx.quick_key(PhysicalKey::Code(code), false, mods));
    let select = |query: &str, index, enqueue: bool| {
        app.set_fullscreen(true);
        key(
            KeyCode::KeyK,
            if app.get_macos() {
                ModifiersState::SUPER
            } else {
                ModifiersState::CONTROL
            },
        );
        assert!(app.get_quick_open());
        if !query.is_empty() {
            app.set_quick_text(query.into());
            app.invoke_quick_edited(query.into());
            view_time(240);
        }
        app.set_quick_index(index);
        key(
            KeyCode::Enter,
            if enqueue {
                ModifiersState::ALT
            } else {
                ModifiersState::empty()
            },
        );
        assert!(!app.get_quick_open());
    };
    ctx.player.set_snapshot(|s| {
        s.track = Some(view_track(17));
        s.source = Source::List {
            kind: ListKind::Album,
            id: "8".into(),
            title: "Альбом".into(),
        };
        s.playing = true;
    });
    select("a", 0, false);
    assert!(matches!(commands().as_slice(), [Cmd::TrackWave(t)] if t.id == "17"));
    assert!(app.get_fullscreen());
    select("a", 0, true);
    assert!(
        matches!(commands().as_slice(), [Cmd::Enqueue { track, next: true }] if track.id == "17")
    );
    assert!(app.get_fullscreen());
    ctx.player.set_snapshot(|s| {
        s.source = Source::SharedWave {
            id: "10".into(),
            seeds: vec!["track:17".into(), "track:19".into()],
            title: String::new(),
        }
    });
    select("a", 0, false);
    assert!(matches!(commands().as_slice(), [Cmd::TrackWave(t)] if t.id == "17"));
    ctx.player.set_snapshot(|s| {
        s.source = Source::Seed {
            station: "track:17".into(),
            header: String::new(),
            title: String::new(),
        }
    });
    select("a", 0, false);
    assert!(matches!(commands().as_slice(), [Cmd::Resume]));
    select("a", 1, false);
    assert!(!app.get_fullscreen());
    assert_eq!(ctx.here(), (Page::List, Some("playlist:42:5".into())));
    select("", 1, false);
    assert!(!app.get_fullscreen());
    assert_eq!(app.get_page(), Page::Collection);
    select("", 0, false);
    assert!(!app.get_fullscreen());
    assert_eq!(app.get_page(), Page::Wave);
    assert!(matches!(
        commands().as_slice(),
        [Cmd::Wave(Source::Wave), Cmd::Resume]
    ));
}

#[test]
fn queue_selection_refers_to_visible_rows_even_after_the_engine_advances() {
    let (ctx, ui, _, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let original = ctx.player.state();
    app.invoke_jump_queue(0);
    assert!(commands().is_empty());
    ctx.player.set_snapshot(|s| {
        s.upcoming = vec![view_track(11), view_track(12), view_track(13)].into();
    });
    let visible = ctx.player.state();
    ctx.sync_queue(&visible);
    ctx.player.set_snapshot(|s| {
        s.upcoming = vec![view_track(12), view_track(13)].into();
    });
    app.invoke_jump_queue(-1);
    app.invoke_jump_queue(3);
    assert!(commands().is_empty());
    app.invoke_jump_queue(1);
    assert!(matches!(commands().as_slice(),
        [Cmd::JumpUpcoming {row: 1, tracks, source}] if Arc::ptr_eq(tracks, &visible.upcoming) && source == &original.source));
}

#[test]
fn explicit_queue_commands_follow_the_visible_profile_setting() {
    let (ctx, ui, _, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let mut track = view_track(8);
    track.explicit = true;
    for next in [true, false] {
        app.set_allow_explicit(false);
        ctx.enqueue(track.clone(), next, "Очередь");
        assert!(commands().is_empty());
        ctx.enqueue(view_track(9), next, "Очередь");
        assert!(matches!(commands().as_slice(), [Cmd::Enqueue {track, next: n}] if *n == next && track.id == "9"));
        app.set_allow_explicit(true);
        ctx.enqueue(track.clone(), next, "Очередь");
        assert!(matches!(commands().as_slice(), [Cmd::Enqueue {track, next: n}] if *n == next && track.id == "8"));
    }
}

#[test]
fn late_album_covers_cannot_replace_an_empty_or_new_header_on_the_same_page() {
    let (ctx, ui, net, _) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let set = |url: Option<&str>| {
        let mut data = tracks_page(ListKind::Album, vec![view_track(9)]);
        let Data::List(list) = &mut data else {
            panic!()
        };
        list.covers = url.map(String::from).into_iter().collect();
        net.seed("album:42", Some(Ok(data)));
    };
    set(Some("test/old/%%"));
    ctx.navigate(Page::List, Some("album:42".into()), true);
    set(None);
    ctx.refresh();
    ctx.images.paint_pending();
    assert_eq!(app.get_list_cover().size().width, 0);
    set(Some("test/current/%%"));
    ctx.refresh();
    ctx.images.paint_pending();
    assert!(app.get_list_cover().size().width > 0);
    set(None);
    ctx.refresh();
    assert_eq!(app.get_list_cover().size().width, 0);
}

#[test]
fn lyrics_recover_after_a_failed_request_and_follow_seeks_across_silence() {
    let (ctx, ui, net, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let change = |id: Option<usize>, position| {
        ctx.player.set_snapshot(|s| {
            s.track = id.map(view_track);
            s.duration = 250.0;
            s.position = position;
        });
        ctx.sync_player();
    };
    let ready = || {
        Some(Ok(Data::Lyrics(crate::api::Lyrics {
            synced: crate::api::parse_lrc(
                "[00:04.010]A\n[00:08.070]B\n[00:09.920]\n[00:10.300]C\n[00:16]",
            ),
            writers: "Writer".into(),
            source: "Studio".into(),
            ..Default::default()
        })))
    };
    net.seed("lyrics:40", Some(Err("ошибка".into())));
    change(Some(40), 0.0);
    app.invoke_open_fullscreen(2);
    assert!(app.get_lyrics_failed());
    assert!(!app.get_lyrics_loading());
    net.seed("lyrics:40", None);
    ctx.sync_player();
    assert!(app.get_lyrics_loading());
    assert!(!app.get_lyrics_failed());
    net.seed("lyrics:40", ready());
    ctx.sync_player();
    assert_eq!(app.get_lyrics().row_count(), 3);
    assert_eq!(app.get_lyrics_source(), "Studio");
    assert_eq!(app.get_lyrics_writers(), "Writer");
    assert!(!app.get_lyrics_loading());
    for (pos, state, line, target) in [
        (0.0, 0, -1, -1),
        (3.01, 1, -1, -1),
        (4.01, 2, 0, 0),
        (8.07, 2, 1, 1),
        (9.92, 2, -1, 1),
        (10.30, 2, 2, 2),
        (16.0, 3, -1, -1),
        (10.0, 2, -1, 1),
    ] {
        ctx.update_lyric_current(pos);
        assert_eq!(
            (
                app.get_lyric_state(),
                app.get_lyric_current(),
                app.get_lyric_target()
            ),
            (state, line, target),
            "{pos}"
        );
    }
    app.invoke_lyrics_wheel();
    view_time(1664);
    assert!(app.get_lyrics_scrolled());
    view_time(1400);
    assert!(!app.get_lyrics_scrolled());
    app.invoke_lyrics_wheel();
    app.invoke_seek_lyric(1);
    assert!(matches!(commands().as_slice(),[Cmd::Seek(t)] if *t==8.07));
    assert_eq!(app.get_lyric_current(), 1);
    assert!(!app.get_lyrics_scrolled());
    app.invoke_lyrics_mouse();
    assert!(app.get_lyrics_upper());
    net.seed("lyrics:41", None);
    ctx.player.set_snapshot(|s| s.track = Some(view_track(41)));
    app.invoke_seek_lyric(1);
    assert!(commands().is_empty());
    ctx.sync_player();
    assert!(!app.get_lyrics_upper());
    assert!(app.get_lyrics_loading());
    assert!(app.get_lyrics_source().is_empty());
    assert!(app.get_lyrics_writers().is_empty());
    assert_eq!(app.get_lyrics().row_count(), 0);
    change(None, 0.0);
    assert!(!app.get_lyrics_loading());
    net.seed(
        "lyrics:42",
        Some(Ok(Data::Lyrics(crate::api::Lyrics {
            text: vec!["A".into(), "B".into()],
            ..Default::default()
        }))),
    );
    change(Some(42), 1.0);
    assert_eq!(app.get_lyrics().row_count(), 2);
    app.invoke_lyrics_wheel();
    view_time(3500);
    assert!(app.get_lyrics_scrolled());
    app.invoke_seek_lyric(1);
    assert!(commands().is_empty());
}

#[test]
fn lyrics_wait_for_the_window_and_cancel_pending_reads_while_hidden() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, net, commands) = test_view(server.api());
    let app = ui.global::<App>();
    ui.show().unwrap();
    let current = |id| {
        ctx.player.set_snapshot(|s| {
            let mut track = view_track(id);
            track.lyrics = true;
            s.track = Some(track);
            s.position = 2.5;
            s.playing = true;
        });
        ctx.sync_player();
    };
    current(71000021);
    app.invoke_open_fullscreen(2);
    let req = server.request();
    assert!(req.path.contains("71000021/lyrics"));
    ui.window().set_minimized(true);
    ctx.sync_player();
    req.expect_closed();
    assert!(!app.get_lyrics_loading());
    for id in 71000022..71000029 {
        current(id);
        assert!(ctx.st.borrow().lyrics_track.is_none());
        assert!(!net.is_loading(&format!("lyrics:{id}")));
    }
    app.set_mini(true);
    ui.window().set_minimized(false);
    ctx.sync_player();
    server.assert_idle();
    assert!(!app.get_lyrics_loading());
    app.set_mini(false);
    ctx.sync_player();
    let req = server.request();
    assert!(req.path.contains("71000028/lyrics"));
    app.set_fullscreen(false);
    ctx.sync_player();
    req.expect_closed();
    assert!(commands().is_empty());
    assert!(!ctx.lyric_tick.running());
    server.assert_idle();
    ui.hide().unwrap();
}

#[test]
fn stale_lyrics_close_the_connection_then_fall_back_to_plain_text_and_retry() {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let (ctx, ui, net, _) = test_view(Api::local(addr));
    let app = ui.global::<App>();
    let (send, recv) = mpsc::channel();
    let worker = std::thread::spawn(move || {
        let metadata = serde_json::json!({"result":{
            "downloadUrl":format!("http://{addr}/test.txt"),
            "writers":["A", "B"], "major":{"prettyName":"Local"}
        }})
        .to_string();
        let script = [
            ("71000001/lyrics?format=LRC", 0, ""),
            ("71000002/lyrics?format=LRC", 200, metadata.as_str()),
            ("/test.txt", 502, "bad gateway"),
            ("71000002/lyrics?format=TEXT", 200, metadata.as_str()),
            ("/test.txt", 200, "\u{feff}One\n\nTwo"),
            ("71000003/lyrics?format=LRC", 500, "{}"),
            ("71000003/lyrics?format=TEXT", 404, ""),
            ("71000003/lyrics?format=LRC", 200, metadata.as_str()),
            ("/test.txt", 200, "[00:05.250]first\n[00:09]second"),
        ];
        for (path, status, data) in script {
            let (mut client, _) = server.accept().unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(6)))
                .unwrap();
            let mut reader = BufReader::new(&client);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.contains(path), "{path}");
            loop {
                line.clear();
                if reader.read_line(&mut line).unwrap() == 0 || line.trim().is_empty() {
                    break;
                }
            }
            if status == 0 {
                send.send("started").unwrap();
                let mut b = [0; 1];
                match client.read(&mut b) {
                    Ok(0) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::ConnectionReset
                                | std::io::ErrorKind::ConnectionAborted
                        ) => {}
                    other => panic!("connection still active: {other:?}"),
                }
                send.send("closed").unwrap();
            } else {
                write!(client,"HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{data}",data.len()).unwrap();
            }
        }
    });
    let switch = |id| {
        ctx.player.set_snapshot(|s| {
            let mut t = view_track(id);
            t.lyrics = true;
            s.track = Some(t);
            s.duration = 24.0;
            s.position = 6.25;
        });
        ctx.sync_player();
    };
    let wait = |key: &str| {
        let start = Instant::now();
        while net.is_loading(key) {
            assert!(start.elapsed() < Duration::from_secs(6), "{key}");
            std::thread::sleep(Duration::from_millis(2));
        }
        ctx.sync_player();
    };
    switch(71000001);
    app.invoke_open_fullscreen(2);
    assert_eq!(
        recv.recv_timeout(Duration::from_secs(5)).unwrap(),
        "started"
    );
    net.retain_searches(None, None, false);
    assert!(net.is_loading("lyrics:71000001"));
    switch(71000002);
    assert_eq!(recv.recv_timeout(Duration::from_secs(5)).unwrap(), "closed");
    assert!(net.peek("lyrics:71000001").is_none());
    wait("lyrics:71000002");
    assert_eq!(app.get_lyrics().row_count(), 3);
    assert_eq!(app.get_lyrics().row_data(0).unwrap().text, "One");
    assert!(app.get_lyrics_scrolled());
    switch(71000003);
    wait("lyrics:71000003");
    assert!(app.get_lyrics_failed());
    app.invoke_retry_lyrics();
    wait("lyrics:71000003");
    assert!(!app.get_lyrics_failed());
    assert_eq!(app.get_lyric_current(), 0);
    assert_eq!(app.get_lyrics_writers(), "A, B");
    assert_eq!(app.get_lyrics_source(), "Local");
    assert_eq!(app.get_lyrics().row_count(), 2);
    worker.join().unwrap();
}

#[test]
fn recommendation_writes_converge_on_the_final_click_or_the_last_confirmed_value() {
    use PreferenceAction::*;
    for initial in [false, true] {
        let on = !initial;
        for receipt in [None, Some(initial), Some(on)] {
            let mut state = ContentPreference::default();
            let load = state.begin(initial).unwrap();
            assert!(state.begin(on).is_none());
            assert!(!load.cancelled());
            let action = state.finish(on, initial, receipt);
            if receipt == Some(initial) {
                assert_eq!(action, Done);
                continue;
            }
            assert_eq!(action, SaveLatest);
            let retry = state.begin(on).unwrap();
            assert!(load.cancelled());
            assert!(!retry.cancelled());
            let next = state.finish(initial, initial, None);
            assert_eq!(
                next,
                if receipt == Some(on) {
                    Restore(on)
                } else {
                    Done
                }
            );
        }
        let mut state = ContentPreference::default();
        let _load = state.begin(initial).unwrap();
        for _ in 0..120 {
            assert!(state.begin(on).is_none());
        }
        assert_eq!(state.finish(on, on, Some(on)), Done);
        let _load = state.begin(on).unwrap();
        assert_eq!(state.finish(initial, initial, None), Restore(on));
    }
}

#[test]
fn leaving_the_account_stops_a_pending_recommendation_setting_without_another_write() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, _net, _commands) = test_view(server.api());
    let app = ui.global::<App>();
    assert!(!app.get_less_ai());
    app.invoke_setting("less-ai".into());
    let request = server.request();
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/account/settings");
    assert_eq!(request.body, "aiContentReductionEnabled=true");
    assert!(app.get_less_ai());
    for _ in 0..51 {
        app.invoke_setting("less-ai".into());
    }
    assert!(!app.get_less_ai());
    server.assert_idle();
    ctx.end_session();
    request.expect_closed();
    assert!(!ctx.st.borrow().account_reads.reduction.writing);
    assert!(!app.get_less_ai());
    server.assert_idle();
}

#[test]
fn closing_or_reopening_wave_settings_releases_each_pending_read() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, _net, commands) = test_view(server.api());
    let app = ui.global::<App>();
    app.set_page(Page::Wave);
    app.invoke_open_wave_filters();
    let last = server.request();
    assert_eq!(last.path, "/rotor/wave/last");
    app.invoke_close_wave_filters();
    assert!(!app.get_wave_filters_open());
    last.expect_closed();
    ctx.player.set_snapshot(|state| {
        state.source = Source::Seed {
            station: "artist:23".into(),
            header: String::new(),
            title: String::new(),
        }
    });
    let settings = || {
        app.invoke_open_wave_filters();
        let request = server.request();
        assert!(request.path.starts_with("/rotor/wave/settings?"));
        assert!(request.path.contains("artist%3A23"));
        request
    };
    let first = settings();
    let second = settings();
    first.expect_closed();
    ctx.navigate(Page::Search, None, false);
    second.expect_closed();
    assert!(!app.get_wave_filters_open());
    app.set_page(Page::Wave);
    let third = settings();
    ctx.end_session();
    third.expect_closed();
    assert!(matches!(commands().as_slice(), [Cmd::Logout]));
    server.assert_idle();
}

#[test]
fn logout_drops_every_pending_profile_read_and_stops_wheel_retry() {
    let server = crate::test_server::Server::new();
    let (ctx, ui, net, commands) = test_view(server.api());
    ui.global::<App>().set_page(Page::Settings);
    ctx.load_account(net.clone());
    let pending: Vec<_> = (0..7).map(|_| server.request()).collect();
    for path in [
        "/account/settings",
        "/account/about",
        "/likes/albums",
        "/likes/artists",
        "/likes/playlists",
        "/pins",
        "/wheel/new",
    ] {
        assert!(pending.iter().any(|r| r.path.contains(path)));
    }
    assert!(net.peek("collection").is_none());
    ctx.end_session();
    assert!(matches!(commands().as_slice(), [Cmd::Logout]));
    for request in pending {
        request.expect_closed();
    }
    assert!(ctx.st.borrow().entity_changes.is_empty());
    server.assert_idle();
}

#[test]
fn pending_likes_are_merged_only_into_their_own_section() {
    let (ctx, _ui, _, _) = test_view(Api::new(""));
    let mut st = ctx.st.borrow_mut();
    st.entity_changes.insert(
        "artists",
        HashMap::from([("17".into(), false), ("22".into(), true)]),
    );
    st.entity_changes
        .insert("albums", HashMap::from([("4".into(), true)]));
    st.liked_albums.insert("4".into());
    st.finish_entity_likes("artists", Some(["17".into(), "18".into()].into()));
    assert_eq!(st.liked_artists, ["18".into(), "22".into()].into());
    assert!(!st.entity_changes.contains_key("artists"));
    assert!(st.entity_changes.contains_key("albums"));
    st.finish_entity_likes("albums", None);
    assert!(st.liked_albums.contains("4"));
    assert!(st.entity_changes.is_empty());
}

#[test]
fn end_session_releases_views_and_rejects_late_results_from_the_previous_player() {
    let (ctx, ui, net, commands) = test_view(Api::local("127.0.0.1:1".parse().unwrap()));
    let app = ui.global::<App>();
    let persona = "Account1";
    let mut item = view_track(107);
    item.artists = persona.into();
    item.artist_list.push(crate::api::Named {
        id: "76".into(),
        name: persona.into(),
    });
    item.version = persona.into();
    item.lyrics = true;
    item.cover = Some("artwork/107/%%".into());
    net.seed(
        "lyrics:107",
        Some(Ok(Data::Lyrics(crate::api::Lyrics {
            text: vec![persona.into()],
            writers: persona.into(),
            source: persona.into(),
            ..Default::default()
        }))),
    );
    net.seed(
        "album:42",
        Some(Ok(tracks_page(ListKind::Album, vec![item.clone()]))),
    );
    ctx.player.set_snapshot(|s| {
        s.track = Some(item.clone());
        s.source = Source::List {
            kind: ListKind::Album,
            id: "42".into(),
            title: persona.into(),
        };
        s.duration = 168.0;
        s.position = 57.0;
        s.volume = 0.65;
        s.login = persona.into();
        s.uid = "42".into();
        s.playing = true;
        s.has_plus = true;
        s.upcoming = (0..24).map(view_track).collect::<Vec<_>>().into();
    });
    ctx.navigate(Page::List, Some("album:42".into()), true);
    app.set_login(persona.into());
    app.set_plus(true);
    app.set_search_text(persona.into());
    app.set_list_filter(persona.into());
    app.set_list_title(persona.into());
    app.set_wave_fact_open(true);
    app.set_wave_filters_error(persona.into());
    app.set_pinned(true);
    app.set_wave_rooms_error(persona.into());
    app.set_quick_text(persona.into());
    app.set_toast(persona.into());
    app.set_account_open(true);
    ctx.sync_player();
    app.invoke_open_fullscreen(1);
    app.invoke_open_fullscreen(2);
    ctx.open_track_menu(1., 1.);
    let volume = ctx.st.borrow().cfg.volume;
    assert_eq!(app.get_lyrics_source(), persona);
    assert_eq!(app.get_queue().row_count(), 24);
    assert_eq!(app.get_list_filter(), persona);
    assert!(app.get_menu_items().row_count() > 0);
    ctx.end_session();
    assert!(matches!(commands().as_slice(), [Cmd::Logout]));
    assert!(app.get_logged_out());
    let clean = || {
        assert!(!ctx.current_session(&net));
        assert!(ctx.st.borrow().queue_snapshot.is_none());
        assert!(ctx.st.borrow().lyrics_track.is_none());
        assert_eq!(ctx.st.borrow().cfg.volume, volume);
        for s in [
            app.get_title(),
            app.get_artists(),
            app.get_artists_longest(),
            app.get_track_version(),
            app.get_source_title(),
            app.get_queue_title(),
            app.get_list_title(),
            app.get_list_filter(),
            app.get_search_text(),
            app.get_quick_text(),
            app.get_lyrics_source(),
            app.get_lyrics_writers(),
            app.get_toast(),
            app.get_wave_rooms_error(),
            app.get_wave_filters_error(),
        ] {
            assert!(!s.contains(persona));
        }
        assert!(!app.get_playing() && !app.get_has_track() && !app.get_has_lyrics());
        assert!(
            !app.get_plus()
                && !app.get_pinned()
                && !app.get_account_open()
                && !app.get_wave_fact_open()
        );
        assert_eq!(app.get_artist_list().row_count(), 0);
        assert_eq!(app.get_queue().row_count(), 0);
        assert_eq!(app.get_lyrics().row_count(), 0);
        assert_eq!(app.get_menu_items().row_count(), 0);
        assert_eq!(app.get_tracks().row_count(), 0);
        assert_eq!(app.get_cover().size().width, 0);
    };
    clean();
    ctx.sync_player();
    ctx.images.paint_pending();
    clean();
    let next = Net::new(
        Api::local("127.0.0.1:1".parse().unwrap()),
        "43".into(),
        Arc::new(|| {}),
    );
    ctx.st.borrow_mut().net = Some(next.clone());
    ctx.st.borrow_mut().uid = "43".into();
    app.set_logged_out(false);
    app.set_login("Account2".into());
    ctx.sync_player();
    assert!(ctx.current_session(&next));
    clean();
    ctx.player.set_snapshot(|s| *s = Default::default());
    ctx.sync_player();
    view_time(310);
    assert_eq!(app.get_login(), "Account2");
    clean();
    assert!(commands().is_empty());
}

#[test]
fn changing_editions_and_closing_artwork_cannot_leave_the_old_image_or_song_details() {
    let (ctx, ui, net, _) = test_view(Api::new(""));
    let app = ui.global::<App>();
    let mut t = view_track(80);
    t.album_id = Some("42".into());
    t.cover = Some("test/album-a/%%".into());
    t.version = "A".into();
    ctx.player.set_snapshot(|s| s.track = Some(t.clone()));
    ctx.sync_player();
    ctx.images.paint_pending();
    assert_eq!(app.get_track_version(), "A");
    assert_eq!(app.get_cover().size().width, 1);
    t.album_id = Some("43".into());
    t.version = "B".into();
    t.cover = None;
    ctx.player.set_snapshot(|s| s.track = Some(t.clone()));
    ctx.sync_player();
    assert_eq!(app.get_track_version(), "B");
    assert_eq!(app.get_cover().size().width, 0);
    ctx.like_notice(&t, true);
    assert!(!app.get_toast_has_cover());
    t.cover = Some("test/album-b/%%".into());
    ctx.like_notice(&t, false);
    ctx.images.paint_pending();
    assert_eq!(app.get_toast_cover().size().width, 1);
    view_time(4100);
    assert!(app.get_toast().is_empty());
    assert!(!app.get_toast_has_cover());
    assert_eq!(app.get_toast_cover().size().width, 0);
    let mut d = tracks_page(ListKind::Album, vec![t]);
    let Data::List(l) = &mut d else { panic!() };
    l.covers = vec!["test/view/%%".into()];
    net.seed("album:42", Some(Ok(d)));
    ctx.navigate(Page::List, Some("album:42".into()), true);
    app.invoke_open_cover("list".into());
    app.set_cover_open(false);
    ctx.images.paint_pending();
    assert_eq!(app.get_cover_view().size().width, 0);
    app.invoke_open_cover("list".into());
    ctx.images.paint_pending();
    assert_eq!(app.get_cover_view().size().width, 1);
    app.set_cover_open(false);
    ctx.sync_player();
    assert_eq!(app.get_cover_view().size().width, 0);
}

#[test]
fn animated_wave_uses_only_the_live_frame_and_restores_the_current_static_palette() {
    let (ctx, ui, _net, commands) = test_view(Api::new(""));
    let app = ui.global::<App>();
    app.set_page(Page::Wave);
    let frame = Image::from_rgba8(SharedPixelBuffer::<Rgba8Pixel>::new(112, 112));
    app.set_wave_frame(frame.clone());
    ctx.sync_vibe(true, Some([255, 0, 0]));
    assert!(ctx.st.borrow().blob_requested.is_none());
    assert_eq!(app.get_blob().size().width, 0);
    let mut buffer = SharedPixelBuffer::<Rgba8Pixel>::new(4, 4);
    buffer.make_mut_bytes().fill(128);
    ctx.st.borrow_mut().blob_src = Some(buffer.clone());
    let current = [36, 56, 213];
    ctx.sync_vibe(true, Some(current));
    let bucket = vibe_bucket(Some(current));
    assert_eq!(app.get_vibe_edge(), rgb(bucket.4[11]));
    assert_eq!(app.get_blob().size().width, 0);
    assert_eq!(app.get_wave_frame(), frame);
    app.set_wave_frame(Image::default());
    ctx.sync_vibe(true, Some(current));
    let fallback = app.get_blob();
    assert_eq!(
        fallback.to_rgba8().unwrap().as_bytes(),
        recolor(&buffer, bucket.4[2]).to_rgba8().unwrap().as_bytes()
    );
    let nearby = [36, 56, 214];
    assert_eq!(vibe_bucket(Some(nearby)).0, bucket.0);
    ctx.sync_vibe(true, Some(nearby));
    assert_eq!(app.get_blob(), fallback);
    app.set_wave_frame(frame);
    ctx.sync_vibe(true, Some(nearby));
    assert_eq!(app.get_blob().size().width, 0);
    app.set_wave_frame(Image::default());
    ctx.sync_vibe(false, Some(nearby));
    assert_eq!(
        app.get_blob().to_rgba8().unwrap().as_bytes(),
        buffer.as_bytes()
    );
    assert!(app
        .get_vibe_stops()
        .iter()
        .all(|c| c == Color::from_rgb_u8(0, 0, 0)));
    assert!(commands().is_empty());
}

#[test]
fn wave_retries_back_off_once_per_failure_and_expire_with_the_song() {
    let (ctx, ui, _, _) = test_view(Api::new(""));
    let app = ui.global::<App>();
    {
        let mut st = ctx.st.borrow_mut();
        let retry = &mut st.wave_words_request.retry;
        for error in [
            "HTTP 401 Unauthorized",
            "HTTP 403 Forbidden",
            "HTTP 404 Not Found",
        ] {
            retry.failed(error);
            assert!(retry.at.is_none());
        }
        let mut previous = Duration::ZERO;
        for error in [
            "HTTP 503",
            "HTTP 408",
            "HTTP 429",
            "timeout",
            "busy",
            "unavailable",
            "again",
        ] {
            let at = Instant::now();
            retry.failed(error);
            let delay = retry.at.unwrap().duration_since(at);
            assert!(delay >= Duration::from_millis(650));
            assert!(delay <= Duration::from_secs(301));
            assert!(delay + Duration::from_millis(50) >= previous);
            assert!(!retry.due());
            retry.at = Some(Instant::now());
            assert!(retry.due());
            assert!(!retry.due());
            previous = delay;
        }
        st.wave_art_request.retry.failed("timeout");
        st.wave_words_request.retry.failed("timeout");
        st.account_reads.wheel_retry.failed("timeout");
    }
    ctx.clear_wave_details(&app);
    {
        let st = ctx.st.borrow();
        assert!(st.wave_art_request.retry.at.is_none());
        assert_eq!(st.wave_words_request.retry.failures, 0);
        assert!(st.account_reads.wheel_retry.at.is_some());
    }
    ctx.end_session();
    assert!(ctx.st.borrow().account_reads.wheel_retry.at.is_none());
}

#[test]
fn leaving_a_song_cancels_both_wave_requests_and_keeps_the_full_card_context() {
    use std::io::{BufRead, BufReader, Read};
    use std::net::TcpListener;
    use std::sync::mpsc;

    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let (ctx, ui, _, _) = test_view(Api::local(server.local_addr().unwrap()));
    let app = ui.global::<App>();
    let (send, recv) = mpsc::channel();
    let server = std::thread::spawn(move || {
        let mut sockets = Vec::new();
        for _ in 0..2 {
            let (client, _) = server.accept().unwrap();
            client
                .set_read_timeout(Some(Duration::from_secs(6)))
                .unwrap();
            let mut reader = BufReader::new(&client);
            let mut path = String::new();
            reader.read_line(&mut path).unwrap();
            let mut len = 0;
            let mut header = String::new();
            let mut client_header = 0;
            loop {
                header.clear();
                assert_ne!(reader.read_line(&mut header).unwrap(), 0);
                if header.trim().is_empty() {
                    break;
                }
                let h = header.to_ascii_lowercase();
                if let Some(n) = h.strip_prefix("content-length:") {
                    len = n.trim().parse().unwrap();
                }
                if h.starts_with("x-yandex-music-client:") {
                    client_header += 1;
                }
                assert!(!h.starts_with("authorization:"));
            }
            assert_eq!(client_header, 1);
            let mut payload = vec![0; len];
            reader.read_exact(&mut payload).unwrap();
            if path.starts_with("POST /words/cards ") {
                let body: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                assert_eq!(body["trackIds"], serde_json::json!(["7001"]));
                assert_eq!(body["actionProvider"], "lumen");
                assert_eq!(
                    body["waveContext"]["seeds"],
                    serde_json::json!(["mood:warm", "artist:12"])
                );
                send.send("words").unwrap();
            } else {
                assert!(path.starts_with("GET /tracks/7001:22 "));
                assert!(payload.is_empty());
                send.send("art").unwrap();
            }
            drop(reader);
            sockets.push(client);
        }
        for mut client in sockets {
            match client.read(&mut [0; 1]) {
                Ok(0) => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::ConnectionReset | std::io::ErrorKind::ConnectionAborted
                    ) => {}
                other => panic!("connection still active: {other:?}"),
            }
        }
    });
    let source = Source::Wheel {
        seeds: vec!["mood:warm".into(), "artist:12".into()],
        title: "Wave".into(),
    };
    let mut t = view_track(7001);
    t.album_id = Some("22".into());
    for _ in 0..3 {
        ctx.load_wave_artwork(&t);
        ctx.load_wave_words(&t, &source);
    }
    let mut addresses = [
        recv.recv_timeout(Duration::from_secs(5)).unwrap(),
        recv.recv_timeout(Duration::from_secs(5)).unwrap(),
    ];
    addresses.sort();
    assert_eq!(addresses, ["art", "words"]);
    ctx.clear_current_track(&app);
    server.join().unwrap();
    let private = Source::SharedWave {
        seeds: vec!["mood:warm".into()],
        id: "45".into(),
        title: "Room".into(),
    };
    ctx.load_wave_words(&t, &private);
    assert!(ctx.st.borrow().wave_words_for.is_none());
}

#[test]
fn rapid_wave_skips_share_one_pending_timer_and_cancel_before_the_next_song() {
    i_slint_backend_testing::init_no_event_loop();
    let mut request = WaveRequest::default();
    let (send, recv) = std::sync::mpsc::channel();
    request.submit(move |task| send.send(task).unwrap());
    let first = recv.recv_timeout(Duration::from_secs(6)).unwrap();
    let (earlier, stale) = std::sync::mpsc::channel();
    for i in 0..20 {
        let old = earlier.clone();
        request.last = Some(Instant::now());
        request.submit(move |_| {
            let _ = old.send(i);
        });
    }
    drop(earlier);
    assert!(first.cancelled());
    let (send, recv) = std::sync::mpsc::channel();
    request.last = Some(Instant::now());
    request.submit(move |task| send.send(task).unwrap());
    assert!(recv.try_recv().is_err());
    view_time(80);
    let last = recv.recv_timeout(Duration::from_secs(6)).unwrap();
    assert!(matches!(
        stale.recv_timeout(Duration::from_secs(2)),
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected)
    ));
    assert!(!last.cancelled());
    request.cancel();
    assert!(last.cancelled());
}
