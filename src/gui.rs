//! Окно на Slint: связывает интерфейс с плеером и данными.

slint::include_modules!();

mod library;
mod playlists;
mod downloads;
mod transfers;
mod history_ui;
mod landing_ui;
mod multivibe;
mod quick_actions;
mod shortcuts;
mod track_rows;
mod card_tiles;
use track_rows::TrackRows;
#[cfg(test)]
mod playback_tests;
#[cfg(any(windows, target_os = "macos"))]
mod wave_visual;

use crate::api::{album_kind_word, personal_wave_seeds, Account, AccountError, Album, Api, Card, Collection, Pin, Playlist, Track, WaveFilters, WheelAction};
use crate::assets::Sprite;
use crate::config::{log, Config, LoginStorage};
use crate::images::{ImageTarget, Images};
use crate::net::{tracks_word, Data, ListData, Net};
use crate::player::{After, Cmd, ListKind, Player, Repeat, Source, Status};
use crate::sys;
use slint::winit_030::{winit, WinitWindowAccessor};
use slint::{Color, ComponentHandle, Image, Model, ModelRc, Rgba8Pixel, SharedPixelBuffer, SharedString, Timer, TimerMode, VecModel};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

fn show_playback_rules(app: &App<'_>, rules: &crate::playback_rules::PlaybackRules) {
    app.set_unique_wave(rules.unique_wave);
    app.set_block_features(rules.block_features);
    app.set_skip_speed(rules.skip_speed);
    app.set_skip_remix(rules.skip_remix);
    app.set_skip_live(rules.skip_live);
    app.set_stop_at_end(rules.stop_at_end);
    let mut artists = rules.blocked.iter().map(|(id, name)| MenuEntry {
        id: id.as_str().into(), text: name.as_str().into(), ..Default::default()
    }).collect::<Vec<_>>();
    artists.sort_by(|a, b| a.text.as_str().cmp(b.text.as_str()));
    app.set_blocked_artists(ModelRc::from(Rc::new(VecModel::from(artists))));
}

impl State {
    fn finish_entity_likes(
        &mut self,
        kind: &'static str,
        values: Option<std::collections::HashSet<String>>,
    ) {
        let changes = self.entity_changes.remove(kind).unwrap_or_default();
        let Some(values) = values else { return };
        match kind {
            "artists" => self.liked_artists = values,
            "albums" => self.liked_albums = values,
            _ => self.liked_playlists = values,
        }
        for (key, liked) in changes {
            self.mark_entity(kind, key, liked);
        }
    }

    fn mark_entity(&mut self, kind: &str, key: String, liked: bool) {
        let set = match kind {
            "artists" => &mut self.liked_artists,
            "albums" => &mut self.liked_albums,
            _ => &mut self.liked_playlists,
        };
        if liked { set.insert(key); } else { set.remove(&key); }
    }
}

fn sync_rows<T: Clone + 'static>(model: &ModelRc<T>, likes: &std::collections::HashSet<String>, item: fn(&mut T) -> &mut TrackItem) {
    for (i, mut row) in model.iter().enumerate() {
        let t = item(&mut row);
        let liked = likes.contains(t.id.as_str());
        if t.liked != liked {
            t.liked = liked;
            model.set_row_data(i, row);
        }
    }
}

struct GridPage {
    title: String,
    cards: Option<Rc<[Card]>>,
}

#[derive(Default)]
struct WaveReadRetry {
    at: Option<Instant>,
    failures: usize,
}

impl WaveReadRetry {
    fn failed(&mut self, error: &str) {
        if error.starts_with("HTTP 4")
            && !error.starts_with("HTTP 408")
            && !error.starts_with("HTTP 429")
        {
            return;
        }
        let delay = [650, 2500, 10000, 30000, 120000, 300000];
        self.at = Some(Instant::now() + Duration::from_millis(delay[self.failures]));
        self.failures = (self.failures + 1).min(delay.len() - 1);
    }

    fn due(&mut self) -> bool {
        self.at.take_if(|at| *at <= Instant::now()).is_some()
    }
}

#[derive(Default)]
struct WaveRequest {
    retry: WaveReadRetry,
    pending: crate::stream::Pending,
    last: Option<Instant>,
    timer: Timer,
}

impl WaveRequest {
    fn cancel(&mut self) {
        self.retry = Default::default();
        self.timer.stop();
        self.pending.cancel();
    }

    fn submit(&mut self, task: impl FnOnce(Arc<crate::stream::Load>) + Send + 'static) {
        self.timer.stop();
        let load = self.pending.begin();
        let run = move || crate::net::background(move || {
            if !load.cancelled() { task(load); }
        });
        let delay = Duration::from_millis(70);
        if self.last.replace(Instant::now()).is_some_and(|last| last.elapsed() < delay) {
            let mut job = Some(run);
            self.timer.start(TimerMode::SingleShot, delay, move || {
                if let Some(start) = job.take() { start(); }
            });
        } else {
            run();
        }
    }
}

#[derive(Default)]
struct ContentPreference {
    confirmed: Option<bool>,
    writing: bool,
    request: crate::stream::Pending,
}

#[derive(Debug, PartialEq, Eq)]
enum PreferenceAction {
    Done,
    SaveLatest,
    Restore(bool),
}

impl ContentPreference {
    fn begin(&mut self, previous: bool) -> Option<Arc<crate::stream::Load>> {
        if self.writing {
            return None;
        }
        self.confirmed.get_or_insert(previous);
        self.writing = true;
        Some(self.request.begin())
    }

    fn finish(&mut self, sent: bool, desired: bool, actual: Option<bool>) -> PreferenceAction {
        self.writing = false;
        if let Some(value) = actual {
            self.confirmed = Some(value);
        }
        let saved = self.confirmed.unwrap_or(!sent);
        if sent != desired && actual != Some(desired) {
            PreferenceAction::SaveLatest
        } else if saved != desired {
            PreferenceAction::Restore(saved)
        } else {
            PreferenceAction::Done
        }
    }
}

#[derive(Default)]
struct AccountReads {
    likes: crate::stream::Pending,
    profile: crate::stream::Pending,
    settings: crate::stream::Pending,
    reduction: ContentPreference,
    wheel: crate::stream::Pending,
    wheel_retry: WaveReadRetry,
    filters: crate::stream::Pending,
}

struct DeviceLogin {
    token: crate::auth::Token,
    received: u64,
}

struct State {
    cfg: Config,
    pending_login: Option<DeviceLogin>,
    account_reads: AccountReads,
    dark: bool,
    uid: String,
    /// Пока пользователь ничего не включил, плеер показывается пустым — как в официальном приложении.
    started: bool,
    wheel: Vec<crate::api::WheelItem>,
    liked_albums: std::collections::HashSet<String>,
    liked_playlists: std::collections::HashSet<String>,
    /// «Смотреть всё»: ключ страницы, её вкладки и выбранная вкладка.
    grid_key: Option<String>,
    tile_request: crate::stream::Pending,
    grids: HashMap<String, GridPage>,
    grid: Vec<(String, Rc<[Card]>)>,
    tiles: Option<Rc<card_tiles::Tiles>>,
    grid_tab: usize,
    net: Option<Net>,
    pins: Vec<Pin>,
    playlists: Vec<Playlist>,
    albums: Vec<Album>,
    coll_shown: Option<Arc<Data>>,
    pl_tab: usize,
    album_tab: usize,
    list_key: Option<String>,
    list_shown: Option<Arc<Data>>,
    history: Vec<(Page, Option<String>)>,
    forward: Vec<(Page, Option<String>)>,
    displayed_track: Option<Track>,
    wave_art_track: Option<String>,
    wave_art_request: WaveRequest,
    wave_words_request: WaveRequest,
    wave_words_for: Option<(String, Vec<String>)>,
    wave_filters: WaveFilters,
    wave_filter_request: u64,
    wave_filters_applying: bool,
    wave_rooms: Vec<crate::api::WaveRoom>,
    wave_room_request: Option<multivibe::RoomJob>,
    toast_timer: Option<Timer>,
    cards: HashMap<String, Rc<card_tiles::Shelf>>,
    search_shown: Option<Arc<Data>>,
    search_suggestions_shown: Option<Arc<Data>>,
    results_key: Option<String>,
    results_shown: Option<Arc<Data>>,
    results: Vec<Track>,
    search_timer: Option<Timer>,
    quick: quick_actions::QuickState,
    chart: Arc<[Track]>,
    artist_key: Option<String>,
    artist_shown: Option<Arc<Data>>,
    artist_tracks: Vec<Track>,
    liked_artists: std::collections::HashSet<String>,
    menu_track: Option<Track>,
    menu_origin: Option<(Page, Option<String>)>,
    /// Только что созданный плейлист: когда откроется, сразу править название.
    rename_key: Option<String>,
    playlist_edits: playlists::PlaylistEdits,
    menu_playlists: Vec<Playlist>,
    lyrics_track: Option<String>,
    lyrics_revision: usize,
    lyrics_loaded: bool,
    lyrics: Vec<(f32, Option<f32>)>,
    lyrics_wheel_timer: Option<Timer>,
    lyrics_mouse_timer: Option<Timer>,
    queue_snapshot: Option<(Arc<[Track]>, Source)>,
    pending_list: Option<(u64, String, Option<String>)>,
    likes_revision: u64,
    library_revision: u64,
    pending_entities: std::collections::HashSet<String>,
    entity_changes: HashMap<&'static str, HashMap<String, bool>>,
    blob_src: Option<SharedPixelBuffer<Rgba8Pixel>>,
    blob_requested: Option<Instant>,
    vibe_key: Option<(bool, &'static str)>,
    blob_key: Option<(bool, &'static str)>,
    /// Анимация пятна: таймер есть, только пока волна играет на экране.
    trailer: Option<(u64, crate::stream::Pending)>,
    transfers: transfers::State,
    library: library::State,
    downloads: downloads::State,
}

struct Ctx {
    ui: slint::Weak<AppWindow>,
    /// Лёгкий режим работы: без анимаций, кэши меньше.
    lite: Cell<bool>,
    player: Player,
    discord: Arc<crate::discord::Discord>,
    images: Images,
    lyric_tick: Timer,
    volume_save: Timer,
    eq_save: Timer,
    updates: UpdatePoll,
    #[cfg(any(windows, target_os = "macos"))]
    wave_visual: Rc<wave_visual::WaveVisual>,
    #[cfg(target_os = "macos")]
    window_occluded: Cell<bool>,
    #[cfg(any(windows, target_os = "macos"))]
    media: RefCell<Option<crate::media::Session>>,
    tracks: Rc<TrackRows>,
    st: RefCell<State>,
}

thread_local! {
    static CTX: RefCell<std::rc::Weak<Ctx>> = const { RefCell::new(std::rc::Weak::new()) };
}

fn with_ctx(f: impl FnOnce(&Rc<Ctx>)) {
    let c = CTX.with(|c| c.borrow().upgrade());
    if let Some(c) = c {
        f(&c);
    }
}

fn rgb(c: [u8; 3]) -> Color {
    Color::from_rgb_u8(c[0], c[1], c[2])
}

fn mmss(secs: f32) -> String {
    let s = secs.max(0.0) as u64;
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn mm_ss(ms: u64) -> String {
    let s = (ms + 500) / 1000;
    format!("{:02}:{:02}", s / 60, s % 60)
}

use crate::net::group_digits;

fn plural<'a>(n: u64, one: &'a str, few: &'a str, many: &'a str) -> &'a str {
    let (m10, m100) = (n % 10, n % 100);
    if m10 == 1 && m100 != 11 {
        one
    } else if (2..=4).contains(&m10) && !(12..=14).contains(&m100) {
        few
    } else {
        many
    }
}

/// «4,5 часа», «4 часа», «45 минут» — как в «Любимых исполнителях».
fn listen_time(secs: u64) -> String {
    if secs < 3600 {
        let m = (secs + 30) / 60;
        return format!("{m} {}", plural(m, "минута", "минуты", "минут"));
    }
    let halves = (secs + 900) / 1800;
    let (h, half) = (halves / 2, halves % 2 == 1);
    if half {
        format!("{h},5 часа")
    } else {
        format!("{h} {}", plural(h, "час", "часа", "часов"))
    }
}

fn date_ru(iso: &str) -> String {
    const MONTHS: [&str; 12] = [
        "января", "февраля", "марта", "апреля", "мая", "июня", "июля", "августа", "сентября", "октября", "ноября", "декабря",
    ];
    let mut it = iso.get(..10).unwrap_or("").split('-').map(|p| p.parse::<u32>().unwrap_or(0));
    let (y, m, d) = (it.next().unwrap_or(0), it.next().unwrap_or(0), it.next().unwrap_or(0));
    if m == 0 || m > 12 {
        return String::new();
    }
    let this_year = 1970 + (crate::config::now_secs() / 31_556_952) as u32;
    if y == this_year {
        format!("{d} {}", MONTHS[m as usize - 1])
    } else {
        format!("{d} {} {y}", MONTHS[m as usize - 1])
    }
}

impl Ctx {
    fn ui(&self) -> AppWindow {
        self.ui.upgrade().expect("окно живо")
    }

    /// Ближайший размер обложки для `css` логических пикселей.
    fn size_for(&self, css: f32) -> u32 {
        // Ровно под экран: картинка 1:1 рисуется без сглаживания, а это вдвое быстрее.
        // Адрес на сервере округляет `api::pic`.
        ((css * self.ui().window().scale_factor()).round() as u32).clamp(1, 1000)
    }

    /// Значок на Linux появляется не сразу, поэтому проверяем через секунду.
    #[cfg(not(target_os = "macos"))]
    fn warn_without_tray(self: &Rc<Self>) {
        Timer::single_shot(Duration::from_secs(1), || {
            with_ctx(|c| {
                if c.ui().global::<App>().get_tray() && !crate::tray::ensure_icon() {
                    c.toast("В системе нет панели с треем, значок не появится");
                }
            });
        });
    }

    fn toast(self: &Rc<Self>, msg: impl Into<String>) {
        let ui = self.ui();
        self.images.dismiss(ImageTarget::Notice);
        ui.global::<App>().set_toast_cover(Image::default());
        ui.global::<App>().set_toast_has_cover(false);
        ui.global::<App>().set_toast(crate::i18n::tr(&msg.into()).into());
        let t = Timer::default();
        let weak = Rc::downgrade(self);
        t.start(TimerMode::SingleShot, Duration::from_secs(4), move || {
            if let Some(ctx) = weak.upgrade() {
                ctx.images.dismiss(ImageTarget::Notice);
                let ui = ctx.ui();
                let app = ui.global::<App>();
                app.set_toast(SharedString::new());
                app.set_toast_has_cover(false);
                app.set_toast_cover(Image::default());
            }
        });
        self.st.borrow_mut().toast_timer = Some(t);
    }

    fn sync_player(self: &Rc<Self>) {
        let s = self.player.state();
        let ui = self.ui();
        let app = ui.global::<App>();
        if !s.uid.is_empty() && s.uid != self.st.borrow().uid { return; }
        self.discard_obsolete_list();
        #[cfg(any(windows, target_os = "macos"))]
        if let Some(media) = self.media.borrow_mut().as_mut() {
            #[cfg(target_os = "macos")]
            media.sync(&s, &self.images);
            #[cfg(windows)]
            media.sync(&s);
        }

        if app.get_page() == Page::Settings {
            app.set_discord_status(self.discord.status().into());
            let mut status = crate::crossfade::models::status();
            if !s.mix_transition.is_empty() && crate::crossfade::models::ready() { status = s.mix_transition.clone(); }
            app.set_automix_status(status.into());
        }
        if s.status == Status::Ready && !app.get_logged_out() && self.st.borrow().net.is_none() && self.st.borrow().uid == s.uid {
            self.on_ready(&s.uid);
        }

        if self.st.borrow().library_revision != s.library_revision {
            self.st.borrow_mut().library_revision = s.library_revision;
            let st = self.st.borrow();
            if let Some(net) = st.net.as_ref() {
                let viewing = app.get_page() == Page::List && st.list_key.as_deref() == Some("likes");
                let pending = st.pending_list.as_ref().is_some_and(|(_, key, _)| key == "likes");
                if viewing || pending { net.refresh("likes"); } else { net.invalidate_idle("likes"); }
                net.refresh("collection");
            }
        }
        if self.st.borrow().likes_revision != s.likes_revision {
            self.st.borrow_mut().likes_revision = s.likes_revision;
            self.sync_likes(&app);
        }
        if let Some((track, liked)) = self.player.take_like_notice() { self.like_notice(&track, liked); }
        if crate::config::write_failed(){self.toast("Не удалось сохранить изменения. Проверьте доступ к диску");}
        if let Some(message) = self.player.take_error() { self.toast(message); }
        let (started, volume) = {
            let st = self.st.borrow();
            (st.started, st.cfg.volume)
        };
        if let Some(index) = crate::player::SPEEDS.iter().position(|&speed| speed == s.speed) {
            if app.get_speed_index() != index as i32 {
                show_speed(&app, index, s.speed);
            }
        }
        app.set_local_track(s.track.as_ref().is_some_and(|t|t.local.is_some()));
        app.set_has_track(started && s.track.is_some());
        app.set_playing(s.playing);
        app.set_loading(s.loading);
        let visible = self.window_visible(&ui);
        if visible { self.refresh_saved_tracks(&app); }
        if visible && started && s.playing && !s.loading && s.status == Status::Ready
            && self.st.borrow().cfg.star_prompt_due(crate::config::now_secs())
            && ui.get_can_show_star_prompt()
            && ui.window().with_winit_window(|window| window.has_focus()).unwrap_or(false)
        {
            let mut st = self.st.borrow_mut();
            st.cfg.mark_star_prompt_shown();
            st.cfg.save();
            drop(st);
            app.set_star_prompt(true);
            let weak = ui.as_weak();
            slint::Timer::single_shot(Duration::from_secs(30), move || {
                if let Some(ui) = weak.upgrade() {
                    ui.global::<App>().set_star_prompt(false);
                }
            });
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            app.set_smooth_progress(
                started && s.playing && !s.loading && visible
                    && s.duration == app.get_duration()
                    && s.track.as_ref().is_some_and(|track| track.id == app.get_track_id().as_str())
                    && (0.0..=0.5).contains(&(s.position - app.get_position())),
            );
        }
        app.set_position(s.position);
        app.set_duration(s.duration);
        app.set_volume(volume);
        app.set_shuffle(s.shuffle);
        app.set_repeat(match s.repeat {
            Repeat::Off => 0,
            Repeat::All => 1,
            Repeat::One => 2,
        });
        app.set_is_wave(s.source.station().is_some());
        // Обычная «Моя волна» подписана просто; всё остальное — «челка» со сбросом.
        let (source_title, context) = match &s.source {
            Source::Wave => ("Моя волна".to_string(), false),
            Source::Seed { header, title, .. } if title.is_empty() => (header.clone(), true),
            Source::Seed { header, title, .. } if header == "Моя волна" => (title.clone(), true),
            Source::Seed { header, title, .. } => (format!("{header} «{title}»"), true),
            Source::Wheel { title, .. } => (title.clone(), !s.source.personal_wave()),
            Source::SharedWave { title, .. } => (title.clone(), true),
            Source::List { title, .. } => (title.clone(), true),
        };
        app.set_source_title(source_title.into());
        app.set_wave_context(context);

        app.set_can_prev(s.track.is_some());
        let playing_now = started && s.playing;
        let track_color = s.track.as_ref().and_then(|t| t.color);
        let wave_visible = visible && app.get_page() == Page::Wave && !app.get_mini()
            && !app.get_logged_out() && !app.get_fullscreen();
        if wave_visible && self.st.borrow_mut().account_reads.wheel_retry.due() {
            self.load_wheel();
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            let animate = wave_visible && app.get_motion() && sys::animations_enabled();
            self.wave_visual.show(&ui, animate, playing_now, track_color.filter(|_| playing_now), s.volume);
        }
        if wave_visible && !app.get_wave_fact_open() {
            self.sync_vibe(playing_now, track_color);
        }

        if self.st.borrow().trailer.as_ref().is_some_and(|(id, _)| !self.player.selected(*id)) {
            self.st.borrow_mut().trailer = None;
        }
        if visible && app.get_fullscreen() && app.get_fs_mode() == 1 {
            self.sync_queue(&s);
        } else if self.st.borrow_mut().queue_snapshot.take().is_some() {
            let previous = app.get_queue();
            app.set_queue(ModelRc::default());
            self.images.release_models(&[previous.as_any()]);
        }
        self.sync_lyrics(&s, false);
        if !app.get_fullscreen() { self.images.dismiss(ImageTarget::Fullscreen); }
        if !app.get_cover_open() {
            self.images.dismiss(ImageTarget::Preview);
            if app.get_cover_view().size().width > 0 { app.set_cover_view(Image::default()); }
        }
        if !app.get_fullscreen() && app.get_cover_big().size().width > 0 {
            app.set_cover_big(Image::default());
            self.images.trim();
        }
        self.sync_lyric_timer(visible && s.playing && !app.get_mini() && app.get_fullscreen()
            && app.get_fs_mode() == 2 && !self.st.borrow().lyrics.is_empty());
        let Some(t) = s.track.filter(|_| started) else {
            if !app.get_track_id().is_empty() || self.st.borrow().displayed_track.is_some() {
                self.clear_current_track(&app);
            }
            return;
        };
        let changed = self.st.borrow().displayed_track.as_ref() != Some(&t);
        if changed {
            self.clear_wave_details(&app);
        }
        if t.local.is_none() && wave_visible {
            if cfg!(target_os = "macos") || (cfg!(windows) && app.get_motion()) {
                self.load_wave_artwork(&t);
            }
            if cfg!(any(target_os = "macos",windows)) { self.load_wave_words(&t, &s.source); }
        }
        app.set_liked(self.player.is_liked(&t.id));
        if app.get_track_id().as_str() != t.id {
            app.set_track_id(t.id.clone().into());
        }
        if changed {
            app.set_title(t.title.clone().into());
            app.set_artists(t.artists.clone().into());
            let names: Vec<SharedString> = t.artist_list.iter().map(|a| SharedString::from(a.name.as_str())).collect();
            app.set_artist_list(ModelRc::from(Rc::new(VecModel::from(names))));
            let longest = t.artists.split_whitespace().max_by_key(|w| w.chars().count()).unwrap_or("");
            app.set_artists_longest(longest.into());
            app.set_track_version(t.version.clone().into());
            app.set_track_explicit(t.explicit);
            app.set_has_lyrics(t.local.is_none() && crate::anticensor::has_lyrics(&t));
            if let Some(c) = t.color {
                app.set_tint(player_tint(c));
                app.set_accent(rgb(c));
            } else {
                app.set_tint(Color::from_rgb_u8(20, 20, 20));
                app.set_accent(Color::from_rgb_u8(255, 255, 0));
            }
            self.set_player_artwork(Some(&t));
        }
        match app.get_page() {
            Page::List => self.show_list_current(&s.source, Some(&t)),
            Page::Artist => self.show_artist_current(&s.source, Some(&t)),
            _ => {}
        }
        if changed { self.st.borrow_mut().displayed_track = Some(t); }
    }

    fn clear_wave_details(&self, app: &App) {
        {
            let mut st = self.st.borrow_mut();
            st.wave_art_request.cancel();
            st.wave_words_request.cancel();
            st.wave_art_track = None;
            st.wave_words_for = None;
        }
        self.images.dismiss(ImageTarget::WaveCover);
        self.images.dismiss(ImageTarget::WaveArtist);
        app.set_wave_artwork(Image::default());
        app.set_wave_artwork_is_artist(false);
        app.set_wave_message(WaveMessage::default());
    }

    fn clear_current_track(&self, app: &App) {
        self.clear_wave_details(app);
        self.st.borrow_mut().displayed_track = None;
        self.images.dismiss(ImageTarget::Player);
        self.images.dismiss(ImageTarget::Fullscreen);
        app.set_list_current(-1);
        app.set_ar_current(-1);
        app.set_track_id(SharedString::new());
        app.set_title(SharedString::new());
        app.set_artists(SharedString::new());
        app.set_artist_list(ModelRc::default());
        app.set_artists_longest(SharedString::new());
        app.set_track_version(SharedString::new());
        app.set_track_explicit(false);
        app.set_has_lyrics(false);
        app.set_liked(false);
        app.set_cover(Image::default());
        app.set_cover_big(Image::default());
    }

    fn window_visible(&self, ui: &AppWindow) -> bool {
        let window = ui.window();
        #[cfg(target_os = "macos")]
        if self.window_occluded.get() {
            return false;
        }
        #[cfg(windows)]
        return !window.is_minimized() && (!sys::created(window) || sys::is_shown(window));
        #[cfg(target_os = "linux")]
        return !window.is_minimized() && sys::is_shown(window);
        #[cfg(target_os = "macos")]
        return !window.is_minimized()
            && window.with_winit_window(|native| native.is_visible()).flatten().unwrap_or(true);
    }

    fn sync_lyric_timer(self: &Rc<Self>, enabled: bool) {
        if !enabled {
            self.lyric_tick.stop();
        } else if !self.lyric_tick.running() {
            let weak = Rc::downgrade(self);
            self.lyric_tick.start(TimerMode::Repeated, Duration::from_millis(50), move || {
                if let Some(ctx) = weak.upgrade() {
                    let ui = ctx.ui();
                    let app = ui.global::<App>();
                    if app.get_fullscreen() && !app.get_mini() && app.get_fs_mode() == 2 && app.get_playing() && ctx.window_visible(&ui) {
                        if let Some(position) = ctx.player.lyric_position(app.get_track_id().as_str()) {
                            ctx.update_lyric_current(position);
                        }
                    } else {
                        ctx.lyric_tick.stop();
                    }
                }
            });
        }
    }

    fn load_wave_artwork(self: &Rc<Self>, track: &Track) {
        let key = track.full_id();
        let (net, retry) = {
            let mut st = self.st.borrow_mut();
            let retry = st.wave_art_track.as_ref() == Some(&key);
            if retry {
                if !st.wave_art_request.retry.due() {
                    return;
                }
            } else {
                st.wave_art_request.cancel();
                st.wave_art_track = Some(key.clone());
            }
            (st.net.clone(), retry)
        };
        if !retry {
            let ui = self.ui();
            let app = ui.global::<App>();
            app.set_wave_artwork(Image::default());
            app.set_wave_artwork_is_artist(false);
            self.images.dismiss(ImageTarget::WaveArtist);
            self.images.dismiss(ImageTarget::WaveCover);
            let album_px = self.size_for(300.0);
            if let Some(url) = track.cover_url(album_px) {
                self.set_wave_image(key.clone(), &url, album_px, false);
            }
        }
        if let Some(url) = &track.wave_cutout {
            self.set_wave_image(key, url, self.size_for(480.0), true);
        } else if let Some(net) = net {
            let track = track.clone();
            self.st.borrow_mut().wave_art_request.submit(move |load| {
                let result = net.api.wave_cutout(&track, &load);
                if load.cancelled() || matches!(result, Ok(None)) {
                    return;
                }
                let _ = slint::invoke_from_event_loop(move || {
                    with_ctx(|ctx| {
                        if load.cancelled()
                            || !ctx.current_session(&net)
                            || ctx.st.borrow().wave_art_track.as_ref() != Some(&key)
                        {
                            return;
                        }
                        match result {
                            Ok(Some(url)) => {
                                ctx.set_wave_image(key, &url, ctx.size_for(480.0), true)
                            }
                            Err(error) => ctx.st.borrow_mut().wave_art_request.retry.failed(&error),
                            Ok(None) => {}
                        }
                    })
                });
            });
        }
    }

    fn set_wave_image(self: &Rc<Self>, key: String, url: &str, px: u32, is_artist: bool) {
        let weak = Rc::downgrade(self);
        let target = if is_artist { ImageTarget::WaveArtist } else { ImageTarget::WaveCover };
        self.images.replace(target, url, px, move |image| {
            let Some(ctx) = weak.upgrade() else { return };
            if ctx.st.borrow().wave_art_track.as_ref() != Some(&key) {
                return;
            }
            let ui = ctx.ui();
            let app = ui.global::<App>();
            if is_artist || !app.get_wave_artwork_is_artist() {
                app.set_wave_artwork(if is_artist { fade_bottom(image) } else { image.clone() });
                app.set_wave_artwork_is_artist(is_artist);
            }
        });
    }

    fn load_wave_words(&self, track: &Track, source: &Source) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(station) = source.station().filter(|_| !source.private_wave()) else {
            let mut st = self.st.borrow_mut();
            if st.wave_words_for.take().is_some() {
                st.wave_words_request.cancel();
                drop(st);
                app.set_wave_message(WaveMessage::default());
            }
            return;
        };
        let mut st = self.st.borrow_mut();
        let retry = st.wave_words_for.as_ref().is_some_and(|(id, seeds)| {
            *id == track.id && source.explicit_seeds().map_or_else(
                || seeds.len() == 1 && seeds[0] == station,
                |active| active == seeds.as_slice()
            )
        });
        if retry {
            if !st.wave_words_request.retry.due() {
                return;
            }
        } else {
            st.wave_words_request.cancel();
        }
        let Some(net) = st.net.clone() else { return };
        let seeds = source.explicit_seeds().map_or_else(|| vec![station.to_owned()], <[String]>::to_vec);
        let request = (track.id.clone(), seeds);
        st.wave_words_for = Some(request.clone());
        drop(st);
        app.set_wave_message(WaveMessage::default());
        self.st.borrow_mut().wave_words_request.submit(move |load| {
            match net.api.wave_words(&request.0, &request.1, &load) {
                Ok(Some(card)) => {
                    let (title, target) = card.action.unwrap_or_default();
                    let _ = slint::invoke_from_event_loop(move || with_ctx(|ctx| {
                        if !load.cancelled() && ctx.current_session(&net) && ctx.st.borrow().wave_words_for.as_ref() == Some(&request) {
                            ctx.ui().global::<App>().set_wave_message(WaveMessage {
                                text: card.text.into(),
                                action_title: title.into(),
                                action_target: target.into(),
                                fact: card.fact,
                            });
                        }
                    }));
                }
                Ok(None) => {}
                Err(_) if load.cancelled() => {}
                Err(e) => {
                    let _ = slint::invoke_from_event_loop(move || {
                        with_ctx(|ctx| {
                            if !load.cancelled()
                                && ctx.current_session(&net)
                                && ctx.st.borrow().wave_words_for.as_ref() == Some(&request)
                            {
                                ctx.st.borrow_mut().wave_words_request.retry.failed(&e);
                                log(format!("Карточка «Моей волны»: {e}"));
                            }
                        })
                    });
                }
            }
        });
    }

    fn current_session(&self, net: &Net) -> bool {
        self.st.borrow().net.as_ref().is_some_and(|active| active.same_session(net))
    }

    fn on_ready(self: &Rc<Self>, uid: &str) {
        let token = self.st.borrow().cfg.token.clone().unwrap_or_default();
        let notify = notifier();
        let net = Net::new(Api::new(&token), uid.to_string(), notify);
        self.load_account(net);
    }

    fn load_account(self: &Rc<Self>, net: Net) {
        {
            let mut st = self.st.borrow_mut();
            st.net = Some(net.clone());
            st.uid = net.uid.clone();
        }
        let page = self.ui().global::<App>().get_page();
        match page {
            Page::Artists => self.refresh_my_artists(),
            Page::Grid => self.refresh_grid(),
            Page::Wave | Page::Settings => {}
            _ => self.refresh(),
        }

        let (likes, profile, prefs) = {
            let mut st = self.st.borrow_mut();
            st.entity_changes = ["artists", "albums", "playlists"]
                .into_iter()
                .map(|kind| (kind, HashMap::new()))
                .collect();
            let reads = &mut st.account_reads;
            reads.wheel_retry = Default::default();
            (
                reads.likes.begin(),
                reads.profile.begin(),
                reads.settings.begin(),
            )
        };
        let library = net.clone();
        crate::net::background(move || {
            let _ = library
                .api
                .entity_likes(&library.uid, &likes, |kind, values| {
                    let library = library.clone();
                    let values = values.ok().map(|items| items.into_iter().collect());
                    let _ = slint::invoke_from_event_loop(move || {
                        with_ctx(|c| {
                            if !c.current_session(&library) {
                                return;
                            }
                            c.st.borrow_mut().finish_entity_likes(kind, values);
                            c.sync_entity_likes();
                        })
                    });
                });
        });
        self.load_wheel();
        self.reload_pins();
        let weak = self.ui.clone();
        let profile_net = net.clone();
        crate::net::background(move || {
            let about = profile_net.api.about(&profile);
            if profile.cancelled() {
                return;
            }
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    let Some(ui) = weak.upgrade() else { return };
                    let app = ui.global::<App>();
                    if !c.current_session(&profile_net) {
                        return;
                    }
                    match about {
                        Ok((name, avatar)) => {
                            app.set_login(name.into());
                            if let Some(url) = avatar {
                                let w = weak.clone();
                                let ctx = Rc::downgrade(c);
                                c.images.get(&url, 100, move |img| {
                                    if let Some(ui) = w.upgrade().filter(|_| {
                                        ctx.upgrade()
                                            .is_some_and(|c| c.current_session(&profile_net))
                                    }) {
                                        ui.global::<App>().set_avatar(img.clone());
                                    }
                                });
                            }
                        }
                        Err(e) => log(format!("профиль: {e}")),
                    }
                });
            });
        });
        crate::net::background(move || {
            let settings = net.api.account_settings(&prefs).ok();
            if prefs.cancelled() {
                return;
            }
            let less_ai = settings
                .as_ref()
                .and_then(|v| v.get("aiContentReductionEnabled"))
                .and_then(|v| v.as_bool());
            let collection_hue = settings
                .as_ref()
                .and_then(|v| v.get("userCollectionHue"))
                .and_then(|v| v.as_f64());
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    if !c.current_session(&net) {
                        return;
                    }
                    let ui = c.ui();
                    let app = ui.global::<App>();
                    if let Some(on) = less_ai
                        .filter(|_| c.st.borrow().account_reads.reduction.confirmed.is_none())
                    {
                        Self::show_reduction(&app, on);
                    }
                    if app.get_macos() && !app.get_logged_out() && c.st.borrow().uid == net.uid {
                        let color = collection_hue
                            .filter(|&hue| hue != 0.0)
                            .map(|hue| from_hsl((hue + 280.0).rem_euclid(360.0) as f32, 80.0, 46.0))
                            .unwrap_or_default();
                        app.set_collection_color(color);
                    }
                })
            });
        });
        let s = self.player.state();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_plus(s.has_plus);
        if app.get_login().is_empty() {
            app.set_login(s.login.into());
        }
    }

    fn set_pins(self: &Rc<Self>, pins: Vec<Pin>) {
        let items: Vec<PinItem> = pins
            .iter()
            .map(|p| PinItem { title: p.title.clone().into(), subtitle: p.subtitle.clone().into(), cover: Image::default(), round: p.round })
            .collect();
        let model = Rc::new(VecModel::from(items));
        let ui = self.ui();
        let app = ui.global::<App>();
        let previous = app.get_pins();
        app.set_pins(ModelRc::from(model.clone()));
        let size = self.size_for(40.0);
        for (i, p) in pins.iter().enumerate() {
            if let Some(uri) = &p.cover {
                let weak = Rc::downgrade(&model);
                self.images.for_model(&model, &crate::api::pic(uri, size), size, move |img| {
                    let Some(m) = weak.upgrade() else { return };
                    if let Some(mut row) = m.row_data(i) {
                        row.cover = img.clone();
                        m.set_row_data(i, row);
                    }
                });
            }
        }
        self.images.release_models(&[previous.as_any()]);
        self.st.borrow_mut().pins = pins;
        self.st.borrow_mut().playlist_edits.pin_revision += 1;
        self.sync_pin_buttons();
    }

    fn navigate(self: &Rc<Self>, page: Page, key: Option<String>, remember: bool) {
        let ui = self.ui();
        let app = ui.global::<App>();
        {
            let mut st = self.st.borrow_mut();
            st.tile_request.cancel();
            st.playlist_edits.navigation += 1;
            st.menu_origin = None;
            st.menu_track = None;
            st.menu_playlists.clear();
        }
        app.set_menu_open(false);
        app.set_submenu_open(-1);
        app.set_menu_playlists(ModelRc::default());
        let from = app.get_page();
        let key = key.or_else(|| (page == Page::Search).then(|| app.get_search_text().to_string()));
        if let Some(net) = self.st.borrow().net.clone() {
            if !matches!(page, Page::Collection | Page::Artists) {
                net.leave_collection();
            }
            if let Some(k) = key.as_deref().filter(|_| matches!(page, Page::List | Page::Artist)) { net.retry_failed(k); }
            match page {
                Page::Collection => net.retry_failed("collection"),
                Page::Search => net.retry_failed("search-landing"),
                Page::Trends => net.retry_failed("skeleton:main"),
                Page::Chart => net.retry_failed(landing_ui::CHART),
                _ => {}
            }
        }
        if remember {
            let cur = self.here();
            let mut st = self.st.borrow_mut();
            if st.history.last() != Some(&cur) && (cur.0 != page || cur.1 != key) {
                st.history.push(cur);
                if st.history.len() > 100 {
                    st.history.remove(0);
                }
            }
            st.forward.clear();
            let State { grids, history, .. } = &mut *st;
            grids.retain(|name, _| {
                (page == Page::Grid && key.as_ref() == Some(name))
                    || history.iter().any(|(page, key)| *page == Page::Grid && key.as_ref() == Some(name))
            });
        }
        if from != page {
            self.images.cancel_pending();
        }
        app.set_page(page);
        if page != Page::Wave {
            self.close_wave_filters();
        }
        app.set_hint_open(false);
        app.set_cover_open(false);
        if from != page {
            self.release_page(from);
        }
        app.set_can_back(!self.st.borrow().history.is_empty());
        app.set_can_forward(!self.st.borrow().forward.is_empty());
        ui.global::<Theme>().set_dark(page == Page::Wave || self.st.borrow().dark);
        match page {
            Page::List => {
                if let Some(k) = key {
                    let same = self.st.borrow().list_key.as_deref() == Some(k.as_str());
                    if !same {
                        self.images.cancel_pending();
                        let mut st = self.st.borrow_mut();
                        st.list_key = Some(k);
                        st.list_shown = None;
                        st.cards.remove("familiar-albums");
                        drop(st);
                        self.tracks.clear();
                        app.set_list_current(-1);
                        app.set_familiar_albums(ModelRc::default());
                        app.set_list_filter(SharedString::new());
                        app.set_list_edit(0);
                        app.set_list_desc_raw(SharedString::new());
                        app.set_list_title(SharedString::new());
                        app.set_list_desc(SharedString::new());
                        app.set_list_meta(SharedString::new());
                        app.set_list_cover(Image::default());
                    }
                }
                self.refresh_list();
            }
            Page::Collection => self.refresh_collection(),
            Page::Downloads => self.refresh_downloads(),
            Page::Settings => app.set_catalog_count(crate::anticensor::count() as i32),
            Page::Search => {
                if let Some(text) = key { app.set_search_text(text.into()); }
                self.search(&app.get_search_text(), false);
            }
            Page::Artist => {
                if let Some(k) = key {
                    if self.st.borrow().artist_key.as_deref() != Some(k.as_str()) {
                        self.images.cancel_pending();
                        let mut st = self.st.borrow_mut();
                        st.artist_key = Some(k);
                        st.artist_shown = None;
                        st.artist_tracks.clear();
                        st.cards.retain(|name, _| !name.starts_with("ar-"));
                        drop(st);
                        Self::clear_artist_view(&app);
                    }
                }
                self.refresh_artist();
            }
            Page::Artists => self.refresh_my_artists(),
            Page::Trends | Page::Concerts | Page::Nonmusic => self.refresh_landing(),
            Page::Chart => self.refresh_chart(),
            Page::History => self.enter_history(),
            Page::Grid => {
                if let Some(k) = key {
                    self.st.borrow_mut().grid_key = Some(k);
                }
                self.refresh_grid();
            }
            _ => {}
        }
        self.retain_details();
    }

    /// «Смотреть всё»: всё содержимое блока, у коллекции — с вкладками.
    fn refresh_grid(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(key) = self.st.borrow().grid_key.clone() else { return };
        let (title, preview) = self.st.borrow().grids.get(&key)
            .map(|page| (page.title.clone(), page.cards.clone())).unwrap_or_default();
        app.set_grid_title(title.into());
        app.set_grid_tabs(ModelRc::default());
        app.set_grid_cards(ModelRc::default());
        app.set_grid_create(false);
        {
            let mut st = self.st.borrow_mut();
            st.grid.clear();
            st.tiles = None;
            st.grid_tab = 0;
        }
        if let Some(cards) = preview {
            self.st.borrow_mut().grid.push((String::new(), cards));
            self.show_grid_tab();
            return;
        }
        let Some(net) = self.st.borrow().net.clone() else { return };
        let load = self.st.borrow_mut().tile_request.begin();
        crate::net::background(move || {
            let (block, arg) = key.split_once(':').unwrap_or((key.as_str(), ""));
            let one = |r: Result<Vec<Card>, String>| r.map(|c| vec![(String::new(), c)]);
            let res = match block {
                "playlists" => net.api.collection_tabs("playlists-liked-and-playlists-created", &load),
                "albums" => net.api.collection_tabs("albums-liked-and-albums-presaved", &load),
                "ar-studio" => one(net.api.artist_albums(arg, "direct-albums", "year", &load)),
                "ar-albums" => one(net.api.artist_albums(arg, "direct-albums", "rating", &load)),
                "ar-compilations" => one(net.api.artist_albums(arg, "also-albums", "rating", &load)),
                "ar-similar" => one(net.api.similar_artists(arg, &load)),
                _ => return,
            };
            if load.cancelled() { return; }
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    if load.cancelled() || !c.current_session(&net) || c.ui().global::<App>().get_page() != Page::Grid || c.st.borrow().grid_key.as_deref() != Some(key.as_str()) {
                        return;
                    }
                    match res {
                        Ok(tabs) => {
                            c.st.borrow_mut().grid = tabs.into_iter().map(|(name, items)| (name, items.into())).collect();
                            c.show_grid_tab();
                        }
                        Err(e) => c.toast(format!("Не удалось загрузить: {e}")),
                    }
                })
            });
        });
    }

    fn show_grid_tab(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (names, cards, tab, playlists) = {
            let st = self.st.borrow();
            let tab = st.grid_tab.min(st.grid.len().saturating_sub(1));
            // Счётчик — только у выбранной вкладки: «Альбомы • 54».
            let names: Vec<SharedString> = st
                .grid
                .iter()
                .enumerate()
                .map(|(i, (t, items))| if i == tab { format!("{t} • {}", items.len()) } else { t.clone() }.into())
                .collect();
            let cards = st.grid.get(tab).map(|t| t.1.clone()).unwrap_or_default();
            (names, cards, tab, st.grid_key.as_deref() == Some("playlists"))
        };
        app.set_grid_tabs(ModelRc::from(Rc::new(VecModel::from(names))));
        app.set_grid_tab(tab as i32);
        app.set_grid_create(playlists && tab == 0);
        self.set_tiles("grid", cards);
    }

    /// «Исполнители»: топ месяца из коллекции и понравившиеся — отдельным запросом.
    fn refresh_my_artists(self: &Rc<Self>) {
        self.show_my_top();
        let Some(net) = self.st.borrow().net.clone() else { return };
        let load = self.st.borrow_mut().tile_request.begin();
        crate::net::background(move || {
            let cards = net.api.liked_artists(&net.uid, &load).map(|list| {
                list.into_iter().map(|artist| Card {
                    title: artist.name,
                    subtitle: String::new(),
                    year: String::new(),
                    likes: None,
                    covers: artist.cover.into_iter().collect(),
                    round: true,
                    explicit: false,
                    target: format!("artist:{}", artist.id),
                }).collect::<Vec<_>>()
            });
            if load.cancelled() { return; }
            let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
                if load.cancelled() || !c.current_session(&net) || c.ui().global::<App>().get_page() != Page::Artists {
                    return;
                }
                match cards {
                    Ok(list) => c.set_tiles("my-artists", list.into()),
                    Err(e) => c.toast(format!("Не удалось загрузить исполнителей: {e}")),
                }
            }));
        });
    }

    fn show_my_top(self: &Rc<Self>) {
        let Some(net) = self.st.borrow().net.clone() else {
            return;
        };
        let Some(Ok(data)) = net.get("collection") else {
            return;
        };
        if self
            .st
            .borrow()
            .coll_shown
            .as_ref()
            .is_some_and(|shown| Arc::ptr_eq(shown, &data))
        {
            return;
        }
        if let Data::Collection(c) = &*data {
            self.st.borrow_mut().coll_shown = Some(data.clone());
            self.set_top_artists(c);
        }
    }

    fn refresh(self: &Rc<Self>) {
        self.resolve_list();
        self.refresh_quick();
        let said = self.st.borrow().net.as_ref().and_then(|n| n.toast.lock().unwrap().take());
        if let Some((msg, _)) = said {
            self.toast(msg);
        }
        match self.ui().global::<App>().get_page() {
            Page::List => self.refresh_list(),
            Page::Collection => self.refresh_collection(),
            Page::Search => {
                self.refresh_search();
                self.refresh_results();
            }
            Page::Artist => self.refresh_artist(),
            Page::Artists => self.show_my_top(),
            Page::Trends | Page::Concerts | Page::Nonmusic => self.refresh_landing(),
            Page::Chart => self.refresh_chart(),
            Page::History => self.refresh_history(),
            _ => {}
        }
        if self.ui().global::<App>().get_menu_open() {
            self.load_menu_playlists();
        }
    }

    fn refresh_collection(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let Some(net) = self.st.borrow().net.clone() else { return };
        match net.get("collection") {
            None => app.set_coll_loading(true),
            Some(Err(e)) => {
                app.set_coll_loading(false);
                self.toast(format!("Не удалось загрузить коллекцию: {e}"));
            }
            Some(Ok(data)) => {
                app.set_coll_loading(false);
                if self.st.borrow().coll_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                self.st.borrow_mut().coll_shown = Some(data.clone());
                if let Data::Collection(c) = &*data {
                    self.show_collection(c);
                }
            }
        }
    }

    fn collection(&self) -> Option<Arc<Data>> {
        if let Some(d) = self.st.borrow().coll_shown.clone() {
            return Some(d);
        }
        let net = self.st.borrow().net.clone()?;
        net.get("collection")?.ok()
    }

    fn load_cover<T: Clone + 'static>(&self, model: &Rc<VecModel<T>>, i: usize, uri: Option<&str>, css: f32, set: fn(&mut T, Image)) {
        let Some(uri) = uri else { return };
        let size = self.size_for(css);
        let weak = Rc::downgrade(model);
        self.images.for_model(model, &crate::api::pic(uri, size), size, move |img| {
            let Some(m) = weak.upgrade() else { return };
            if let Some(mut row) = m.row_data(i) {
                set(&mut row, img.clone());
                m.set_row_data(i, row);
            }
        });
    }

    fn show_collection(self: &Rc<Self>, c: &Collection) {
        let ui = self.ui();
        let app = ui.global::<App>();
        self.images.cancel_pending();
        app.set_likes_cover(Image::default());
        app.set_likes_subtitle(tracks_word(c.likes_count).into());
        if let Some(uri) = &c.likes_cover {
            let size = self.size_for(58.0);
            let w = self.ui.clone();
            self.images.get_cancellable(&crate::api::pic(uri, size), size, move |img| {
                if let Some(ui) = w.upgrade() {
                    ui.global::<App>().set_likes_cover(img.clone());
                }
            });
        }

        let preview = Rc::new(VecModel::from(c.likes_preview.iter().map(|t| self.track_item(t)).collect::<Vec<_>>()));
        app.set_likes_preview(ModelRc::from(preview.clone()));
        for (i, t) in c.likes_preview.iter().enumerate() {
            self.load_cover(&preview, i, t.cover.as_deref(), 40.0, |r, img| r.cover = img);
        }

        self.set_top_artists(c);

        let names = |tabs: Vec<SharedString>| ModelRc::from(Rc::new(VecModel::from(tabs)));
        app.set_playlist_tabs(names(c.playlist_tabs.iter().map(|t| SharedString::from(t.0.as_str())).collect()));
        app.set_album_tabs(names(c.album_tabs.iter().map(|t| SharedString::from(t.0.as_str())).collect()));
        self.show_playlist_tab();
        self.show_album_tab();
    }

    fn set_top_artists(self: &Rc<Self>, c: &crate::api::Collection) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let top = Rc::new(VecModel::from(
            c.top_artists
                .iter()
                .map(|a| TopArtistItem {
                    name: a.artist.name.clone().into(),
                    cover: Image::default(),
                    rank: a.position.to_string().into(),
                    trend: match (a.position, a.progress.as_str()) {
                        (1, _) => 0,
                        (_, "up") => 2,
                        (_, "down") => 3,
                        (_, "new") => 4,
                        _ => 1,
                    },
                    time: listen_time(a.seconds).into(),
                })
                .collect::<Vec<_>>(),
        ));
        self.images
            .release_models(&[app.get_top_artists().as_any()]);
        app.set_top_artists(ModelRc::from(top.clone()));
        for (i, a) in c.top_artists.iter().enumerate() {
            self.load_cover(&top, i, a.artist.cover.as_deref(), 191.0, |r, img| r.cover = img);
        }
    }

    fn show_playlist_tab(self: &Rc<Self>) {
        let Some(data) = self.collection() else { return };
        let Data::Collection(c) = &*data else { return };
        let tab = self.st.borrow().pl_tab.min(c.playlist_tabs.len().saturating_sub(1));
        let pls = c.playlist_tabs.get(tab).map(|t| t.1.clone()).unwrap_or_default();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_playlist_tab(tab as i32);
        let model = Rc::new(VecModel::from(
            pls.iter()
                .map(|p| CardItem { title: p.title.clone().into(), ..Default::default() })
                .collect::<Vec<_>>(),
        ));
        self.images.release_models(&[app.get_playlists().as_any()]);
        app.set_playlists(ModelRc::from(model.clone()));
        for (i, p) in pls.iter().enumerate() {
            self.load_cover(&model, i, p.covers.first().map(|s| s.as_str()), 186.0, |r, img| r.cover = img);
        }
        self.st.borrow_mut().playlists = pls;
    }

    fn show_album_tab(self: &Rc<Self>) {
        let Some(data) = self.collection() else { return };
        let Data::Collection(c) = &*data else { return };
        let tab = self.st.borrow().album_tab.min(c.album_tabs.len().saturating_sub(1));
        let albums = c.album_tabs.get(tab).map(|t| t.1.clone()).unwrap_or_default();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_album_tab(tab as i32);
        let model = Rc::new(VecModel::from(
            albums
                .iter()
                .map(|a| CardItem { title: a.title.clone().into(), subtitle: a.artists.clone().into(), ..Default::default() })
                .collect::<Vec<_>>(),
        ));
        self.images.release_models(&[app.get_albums().as_any()]);
        app.set_albums(ModelRc::from(model.clone()));
        for (i, a) in albums.iter().enumerate() {
            self.load_cover(&model, i, a.cover.as_deref(), 186.0, |r, img| r.cover = img);
        }
        self.st.borrow_mut().albums = albums;
    }

    fn track_item(&self, t: &Track) -> TrackItem {
        Self::make_track_item(&self.player, t)
    }

    fn make_track_item(player: &Player, t: &Track) -> TrackItem {
        TrackItem {
            id: t.id.as_str().into(),
            title: t.title.as_str().into(),
            version: t.version.as_str().into(),
            artists: t.artists.as_str().into(),
            duration: mm_ss(t.duration_ms).into(),
            cover: Image::default(),
            liked: player.is_liked(&t.id),
            explicit: t.explicit,
            available: true,
            local_album: if t.local.is_some() { t.album_title.as_str().into() } else { SharedString::new() },
            local_format: t.local.as_ref().and_then(|p| p.extension()).and_then(|s| s.to_str())
                .map(|s| SharedString::from(s.to_ascii_uppercase())).unwrap_or_default(),
            artist_names: ModelRc::from(Rc::new(VecModel::from(
                t.artist_list.iter().map(|a| SharedString::from(a.name.as_str())).collect::<Vec<_>>(),
            ))),
        }
    }

    fn refresh_list(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (net, key) = {
            let st = self.st.borrow();
            (st.net.clone(), st.list_key.clone())
        };
        let (Some(net), Some(key)) = (net, key) else {
            app.set_list_loading(true);
            return;
        };
        match net.get(&key) {
            None => app.set_list_loading(true),
            Some(Err(e)) => {
                app.set_list_loading(false);
                self.toast(format!("Не удалось загрузить: {e}"));
            }
            Some(Ok(data)) => {
                app.set_list_loading(false);
                if self.st.borrow().list_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                self.st.borrow_mut().list_shown = Some(data.clone());
                if let Data::List(l) = &*data {
                    self.tracks.replace(l.tracks.clone());
                    self.show_list_header(l);
                    self.apply_filter();
                }
            }
        }
    }

    fn show_list_header(self: &Rc<Self>, l: &ListData) {
        let ui = self.ui();
        let app = ui.global::<App>();
        self.images.cancel_pending();
        app.set_list_cover(Image::default());
        let soft = |c: [u8; 3]| Color::from_argb_u8(38, c[0], c[1], c[2]);
        app.set_list_desc(SharedString::new());
        app.set_list_year(SharedString::new());
        app.set_list_likes(SharedString::new());
        app.set_list_label(SharedString::new());
        app.set_list_own(false);
        app.set_list_artist_cover(Image::default());
        app.set_list_tint(Color::from_argb_u8(0, 0, 0, 0));
        match l.kind {
            ListKind::Likes => {
                app.set_list_kind("likes".into());
                app.set_list_kind_label(crate::i18n::tr("Плейлист").into());
                app.set_list_meta(app.get_login());
                app.set_list_tint(Color::from_rgb_u8(217, 217, 217));
            }
            ListKind::Artist | ListKind::Familiar => {
                let familiar = l.kind == ListKind::Familiar;
                app.set_list_kind(if familiar { "familiar" } else { "artist" }.into());
                app.set_list_kind_label(crate::i18n::tr(if familiar { "Знакомое вам" } else { "Популярные треки" }).into());
                app.set_familiar_albums(self.card_model("familiar-albums", &l.familiar_albums, 160.0));
                app.set_list_meta(tracks_word(l.tracks.len() as u64).into());
                if let Some(c) = l.artist.as_ref().and_then(|a| a.color) {
                    app.set_list_tint(soft(c));
                }
            }
            ListKind::Album => {
                let a = l.album.as_ref();
                app.set_list_kind("album".into());
                app.set_list_kind_label(crate::i18n::tr(album_kind_word(a.map(|a| a.kind.as_str()).unwrap_or(""))).into());
                app.set_list_meta(a.map(|a| a.artists.clone()).unwrap_or_default().into());
                let names: Vec<SharedString> = a.map(|a| a.artist_list.iter().map(|x| SharedString::from(x.name.as_str())).collect()).unwrap_or_default();
                app.set_list_artists(ModelRc::from(Rc::new(VecModel::from(names))));
                app.set_list_year(a.and_then(|a| a.year).map(|y| y.to_string()).unwrap_or_default().into());
                app.set_list_likes(a.map(|a| group_digits(a.likes)).unwrap_or_default().into());
                app.set_list_label(a.map(|a| a.label.clone()).unwrap_or_default().into());
                app.set_list_liked(a.is_some_and(|a| self.st.borrow().liked_albums.contains(&a.id)));
                if let Some(c) = l.tracks.first().and_then(|t| t.color) {
                    app.set_list_tint(soft(c));
                }
                if let Some(uri) = a.and_then(|a| a.artist_cover.clone()) {
                    let size = self.size_for(20.0);
                    let w = self.ui.clone();
                    self.images.get_cancellable(&crate::api::pic(&uri, size), size, move |img| {
                        if let Some(ui) = w.upgrade() {
                            ui.global::<App>().set_list_artist_cover(img.clone());
                        }
                    });
                }
            }
            _ => {
                let p = l.playlist.as_ref();
                let date = p.map(|p| date_ru(&p.modified)).unwrap_or_default();
                let mine = p.is_some_and(|p| p.uid == self.st.borrow().uid);
                let raw = p.map(|p| p.description.clone()).unwrap_or_default();
                app.set_list_desc_raw(raw.clone().into());
                let desc = match raw {
                    d if d.is_empty() && mine => format!("{} ...", crate::i18n::tr("Добавить описание")),
                    d => d,
                };
                app.set_list_kind("playlist".into());
                app.set_list_kind_label(crate::i18n::tr("Плейлист").into());
                app.set_list_own(mine);
                if let Some(p) = p {
                    let key = format!("playlist:{}:{}", p.uid, p.kind);
                    app.set_list_liked(self.st.borrow().liked_playlists.contains(&key));
                    if p.likes > 0 {
                        app.set_list_likes(group_digits(p.likes).into());
                    }
                }
                app.set_list_desc(desc.into());
                app.set_list_meta(
                    match p {
                        Some(p) if !date.is_empty() => format!("{} обновил плейлист {date}", p.owner),
                        Some(p) => p.owner.clone(),
                        None => String::new(),
                    }
                    .into(),
                );
                if let Some(c) = p.and_then(|p| p.color) {
                    app.set_list_tint(soft(c));
                }
            }
        }
        app.set_list_title(l.title.clone().into());
        if l.playlist.is_some() { self.show_pending_playlist_fields(&app); }
        if l.playlist.is_some() && self.st.borrow().rename_key.is_some() && self.st.borrow().rename_key == self.st.borrow().list_key {
            self.st.borrow_mut().rename_key = None;
            app.set_list_edit_request(1);
        }
        app.set_pinned(self.list_target().is_some_and(|t| self.is_pinned(&t)));
        if let Some(uri) = l.covers.first() {
            let size = self.size_for(204.0);
            let weak = self.ui.clone();
            let key = self.st.borrow().list_key.clone();
            self.images.get_cancellable(&crate::api::pic(uri, size), size, move |img| {
                with_ctx(|c| {
                    if c.st.borrow().list_key == key {
                        if let Some(ui) = weak.upgrade() {
                            ui.global::<App>().set_list_cover(img.clone());
                        }
                    }
                })
            });
        }
    }

    fn list(&self) -> Option<Arc<Data>> {
        self.st.borrow().list_shown.clone()
    }

    fn apply_filter(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        self.images.keep_rows(0..0);
        self.tracks.set_query(&app.get_list_filter());
        app.set_list_revision(app.get_list_revision().wrapping_add(1));
        self.update_list_current();
    }

    fn view_track(&self, i: usize) -> Option<Track> {
        let data = self.list()?;
        let Data::List(l) = &*data else { return None };
        let idx = self.tracks.index(i)?;
        l.tracks.get(idx).cloned()
    }

    fn list_id(l: &ListData) -> String {
        match (&l.playlist, &l.album, &l.artist) {
            (Some(p), _, _) => format!("{}:{}", p.uid, p.kind),
            (_, Some(a), _) => a.id.clone(),
            (_, _, Some(a)) => a.id.clone(),
            _ => "likes".into(),
        }
    }

    fn current_list_row(&self, list: &ListData, source: &Source, track: Option<&Track>) -> Option<usize> {
        let Source::List { kind, id, .. } = source else { return None };
        let track = track?;
        if *kind != list.kind || *id != Self::list_id(list) {
            return None;
        }
        self.tracks.position(track)
    }

    fn show_list_current(&self, source: &Source, track: Option<&Track>) {
        let cur = self.list().and_then(|data| {
            let Data::List(list) = &*data else { return None };
            self.current_list_row(list, source, track)
        });
        let ui = self.ui();
        let app = ui.global::<App>();
        let index = cur.map_or(-1, |i| i as i32);
        if app.get_list_current() != index { app.set_list_current(index); }
    }

    fn update_list_current(&self) {
        let s = self.player.state();
        self.show_list_current(&s.source, s.track.as_ref());
    }

    fn visible_list(&self, first: i32, last: i32) {
        if self.ui().global::<App>().get_page() != Page::List { return; }
        let Some(data) = self.list() else { return };
        let Data::List(list) = &*data else { return };
        let start = first.max(0) as usize;
        let end = (last.max(first).max(0) as usize).min(self.tracks.row_count());
        self.images.keep_rows(start..end);
        let size = self.size_for(40.0);
        for i in start..end {
            let Some(row) = self.tracks.row_data(i) else { continue };
            if row.cover.size().width > 0 { continue; }
            let Some(track) = self.tracks.index(i).and_then(|idx| list.tracks.get(idx)) else { continue };
            let Some(url) = track.cover_url(size) else { continue };
            let model = self.tracks.clone();
            let id = row.id;
            self.images.row(i, &url, size, move |img| {
                if let Some(mut row) = model.row_data(i).filter(|r| r.id == id) {
                    row.cover = img.clone();
                    model.set_row_data(i, row);
                }
            });
        }
    }

    fn retain_details(&self) {
        let page = self.ui().global::<App>().get_page();
        let st = self.st.borrow();
        let Some(net) = st.net.as_ref() else { return };
        let visible = match page {
            Page::List => st.list_key.as_deref(),
            Page::Artist => st.artist_key.as_deref(),
            _ => None,
        };
        let requested = st
            .pending_list
            .as_ref()
            .filter(|(request, _, _)| self.player.selected(*request))
            .map(|(_, key, _)| key.as_str());
        net.retain_details(visible, requested, page == Page::History);
    }

    fn discard_obsolete_list(&self) {
        if self
            .st
            .borrow()
            .pending_list
            .as_ref()
            .is_some_and(|(request, _, _)| !self.player.selected(*request))
        {
            self.st.borrow_mut().pending_list = None;
            self.retain_details();
        }
    }

    fn request_list(self: &Rc<Self>, key: String, selected: Option<String>) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        net.retry_failed(&key);
        self.st.borrow_mut().pending_list = Some((self.player.select(), key, selected));
        self.retain_details();
        self.resolve_list();
    }

    fn resolve_list(self: &Rc<Self>) {
        self.discard_obsolete_list();
        let Some((_, key, selected)) = self.st.borrow().pending_list.clone() else {
            return;
        };
        let Some(net) = self.st.borrow().net.clone() else {
            return;
        };
        let Some(result) = net.get(&key) else { return };
        if net.is_loading(&key) { return; }
        self.st.borrow_mut().pending_list = None;
        let data = match result {
            Ok(data) => data,
            Err(e) => return self.toast(format!("Не удалось загрузить: {e}")),
        };
        let Data::List(list) = &*data else { return };
        let start = match selected.as_ref() {
            Some(id) => match list.tracks.iter().position(|t| t.id == *id) {
                Some(index) => index,
                None => return self.toast("Трек недоступен"),
            },
            None => 0,
        };
        if list.tracks.is_empty() { return self.toast("Нет доступных треков"); }
        self.player.send(Cmd::PlayList {
            source: Source::List { kind: list.kind, id: Self::list_id(list), title: list.title.clone() },
            tracks: list.tracks.clone(), start, selected: selected.is_some(),
            after: if list.kind == ListKind::Artist { After::Loop } else { After::Wave(Source::Wave) },
        });
        self.show_started();
    }

    fn play_list(self: &Rc<Self>, row: i32) {
        let i = row.max(0) as usize;
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        let Some(start) = self.tracks.index(i) else { return };
        if row >= 0 {
            let s = self.player.state();
            if self.current_list_row(l, &s.source, s.track.as_ref()) == Some(i) {
                self.player.send(Cmd::PlayPause);
                return;
            }
        }
        let wave = match (&l.playlist, &l.album, &l.artist) {
            (Some(p), _, _) => Source::Seed { station: p.seed(), header: "Моя волна по плейлисту".into(), title: p.title.clone() },
            (_, Some(a), _) => Source::Seed { station: format!("album:{}", a.id), header: "Моя волна по альбому".into(), title: a.title.clone() },
            (_, _, Some(a)) => Source::Seed { station: format!("artist:{}", a.id), header: "Моя волна по исполнителю".into(), title: a.name.clone() },
            _ => Source::Wave,
        };
        self.player.send(Cmd::PlayList {
            source: Source::List { kind: l.kind, id: Self::list_id(l), title: l.title.clone() },
            tracks: l.tracks.clone(),
            selected: row >= 0,
            start,
            after: After::Wave(wave),
        });
        self.show_started();
    }

    /// Пользователь что-то включил: показать плеер и снять с паузы.
    fn start(self: &Rc<Self>) {
        self.player.send(Cmd::Resume);
        self.show_started();
    }

    fn show_started(self: &Rc<Self>) {
        let mut st = self.st.borrow_mut();
        st.started = true;
        st.displayed_track = None;
        drop(st);
        self.sync_player();
    }

    fn load_wheel(&self) {
        let (net, load) = {
            let mut st = self.st.borrow_mut();
            let Some(net) = st.net.clone() else { return };
            (net, st.account_reads.wheel.begin())
        };
        crate::net::interactive(move || {
            if load.cancelled() {
                return;
            }
            let result = net.api.wheel(&load);
            if load.cancelled() {
                return;
            }
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|ctx| {
                    if load.cancelled() || !ctx.current_session(&net) {
                        return;
                    }
                    match result {
                        Ok(items) => {
                            ctx.st.borrow_mut().account_reads.wheel_retry = Default::default();
                            ctx.set_wheel(items);
                        }
                        Err(e) => {
                            ctx.st.borrow_mut().account_reads.wheel_retry.failed(&e);
                            log(format!("wheel: {e}"));
                        }
                    }
                })
            });
        });
    }

    fn set_wheel(self: &Rc<Self>, items: Vec<crate::api::WheelItem>) {
        let model = Rc::new(VecModel::from(
            items
                .iter()
                .map(|w| WheelEntry {
                    name: w.name.clone().into(),
                    description: w.description.clone().into(),
                    cover: Image::default(),
                    round: w.round,
                    playable: matches!(&w.action, WheelAction::Play(_)),
                })
                .collect::<Vec<_>>(),
        ));
        self.ui().global::<App>().set_wheel(ModelRc::from(model.clone()));
        for (i, w) in items.iter().enumerate() {
            self.load_cover(&model, i, w.cover.as_deref(), 80.0, |r, img| r.cover = img);
        }
        self.st.borrow_mut().wheel = items;
    }

    fn play_wheel(self: &Rc<Self>, i: usize) {
        let Some(w) = self.st.borrow().wheel.get(i).cloned() else { return };
        match w.action {
            WheelAction::Play(seeds) => {
                let source = if seeds == [crate::api::WAVE] {
                    Source::Wave
                } else {
                    Source::Wheel { seeds, title: w.name }
                };
                self.player.send(Cmd::Wave(source));
                self.start();
            }
            WheelAction::Album(id) => self.navigate(Page::List, Some(format!("album:{id}")), true),
            WheelAction::SharedWave => self.open_wave_rooms(),
            WheelAction::Settings => self.open_wave_filters(),
        }
    }

    fn close_wave_filters(&self) {
        self.st.borrow_mut().account_reads.filters.cancel();
        self.ui().global::<App>().set_wave_filters_open(false);
    }

    fn open_wave_filters(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if self.st.borrow().wave_filters_applying {
            app.set_wave_filters_open(true);
            return;
        }
        let (api, generation, load) = {
            let mut st = self.st.borrow_mut();
            let Some(api) = st.net.as_ref().map(|net| net.api.clone()) else { return };
            st.wave_filter_request += 1;
            st.wave_filters = WaveFilters::default();
            (api, st.wave_filter_request, st.account_reads.filters.begin())
        };
        app.set_wave_filters_open(true);
        app.set_wave_filters_loading(true);
        app.set_wave_filter_groups(ModelRc::default());
        app.set_wave_filters_error(SharedString::new());
        let source = self.player.state().source;
        crate::net::interactive(move || {
            if load.cancelled() { return; }
            let seeds = match &source {
                Source::Seed { station, .. } => Some(std::slice::from_ref(station)),
                _ => source.explicit_seeds().filter(|_| !source.private_wave()),
            };
            let result = api.wave_filters(seeds, &load);
            if load.cancelled() { return; }
            let _ = slint::invoke_from_event_loop(move || with_ctx(|ctx| {
                let ui = ctx.ui();
                let app = ui.global::<App>();
                if ctx.st.borrow().wave_filter_request != generation || !app.get_wave_filters_open() {
                    return;
                }
                app.set_wave_filters_loading(false);
                match result {
                    Ok(settings) => {
                        ctx.st.borrow_mut().wave_filters = settings;
                        ctx.show_wave_filters();
                    }
                    Err(e) => {
                        log(format!("Настройки «Моей волны»: {e}"));
                        app.set_wave_filters_error(crate::i18n::tr("Не удалось загрузить настройки").into());
                    }
                }
            }));
        });
    }

    fn show_wave_filters(&self) {
        let groups = self.st.borrow().wave_filters.groups.iter().map(|group| {
            let options = group.options.iter().enumerate().map(|(i, (name, _))| WaveFilterOption {
                label: name.clone().into(),
                selected: group.selected == Some(i),
            }).collect::<Vec<_>>();
            WaveFilterGroup {
                title: group.title.clone().into(),
                options: ModelRc::from(Rc::new(VecModel::from(options))),
            }
        }).collect::<Vec<_>>();
        self.ui().global::<App>().set_wave_filter_groups(ModelRc::from(Rc::new(VecModel::from(groups))));
    }

    fn select_wave_filter(&self, group: i32, option: i32) {
        if self.ui().global::<App>().get_wave_filters_loading() {
            return;
        }
        let (Ok(group), Ok(option)) = (usize::try_from(group), usize::try_from(option)) else { return };
        let mut st = self.st.borrow_mut();
        let Some(group) = st.wave_filters.groups.get_mut(group) else { return };
        if option >= group.options.len() {
            return;
        }
        group.selected = (group.selected != Some(option)).then_some(option);
        drop(st);
        self.show_wave_filters();
    }

    fn apply_wave_filters(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let st = self.st.borrow();
        if st.wave_filters.groups.is_empty() || app.get_wave_filters_loading() || !app.get_wave_filters_open() {
            return;
        }
        let seeds = st.wave_filters.selected_seeds();
        let title = if personal_wave_seeds(&seeds) {
            "Моя волна".to_owned()
        } else {
            st.wave_filters.context_title().map_or_else(|| app.get_source_title().to_string(), str::to_owned)
        };
        let generation = st.wave_filter_request;
        drop(st);
        self.st.borrow_mut().wave_filters_applying = true;
        app.set_wave_filters_loading(true);
        app.set_wave_filters_error(SharedString::new());
        let finish = Box::new(move |result| {
            let _ = slint::invoke_from_event_loop(move || with_ctx(|ctx| {
                if ctx.st.borrow().wave_filter_request != generation {
                    return;
                }
                ctx.st.borrow_mut().wave_filters_applying = false;
                let ui = ctx.ui();
                let app = ui.global::<App>();
                app.set_wave_filters_loading(false);
                match result {
                    Ok(()) => {
                        app.set_wave_filters_open(false);
                        ctx.start();
                    }
                    Err(error) => {
                        log(format!("Настройки «Моей волны»: {error}"));
                        let message = crate::i18n::tr("Не удалось применить настройки");
                        if app.get_wave_filters_open() {
                            app.set_wave_filters_error(message.into());
                        } else {
                            ctx.toast(message);
                        }
                    }
                }
            }));
        });
        self.player.send(Cmd::SetWaveFilters { source: Source::Wheel { seeds, title }, finish });
    }

    fn open_pin(self: &Rc<Self>, i: usize) {
        let Some(pin) = self.st.borrow().pins.get(i).cloned() else { return };
        let (kind, arg) = pin.target.split_once(':').unwrap_or(("", ""));
        match kind {
            "album" | "playlist" => self.navigate(Page::List, Some(pin.target.clone()), true),
            "station" => {
                self.player.send(Cmd::Wave(Source::Seed { station: arg.to_string(), header: pin.subtitle.clone(), title: pin.title.clone() }));
                self.start();
                self.navigate(Page::Wave, None, true);
            }
            "artist" => self.navigate(Page::Artist, Some(pin.target.clone()), true),
            _ => {}
        }
    }
}

/// Масштаб как у оригинала: начиная с 1920 CSS-пикселей ширины корневой шрифт
/// `0.75rem + 0.3vw`, и всё, что задано в rem, растёт вместе с ним.
fn apply_ui_scale(ui: &AppWindow) {
    rescale(ui, false);
}

/// `force` — после переноса на монитор с другим масштабом: размер и масштаб окна пересылаются
/// Slint заново, даже если масштаб совпал, и окно перерисовывается целиком. Иначе после
/// переноса могла остаться недорисованная часть окна (#16).
fn rescale(ui: &AppWindow, force: bool) {
    let w = ui.window();
    let phys = w.size();
    if phys.width == 0 || phys.height == 0 {
        return;
    }
    let base = std::env::var("SLINT_SCALE_FACTOR").ok().and_then(|s| s.parse::<f32>().ok()).unwrap_or_else(|| sys::scale(ui.window()));
    let css_w = phys.width as f32 / base;
    let k = if css_w >= 1920.0 { (12.0 + 0.003 * css_w) / 16.0 } else { 1.0 };
    let target = base * k;
    ui.global::<App>().set_ui_scale(k);
    ui.global::<App>().set_dpr(target);
    if !force && (w.scale_factor() - target).abs() < 0.001 {
        return;
    }
    w.dispatch_event(slint::platform::WindowEvent::ScaleFactorChanged { scale_factor: target });
    w.dispatch_event(slint::platform::WindowEvent::Resized { size: phys.to_logical(target) });
    if force {
        full_repaint(ui);
    }
}

/// Перерисовать окно целиком, а не только изменившиеся места. Кадр выводится в окно через GDI,
/// и часть окна за краем экрана при этом отсекается: если окно потом вернуть на экран, там
/// осталась бы пустота или старый кадр (#16).
fn full_repaint(ui: &AppWindow) {
    ui.global::<App>().set_repaint(true);
    let weak = ui.as_weak();
    Timer::single_shot(Duration::from_millis(50), move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<App>().set_repaint(false);
        }
    });
}

#[cfg(target_os = "linux")]
thread_local! {
    static LAST_CURSOR: std::cell::Cell<slint::LogicalPosition> = const { std::cell::Cell::new(slint::LogicalPosition::new(0.0, 0.0)) };
}

/// На Linux окно двигает и тянет за край сам композитор, и отпускание кнопки до нас не доходит.
/// Slint так и считает левую зажатой и отдаёт все клики полосе заголовка, а та снова начинает
/// перетаскивание (#17). Отпускаем кнопку за него. Не прямо здесь: мы внутри обработки нажатия.
fn release_after_system_drag(ui: &AppWindow) {
    #[cfg(target_os = "linux")]
    {
        let weak = ui.as_weak();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                ui.window().dispatch_event(slint::platform::WindowEvent::PointerReleased {
                    position: LAST_CURSOR.get(),
                    button: slint::platform::PointerEventButton::Left,
                });
            }
        });
    }
    #[cfg(not(target_os = "linux"))]
    let _ = ui;
}

thread_local! {
    static MOVED: Timer = Timer::default();
}

/// Окно сдвинули: перерисовать целиком, когда его перестанут двигать.
fn after_move() {
    MOVED.with(|t| {
        t.start(TimerMode::SingleShot, Duration::from_millis(150), || with_ctx(|c| full_repaint(&c.ui())));
    });
}

/// Окно перенесли на монитор с другим масштабом. Пока его тащат, Windows может прислать
/// смену масштаба несколько раз, поэтому пересчёт ещё раз — когда всё уляжется.
fn after_dpi_change() {
    for ms in [0, 300] {
        Timer::single_shot(Duration::from_millis(ms), || with_ctx(|c| rescale(&c.ui(), true)));
    }
}

/// Чат поддержки, как `createSupportChatUrl` оригинала.
const SUPPORT_CHAT: &str =
    "https://yandex.ru/chat?context=%7B%22entrypoint%22%3A%22web_desktop%22%7D#/user/ee219503-b69b-9484-405b-6877a510e13c";

fn quit() {
    let _ = slint::quit_event_loop();
}

/// Обычное окно перед мини-плеером, место плашки и последний размер неразвёрнутого окна.
#[derive(Default)]
struct Places {
    normal: Cell<Option<(Option<slint::PhysicalPosition>, slint::PhysicalSize, bool)>>,
    mini: Cell<Option<slint::PhysicalPosition>>,
    restored: Cell<Option<slint::PhysicalSize>>,
}

/// Место окна на экране; Wayland его приложению не сообщает.
fn window_pos(w: &slint::Window) -> Option<slint::PhysicalPosition> {
    w.with_winit_window(|ww| ww.outer_position().ok()).flatten().map(|p| slint::PhysicalPosition::new(p.x, p.y))
}

fn save_places(ui: &AppWindow, places: &Places) {
    let w = ui.window();
    if !sys::created(w) || w.is_minimized() {
        return;
    }
    let mini = ui.global::<App>().get_mini();
    if mini {
        places.mini.set(window_pos(w).or(places.mini.get()));
    }
    let normal = if mini { places.normal.get() } else { Some((window_pos(w), w.size(), w.is_maximized())) };
    with_ctx(|c| {
        let mut st = c.st.borrow_mut();
        let cfg = &mut st.cfg;
        if let Some((pos, size, max)) = normal {
            if let Some(p) = pos {
                cfg.window_pos = Some([p.x, p.y]);
            }
            if let Some(s) = if max { places.restored.get() } else { Some(size) } {
                cfg.window_size = Some([s.width, s.height]);
            }
            cfg.window_maximized = max;
        }
        cfg.mini_pos = places.mini.get().map(|p| [p.x, p.y]);
        cfg.save();
    });
}

/// Вернуть окно на экран, если его монитор с прошлого раза отключили.
fn keep_on_screen(w: &slint::Window) {
    let fix = w
        .with_winit_window(|ww| {
            let p = ww.outer_position().ok()?;
            let seen = ww.available_monitors().any(|m| {
                let (mp, ms) = (m.position(), m.size());
                (mp.x..mp.x + ms.width as i32).contains(&(p.x + 100)) && (mp.y..mp.y + ms.height as i32).contains(&(p.y + 20))
            });
            if seen {
                return None;
            }
            let m = ww.primary_monitor().or_else(|| ww.available_monitors().next())?;
            let (mp, ms, s) = (m.position(), m.size(), ww.outer_size());
            let x = mp.x + (ms.width as i32 - s.width as i32).max(0) / 2;
            let y = mp.y + (ms.height as i32 - s.height as i32).max(0) / 2;
            Some(slint::PhysicalPosition::new(x, y))
        })
        .flatten();
    if let Some(p) = fix {
        w.set_position(p);
    }
}

/// Показать окно: при запуске в трей оно ещё не создано или ни разу не показано, после закрытия
/// в трей — спрятано.
fn reveal(ui: &AppWindow) {
    let first = !sys::created(ui.window()) || !ui.window().is_visible();
    if let Err(e) = ui.show() {
        log(format!("окно не показалось: {e}"));
        return;
    }
    #[cfg(target_os = "linux")]
    crate::tray::window_shown();
    finish_reveal(ui.as_weak(), first, 0);
}

/// Режим работы: анимации в интерфейсе и размер кэша глифов Skia.
fn apply_mode(ui: &AppWindow, lite: bool) {
    ui.global::<App>().set_motion(!lite);
    // Кэш глифов по умолчанию 2 МБ. В «Плавном» крупный текст песни и анимация масштаба
    // строки его вытесняют, и тогда весь текст растеризуется заново в каждом кадре.
    skia_safe::graphics::set_font_cache_limit(if lite { 2 << 20 } else { 8 << 20 });
}

/// Окно winit создаётся не сразу после `show()` (до запуска цикла событий и с OpenGL),
/// поэтому масштаб и прочее применяются, когда окно появится.
fn finish_reveal(weak: slint::Weak<AppWindow>, first: bool, tries: u32) {
    let Some(ui) = weak.upgrade() else { return };
    if !sys::created(ui.window()) {
        if tries < 100 {
            Timer::single_shot(Duration::from_millis(20), move || finish_reveal(weak, first, tries + 1));
        }
        return;
    }
    if first {
        apply_ui_scale(&ui);
        sys::prepare(ui.window());
        keep_on_screen(ui.window());
        // На Wayland после трея окно создаётся заново и уже не развёрнуто.
        #[cfg(target_os = "linux")]
        if ui.global::<App>().get_maximized() {
            ui.window().set_maximized(true);
        }
    }
    // На Wayland созданное заранее окно появляется только с первым кадром.
    ui.window().request_redraw();
    sys::raise(ui.window());
}

fn notifier() -> Arc<dyn Fn() + Send + Sync> {
    let pending = Arc::new(AtomicBool::new(false));
    Arc::new(move || {
        if pending.swap(true, Ordering::AcqRel) {
            return;
        }
        let pending = pending.clone();
        let _ = slint::invoke_from_event_loop(move || {
            pending.store(false, Ordering::Release);
            with_ctx(|c| {
                c.sync_player();
                c.refresh();
            });
        });
    })
}

fn load_assets(ui:&AppWindow){
    set_icons(ui, &Sprite::default());
    let weak=ui.as_weak();
    std::thread::spawn(move||{
        let mut src=crate::assets::Source::open();
        let sprite=Sprite::load(&mut src);
        let _=slint::invoke_from_event_loop(move||{
            if let (Some(ui),Some(sprite))=(weak.upgrade(),sprite){set_icons(&ui,&sprite);}
        });
        let fonts=crate::assets::read_fonts(&mut src);
        if !fonts.is_empty(){
            let _=slint::invoke_from_event_loop(move||crate::assets::register_fonts(fonts));
        }
    });
}

fn system_dark()->bool{
    #[cfg(target_os="linux")]
    {
        std::thread::spawn(||{
            let dark = !sys::system_light_theme();
            let _=slint::invoke_from_event_loop(move||with_ctx(|c|{
                if c.st.borrow().cfg.theme!="system" {return;}
                c.st.borrow_mut().dark=dark;
                let ui=c.ui();
                ui.global::<Theme>().set_dark(ui.global::<App>().get_page()==Page::Wave||dark);
            }));
        });
        true
    }
    #[cfg(not(target_os="linux"))]
    { !sys::system_light_theme() }
}

#[derive(Default)]
struct UpdatePoll {
    timer: Timer,
    revision: Cell<u64>,
    in_flight: Cell<bool>,
    release: RefCell<Option<crate::update::Release>>,
}

impl UpdatePoll {
    const RECHECK: Duration = Duration::from_millis(250);

    fn configure(&self, app: &App<'_>, delay: Duration) {
        self.revision.set(self.revision.get().wrapping_add(1));
        self.timer.stop();
        if app.get_check_updates() && app.get_updates_available() {
            if !self.in_flight.get() {
                self.schedule(delay);
            }
        } else {
            self.release.take();
            app.set_update_version(SharedString::new());
        }
    }

    fn schedule(&self, delay: Duration) {
        self.timer.start(TimerMode::SingleShot, delay, || {
            with_ctx(|c| {
                let updates = &c.updates;
                if updates.in_flight.replace(true) {
                    return;
                }
                let revision = updates.revision.get();
                let worker = std::thread::Builder::new().spawn(move || {
                    let result = crate::update::check();
                    let _ = slint::invoke_from_event_loop(move || {
                        with_ctx(|c| c.updates.finish(&c.ui().global::<App>(), revision, result));
                    });
                });
                if let Err(e) = worker {
                    updates.finish(&c.ui().global::<App>(), revision, Err(e.to_string()));
                }
            });
        });
    }

    fn finish(
        &self,
        app: &App<'_>,
        revision: u64,
        result: Result<Option<crate::update::Release>, String>,
    ) {
        self.in_flight.set(false);
        if !app.get_check_updates() || !app.get_updates_available() {
            return;
        }
        if revision != self.revision.get() {
            self.schedule(Self::RECHECK);
            return;
        }
        match result {
            Ok(release) => {
                let version = release
                    .as_ref()
                    .map(|r| r.version.as_str())
                    .unwrap_or_default();
                app.set_update_version(version.into());
                self.release.replace(release);
            }
            Err(e) => log(format!("обновления: {e}")),
        }
        self.schedule(crate::update::POLL);
    }
}


fn show_update_settings(app: &App<'_>, cfg: &Config) {
    app.set_check_updates(cfg.check_updates);
    app.set_updates_available(crate::update::AVAILABLE);
    app.set_project_repository(crate::update::REPOSITORY.into());
}

fn start_updates(ui: &AppWindow) {
    if !crate::update::AVAILABLE {
        return;
    }
    let app = ui.global::<App>();
    with_ctx(|c| c.updates.configure(&app, Duration::from_secs(10)));
    app.on_update_changes(|| {
        with_ctx(|c| {
            if let Some(r) = c.updates.release.borrow().as_ref() {
                sys::open_url(&r.page);
            }
        })
    });
    app.on_update_install(|| {
        with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            if app.get_update_busy() || !app.get_check_updates() {
                return;
            }
            let Some(r) = c.updates.release.borrow().clone() else {
                return;
            };
            if r.exe.is_none() {
                sys::open_url(&r.page);
                return;
            }
            app.set_update_busy(true);
            std::thread::spawn(move || {
                let res = crate::update::install(&r).and_then(|exe| crate::update::relaunch(&exe));
                let _ = slint::invoke_from_event_loop(move || match res {
                    Ok(()) => quit(),
                    Err(e) => {
                        log(format!("обновление: {e}"));
                        with_ctx(|c| {
                            c.ui().global::<App>().set_update_busy(false);
                            c.toast(format!("Не удалось обновить: {e}"));
                        });
                        sys::open_url(&r.page);
                    }
                });
            });
        })
    });
}

/// Иконки меню профиля: из кэша сразу, иначе скачиваются в фоне и подставляются, когда готовы.
fn load_id_icons(ui: &AppWindow) {
    let missing = apply_id_icons(ui, &crate::yandex_id::cached());
    if missing.is_empty() {
        return;
    }
    let weak = ui.as_weak();
    std::thread::spawn(move || match crate::yandex_id::download(&missing) {
        Ok(svgs) if !svgs.is_empty() => {
            crate::yandex_id::save(&svgs);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    apply_id_icons(&ui, &svgs);
                }
            });
        }
        Ok(_) => {}
        Err(e) => log(format!("Яндекс ID: {e}")),
    });
}

fn apply_id_icons(ui: &AppWindow, svgs: &crate::yandex_id::Svgs) -> Vec<&'static str> {
    let icons = ui.global::<Icons>();
    let mut missing = Vec::new();
    for name in crate::yandex_id::names() {
        let Some(image) = svgs
            .get(name)
            .and_then(|s| Image::load_from_svg_data(s.as_bytes()).ok())
        else {
            missing.push(name);
            continue;
        };
        match name {
            "logo" => icons.set_id_logo(image),
            "logo-dark" => icons.set_id_logo_dark(image),
            "check" => icons.set_id_check(image),
            "close" => icons.set_id_close(image),
            "id" => icons.set_id_account(image),
            "settings" => icons.set_id_settings(image),
            "support" => icons.set_id_support(image),
            "language" => icons.set_id_language(image),
            "appearance" => icons.set_id_appearance(image),
            "dark" => icons.set_id_dark(image),
            "system" => icons.set_id_system(image),
            _ => {}
        }
    }
    missing
}

fn set_icons(ui: &AppWindow, sprite: &Sprite) {
    let icons = ui.global::<Icons>();
    let none = HashMap::new();
    let get = |id: &str| sprite.image(id, &none);
    let light_vars = HashMap::from([("--ym-logo-color-primary-back", "#000"), ("--ym-logo-text-color", "#000"), ("currentColor", "#fe0")]);
    let dark_vars = HashMap::from([("--ym-logo-color-primary-back", "transparent"), ("--ym-logo-text-color", "#ff0"), ("currentColor", "#ff0")]);
    icons.set_logo(sprite.image("musicLogoLeftRu", &light_vars));
    icons.set_logo_dark(sprite.image("musicLogoLeftRu", &dark_vars));
    icons.set_logo_mark(sprite.image("musicLogo", &light_vars));
    icons.set_logo_mark_dark(sprite.image("musicLogo", &dark_vars));
    icons.set_nav_search(get("navigationSearch_xs"));
    icons.set_nav_wave(get("navigationMyVibe_xs"));
    icons.set_nav_trends(get("navigationForYouAndTrends_xs"));
    icons.set_nav_trends_selected(get("navigationForYouAndTrends_selected_xs"));
    icons.set_nav_concerts(get("navigationConcerts_xs"));
    icons.set_nav_concerts_selected(get("navigationConcerts_selected_xs"));
    icons.set_nav_nonmusic(get("navigationNonMusic_xs"));
    icons.set_nav_nonmusic_selected(get("navigationNonMusic_selected_xs"));
    icons.set_nav_collection(get("navigationCollection_xs"));
    icons.set_nav_collection_selected(get("navigationCollection_selected_xs"));
    icons.set_play(get("play_xs"));
    icons.set_pause(get("pause_xs"));
    icons.set_next(get("next_xs"));
    icons.set_prev(get("previous_xs"));
    icons.set_like(get("like_xs"));
    icons.set_liked(get("liked_xs"));
    icons.set_dislike(get("dislike_xs"));
    icons.set_shuffle(get("shuffle_xs"));
    icons.set_repeat(get("repeat_xs"));
    icons.set_repeat_one(get("repeat_one_xs"));
    icons.set_lyrics(get("syncLyrics_xs"));
    icons.set_queue(get("playQueue_xs"));
    icons.set_settings(get("settings_xs"));
    icons.set_volume(get("volume_xs"));
    icons.set_volume_off(get("volumeOff_xs"));
    icons.set_more(get("more_xs"));
    icons.set_search(get("search_xs"));
    icons.set_arrow_left(get("arrowLeft_xs"));
    icons.set_arrow_right(get("arrowRight_xs"));
    icons.set_pin(get("pin_xs"));
    icons.set_trailer(get("trailer_xs"));
    icons.set_explicit(get("explicit_xs"));
    icons.set_plus_badge(get("plus"));
    icons.set_add(get("add_xxs"));
    icons.set_note(get("note_xs"));
    icons.set_more_small(get("more_xxs"));
    icons.set_prev_small(get("previous_xxs"));
    icons.set_next_small(get("next_xxs"));
    icons.set_play_filled(get("play_filled_l"));
    icons.set_pause_filled(get("pause_filled_l"));
    icons.set_play_small(get("play_xxs"));
    icons.set_trailer_small(get("trailer_xxs"));
    icons.set_like_small(get("like_xxs"));
    icons.set_liked_small(get("liked_xxs"));
    icons.set_pin_small(get("pin_xxs"));
    icons.set_pin_filled_small(get("pin_filled_xxs"));
    icons.set_arrow_left_small(get("arrowLeft_xxs"));
    icons.set_arrow_right_small(get("arrowRight_xxs"));
    icons.set_exclamation(get("exclamation_xxxs"));
    icons.set_close_small(get("close_xxs"));
    icons.set_bucket_small(get("bucket_xxs"));
    icons.set_more_xs(get("more_xs"));
    icons.set_play_big(get("play"));
    icons.set_pause_big(get("pause"));
    icons.set_pause_filled_xs(get("pause_filled_xs"));
    icons.set_play_filled_xs(get("play_filled_xs"));
    icons.set_crown(get("crown_xxs"));
    icons.set_chart_up(get("chartUp_xxs"));
    icons.set_chart_down(get("chartDown_xxs"));
    icons.set_chart_new(get("chartNew_xxs"));
    icons.set_chart_same(get("chartSame_xxs"));
    icons.set_add_large(get("add_l"));
    icons.set_pencil(get("pencil_xxs"));
    icons.set_download_small(get("download_xxs"));
    icons.set_folder(get("folder_xxs"));
    icons.set_fullscreen(get("fullscreen_xs"));
    icons.set_arrow_down(get("arrowDown_xs"));
    icons.set_queue_m(get("playQueue_m"));
    icons.set_lyrics_m(get("syncLyrics_m"));
    icons.set_more_m(get("more_m"));
    icons.set_like_m(get("like_m"));
    icons.set_liked_m(get("liked_m"));
    icons.set_play_m(get("play_m"));
    icons.set_pause_m(get("pause_m"));
    icons.set_repeat_small(get("repeat_xxs"));
    icons.set_repeat_one_small(get("repeat_one_xxs"));
    icons.set_users(get("users_xxxs"));
    icons.set_m_like(get("like_xxs"));
    icons.set_m_liked(get("liked_xxs"));
    icons.set_m_trailer(get("trailer_xxs"));
    icons.set_m_vibe(get("vibe_xxs"));
    icons.set_m_download(get("download_xxs"));
    icons.set_m_play_next(get("playNext_xxs"));
    icons.set_m_play_last(get("playLast_xxs"));
    icons.set_m_dislike(get("dislike_xxs"));
    icons.set_m_add_playlist(get("addToPlaylist_xxs"));
    icons.set_m_lyrics(get("lyrics_xxs"));
    icons.set_m_share(get("share_xxs"));
    icons.set_m_pin(get("pin_xxs"));
    icons.set_m_unpin(get("unpin_xxs"));
    icons.set_m_link(get("link_xxs"));
    icons.set_m_code(get("code_xxs"));
    icons.set_m_album(get("album_xxs"));
    icons.set_m_artist(get("artist_xxs"));
    icons.set_m_info(get("info_xxs"));
    icons.set_m_complain(get("complain_xxs"));
    icons.set_link(get("link_rounded_xxs"));
    icons.set_check(get("check_xxs"));
    icons.set_history_m(get("history_m"));
    icons.set_ruble(get("ruble_xxxs"));
    icons.set_arrow_down_tiny(get("arrowDown_xxxs"));
    icons.set_play_xxs(get("play_xxs"));
    icons.set_play_filled_m(get("play_filled_m"));
    icons.set_like_variant(get("likeVariant_xxs"));
    icons.set_play_filled_xl(get("play_filled_xl"));
    icons.set_edit(get("edit_xxs"));
    icons.set_close_xs(get("close_xs"));
    icons.set_upload(get("upload_xxs"));
}

pub(crate) fn play_from_controls(toggle: bool) {
    with_ctx(|ctx| {
        let ui = ctx.ui();
        let app = ui.global::<App>();
        if app.get_page() == Page::Downloads && !app.get_has_track() {
            ctx.download_pick(0, "all");
        } else if !ctx.st.borrow().started {
            ctx.start();
        } else {
            ctx.player.send(if toggle { Cmd::PlayPause } else { Cmd::Resume });
        }
    });
}

fn set_speed(app: &App<'_>, player: &Player, index: usize) {
    let Some(&speed) = crate::player::SPEEDS.get(index) else { return };
    player.send(Cmd::Speed(speed));
    show_speed(app, index, speed);
}

fn show_speed(app: &App<'_>, index: usize, speed: f32) {
    app.set_speed_index(index as i32);
    app.set_playback_speed(speed);
    app.set_rate_label(format!("{speed}×").into());
}

fn context(
    ui: &AppWindow,
    player: &Player,
    images: Images,
    discord: Arc<crate::discord::Discord>,
    cfg: Config,
    dark: bool,
    lite: bool,
) -> Rc<Ctx> {
    let tracks = Rc::new(TrackRows::new(player.clone()));
    ui.global::<App>().set_tracks(ModelRc::from(tracks.clone()));
    let ctx = Rc::new(Ctx {
        ui: ui.as_weak(),
        lite: Cell::new(lite),
        player: player.clone(),
        discord,
        images,
        lyric_tick: Timer::default(),
        volume_save: Timer::default(),
        eq_save: Timer::default(),
        updates: UpdatePoll::default(),
        #[cfg(any(windows, target_os = "macos"))]
        wave_visual: wave_visual::WaveVisual::attach(ui, player.eq.spectrum.clone()),
        #[cfg(target_os = "macos")]
        window_occluded: Cell::new(false),
        #[cfg(any(windows, target_os = "macos"))]
        media: RefCell::default(),
        tracks,
        st: RefCell::new(State {
            cfg,
            pending_login: None,
            dark,
            uid: String::new(),
            started: false,
            wheel: Vec::new(),
            liked_albums: Default::default(),
            liked_playlists: Default::default(),
            grid_key: None,
            tile_request: Default::default(),
            grids: HashMap::new(),
            grid: Vec::new(),
            tiles: None,
            grid_tab: 0,
            net: None,
            pins: Vec::new(),
            playlists: Vec::new(),
            albums: Vec::new(),
            coll_shown: None,
            pl_tab: 0,
            album_tab: 0,
            list_key: None,
            list_shown: None,
            history: Vec::new(),
            forward: Vec::new(),
            displayed_track: None,
            wave_art_track: None,
            wave_art_request: Default::default(),
            wave_words_request: Default::default(),
            wave_words_for: None,
            wave_filters: WaveFilters::default(),
            wave_filter_request: 0,
            wave_filters_applying: false,
            wave_rooms: Vec::new(),
            wave_room_request: None,
            toast_timer: None,
            cards: HashMap::new(),
            search_shown: None,
            search_suggestions_shown: None,
            results_key: None,
            results_shown: None,
            results: Vec::new(),
            search_timer: None,
            quick: Default::default(),
            chart: Arc::default(),
            artist_key: None,
            artist_shown: None,
            artist_tracks: Vec::new(),
            liked_artists: Default::default(),
            menu_track: None,
            menu_origin: None,
            rename_key: None,
            playlist_edits: Default::default(),
            menu_playlists: Vec::new(),
            lyrics_track: None,
            lyrics_revision: 0,
            lyrics_loaded: false,
            lyrics: Vec::new(),
            lyrics_wheel_timer: None,
            lyrics_mouse_timer: None,
            queue_snapshot: None,
            pending_list: None,
            likes_revision: 0,
            library_revision: 0,
            pending_entities: Default::default(),
            entity_changes: HashMap::new(),
            account_reads: Default::default(),
            blob_src: None,
            blob_requested: None,
            vibe_key: None,
            blob_key: None,
            trailer: None,
            transfers: Default::default(),
            library: Default::default(),
            downloads: Default::default(),
        }),
    });
    CTX.with(|c| *c.borrow_mut() = Rc::downgrade(&ctx));
    ctx
}

pub fn run(start_hidden: bool, mut cfg: Config) -> Result<(), slint::PlatformError> {
    let saved_login = cfg.has_saved_login().then(|| cfg.clone());
    crate::api::set_lang(&cfg.lang);
    crate::i18n::set_lang(&cfg.lang);
    let dark = match cfg.theme.as_str() {
        "dark" => true,
        "light" => false,
        _ => system_dark(),
    };
    #[cfg(windows)]
    crate::assets::ensure_windows_fallback();
    let ui = AppWindow::new()?;
    if cfg.start_star_prompt(crate::config::now_secs()) {
        cfg.save();
    }
    ui.global::<Theme>().set_macos(cfg!(target_os = "macos"));
    ui.global::<Theme>().set_dark(true);
    let lite = cfg.mode == "lite";
    apply_mode(&ui, lite);
    load_assets(&ui);
    load_id_icons(&ui);

    crate::api::ALLOW_EXPLICIT.store(cfg.allow_explicit, Ordering::Relaxed);
    let player = Player::spawn(notifier());
    player.send(Cmd::Volume(cfg.volume));

    let app = ui.global::<App>();
    app.set_version(env!("CARGO_PKG_VERSION").into());
    app.set_app_name(env!("APP_NAME").into());
    app.set_theme_mode(cfg.theme.clone().into());
    app.set_lang(cfg.lang.clone().into());
    ui.global::<T>().set_lang(cfg.lang.clone().into());
    ui.global::<T>().on_tr(|s: SharedString| SharedString::from(crate::i18n::tr(s.as_str())));
    app.set_nav_collapsed(cfg.navbar_collapsed);
    app.set_logged_out(true);
    app.set_restoring_login(saved_login.is_some());

    let discord = crate::discord::Discord::spawn(
        player.clone(),
        crate::discord::DiscordCfg { enabled: cfg.discord_enabled, app_id: cfg.discord_app_id.clone() },
    );
    app.set_discord_on(cfg.discord_enabled);
    app.set_autostart(sys::autostart_enabled());
    app.set_tray(cfg.tray);
    app.set_close_to_tray(cfg.close_to_tray);
    app.set_start_in_tray(cfg.start_in_tray);
    show_update_settings(&app, &cfg);
    app.set_allow_explicit(cfg.allow_explicit);
    show_playback_rules(&app, &cfg.playback_rules);
    player.send(Cmd::Rules(cfg.playback_rules.clone()));
    app.set_crossfade(cfg.crossfade);
    app.set_advanced_automix(cfg.advanced_automix);
    crate::crossfade::models::restore(cfg.crossfade && cfg.advanced_automix);
    crate::anticensor::set_enabled(cfg.anticensor);
    app.set_anticensor(cfg.anticensor);
    player.send(Cmd::Anticensor(cfg.anticensor));
    app.set_crossfade_seconds(cfg.crossfade_seconds.clamp(1, 24) as i32);
    player.send(Cmd::Crossfade(if cfg.crossfade { cfg.crossfade_seconds.clamp(1, 24) } else { 0 }));
    app.set_windows(cfg!(windows));
    app.set_macos(cfg!(target_os = "macos"));
    app.set_translations(crate::i18n::available());
    app.set_download_dir(music_dir(&cfg).display().to_string().into());
    app.set_download_flac(cfg.download_flac);
    app.set_hidden_blocks(landing_ui::hidden_titles(&cfg).into());
    let places = Rc::new(Places::default());
    places.mini.set(cfg.mini_pos.map(|[x, y]| slint::PhysicalPosition::new(x, y)));
    if let Some([w, h]) = cfg.window_size {
        let size = slint::PhysicalSize::new(w, h);
        places.restored.set(Some(size));
        ui.window().set_size(size);
    }
    if let Some([x, y]) = cfg.window_pos {
        ui.window().set_position(slint::PhysicalPosition::new(x, y));
    }
    if cfg.window_maximized {
        ui.window().set_maximized(true);
        app.set_maximized(true);
    }
    let ctx = context(&ui, &player, Images::new(lite), discord, cfg, dark, lite);
    start_updates(&ui);

    app.on_play_pause(|| play_from_controls(true));
    let p = player.clone();
    app.on_next(move || p.send(Cmd::Next));
    let p = player.clone();
    app.on_prev(move || p.send(Cmd::Prev));
    let p = player.clone();
    app.on_seek(move |s| p.send(Cmd::Seek(s)));
    let p = player.clone();
    app.on_seek_by(move |s| p.send(Cmd::SeekBy(s)));
    app.on_like(|| with_ctx(|c| c.rate_displayed_track(true)));
    app.on_dislike(|| with_ctx(|c| c.rate_displayed_track(false)));
    let p = player.clone();
    app.on_cycle_repeat(move || p.send(Cmd::CycleRepeat));
    let p = player.clone();
    app.on_toggle_shuffle(move || p.send(Cmd::ToggleShuffle));
    app.on_set_volume(|volume| {
        if !volume.is_finite() {
            return;
        }
        with_ctx(|ctx| {
            let volume = volume.clamp(0.0, 1.0);
            if ctx.st.borrow().cfg.volume == volume {
                return;
            }
            ctx.st.borrow_mut().cfg.volume = volume;
            ctx.ui().global::<App>().set_volume(volume);
            ctx.player.send(Cmd::Volume(volume));
            ctx.volume_save.start(TimerMode::SingleShot, Duration::from_millis(250), || {
                with_ctx(|ctx| ctx.st.borrow().cfg.save());
            });
        });
    });
    app.on_format_time(|s| mmss(s).into());

    app.on_navigate(|page| with_ctx(|c| c.navigate(page, None, true)));
    app.on_open_pin(|i| with_ctx(|c| c.open_pin(i as usize)));
    app.on_open_likes(|| with_ctx(|c| c.navigate(Page::List, Some("likes".into()), true)));
    app.on_open_playlist(|i| {
        with_ctx(|c| {
            let p = c.st.borrow().playlists.get(i as usize).cloned();
            if let Some(p) = p {
                c.navigate(Page::List, Some(format!("playlist:{}:{}", p.uid, p.kind)), true);
            }
        })
    });
    app.on_open_album(|i| {
        with_ctx(|c| {
            let a = c.st.borrow().albums.get(i as usize).cloned();
            if let Some(a) = a {
                c.navigate(Page::List, Some(format!("album:{}", a.id)), true);
            }
        })
    });
    app.on_open_top_artist(|i| {
        with_ctx(|c| {
            let Some(data) = c.collection() else { return };
            let Data::Collection(col) = &*data else { return };
            let Some(a) = col.top_artists.get(i as usize) else { return };
            c.navigate(Page::Artist, Some(format!("artist:{}", a.artist.id)), true);
        })
    });
    app.on_select_playlist_tab(|i| {
        with_ctx(|c| {
            c.st.borrow_mut().pl_tab = i.max(0) as usize;
            c.show_playlist_tab();
        })
    });
    app.on_select_album_tab(|i| {
        with_ctx(|c| {
            c.st.borrow_mut().album_tab = i.max(0) as usize;
            c.show_album_tab();
        })
    });
    app.on_create_playlist(|| with_ctx(|c| c.create_playlist()));
    app.on_play_likes_preview(|i| {
        with_ctx(|c| {
            let Some(data) = c.collection() else { return };
            let Data::Collection(col) = &*data else { return };
            let Some(t) = col.likes_preview.get(i as usize).cloned() else { return };
            let ui = c.ui();
            let app = ui.global::<App>();
            if app.get_has_track() && app.get_track_id().as_str() == t.id {
                c.player.send(Cmd::PlayPause);
                return;
            }
            c.request_list("likes".into(), Some(t.id));
        })
    });
    app.on_like_preview(|i| {
        with_ctx(|c| {
            let Some(data) = c.collection() else { return };
            let Data::Collection(col) = &*data else { return };
            if let Some(t) = col.likes_preview.get(i as usize).cloned() {
                c.like(t);
            }
        })
    });
    app.on_play_wheel(|i| with_ctx(|c| c.play_wheel(i as usize)));
    app.on_go_back(|| with_ctx(|c| c.go_back()));
    app.on_go_forward(|| with_ctx(|c| c.go_forward()));
    app.on_play_list(|i| with_ctx(|c| c.play_list(i)));
    app.on_like_track(|i| {
        with_ctx(|c| {
            let Some(t) = c.view_track(i as usize) else { return };
            c.like(t);
        })
    });
    app.on_visible_list(|first, last| with_ctx(|c| c.visible_list(first, last)));
    app.on_filter_changed(|_| with_ctx(|c| c.apply_filter()));

    register_extra(&app);
    multivibe::register(&app);
    landing_ui::register(&app);
    history_ui::register(&app);
    landing_ui::load_concert_assets(&app);

    let weak = ui.as_weak();
    app.on_drag_window(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w| {
                let _ = w.drag_window();
            });
            release_after_system_drag(&ui);
        }
    });
    let weak = ui.as_weak();
    let pl = places.clone();
    app.on_toggle_mini(move || {
        use winit::dpi::LogicalSize;
        let Some(ui) = weak.upgrade() else { return };
        let app = ui.global::<App>();
        let w = ui.window();
        if !app.get_mini() {
            let was_max = w.is_maximized();
            pl.normal.set(Some((window_pos(w), w.size(), was_max)));
            app.set_mini(true);
            app.set_maximized(false);
            let mini_size = slint::LogicalSize::new(420.0, 120.0);
            // KWin в ответ на set_maximized(false) присылает текущий размер и перебивает размер плашки.
            if was_max {
                w.set_maximized(false);
            }
            // Slint обновит ограничения размера только на следующем кадре, а Windows без этого не даст ужать окно.
            w.with_winit_window(|ww| {
                if was_max {
                    ww.set_maximized(false);
                }
                ww.set_min_inner_size(Some(LogicalSize::new(320.0, mini_size.height)));
            });
            let k = w.scale_factor();
            let (mw, mh, gap) = ((mini_size.width * k) as i32, (mini_size.height * k) as i32, (16.0 * k) as i32);
            let (l, t, r, b) = sys::work_area(w);
            let position = pl.mini.get().unwrap_or(slint::PhysicalPosition::new(r - mw - gap, b - mh - gap));
            let position = slint::PhysicalPosition::new(position.x.min(r - mw).max(l), position.y.min(b - mh).max(t));
            #[cfg(target_os = "macos")]
            let animated = !was_max && app.get_motion() && sys::animate_window_frame(w, mini_size, Some(position));
            #[cfg(not(target_os = "macos"))]
            let animated = false;
            if !animated {
                w.set_size(mini_size);
                w.set_position(position);
            }
            // Композитор на Linux возвращает размер развёрнутого окна уже после нашего запроса.
            #[cfg(target_os = "linux")]
            {
                let weak = weak.clone();
                Timer::single_shot(Duration::from_millis(150), move || {
                    let Some(ui) = weak.upgrade() else { return };
                    let w = ui.window();
                    if ui.global::<App>().get_mini() && w.size().height as f32 > (mini_size.height + 32.0) * w.scale_factor() {
                        w.set_size(mini_size);
                    }
                });
            }
        } else {
            pl.mini.set(window_pos(w).or(pl.mini.get()));
            let normal = pl.normal.take();
            #[cfg(target_os = "macos")]
            let animated = app.get_motion() && normal.is_some_and(|(position, size, max)| {
                !max && sys::animate_window_frame(w, size.to_logical(w.scale_factor()), position)
            });
            #[cfg(not(target_os = "macos"))]
            let animated = false;
            app.set_mini(false);
            w.with_winit_window(|ww| ww.set_min_inner_size(Some(LogicalSize::new(960.0, 640.0))));
            match normal {
                Some((pos, size, max)) => {
                    if !animated {
                        w.set_size(if max { pl.restored.get().unwrap_or(size) } else { size });
                    }
                    if let Some(pos) = pos.filter(|_| !animated) {
                        w.set_position(pos);
                        // Оконный менеджер X11 может сдвинуть окно, пока применяет новый размер.
                        #[cfg(target_os = "linux")]
                        {
                            let weak = weak.clone();
                            Timer::single_shot(Duration::from_millis(150), move || {
                                let Some(ui) = weak.upgrade() else { return };
                                if !ui.global::<App>().get_mini() && window_pos(ui.window()) != Some(pos) {
                                    ui.window().set_position(pos);
                                }
                            });
                        }
                    }
                    if max {
                        w.set_maximized(true);
                        app.set_maximized(true);
                    }
                }
                None => w.set_size(slint::LogicalSize::new(1280.0, 800.0)),
            }
        }
        #[cfg(target_os = "macos")]
        {
            let weak = ui.as_weak();
            Timer::single_shot(Duration::ZERO, move || {
                if let Some(ui) = weak.upgrade() {
                    rescale(&ui, true);
                    ui.window().request_redraw();
                }
            });
        }
    });
    let weak = ui.as_weak();
    app.on_resize_window(move |dir| {
        use winit::window::ResizeDirection as D;
        let d = [D::North, D::NorthEast, D::East, D::SouthEast, D::South, D::SouthWest, D::West, D::NorthWest][dir.clamp(0, 7) as usize];
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w| {
                let _ = w.drag_resize_window(d);
            });
            release_after_system_drag(&ui);
        }
    });
    let weak = ui.as_weak();
    app.on_toggle_maximize(move || {
        if let Some(ui) = weak.upgrade() {
            let m = !ui.window().is_maximized();
            ui.window().set_maximized(m);
            ui.global::<App>().set_maximized(m);
        }
    });
    let weak = ui.as_weak();
    app.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true);
        }
    });
    #[cfg(not(target_os = "macos"))]
    {
        let pl = places.clone();
        bind_close(&ui, crate::tray::ensure_icon, move |ui, action| match action {
            CloseAction::Quit => quit(),
            CloseAction::Hide => hide_to_tray(ui, &pl),
            // Тайловые окружения Linux сворачивать не умеют: крестик бы ничего не делал.
            CloseAction::Minimize if cfg!(target_os = "linux") => quit(),
            CloseAction::Minimize => ui.window().set_minimized(true),
        });
        #[cfg(windows)]
        if let Some(hwnd) = install_tray(&ui, &player, &places) {
            ctx.media.replace(Some(crate::media::Session::new(hwnd, &player)));
        }
        #[cfg(target_os = "linux")]
        install_tray(&ui, &player, &places);
        crate::tray::set_visible(app.get_tray());
    }
    #[cfg(not(windows))]
    {
        #[cfg(target_os = "macos")]
        app.on_close(quit);
        let weak = ui.as_weak();
        sys::on_wake(move || {
            let _ = weak.upgrade_in_event_loop(|ui| reveal(&ui));
        });
        #[cfg(target_os = "linux")]
        install_mpris(&ui, &player);
    }

    #[cfg(target_os = "macos")]
    ctx.media.replace(Some(crate::media::Session::new(&player)));
    #[cfg(target_os = "macos")]
    {
        let player = player.clone();
        let weak = ui.as_weak();
        ui.window().on_close_requested(move || {
            if let Some(ui) = weak.upgrade().filter(|_| player.state().playing) {
                ui.window().set_minimized(true);
            } else {
                quit();
            }
            slint::CloseRequestResponse::KeepWindowShown
        });
    }

    let keys = shortcuts::Shortcuts::default();
    ui.window().on_winit_window_event(move |_w, ev| {
        use slint::winit_030::EventResult;
        use winit::event::{ElementState, MouseButton, WindowEvent};
        match ev {
            WindowEvent::ModifiersChanged(modifiers) => {
                keys.modifiers.set(modifiers.state());
                EventResult::Propagate
            }
            WindowEvent::Ime(event) => {
                keys.ime(event);
                EventResult::Propagate
            }
            WindowEvent::Focused(false) => {
                keys.reset();
                EventResult::Propagate
            }
            WindowEvent::KeyboardInput { event, is_synthetic: false, .. } if event.state == ElementState::Pressed => {
                let mut handled = false;
                with_ctx(|c| {
                    handled = c.quick_key(event.physical_key, event.repeat, keys.modifiers.get())
                        || keys.pressed(&c.ui(), event.physical_key, event.repeat);
                });
                if handled { EventResult::PreventDefault } else { EventResult::Propagate }
            }
            #[cfg(target_os = "macos")]
            WindowEvent::Occluded(occluded) => {
                with_ctx(|c| c.window_occluded.set(*occluded));
                EventResult::Propagate
            }
            #[cfg(target_os = "linux")]
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f32>(_w.scale_factor() as f64);
                LAST_CURSOR.set(slint::LogicalPosition::new(p.x, p.y));
                EventResult::Propagate
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Back, .. } => {
                with_ctx(|c| c.go_back());
                EventResult::PreventDefault
            }
            WindowEvent::MouseInput { state: ElementState::Pressed, button: MouseButton::Forward, .. } => {
                with_ctx(|c| c.go_forward());
                EventResult::PreventDefault
            }
            WindowEvent::ScaleFactorChanged { .. } => {
                after_dpi_change();
                EventResult::Propagate
            }
            WindowEvent::Moved(_) => {
                after_move();
                EventResult::Propagate
            }
            _ => EventResult::Propagate,
        }
    });

    let tick = Timer::default();
    tick.start(TimerMode::Repeated, Duration::from_millis(250), || {
        with_ctx(|c| c.sync_player());
        #[cfg(target_os = "linux")]
        crate::tray::sync();
    });

    // «Как в системе» следит за темой Windows и на ходу. На Linux её отдаёт портал через
    // gdbus, запускать его каждые пару секунд не стоит.
    #[cfg(any(windows, target_os = "macos"))]
    let theme_tick = Timer::default();
    #[cfg(any(windows, target_os = "macos"))]
    theme_tick.start(TimerMode::Repeated, Duration::from_secs(2), || {
        with_ctx(|c| {
            if c.st.borrow().cfg.theme != "system" {
                return;
            }
            let dark = !sys::system_light_theme();
            if c.st.borrow().dark == dark {
                return;
            }
            c.st.borrow_mut().dark = dark;
            let ui = c.ui();
            ui.global::<Theme>().set_dark(ui.global::<App>().get_page() == Page::Wave || dark);
        })
    });

    let weak = ui.as_weak();
    let pl = places.clone();
    app.on_window_resized(move || {
        let weak = weak.clone();
        let pl = pl.clone();
        Timer::single_shot(Duration::ZERO, move || {
            if let Some(ui) = weak.upgrade() {
                apply_ui_scale(&ui);
                let w = ui.window();
                if !w.is_maximized() && !w.is_minimized() && !ui.global::<App>().get_mini() {
                    pl.restored.set(Some(w.size()));
                }
            }
        });
    });

    #[cfg(windows)]
    let start_hidden = start_hidden && crate::tray::ensure_icon();
    #[cfg(target_os = "linux")]
    let start_hidden = start_hidden && crate::tray::begin_hidden_start();
    if !start_hidden {
        reveal(&ui);
    }
    if cfg!(windows) {
        Timer::single_shot(Duration::from_secs(3), crate::update::cleanup);
    }
    if let Some(cfg) = saved_login {
        Timer::single_shot(Duration::ZERO, move || restore_login(cfg));
    } else {
        ctx.login_start(None);
    }
    let result = slint::run_event_loop_until_quit();
    ctx.player.shutdown();
    crate::crossfade::models::set_enabled(false);
    ctx.discord.set_enabled(false);
    ctx.st.borrow().transfers.stop();
    if ctx.volume_save.running() || ctx.eq_save.running() {
        ctx.st.borrow().cfg.save();
    }
    save_places(&ui, &places);
    if !crate::config::flush_on_exit(Duration::from_secs(5)) {
        eprintln!("Не удалось дождаться записи настроек при выходе");
    }
    #[cfg(any(windows, target_os = "macos"))]
    drop(ctx.media.take());
    sys::cleanup();
    result?;
    // Фоновые потоки (аудио, сеть, обложки) не ждём: иначе процесс может остаться
    // без окна и держать мьютекс, и следующий запуск молча закроется.
    std::process::exit(0)
}

impl DeviceLogin {
    fn verify(self, mut cfg: Config, alive: impl Fn() -> bool + Send + 'static) {
        let account = Api::new(&self.token.access).account();
        if !alive() {
            return;
        }
        let account = match account {
            Ok(account) => account,
            Err(error) => {
                let _ = slint::invoke_from_event_loop(move || {
                    if !alive() {
                        return;
                    }
                    with_ctx(|ctx| ctx.login_failed(error, Some(self)));
                });
                return;
            }
        };
        cfg.token = Some(self.token.access);
        cfg.refresh_token = self.token.refresh;
        cfg.token_expires = self
            .token
            .expires_in
            .map(|s| self.received.saturating_add(s));
        let sealed = cfg.seal_credentials();
        let _ = slint::invoke_from_event_loop(move || {
            if alive() {
                with_ctx(|ctx| ctx.finish_login(cfg, Some(sealed), Ok(account)));
            }
        });
    }
}

fn restore_login(mut cfg: Config) {
    std::thread::spawn(move || {
        let storage = cfg.resolve_login();
        let (renewed, account) = crate::auth::restore_account(&mut cfg);
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        if matches!(storage, LoginStorage::Unavailable) && matches!(account, Err(AccountError::Unauthorized)) {
            #[cfg(target_os = "macos")]
            let message =
                "Не удалось открыть файл сеанса. Проверьте права доступа и нажмите «Повторить».";
            #[cfg(target_os = "linux")]
            let message = "Связка ключей недоступна. Разблокируйте её и нажмите «Повторить».";
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|ctx| ctx.show_login_error(message, true));
            });
            return;
        }
        let sealed = match (renewed, storage) {
            _ if matches!(account, Err(AccountError::Forbidden | AccountError::Unauthorized)) => None,
            (true, _) => Some(cfg.seal_credentials()),
            #[cfg(not(target_os = "macos"))]
            (_, LoginStorage::NeedsSealing) => Some(cfg.seal_credentials()),
            _ => None,
        };
        let _ = slint::invoke_from_event_loop(move || {
            with_ctx(|ctx| ctx.finish_login(cfg, sealed, account));
        });
    });
}

/// Медиаклавиши и плеер в панели Linux. Команды выполняются так же, как кнопки в окне.
#[cfg(target_os = "linux")]
fn install_mpris(ui: &AppWindow, player: &Player) {
    let weak = ui.as_weak();
    let p = player.clone();
    crate::mpris::spawn(player.clone(), move |e| {
        let p = p.clone();
        let _ = weak.upgrade_in_event_loop(move |ui| {
            use crate::mpris::Event;
            let app = ui.global::<App>();
            match e {
                Event::PlayPause => app.invoke_play_pause(),
                Event::Play => play_from_controls(false),
                Event::Pause => p.send(Cmd::Pause),
                Event::Speed(index) => set_speed(&app, &p, index),
                Event::Repeat(mode) => p.send(Cmd::Repeat(mode)),
                Event::Shuffle(on) => p.send(Cmd::Shuffle(on)),
                Event::Next => p.send(Cmd::Next),
                Event::Prev => p.send(Cmd::Prev),
                Event::Seek { id, seconds } => p.send(Cmd::SeekTrack { id, seconds }),
                Event::SeekBy(sec) => p.send(Cmd::SeekBy(sec)),
                Event::Volume(v) => app.invoke_set_volume(v),
                Event::Raise => reveal(&ui),
                Event::Quit => quit(),
            }
        });
    });
}

#[cfg(any(not(target_os = "macos"), test))]
#[derive(Debug, PartialEq, Eq)]
enum CloseAction {
    Quit,
    Hide,
    Minimize,
}

#[cfg(any(not(target_os = "macos"), test))]
fn bind_close(
    ui: &AppWindow,
    ensure_icon: impl Fn() -> bool + 'static,
    apply: impl Fn(&AppWindow, CloseAction) + 'static,
) {
    let weak = ui.as_weak();
    ui.global::<App>().on_close(move || {
        let Some(ui) = weak.upgrade() else { return quit() };
        let app = ui.global::<App>();
        let action = if !app.get_tray() || !app.get_close_to_tray() {
            CloseAction::Quit
        } else if ensure_icon() {
            CloseAction::Hide
        } else {
            CloseAction::Minimize
        };
        apply(&ui, action);
    });
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = weak.upgrade() {
            ui.global::<App>().invoke_close();
        } else {
            quit();
        }
        slint::CloseRequestResponse::KeepWindowShown
    });
}

/// Спрятать окно в трей. На Wayland оно при этом уничтожается, поэтому место и размер
/// запоминаем сразу, а не при выходе.
#[cfg(not(target_os = "macos"))]
fn hide_to_tray(ui: &AppWindow, places: &Places) {
    save_places(ui, places);
    sys::hide(ui.window());
    sys::trim_memory();
}

#[cfg(windows)]
type TrayWindow = Option<*mut std::ffi::c_void>;
#[cfg(target_os = "linux")]
type TrayWindow = ();

#[cfg(not(target_os = "macos"))]
fn install_tray(ui: &AppWindow, player: &Player, places: &Rc<Places>) -> TrayWindow {
    let weak = ui.as_weak();
    let p = player.clone();
    let places = places.clone();
    crate::tray::install(
        move |e| {
            use crate::tray::Event;
            let Some(ui) = weak.upgrade() else { return };
            match e {
                Event::Toggle => {
                    if !sys::is_shown(ui.window()) {
                        reveal(&ui);
                    } else if sys::is_minimized(ui.window()) {
                        sys::raise(ui.window());
                    } else if cfg!(windows) {
                        ui.window().set_minimized(true);
                    } else if crate::tray::ensure_icon() {
                        hide_to_tray(&ui, &places);
                    }
                }
                Event::Show => reveal(&ui),
                Event::PlayPause => ui.global::<App>().invoke_play_pause(),
                #[cfg(windows)]
                Event::Pause => p.send(Cmd::Pause),
                Event::Prev => p.send(Cmd::Prev),
                Event::Next => p.send(Cmd::Next),
                Event::Updates => sys::open_url(concat!(env!("CARGO_PKG_REPOSITORY"), "/releases")),
                Event::Terms => sys::open_url("https://yandex.ru/legal/music_mobile_agreement/"),
                Event::Recommendations => sys::open_url("https://music.yandex.ru/legal/recommendations/ru/#music"),
                Event::Support => sys::open_url(SUPPORT_CHAT),
                Event::Quit => quit(),
            }
        },
        {
            let weak = ui.as_weak();
            #[cfg(windows)]
            let p = player.clone();
            move || {
                let ui = weak.upgrade();
                #[cfg(windows)]
                let (playing, track) = {
                    let state = p.state();
                    (state.playing, state.track.is_some())
                };
                #[cfg(target_os = "linux")]
                let (playing, track, lang) = ui.as_ref().map(|ui| {
                    let app = ui.global::<App>();
                    (app.get_playing(), app.get_has_track(), app.get_lang())
                }).unwrap_or_default();
                crate::tray::MenuState {
                    #[cfg(target_os = "linux")]
                    lang,
                    minimized: ui.as_ref().is_none_or(|ui| !sys::is_shown(ui.window()) || sys::is_minimized(ui.window())),
                    playing,
                    can_prev: track,
                    can_next: track,
                }
            }
        },
    )
}

// ---------- цвета волны и плеера ----------

fn hsl(c: [u8; 3]) -> (f32, f32, f32) {
    let (r, g, b) = (c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let l = (max + min) / 2.0;
    if max == min {
        return (0.0, 0.0, l * 100.0);
    }
    let d = max - min;
    let s = if l > 0.5 { d / (2.0 - max - min) } else { d / (max + min) };
    let h = if max == r {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if max == g {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    } * 60.0;
    (h.round(), (s * 100.0).round(), (l * 100.0).round())
}

fn from_hsl(h: f32, s: f32, l: f32) -> Color {
    let (s, l) = (s / 100.0, l / 100.0);
    let k = |n: f32| (n + h / 30.0) % 12.0;
    let a = s * l.min(1.0 - l);
    let f = |n: f32| l - a * (-1.0f32).max((k(n) - 3.0).min(9.0 - k(n)).min(1.0));
    Color::from_rgb_u8((f(0.0) * 255.0).round() as u8, (f(8.0) * 255.0).round() as u8, (f(4.0) * 255.0).round() as u8)
}

/// Фон плеера оригинала: тот же оттенок и насыщенность, светлота 20%.
fn player_tint(c: [u8; 3]) -> Color {
    let (h, s, _) = hsl(c);
    from_hsl(h, s, 20.0)
}

/// Корзина палитры «Моей волны» для цвета трека — как getVibePaletteColors.
fn vibe_bucket(c: Option<[u8; 3]>) -> &'static (&'static str, u16, u16, [u8; 3], [[u8; 3]; 16]) {
    use crate::palette::{BUCKETS, LIGHTNESS};
    let by_name = |n: &str| BUCKETS.iter().find(|b| b.0 == n);
    let fallback = by_name("slate").expect("slate");
    let Some(c) = c else { return fallback };
    let (h, s, l) = hsl(c);
    let found = if s > 0.0 {
        let h = h as u16;
        BUCKETS.iter().find(|b| if b.1 > b.2 { h >= b.1 || h <= b.2 } else { h >= b.1 && h <= b.2 })
    } else {
        let l = l as u8;
        let last = LIGHTNESS.len() - 1;
        LIGHTNESS
            .iter()
            .enumerate()
            .find(|(i, b)| if *i == last { l >= b.1 && l <= b.2 } else { l >= b.1 && l < b.2 })
            .and_then(|(_, b)| by_name(b.0))
    };
    found.unwrap_or(fallback)
}

/// Режим наложения luminosity: оттенок фона, яркость картинки.
fn recolor(src: &SharedPixelBuffer<Rgba8Pixel>, c: [u8; 3]) -> Image {
    let lum = |r: f32, g: f32, b: f32| 0.3 * r + 0.59 * g + 0.11 * b;
    let (cr, cg, cb) = (c[0] as f32 / 255.0, c[1] as f32 / 255.0, c[2] as f32 / 255.0);
    let cl = lum(cr, cg, cb);
    let mut out = SharedPixelBuffer::<Rgba8Pixel>::new(src.width(), src.height());
    for (o, p) in out.make_mut_slice().iter_mut().zip(src.as_slice()) {
        let l = lum(p.r as f32 / 255.0, p.g as f32 / 255.0, p.b as f32 / 255.0);
        let d = l - cl;
        let (mut r, mut g, mut b) = (cr + d, cg + d, cb + d);
        let ll = lum(r, g, b);
        let n = r.min(g).min(b);
        let x = r.max(g).max(b);
        if n < 0.0 {
            r = ll + (r - ll) * ll / (ll - n);
            g = ll + (g - ll) * ll / (ll - n);
            b = ll + (b - ll) * ll / (ll - n);
        }
        if x > 1.0 {
            r = ll + (r - ll) * (1.0 - ll) / (x - ll);
            g = ll + (g - ll) * (1.0 - ll) / (x - ll);
            b = ll + (b - ll) * (1.0 - ll) / (x - ll);
        }
        *o = Rgba8Pixel { r: (r * 255.0) as u8, g: (g * 255.0) as u8, b: (b * 255.0) as u8, a: p.a };
    }
    Image::from_rgba8(out)
}

fn fade_bottom(image: &Image) -> Image {
    let Some(mut buffer) = image.to_rgba8() else { return image.clone() };
    let (width, height) = (buffer.width() as usize, buffer.height() as usize);
    let pixels = buffer.make_mut_slice();
    for y in height * 6 / 10..height {
        let opacity = ((0.92 - y as f32 / height as f32) / 0.32).clamp(0.0, 1.0);
        let opacity = opacity * opacity * (3.0 - 2.0 * opacity);
        for pixel in &mut pixels[y * width..(y + 1) * width] {
            pixel.a = (f32::from(pixel.a) * opacity) as u8;
        }
    }
    Image::from_rgba8(buffer)
}

fn wave_fact_backdrop(window: &slint::Window) -> Option<Image> {
    let frame = window.take_snapshot().ok()?;
    let (width, height) = (frame.width(), frame.height());
    if width == 0 || height == 0 {
        return None;
    }
    let source = image::RgbaImage::from_raw(width, height, frame.as_bytes().to_vec())?;
    let scale = (640.0 / width.max(height) as f32).min(1.0);
    let scaled = image::imageops::resize(&source, (width as f32 * scale).round().max(1.0) as u32,
        (height as f32 * scale).round().max(1.0) as u32, image::imageops::FilterType::Triangle);
    let filtered = image::imageops::blur(&scaled, 20.0 * window.scale_factor() * scale);
    Some(Image::from_rgba8(SharedPixelBuffer::clone_from_slice(filtered.as_raw(), filtered.width(), filtered.height())))
}

const BLOB_URL: &str = "https://avatars.mds.yandex.net/get-music-misc/2419084/img.69c4e2a11982013a65e2121b/400x400";

fn card_from_artist(a: &crate::api::Artist) -> Card {
    Card {
        title: a.name.clone(),
        subtitle: String::new(),
        year: String::new(),
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: true,
        explicit: false,
        target: format!("artist:{}", a.id),
    }
}

fn card_from_album(a: &Album) -> Card {
    Card {
        title: a.title.clone(),
        subtitle: a.artists.clone(),
        year: a.year.map(|y| y.to_string()).unwrap_or_default(),
        likes: None,
        covers: a.cover.iter().cloned().collect(),
        round: false,
        explicit: false,
        target: format!("album:{}", a.id),
    }
}

fn card_from_playlist(p: &Playlist) -> Card {
    Card {
        title: p.title.clone(),
        subtitle: p.owner.clone(),
        year: String::new(),
        likes: None,
        covers: p.covers.clone(),
        round: false,
        explicit: false,
        target: format!("playlist:{}:{}", p.uid, p.kind),
    }
}

fn track_link(t: &Track) -> String {
    match &t.album_id {
        Some(a) => format!("https://music.yandex.ru/album/{a}/track/{}", t.id),
        None => format!("https://music.yandex.ru/track/{}", t.id),
    }
}

/// Код для вставки плеера на сайт, как в окне «HTML-код» оригинала.
fn iframe_code(path: &str, w: u32, h: u32, link: &str) -> String {
    format!(
        "<iframe frameborder=\"0\" allow=\"clipboard-write\" style=\"border:none;width:{w}px;height:{h}px;\" width=\"{w}\" height=\"{h}\" src=\"https://music.yandex.ru/iframe/{path}\">Слушайте {link} на Яндекс Музыке</iframe>"
    )
}

/// Имя файла или папки, которое Windows точно примет: без запрещённых и управляющих
/// символов, без точки и пробела в конце, не зарезервированное (CON, NUL, COM1…), не длиннее `max`.
fn file_name_max(s: &str, max: usize) -> String {
    let mut out: String = s
        .chars()
        .map(|c| if "\\/:*?\"<>|".contains(c) || (c as u32) < 0x20 { '_' } else { c })
        .collect();
    if out.chars().count() > max {
        out = out.chars().take(max).collect();
    }
    while out.len() > 254 { out.pop(); }
    let out = out.trim_end_matches(['.', ' ']).trim_start().to_string();
    if out.is_empty() {
        return "_".into();
    }
    let stem = out.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || stem.strip_prefix("COM").or_else(|| stem.strip_prefix("LPT"))
            .is_some_and(|number| matches!(number, "¹" | "²" | "³")
                || (number.len() == 1 && number.as_bytes()[0].is_ascii_digit()));
    if reserved || out.starts_with('.') {
        format!("_{out}")
    } else {
        out
    }
}

fn file_name(s: &str) -> String {
    file_name_max(s, 100)
}

impl Ctx {
    // ---------- вход ----------

    fn login_start(self: &Rc<Self>, pending: Option<DeviceLogin>) {
        static GEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let gen = GEN.fetch_add(1, Ordering::SeqCst) + 1;
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_logged_out(true);
        app.set_collection_color(Color::default());
        app.set_restoring_login(pending.is_some());
        app.set_login_retry(false);
        app.set_login_code(SharedString::new());
        app.set_login_error(SharedString::new());
        let cfg = self.st.borrow().cfg.clone();
        let weak = self.ui.clone();
        std::thread::spawn(move || {
            let alive = move || GEN.load(Ordering::SeqCst) == gen;
            if let Some(login) = pending {
                return login.verify(cfg, alive);
            }
            let set = move |code: String, err: String| {
                let w = weak.clone();
                let _ = slint::invoke_from_event_loop(move || {
                    if !alive() { return; }
                    if let Some(ui) = w.upgrade() {
                        let app = ui.global::<App>();
                        app.set_login_code(code.into());
                        app.set_login_error(err.into());
                    }
                });
            };
            let mut dc = match crate::auth::device_code() {
                Ok(dc) => dc,
                Err(e) => return set(String::new(), e),
            };
            set(dc.user_code.clone(), String::new());
            let Some(deadline) = Instant::now().checked_add(Duration::from_secs(dc.expires_in)) else {
                return set(String::new(), "Не удалось получить код входа".into());
            };
            while alive() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_secs(dc.interval).min(deadline.saturating_duration_since(Instant::now())));
                if Instant::now() >= deadline { break; }
                if !alive() {
                    return;
                }
                match dc.poll() {
                    crate::auth::Poll::Pending => continue,
                    crate::auth::Poll::Failed(e) => return set(String::new(), e),
                    crate::auth::Poll::Done(t) => {
                        if !alive() {
                            return;
                        }
                        let _ = slint::invoke_from_event_loop(move || {
                            if alive() { with_ctx(|c| c.ui().global::<App>().set_restoring_login(true)); }
                        });
                        return DeviceLogin {
                            token: t,
                            received: crate::config::now_secs(),
                        }
                        .verify(cfg, alive);
                    }
                }
            }
            if alive() {
                set(String::new(), "Код устарел".into());
            }
        });
    }

    fn finish_login(self: &Rc<Self>, cfg: Config, sealed: Option<bool>, account: Result<Account, AccountError>) {
        let token = cfg.token.clone();
        let saved = self.st.borrow_mut().cfg.apply_login(cfg, sealed);
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_restoring_login(false);
        app.set_login_code(SharedString::new());
        match (account, token) {
            (Ok(account), Some(token)) => {
                self.st.borrow_mut().uid = account.uid.clone();
                app.set_logged_out(false);
                self.player.send(Cmd::Login { token, account });
                if !saved {
                    self.toast("Сеанс не сохранён. При следующем запуске потребуется вход");
                }
            }
            (Err(AccountError::Unauthorized), _) | (Ok(_), None) => self.login_start(None),
            (Err(error), _) => self.login_failed(error, None),
        }
    }

    fn login_failed(&self, error: AccountError, device: Option<DeviceLogin>) {
        self.st.borrow_mut().pending_login = if matches!(error, AccountError::Unavailable(_)) {
            device
        } else {
            None
        };
        match error {
            AccountError::Unauthorized => self.show_login_error(
                "Яндекс Музыка не приняла этот вход. Получите новый код.",
                false,
            ),
            AccountError::Forbidden => {
                self.show_login_error("Яндекс Музыка отклонила запрос аккаунта (403)", false)
            }
            AccountError::Unavailable(error) => {
                log(format!("Вход: {error}"));
                self.show_login_error("Не удалось подключиться к Яндекс Музыке", true);
            }
        }
    }

    fn show_login_error(&self, message: &str, retry_account: bool) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_restoring_login(false);
        app.set_login_code(SharedString::new());
        app.set_login_retry(retry_account);
        app.set_login_error(message.into());
    }

    fn login_or_retry(self: &Rc<Self>, fresh: bool) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if !app.get_logged_out() || app.get_restoring_login() || app.get_login_error().is_empty() {
            return;
        }
        let pending = self.st.borrow_mut().pending_login.take();
        if app.get_login_retry() && !fresh && pending.is_none() {
            app.set_restoring_login(true);
            restore_login(self.st.borrow().cfg.clone());
        } else {
            self.login_start(if fresh { None } else { pending });
        }
    }

    fn logout(self: &Rc<Self>) {
        let token = self.st.borrow().cfg.token.clone();
        if !self.st.borrow_mut().cfg.forget_login() {
            self.toast("Не удалось удалить данные входа. Повторите выход");
            return;
        }
        self.end_session();
        if let Some(token) = token {
            std::thread::spawn(move || match crate::auth::revoke(&token) {
                Ok(()) => log("выход: токен отозван"),
                Err(e) => log(format!("выход: токен не отозван: {e}")),
            });
        }
        self.login_start(None);
    }

    fn end_session(self: &Rc<Self>) {
        self.player.send(Cmd::Logout);
        self.reset_lyrics();
        self.reset_landing();
        self.library_open(-1);
        self.st.borrow_mut().transfers.reset();
        self.leave_downloads();
        self.st.borrow_mut().downloads = Default::default();
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_transfer_active(false);
        app.set_transfer_progress(0.0);
        app.set_transfer_retry(SharedString::new());
        app.set_downloads_status(SharedString::new());
        {
            let mut st = self.st.borrow_mut();
            if let Some(net) = st.net.take() {
                net.end_session();
            }
            st.queue_snapshot = None;
            st.wave_filters = WaveFilters::default();
            st.rename_key = None;
            st.quick = Default::default();
            st.toast_timer = None;
            st.grid_tab = 0;
            st.album_tab = 0;
            st.pl_tab = 0;
            st.pending_list = None;
            st.liked_artists.clear();
            st.liked_albums.clear();
            st.liked_playlists.clear();
            st.pending_entities.clear();
            st.playlist_edits = Default::default();
            st.entity_changes.clear();
            st.account_reads = Default::default();
            st.wheel.clear();
            st.cards.clear();
            st.grids.clear();
            st.grid_key = None;
            st.tile_request.cancel();
            st.tiles = None;
            st.grid.clear();
            st.coll_shown = None;
            st.search_timer = None;
            st.search_shown = None;
            st.results_key = None;
            st.results_shown = None;
            st.results.clear();
            st.menu_track = None;
            st.menu_origin = None;
            st.menu_playlists.clear();
            st.trailer = None;
            st.list_key = None;
            st.artist_key = None;
            st.playlists.clear();
            st.albums.clear();
            st.chart = Arc::default();
            st.artist_tracks.clear();
            st.started = false;
            st.uid.clear();
            st.wave_filter_request += 1;
            st.wave_filters_applying = false;
            st.wave_rooms.clear();
            st.wave_room_request = None;
            st.pins.clear();
            st.search_suggestions_shown = None;
            st.history.clear();
            st.forward.clear();
        }
        self.images.end_session();
        self.clear_current_track(&app);
        app.set_logged_out(true);
        app.set_login(SharedString::new());
        app.set_plus(false);
        app.set_account_open(false);
        app.set_account_sub(-1);
        app.set_star_prompt(false);
        app.set_has_track(false);
        app.set_playing(false);
        app.set_loading(false);
        app.set_can_prev(false);
        app.set_local_track(false);
        app.set_duration(0.0);
        app.set_position(0.0);
        app.set_source_title(SharedString::new());
        app.set_wave_context(false);
        app.set_queue_title(SharedString::new());
        app.set_queue_header(SharedString::new());
        app.set_queue(ModelRc::default());
        app.set_toast(SharedString::new());
        app.set_toast_has_cover(false);
        app.set_toast_cover(Image::default());
        app.set_cover_view(Image::default());
        app.set_menu_items(ModelRc::default());
        app.set_menu_playlists(ModelRc::default());
        app.set_submenu_open(-1);
        app.set_quick_open(false);
        app.set_quick_text(SharedString::new());
        app.set_quick_status(SharedString::new());
        app.set_quick_items(ModelRc::default());
        app.set_pinned(false);
        app.set_list_title(SharedString::new());
        app.set_list_filter(SharedString::new());
        app.set_list_edit(0);
        app.set_list_own(false);
        app.set_list_liked(false);
        app.set_list_desc(SharedString::new());
        app.set_list_desc_raw(SharedString::new());
        app.set_list_meta(SharedString::new());
        app.set_list_artists(ModelRc::default());
        app.set_likes_subtitle(SharedString::new());
        app.set_playlist_tabs(ModelRc::default());
        app.set_album_tabs(ModelRc::default());
        app.set_wave_fact_open(false);
        app.set_wave_fact_backdrop(Image::default());
        app.set_wave_filters_loading(false);
        app.set_wave_filters_error(SharedString::new());
        app.set_wave_filter_groups(ModelRc::default());
        app.set_wave_rooms_error(SharedString::new());
        app.set_wheel(ModelRc::default());
        app.set_search_text(SharedString::new());
        app.set_searching(false);
        app.set_menu_open(false);
        Self::show_reduction(&app, false);
        app.set_wave_filters_open(false);
        app.set_wave_rooms_open(false);
        app.set_wave_rooms_busy(false);
        app.set_wave_rooms(ModelRc::default());
        app.set_avatar(Image::default());
        app.set_pins(ModelRc::default());
        app.set_search_suggest(ModelRc::default());
        app.set_search_suggest_loading(false);
        app.set_fullscreen(false);
        self.navigate(Page::Wave, None, false);
    }

    fn menu_entry(&self, id: &str, text: &str, icon: Image, submenu: bool) -> MenuEntry {
        MenuEntry { id: id.into(), text: crate::i18n::tr(text).into(), icon, submenu }
    }

    // ---------- карточки ----------

    fn card_model(&self, block: &str, cards: &[Card], css: f32) -> ModelRc<CardItem> {
        let shelf = card_tiles::Shelf::new(cards, css);
        let rows = shelf.rows.clone();
        let old = self.st.borrow_mut().cards.insert(block.to_owned(), shelf);
        if old.is_some() {
            drop(old);
            self.images.prune();
        }
        if block == "ar-release" {
            self.visible_shelf(block, 0, 1);
        }
        rows
    }

    fn track_model(self: &Rc<Self>, tracks: &[Track]) -> ModelRc<TrackItem> {
        let model = Rc::new(VecModel::from(tracks.iter().map(|t| self.track_item(t)).collect::<Vec<_>>()));
        let px = self.size_for(40.0);
        for (i, t) in tracks.iter().enumerate() {
            let weak = Rc::downgrade(&model);
            self.images.track_in(&model, t, px, move |image| {
                let Some(rows) = weak.upgrade() else { return };
                if let Some(mut item) = rows.row_data(i) {
                    item.cover = image.clone();
                    rows.set_row_data(i, item);
                }
            });
        }
        ModelRc::from(model)
    }

    fn open_target(self: &Rc<Self>, target: &str, title: &str) {
        let (kind, _) = target.split_once(':').unwrap_or(("", ""));
        match kind {
            "album" | "playlist" => self.navigate(Page::List, Some(target.to_string()), true),
            "artist" => self.navigate(Page::Artist, Some(target.to_string()), true),
            "tag" => self.navigate(Page::Search, Some(title.to_owned()), true),
            _ => {}
        }
    }

    fn open_card(self: &Rc<Self>, block: &str, i: usize) {
        match block {
            "chart" => return self.navigate(Page::Chart, None, true),
            "artist-tracks" => {
                if let Some((id, _)) = self.current_artist() {
                    self.navigate(Page::List, Some(format!("artist-tracks:{id}")), true);
                }
                return;
            }
            "artist-more" => {
                let (x, y) = (self.ui().window().size().width as f32 / self.ui().window().scale_factor() / 2.0, 300.0);
                return self.open_artist_menu(x, y);
            }
            _ => {}
        }
        let card = {
            let st = self.st.borrow();
            match block {
                "grid" | "my-artists" => st.tiles.as_ref().and_then(|v| v.get(block, i)),
                _ => st.cards.get(block).and_then(|shelf| shelf.cards.get(i)),
            }.cloned()
        };
        if let Some(c) = card {
            self.open_target(&c.target, &c.title);
        }
    }

    // ---------- поиск ----------

    fn refresh_search(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_searching() { return; }
        let Some(net) = self.st.borrow().net.clone() else { return };
        self.refresh_search_suggestions(&net);
        match net.get("search-landing") {
            None => app.set_search_loading(true),
            Some(Err(e)) => {
                app.set_search_loading(false);
                self.toast(format!("Не удалось загрузить поиск: {e}"));
            }
            Some(Ok(data)) => {
                app.set_search_loading(false);
                if self.st.borrow().search_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                self.st.borrow_mut().search_shown = Some(data.clone());
                let Data::SearchLanding(l) = &*data else { return };
                app.set_search_mixes(self.card_model("search-mixes", &l.mixes, 112.0));
                app.set_search_missed(self.card_model("search-missed", &l.missed, 186.0));
                app.set_search_newpl(self.card_model("search-newpl", &l.new_playlists, 186.0));
                app.set_search_history(self.card_model("search-history", &l.history, 186.0));
                let tracks: Arc<[Track]> = l.chart.iter().map(|c| c.track.clone()).collect();
                let rows = Rc::new(VecModel::from(
                    l.chart
                        .iter()
                        .take(8)
                        .map(|c| ChartRow {
                            item: self.track_item(&c.track),
                            pos: c.position.to_string().into(),
                            trend: match c.progress.as_str() {
                                "up" => 2,
                                "down" => 3,
                                "new" => 4,
                                _ => 1,
                            },
                        })
                        .collect::<Vec<_>>(),
                ));
                self.images
                    .release_models(&[app.get_search_chart().as_any()]);
                for (i, t) in tracks.iter().take(rows.row_count()).enumerate() {
                    let Some(uri) = t.cover.as_deref() else {
                        continue;
                    };
                    let size = self.size_for(40.0);
                    let weak = Rc::downgrade(&rows);
                    self.images.for_model(&rows, &crate::api::pic(uri, size), size, move |img| {
                        let Some(m) = weak.upgrade() else { return };
                        if let Some(mut r) = m.row_data(i) {
                            r.item.cover = img.clone();
                            m.set_row_data(i, r);
                        }
                    });
                }
                app.set_search_chart(ModelRc::from(rows));
                self.st.borrow_mut().chart = tracks;
            }
        }
    }

    fn refresh_search_suggestions(&self, net: &Net) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let data = net.get("search-suggestions");
        app.set_search_suggest_loading(net.is_loading("search-suggestions"));
        let Some(Ok(data)) = data else { return };
        let Data::SearchSuggestions(suggestions) = &*data else { return };
        if self.st.borrow().search_suggestions_shown.as_ref().is_some_and(|shown| Arc::ptr_eq(shown, &data)) {
            return;
        }
        self.st.borrow_mut().search_suggestions_shown = Some(data.clone());
        let items = suggestions.iter().map(|text| SharedString::from(text.as_str())).collect::<Vec<_>>();
        app.set_search_suggest(ModelRc::from(Rc::new(VecModel::from(items))));
        let has_covers = app.get_search_suggest_cover_dark().size().width > 0 && app.get_search_suggest_cover_light().size().width > 0;
        if suggestions.is_empty() || has_covers {
            return;
        }
        let size = self.size_for(64.0);
        for (dark, uri) in [
            (true, "avatars.mds.yandex.net/get-music-misc/28592/img.69dcb1ef3dacc851cba63a44/%%"),
            (false, "avatars.mds.yandex.net/get-music-misc/34161/img.69daa855b357516550b967b1/%%"),
        ] {
            let weak = self.ui.clone();
            self.images.get(&crate::api::pic(uri, size), size, move |image| {
                if let Some(ui) = weak.upgrade() {
                    let app = ui.global::<App>();
                    if dark {
                        app.set_search_suggest_cover_dark(image.clone());
                    } else {
                        app.set_search_suggest_cover_light(image.clone());
                    }
                }
            });
        }
    }

    fn reload_search_suggestions(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_search_suggest_loading() {
            return;
        }
        let Some(net) = self.st.borrow().net.clone() else { return };
        net.refresh("search-suggestions");
        self.refresh_search_suggestions(&net);
    }

    fn clear_results(&self, app: &App) {
        {
            let mut st = self.st.borrow_mut();
            st.search_timer = None;
            st.results_key = None;
            st.results_shown = None;
            st.results.clear();
            for block in ["sr-artists", "sr-albums", "sr-playlists"] {
                st.cards.remove(block);
            }
        }
        self.images.release_models(&[app.get_sr_tracks().as_any()]);
        app.set_sr_tracks(ModelRc::default());
        app.set_sr_artists(ModelRc::default());
        app.set_sr_albums(ModelRc::default());
        app.set_sr_playlists(ModelRc::default());
        app.set_results_failed(false);
        app.set_results_loading(false);
    }

    fn search(self: &Rc<Self>, text: &str, delayed: bool) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let text = text.trim();
        app.set_searching(!text.is_empty());
        if text.is_empty() || app.get_page() != Page::Search {
            self.clear_results(&app);
            self.retain_searches();
            if app.get_page() == Page::Search { self.refresh_search(); }
            return;
        }
        let key = format!("search:all:{text}");
        let same = self.st.borrow().results_key.as_ref() == Some(&key);
        if same && !app.get_results_failed() && (delayed || self.st.borrow().search_timer.is_none()) {
            return;
        }
        self.clear_results(&app);
        app.set_results_loading(true);
        if let Some(net) = self.st.borrow().net.as_ref() { net.retry_failed(&key); }
        self.st.borrow_mut().results_key = Some(key);
        self.retain_searches();
        if delayed {
            let timer = Timer::default();
            timer.start(TimerMode::SingleShot, Duration::from_millis(350), || with_ctx(|ctx| {
                ctx.st.borrow_mut().search_timer = None;
                ctx.refresh_results();
            }));
            self.st.borrow_mut().search_timer = Some(timer);
        } else {
            self.refresh_results();
        }
    }

    fn refresh_results(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (net, key) = {
            let st = self.st.borrow();
            if app.get_page() != Page::Search || st.search_timer.is_some() { return; }
            (st.net.clone(), st.results_key.clone())
        };
        let (Some(net), Some(key)) = (net, key) else { return };
        match net.get(&key) {
            None => app.set_results_loading(true),
            Some(Err(_)) => {
                app.set_results_loading(false);
                app.set_results_failed(true);
            }
            Some(Ok(data)) => {
                app.set_results_loading(false);
                app.set_results_failed(false);
                if self.st.borrow().results_shown.as_ref().is_some_and(|d| Arc::ptr_eq(d, &data)) {
                    return;
                }
                self.st.borrow_mut().results_shown = Some(data.clone());
                let Data::Search(s) = &*data else { return };
                let tracks = &s.tracks[..s.tracks.len().min(8)];
                app.set_sr_tracks(self.track_model(tracks));
                let artists: Vec<Card> = s.artists.iter().map(card_from_artist).collect();
                let albums: Vec<Card> = s.albums.iter().map(card_from_album).collect();
                let pls: Vec<Card> = s.playlists.iter().map(card_from_playlist).collect();
                app.set_sr_artists(self.card_model("sr-artists", &artists, 186.0));
                app.set_sr_albums(self.card_model("sr-albums", &albums, 186.0));
                app.set_sr_playlists(self.card_model("sr-playlists", &pls, 186.0));
                self.st.borrow_mut().results = tracks.to_vec();
            }
        }
    }

    // ---------- исполнитель ----------

    fn clear_artist_view(app: &App) {
        app.set_ar_failed(false);
        app.set_ar_loading(true);
        app.set_ar_name(SharedString::new());
        app.set_ar_listeners(SharedString::new());
        app.set_ar_cover(Image::default());
        app.set_ar_familiar(SharedString::new());
        app.set_ar_current(-1);
        app.set_ar_liked(false);
        app.set_ar_pinned(false);
        app.set_ar_popular(ModelRc::default());
        for f in [
            App::set_ar_release,
            App::set_ar_studio,
            App::set_ar_albums,
            App::set_ar_playlists,
            App::set_ar_compilations,
            App::set_ar_similar,
        ] {
            f(app, ModelRc::default());
        }
        app.set_ar_tint(Color::from_argb_u8(0, 0, 0, 0));
    }

    fn refresh_artist(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let (net, key) = {
            let st = self.st.borrow();
            (st.net.clone(), st.artist_key.clone())
        };
        let (Some(net), Some(key)) = (net, key) else { return };
        match net.get(&key) {
            None => {
                app.set_ar_failed(false);
                app.set_ar_loading(true);
            }
            Some(Err(e)) => {
                if !app.get_ar_failed() {
                    log(format!("Не удалось загрузить исполнителя: {e}"));
                    Self::clear_artist_view(&app);
                    app.set_ar_loading(false);
                    app.set_ar_failed(true);
                }
            }
            Some(Ok(data)) => {
                app.set_ar_loading(false);
                app.set_ar_failed(false);
                let Data::Artist(a) = &*data else { return };
                let (cover_changed, tracks_changed) = {
                    let mut st = self.st.borrow_mut();
                    if st
                        .artist_shown
                        .as_ref()
                        .is_some_and(|d| Arc::ptr_eq(d, &data))
                    {
                        return;
                    }
                    let (cover, tracks) = match st.artist_shown.as_deref() {
                        Some(Data::Artist(old)) => (
                            old.cover != a.cover || old.id != a.id,
                            old.popular != a.popular,
                        ),
                        _ => (true, true),
                    };
                    st.artist_shown = Some(data.clone());
                    (cover, tracks)
                };
                if cover_changed {
                    app.set_ar_cover(Image::default());
                }
                app.set_ar_name(a.name.clone().into());
                app.set_ar_listeners(a.listeners.map(crate::net::listeners_word).unwrap_or_default().into());
                app.set_ar_tint(a.color.map(|c| Color::from_argb_u8(178, c[0], c[1], c[2])).unwrap_or(Color::from_argb_u8(0, 0, 0, 0)));
                app.set_ar_liked(self.st.borrow().liked_artists.contains(&a.id));
                app.set_ar_pinned(self.is_pinned(&key));
                if tracks_changed {
                    app.set_ar_popular(self.track_model(&a.popular));
                    self.st.borrow_mut().artist_tracks = a.popular.clone();
                }
                let fam = if a.familiar_tracks > 0 || a.familiar_albums > 0 {
                    let mut s = tracks_word(a.familiar_tracks);
                    if a.familiar_albums > 0 {
                        s.push_str(&format!(" • {} {}", a.familiar_albums, plural(a.familiar_albums, "альбом", "альбома", "альбомов")));
                    }
                    s
                } else {
                    String::new()
                };
                app.set_ar_familiar(fam.into());
                app.set_ar_release(self.card_model("ar-release", a.release.as_slice(), 204.0));
                app.set_ar_studio(self.card_model("ar-studio", &a.studio, 191.0));
                app.set_ar_albums(self.card_model("ar-albums", &a.albums, 191.0));
                app.set_ar_playlists(self.card_model("ar-playlists", &a.playlists, 191.0));
                app.set_ar_compilations(self.card_model("ar-compilations", &a.compilations, 191.0));
                app.set_ar_similar(self.card_model("ar-similar", &a.similar, 191.0));
                if let Some(uri) = a.cover.as_ref().filter(|_| cover_changed) {
                    let size = self.size_for(204.0);
                    let w = self.ui.clone();
                    let k = key.clone();
                    self.images.get_cancellable(&crate::api::pic(uri, size), size, move |img| {
                        with_ctx(|c| {
                            if c.st.borrow().artist_key.as_deref() == Some(k.as_str()) {
                                if let Some(ui) = w.upgrade() {
                                    ui.global::<App>().set_ar_cover(img.clone());
                                }
                            }
                        })
                    });
                }
                let s = self.player.state();
                self.show_artist_current(&s.source, s.track.as_ref());
            }
        }
    }

    fn current_artist(&self) -> Option<(String, String)> {
        let data = self.st.borrow().artist_shown.clone()?;
        let Data::Artist(a) = &*data else { return None };
        Some((a.id.clone(), a.name.clone()))
    }

    fn artist_row(&self, source: &Source, track: Option<&Track>) -> Option<usize> {
        let Source::List { kind: ListKind::Artist, id, .. } = source else { return None };
        let track = track?;
        let st = self.st.borrow();
        let Data::Artist(artist) = st.artist_shown.as_deref()? else { return None };
        if artist.id != *id { return None; }
        st.artist_tracks.iter().position(|x| x.id == track.id)
    }

    fn show_artist_current(&self, source: &Source, track: Option<&Track>) {
        let index = self.artist_row(source, track).map_or(-1, |i| i as i32);
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_ar_current() != index { app.set_ar_current(index); }
    }

    fn play_search_track(self: &Rc<Self>, track: Track, toggle_current: bool) {
        let s = self.player.state();
        let same = matches!(&s.source, Source::Seed { station, .. } if station.strip_prefix("track:") == Some(track.id.as_str()))
            && s.track.as_ref().is_some_and(|current| current.id == track.id);
        if same && toggle_current {
            self.player.send(Cmd::PlayPause);
            return;
        }
        self.player.send(if same { Cmd::Resume } else { Cmd::TrackWave(track) });
        self.show_started();
    }

    fn enqueue(self: &Rc<Self>, track: Track, next: bool, message: &'static str) {
        if track.explicit && !self.ui().global::<App>().get_allow_explicit() {
            return self.toast("Треки 18+ можно включить в меню профиля");
        }
        self.player.send(Cmd::Enqueue { track, next });
        self.toast(message);
    }

    fn play_tracks(
        self: &Rc<Self>,
        tracks: Arc<[Track]>,
        start: usize,
        kind: ListKind,
        id: &str,
        title: &str,
    ) {
        let Some(next) = tracks.get(start) else {
            return;
        };
        let s = self.player.state();
        if matches!(&s.source, Source::List { kind: k, id: key, .. } if *k == kind && key == id)
            && s.track
                .as_ref()
                .is_some_and(|t| t.id == next.id && t.queue_index.is_none_or(|i| i == start))
            && s.list_origin
                .as_ref()
                .and_then(std::sync::Weak::upgrade)
                .is_some_and(|current| Arc::ptr_eq(&current, &tracks) || current == tracks)
        {
            self.player.send(Cmd::PlayPause);
            return;
        }
        self.player.send(Cmd::PlayList {
            source: Source::List { kind, id: id.to_string(), title: title.to_string() },
            tracks,
            start,
            selected: true,
            after: After::Wave(Source::Wave),
        });
        self.show_started();
    }

    // ---------- меню трека ----------

    fn open_track_menu(self: &Rc<Self>, x: f32, y: f32) {
        let Some(t) = self.st.borrow().displayed_track.clone() else { return };
        self.open_menu_for(t, x, y, false);
    }

    fn open_menu_for(self: &Rc<Self>, t: Track, x: f32, y: f32, below: bool) {
        self.st.borrow_mut().menu_origin = None;
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let current = self.player.state().track.is_some_and(|c| c.id == t.id);
        if t.local.is_some() {
            let mut items = Vec::new();
            if ui.global::<App>().get_has_track() {
                if !current {
                    items.push(self.menu_entry("next", "Играть следующим", icons.get_m_play_next(), false));
                }
                items.push(self.menu_entry("last", "Добавить в конец очереди", icons.get_m_play_last(), false));
            }
            items.push(self.menu_entry("folder", "Открыть папку трека", icons.get_folder(), false));
            items.push(self.menu_entry("path", "Скопировать путь к файлу", icons.get_m_link(), false));
            self.st.borrow_mut().menu_track = Some(t);
            self.show_menu(items, x, y, below);
            return;
        }
        let liked = self.player.is_liked(&t.id);
        let mut items = vec![
            self.menu_entry("like", if liked { "Удалить из «Мне нравится»" } else { "Нравится" }, if liked { icons.get_m_liked() } else { icons.get_m_like() }, false),
            self.menu_entry("trailer", "Трейлер", icons.get_m_trailer(), false),
            self.menu_entry("vibe", "Моя волна по треку", icons.get_m_vibe(), false),
            self.menu_entry("download", "Скачать", icons.get_m_download(), false),
            self.menu_entry("next", "Играть следующим", icons.get_m_play_next(), false),
            self.menu_entry("last", "Добавить в конец очереди", icons.get_m_play_last(), false),
        ];
        if current {
            items.push(self.menu_entry("dislike", "Не нравится", icons.get_m_dislike(), false));
        }
        items.push(self.menu_entry("playlist", "Добавить в плейлист", icons.get_m_add_playlist(), true));
        if current && crate::anticensor::has_lyrics(&t) {
            items.push(self.menu_entry("lyrics", "Показать текст песни", icons.get_m_lyrics(), false));
        }
        items.push(self.menu_entry("share", "Поделиться", icons.get_m_share(), true));
        if t.album_id.is_some() {
            items.push(self.menu_entry("album", "Перейти к альбому", icons.get_m_album(), false));
        }
        if !t.artist_list.is_empty() {
            items.push(self.menu_entry("artist", "Перейти к исполнителю", icons.get_m_artist(), false));
        }
        if t.artist_list.iter().any(|a| !a.id.is_empty()) {
            items.push(self.menu_entry("choose-block", "Фильтр исполнителей", icons.get_m_dislike(), false));
        }
        items.push(self.menu_entry("info", "О треке", icons.get_m_info(), false));
        items.push(self.menu_entry("complain", "Сообщить о проблеме", icons.get_m_complain(), false));
        self.st.borrow_mut().menu_track = Some(t);
        self.show_menu(items, x, y, below);
        self.load_menu_playlists();
    }

    fn account_action(self: &Rc<Self>, id: &str) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if let Some(l) = id.strip_prefix("lang:") {
            crate::api::set_lang(l);
            crate::i18n::set_lang(l);
            app.set_lang(l.into());
            ui.global::<T>().set_lang(l.into());
            let mut st = self.st.borrow_mut();
            st.cfg.lang = l.to_string();
            st.cfg.save();
            return;
        }
        if let Some(mode) = id.strip_prefix("theme:") {
            let dark = match mode {
                "dark" => true,
                "light" => false,
                _ => system_dark(),
            };
            app.set_theme_mode(mode.into());
            {
                let mut st = self.st.borrow_mut();
                st.dark = dark;
                st.cfg.theme = mode.to_string();
                st.cfg.save();
            }
            ui.global::<Theme>().set_dark(app.get_page() == Page::Wave || dark);
            return;
        }
        if id == "explicit" {
            let allow = !app.get_allow_explicit();
            app.set_allow_explicit(allow);
            self.player.send(Cmd::AllowExplicit(allow));
            let mut st = self.st.borrow_mut();
            st.cfg.allow_explicit = allow;
            st.cfg.save();
            drop(st);
            crate::api::ALLOW_EXPLICIT.store(allow, Ordering::Relaxed);
            crate::anticensor::invalidate();
            self.catalog_changed();
            return;
        }
        app.set_account_open(false);
        match id {
            "account" => sys::open_url("https://id.yandex.ru"),
            "settings" => self.navigate(Page::Settings, None, true),
            "support" => sys::open_url(SUPPORT_CHAT),
            _ => {}
        }
    }

    fn change_rules(&self, edit: impl FnOnce(&mut crate::playback_rules::PlaybackRules)) {
        let mut st = self.st.borrow_mut();
        edit(&mut st.cfg.playback_rules);
        show_playback_rules(&self.ui().global::<App>(), &st.cfg.playback_rules);
        self.player.send(Cmd::Rules(st.cfg.playback_rules.clone()));
        st.cfg.save();
    }

    fn toggle_block(&self, id: &str, name: &str) {
        self.change_rules(|rules| {
            if rules.blocked.remove(id).is_none() {
                rules.blocked.insert(id.to_owned(), name.to_owned());
            }
        });
    }

    fn show_reduction(app: &App, on: bool) {
        app.set_less_ai(on);
        crate::api::LESS_AI.store(on, Ordering::Relaxed);
    }

    fn save_reduction(self: &Rc<Self>, net: Net, on: bool) {
        let Some(load) = self.st.borrow_mut().account_reads.reduction.begin(!on) else {
            return;
        };
        crate::net::background(move || {
            let actual = match net.api.set_account_setting(
                "aiContentReductionEnabled",
                if on { "true" } else { "false" },
                &load,
            ) {
                Ok(()) => Some(on),
                Err(_) if load.cancelled() => return,
                Err(e) => {
                    log(format!("Не удалось сохранить настройку: {e}"));
                    net.api
                        .account_settings(&load)
                        .ok()
                        .and_then(|v| v.get("aiContentReductionEnabled")?.as_bool())
                }
            };
            if load.cancelled() {
                return;
            }
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    if !c.current_session(&net) {
                        return;
                    }
                    let ui = c.ui();
                    let app = ui.global::<App>();
                    let desired = app.get_less_ai();
                    let action =
                        c.st.borrow_mut()
                            .account_reads
                            .reduction
                            .finish(on, desired, actual);
                    match action {
                        PreferenceAction::SaveLatest => c.save_reduction(net, desired),
                        PreferenceAction::Restore(value) => {
                            Self::show_reduction(&app, value);
                            c.toast("Не удалось сохранить настройку");
                        }
                        PreferenceAction::Done => {}
                    }
                })
            });
        });
    }

    fn setting(self: &Rc<Self>, id: &str) {
        if id == "speed" {
            let ui = self.ui();
            let app = ui.global::<App>();
            let i = (app.get_speed_index() as usize + 1) % crate::player::SPEEDS.len();
            set_speed(&app, &self.player, i);
            return;
        }
        if let Some(artist) = id.strip_prefix("unblock:") {
            self.change_rules(|r| { r.blocked.remove(artist); });
            return;
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        match id {
            "unique-wave" => self.change_rules(|r| r.unique_wave = !r.unique_wave),
            "anticensor" => {
                let mut st = self.st.borrow_mut();
                st.cfg.anticensor = !st.cfg.anticensor;
                crate::anticensor::set_enabled(st.cfg.anticensor);
                app.set_anticensor(st.cfg.anticensor);
                self.player.send(Cmd::Anticensor(st.cfg.anticensor));
                st.cfg.save();
                drop(st);
                self.catalog_changed();
            }
            "update-catalog" => {
                if app.get_catalog_updating() { return; }
                app.set_catalog_updating(true);
                std::thread::spawn(|| {
                    let result = crate::anticensor::refresh();
                    let _ = slint::invoke_from_event_loop(move || with_ctx(|ctx| {
                        let ui = ctx.ui();
                        let app = ui.global::<App>();
                        app.set_catalog_updating(false);
                        match result {
                            Ok(count) => {
                                app.set_catalog_count(count as i32);
                                ctx.player.send(Cmd::CatalogUpdated);
                                ctx.catalog_changed();
                                ctx.toast("Каталог обновлён");
                            }
                            Err(error) => {
                                crate::config::log(format!("анти-цензура: {error}"));
                                ctx.toast("Не удалось обновить каталог. Доступна предыдущая версия");
                            }
                        }
                    }));
                });
            }
            "advanced-automix" => {
                let mut st = self.st.borrow_mut();
                st.cfg.advanced_automix = !st.cfg.advanced_automix;
                app.set_advanced_automix(st.cfg.advanced_automix);
                crate::crossfade::models::set_enabled(st.cfg.crossfade && st.cfg.advanced_automix);
                self.player.send(Cmd::AdvancedAutomix);
                st.cfg.save();
            }
            "crossfade" => {
                let mut st = self.st.borrow_mut();
                st.cfg.crossfade = !st.cfg.crossfade;
                app.set_crossfade(st.cfg.crossfade);
                crate::crossfade::models::set_enabled(st.cfg.crossfade && st.cfg.advanced_automix);
                self.player.send(Cmd::Crossfade(if st.cfg.crossfade { st.cfg.crossfade_seconds.clamp(1, 24) } else { 0 }));
                st.cfg.save();
            }
            "block-features" => self.change_rules(|r| r.block_features = !r.block_features),
            "skip-speed" => self.change_rules(|r| r.skip_speed = !r.skip_speed),
            "skip-remix" => self.change_rules(|r| r.skip_remix = !r.skip_remix),
            "skip-live" => self.change_rules(|r| r.skip_live = !r.skip_live),
            "stop-at-end" => self.change_rules(|r| r.stop_at_end = !r.stop_at_end),
            "clear" => {
                self.images.clear();
                sys::release_memory();
                self.toast("Память очищена");
            }
            "mode:smooth" | "mode:lite" => {
                let lite = id == "mode:lite";
                apply_mode(&ui, lite);
                self.lite.set(lite);
                self.images.set_lite(lite);
                if lite {
                    sys::release_memory();
                }
                let mut st = self.st.borrow_mut();
                st.cfg.mode = if lite { "lite" } else { "smooth" }.to_string();
                st.cfg.save();
            }
            "less-ai" => {
                let Some(net) = self.st.borrow().net.clone() else {
                    return;
                };
                let on = !app.get_less_ai();
                Self::show_reduction(&app, on);
                self.save_reduction(net, on);
            }
            "download-dir" => {
                if self.st.borrow().transfers.running() {
                    self.toast("Сначала остановите скачивание");
                    return;
                }
                let cur = music_dir(&self.st.borrow().cfg).display().to_string();
                let choice = sys::pick_folder(ui.window(), &crate::i18n::tr("Папка для скачивания"), &cur);
                #[cfg(target_os = "linux")]
                let Some(choice) = choice else {
                    app.set_folder_path(cur.into());
                    app.set_folder_error(SharedString::new());
                    app.set_folder_busy(false);
                    app.set_folder_open(true);
                    return;
                };
                if let Some(dir) = choice {
                    self.set_download_folder(dir);
                }
            }
            "download-flac" => {
                let on = !app.get_download_flac();
                app.set_download_flac(on);
                let mut st = self.st.borrow_mut();
                st.cfg.download_flac = on;
                st.cfg.save();
            }
            "hidden-blocks" => {
                {
                    let mut st = self.st.borrow_mut();
                    st.cfg.hidden_blocks.clear();
                    st.cfg.save();
                }
                app.set_hidden_blocks(SharedString::new());
                self.toast("Скрытые блоки снова на главной");
            }
            "about" => { app.set_about_open(true); }
            "project-repository" if !crate::update::REPOSITORY.is_empty() => {
                sys::open_url(crate::update::REPOSITORY);
            }
            "project-releases" if !crate::update::REPOSITORY.is_empty() => {
                sys::open_url(&crate::update::releases_url());
            }
            "project-support" => sys::open_url("https://t.me/dozhr"),
            "discord" => {
                let on = !app.get_discord_on();
                app.set_discord_on(on);
                self.discord.set_enabled(on);
                let mut st = self.st.borrow_mut();
                st.cfg.discord_enabled = on;
                st.cfg.save();
            }
            #[cfg(not(target_os = "macos"))]
            "tray" => {
                let on = !app.get_tray();
                app.set_tray(on);
                crate::tray::set_visible(on);
                {
                    let mut st = self.st.borrow_mut();
                    st.cfg.tray = on;
                    st.cfg.save();
                }
                if on { self.warn_without_tray(); }
            }
            #[cfg(not(target_os = "macos"))]
            "close-to-tray" => {
                let on = !app.get_close_to_tray();
                app.set_close_to_tray(on);
                {
                    let mut st = self.st.borrow_mut();
                    st.cfg.close_to_tray = on;
                    st.cfg.save();
                }
                if on { self.warn_without_tray(); }
            }
            "start-in-tray" => {
                let on = !app.get_start_in_tray();
                if !app.get_autostart() || sys::set_autostart(true, on) {
                    app.set_start_in_tray(on);
                    let mut st = self.st.borrow_mut();
                    st.cfg.start_in_tray = on;
                    st.cfg.save();
                } else {
                    self.toast("Не удалось изменить автозапуск");
                }
            }
            "autostart" => {
                let on = !app.get_autostart();
                if sys::set_autostart(on, app.get_start_in_tray()) {
                    app.set_autostart(on);
                } else {
                    self.toast("Не удалось изменить автозапуск");
                }
            }
            "check-updates" => {
                let on = !app.get_check_updates();
                app.set_check_updates(on);
                self.updates.configure(&app, UpdatePoll::RECHECK);
                let mut st = self.st.borrow_mut();
                st.cfg.check_updates = on;
                st.cfg.save();
            }
            "logout" => self.logout(),
            _ => {}
        }
    }

    /// Меню «…» в шапке альбома или плейлиста.
    fn open_list_menu(self: &Rc<Self>, x: f32, y: f32) {
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let app = ui.global::<App>();
        let pinned = self.list_target().is_some_and(|t| self.is_pinned(&t));
        let liked = app.get_list_liked();
        let likes = l.kind == ListKind::Likes;
        let mut items = vec![self.menu_entry(
            "list-pin",
            if pinned { "Открепить" } else { "Закрепить" },
            if pinned { icons.get_m_unpin() } else { icons.get_m_pin() },
            false,
        )];
        if !likes && !app.get_list_own() {
            items.push(self.menu_entry(
                "list-like",
                if liked { "Удалить из коллекции" } else { "Нравится" },
                if liked { icons.get_m_liked() } else { icons.get_m_like() },
                false,
            ));
        }
        if !likes {
            items.push(self.menu_entry("list-trailer", "Трейлер", icons.get_m_trailer(), false));
            let vibe = if l.album.is_some() { "Моя волна по альбому" } else { "Моя волна по плейлисту" };
            items.push(self.menu_entry("list-vibe", vibe, icons.get_m_vibe(), false));
        }
        if !l.tracks.is_empty() {
            items.push(self.menu_entry("list-download", "Скачать", icons.get_m_download(), false));
            items.push(self.menu_entry("list-playlist", "Добавить в плейлист", icons.get_m_add_playlist(), true));
        }
        items.push(self.menu_entry("list-share", "Поделиться", icons.get_m_share(), true));
        if app.get_list_own() {
            if let Some(public) = l.playlist.as_ref().and_then(|p| p.public) {
                let (action, caption) = if public { ("make-private", "Сделать приватным") } else { ("make-public", "Сделать публичным") };
                items.push(self.menu_entry(action, caption, icons.get_pencil(), false));
            }
            items.push(self.menu_entry("list-rename", "Изменить название", icons.get_pencil(), false));
            let desc = if app.get_list_desc_raw().is_empty() { "Добавить описание" } else { "Изменить описание" };
            items.push(self.menu_entry("list-describe", desc, icons.get_edit(), false));
            let poster = if app.get_list_cover().size().width > 0 { "Изменить обложку" } else { "Добавить обложку" };
            items.push(self.menu_entry("list-cover", poster, icons.get_upload(), false));
            items.push(self.menu_entry("list-delete", "Удалить плейлист", icons.get_bucket_small(), false));
        }
        // Без трека menu_playlist добавит весь открытый список.
        let origin = self.here();
        self.st.borrow_mut().menu_track = None;
        self.st.borrow_mut().menu_origin = Some(origin);
        self.show_menu(items, x, y, true);
        self.load_menu_playlists();
    }

    /// Цель закрепа открытого списка; «Мне нравится» — плейлист 3 владельца.
    fn list_target(&self) -> Option<String> {
        let st = self.st.borrow();
        match st.list_key.as_deref()? {
            "likes" => Some(format!("playlist:{}:3", st.uid)),
            k => Some(k.strip_prefix("artist-tracks:").or_else(|| k.strip_prefix("familiar:")).map_or_else(|| k.to_string(), |id| format!("artist:{id}"))),
        }
    }

    /// Свой открытый плейлист: (uid, kind, название).
    fn own_playlist(&self) -> Option<(String, String, String)> {
        let data = self.list()?;
        let Data::List(l) = &*data else { return None };
        let p = l.playlist.as_ref()?;
        (p.uid == self.st.borrow().uid).then(|| (p.uid.clone(), p.kind.clone(), p.title.clone()))
    }

    /// После правки на сервере: перечитать плейлист, список плейлистов и коллекцию.
    fn refresh_playlist(net: &Net, uid: &str, kind: &str) {
        net.refresh(&format!("playlist:{uid}:{kind}"));
        net.refresh("playlists");
        net.refresh("collection");
    }

    fn list_change_cover(self: &Rc<Self>) {
        let Some((uid, kind, _)) = self.own_playlist() else { return };
        let Some(net) = self.st.borrow().net.clone() else { return };
        let ui = self.ui();
        let Some(path) = sys::pick_image(ui.window(), &crate::i18n::tr("Изменить обложку")) else { return };
        net.edit_playlist(format!("playlist:{uid}:{kind}"), move |net| {
            let res = net.api.upload_playlist_cover(&uid, &kind, &path);
            if let Err(e) = res {
                net.say(format!("{}: {e}", crate::i18n::tr("Не удалось изменить обложку плейлиста")));
                return;
            }
            Self::refresh_playlist(net, &uid, &kind);
            let net = net.clone();
            let _ = slint::invoke_from_event_loop(move || with_ctx(|c| {
                if c.current_session(&net) { c.reload_pins(); }
            }));
        });
    }

    fn list_remove_track(self: &Rc<Self>, row: usize) {
        let Some((uid, kind, title)) = self.own_playlist() else { return };
        let Some(net) = self.st.borrow().net.clone() else { return };
        let Some(at) = self.tracks.index(row) else { return };
        let Some(t) = self.list().and_then(|d| match &*d {
            Data::List(l) => l.tracks.get(at).cloned(),
            _ => None,
        }) else {
            return;
        };
        net.edit_playlist(format!("playlist:{uid}:{kind}"), move |net| {
            match net.api.remove_from_playlist(&uid, &kind, &t) {
                Ok(()) => net.say(format!("Трек «{}» удален из плейлиста «{title}»", t.title)),
                Err(e) => net.say(format!("{}: {e}", crate::i18n::tr("Не удалось удалить трек из плейлиста"))),
            }
            Self::refresh_playlist(net, &uid, &kind);
        });
    }

    fn sync_entity_likes(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let st = self.st.borrow();
        if let Some((id, _)) = self.current_artist() {
            app.set_ar_liked(st.liked_artists.contains(&id));
        }
        if let Some(Data::List(l)) = st.list_shown.as_deref() {
            if let Some(a) = &l.album {
                app.set_list_liked(st.liked_albums.contains(&a.id));
            } else if let Some(p) = &l.playlist {
                app.set_list_liked(st.liked_playlists.contains(&format!("playlist:{}:{}", p.uid, p.kind)));
            }
        }
    }

    fn like_entity(&self, kind: &'static str, id: String, key: String, title: String, liked: bool) {
        let Some(net) = self.st.borrow().net.clone() else {
            return;
        };
        let request = format!("{kind}:{id}");
        if !self
            .st
            .borrow_mut()
            .pending_entities
            .insert(request.clone())
        {
            return;
        }
        crate::net::background(move || {
            let result = net.api.like_entity(&net.uid, kind, &id, !liked);
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    if !c.current_session(&net) {
                        return;
                    }
                    c.st.borrow_mut().pending_entities.remove(&request);
                    if let Err(e) = result {
                        return c.toast(format!("Не удалось сохранить: {e}"));
                    }
                    {
                        let mut st = c.st.borrow_mut();
                        if let Some(changes) = st.entity_changes.get_mut(kind) {
                            changes.insert(key.clone(), liked);
                        }
                        st.mark_entity(kind, key, liked);
                    }
                    c.sync_entity_likes();
                    net.refresh("collection");
                    if kind == "playlists" {
                        net.refresh("playlists");
                    }
                    c.toast(if liked {
                        format!("«{title}» в коллекции")
                    } else {
                        format!("«{title}» удалён из коллекции")
                    });
                })
            });
        });
    }

    fn list_like(self: &Rc<Self>) {
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        let (kind, id, key) = match (&l.playlist, &l.album) {
            (Some(p), _) => ("playlists", format!("{}:{}", p.uid, p.kind), format!("playlist:{}:{}", p.uid, p.kind)),
            (_, Some(a)) => ("albums", a.id.clone(), a.id.clone()),
            _ => return,
        };
        self.like_entity(kind, id, key, l.title.clone(), !self.ui().global::<App>().get_list_liked());
    }

    /// Ссылка на открытый список или код для вставки на сайт.
    fn list_link(&self, html: bool) -> Option<String> {
        let data = self.list()?;
        let Data::List(l) = &*data else { return None };
        let uid = self.st.borrow().uid.clone();
        let (page, frame) = match (&l.playlist, &l.album) {
            (Some(p), _) => {
                let owner = if p.login.is_empty() { &p.uid } else { &p.login };
                (format!("users/{owner}/playlists/{}", p.kind), format!("playlist/{owner}/{}", p.kind))
            }
            (_, Some(a)) => (format!("album/{}", a.id), format!("album/{}", a.id)),
            _ => (format!("users/{uid}/playlists/3"), format!("playlist/{uid}/3")),
        };
        let url = format!("https://music.yandex.ru/{page}");
        Some(if html { iframe_code(&frame, 614, 450, &format!("<a href=\"{url}\">{}</a>", l.title)) } else { url })
    }

    fn open_artist_menu(self: &Rc<Self>, x: f32, y: f32) {
        let ui = self.ui();
        let icons = ui.global::<Icons>();
        let blocked = self.current_artist().is_some_and(|(id, _)| self.st.borrow().cfg.playback_rules.blocked.contains_key(&id));
        let items = vec![
            self.menu_entry("artist-block", if blocked { "Разблокировать исполнителя" } else { "Блокировать исполнителя" }, icons.get_m_dislike(), false),
            self.menu_entry("artist-vibe", "Моя волна по исполнителю", icons.get_m_vibe(), false),
            self.menu_entry("artist-share", "Поделиться", icons.get_m_share(), false),
        ];
        let origin = self.here();
        self.st.borrow_mut().menu_track = None;
        self.st.borrow_mut().menu_origin = Some(origin);
        self.show_menu(items, x, y, false);
    }

    fn show_menu(&self, items: Vec<MenuEntry>, x: f32, y: f32, below: bool) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_menu_themed(app.get_page() != Page::Wave && !app.get_fullscreen());
        app.set_menu_below(below);
        app.set_menu_items(ModelRc::from(Rc::new(VecModel::from(items))));
        app.set_menu_x(x);
        app.set_menu_y(y);
        app.set_submenu_open(-1);
        app.set_menu_open(true);
    }

    fn load_menu_playlists(self: &Rc<Self>) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        let uid = self.st.borrow().uid.clone();
        if let Some(Ok(data)) = net.get("playlists") {
            if let Data::Playlists(pls) = &*data {
                let own: Vec<Playlist> = pls.iter().filter(|p| p.uid == uid).cloned().collect();
                let names: Vec<SharedString> = own.iter().map(|p| SharedString::from(p.title.as_str())).collect();
                self.ui().global::<App>().set_menu_playlists(ModelRc::from(Rc::new(VecModel::from(names))));
                self.st.borrow_mut().menu_playlists = own;
            }
        }
    }

    fn current_menu(&self, page: Page) -> bool {
        let current = self.here();
        current.0 == page && current.1.is_some() && self.st.borrow().menu_origin.as_ref() == Some(&current)
    }

    fn menu_action(self: &Rc<Self>, id: &str) {
        let visibility = matches!(id, "make-public" | "make-private");
        if (visibility || id.starts_with("list-")) && !self.current_menu(Page::List) {
            return;
        }
        if visibility {
            let Some((uid, kind, _)) = self.own_playlist() else { return };
            let Some(net) = self.st.borrow().net.clone() else { return };
            let public = id == "make-public";
            net.edit_playlist(format!("playlist:{uid}:{kind}"), move |net| {
                let result = net.api.playlist_visibility(&uid, &kind, public);
                Self::refresh_playlist(net, &uid, &kind);
                match result {
                    Ok(()) => net.say(if public { "Плейлист открыт" } else { "Плейлист приватный" }),
                    Err(e) => net.say(format!("Не удалось изменить доступ: {e}")),
                }
            });
            return;
        }
        if let Some(rest) = id.strip_prefix("artist-") {
            if !self.current_menu(Page::Artist) { return; }
            let Some((aid, name)) = self.current_artist() else { return };
            match rest {
                "block" => self.toggle_block(&aid, &name),
                "vibe" => {
                    self.player.send(Cmd::Wave(Source::Seed { station: format!("artist:{aid}"), header: "Моя волна по исполнителю".into(), title: name }));
                    self.start();
                }
                "share" => {
                    sys::copy_text(&format!("https://music.yandex.ru/artist/{aid}"));
                    self.toast("Ссылка скопирована");
                }
                _ => {}
            }
            return;
        }
        if let Some(rest) = id.strip_prefix("list-") {
            match rest {
                "download" => self.ui().global::<App>().invoke_list_download(),
                "pin" => {
                    if let Some(t) = self.list_target() {
                        self.toggle_pin(t);
                    }
                }
                "like" => self.list_like(),
                "trailer" => self.ui().global::<App>().invoke_list_trailer(),
                "vibe" => {
                    let Some(data) = self.list() else { return };
                    let Data::List(l) = &*data else { return };
                    let (station, header) = match (&l.playlist, &l.album) {
                        (Some(p), _) => (format!("playlist:{}_{}", p.uid, p.kind), "Моя волна по плейлисту"),
                        (_, Some(a)) => (format!("album:{}", a.id), "Моя волна по альбому"),
                        _ => return,
                    };
                    self.player.send(Cmd::Wave(Source::Seed { station, header: header.into(), title: l.title.clone() }));
                    self.start();
                }
                "rename" => self.ui().global::<App>().set_list_edit_request(1),
                "describe" => self.ui().global::<App>().set_list_edit_request(2),
                "cover" => self.list_change_cover(),
                "delete" => self.list_delete(),
                "share-link" | "share-html" => {
                    if let Some(s) = self.list_link(rest == "share-html") {
                        sys::copy_text(&s);
                        self.toast(if rest == "share-html" { "HTML-код скопирован" } else { "Ссылка скопирована" });
                    }
                }
                _ => {}
            }
            return;
        }
        let Some(t) = self.st.borrow().menu_track.clone() else { return };
        if let Some(file) = &t.local {
            match id {
                "folder" => return self.open_track_folder(&t),
                "path" => {
                    let ok = file.to_str().is_some_and(sys::copy_text);
                    self.toast(if ok { "Путь скопирован" } else { "Не удалось скопировать путь" });
                    return;
                }
                "next" | "last" => {}
                _ => return,
            }
        }
        if id == "choose-block" {
            let ui = self.ui();
            let app = ui.global::<App>();
            let st = self.st.borrow();
            let entries = t.artist_list.iter().filter(|a| !a.id.is_empty()).map(|artist| {
                let verb = if st.cfg.playback_rules.blocked.contains_key(&artist.id) { "Разблокировать" } else { "Блокировать" };
                self.menu_entry(&format!("block:{}", artist.id), &format!("{verb} · {}", artist.name), ui.global::<Icons>().get_m_artist(), false)
            }).collect();
            self.show_menu(entries, app.get_menu_x(), app.get_menu_y(), app.get_menu_below());
            return;
        }
        if let Some(aid) = id.strip_prefix("block:") {
            if let Some(artist) = t.artist_list.iter().find(|a| a.id == aid) { self.toggle_block(aid, &artist.name); }
            return;
        }
        match id {
            "like" => self.like(t),
            "trailer" => self.play_trailer(format!("tracks/{}", t.id)),
            "vibe" => {
                self.player.send(Cmd::Wave(Source::Seed { station: format!("track:{}", t.id), header: "Моя волна по треку".into(), title: t.title.clone() }));
                self.start();
            }
            "download" => self.download_tracks(None, Arc::from([t])),
            "next" => self.enqueue(t, true, "Трек будет следующим"),
            "last" => self.enqueue(t, false, "Трек добавлен в конец очереди"),
            "dislike" => self.player.send(Cmd::Dislike(t)),
            "lyrics" => self.open_fullscreen(2),
            "share-link" => {
                sys::copy_text(&track_link(&t));
                self.toast("Ссылка скопирована");
            }
            "share-html" => {
                let frame = match &t.album_id {
                    Some(a) => format!("album/{a}/track/{}", t.id),
                    None => format!("track/{}", t.id),
                };
                let mut msg = format!("<a href=\"{}\">{}</a>", track_link(&t), t.title);
                if let Some(a) = t.artist_list.first() {
                    msg += &format!(" — <a href=\"https://music.yandex.ru/artist/{}\">{}</a>", a.id, a.name);
                }
                sys::copy_text(&iframe_code(&frame, 614, 244, &msg));
                self.toast("HTML-код скопирован");
            }
            "album" => {
                if let Some(a) = &t.album_id {
                    self.ui().global::<App>().set_fullscreen(false);
                    self.navigate(Page::List, Some(format!("album:{a}")), true);
                }
            }
            "artist" => {
                if let Some(a) = t.artist_list.first() {
                    self.ui().global::<App>().set_fullscreen(false);
                    self.navigate(Page::Artist, Some(format!("artist:{}", a.id)), true);
                }
            }
            "info" => self.toast(format!("{} — {} · {}", t.artists, t.title, mmss(t.duration_ms as f32 / 1000.0))),
            "complain" => sys::open_url("https://yandex.ru/support/music/"),
            _ => {}
        }
    }

    fn menu_playlist(self: &Rc<Self>, i: usize) {
        let (t, pl, net) = {
            let st = self.st.borrow();
            (st.menu_track.clone(), st.menu_playlists.get(i).cloned(), st.net.clone())
        };
        let (Some(pl), Some(net)) = (pl, net) else { return };
        if self.st.borrow().playlist_edits.deleting.contains(&format!("playlist:{}:{}", pl.uid, pl.kind)) { return; }
        if let Some(t) = t {
            let title = t.title.clone();
            net.add_to_playlist(&pl, Arc::from([t]), title);
            return;
        }
        if !self.current_menu(Page::List) { return; }
        // Меню открыто у альбома или плейлиста — добавляем все его треки.
        let Some(data) = self.list() else { return };
        let Data::List(l) = &*data else { return };
        if !l.tracks.is_empty() {
            net.add_to_playlist(&pl, l.tracks.clone(), l.title.clone());
        }
    }

    // ---------- полноэкранный плеер ----------

    fn open_fullscreen(self: &Rc<Self>, mode: i32) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let s = self.player.state();
        let Some(t) = s.track.as_ref() else { return };
        app.set_fs_mode(mode);
        app.set_fullscreen(true);
        if mode == 1 { self.sync_queue(&s); }
        app.set_menu_open(false);
        self.load_player_cover(t, true);
        self.sync_lyrics(&s, true);
    }

    fn set_player_artwork(&self, track: Option<&Track>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_cover(Image::default());
        app.set_cover_big(Image::default());
        if let Some(t) = track {
            self.load_player_cover(t, false);
            if app.get_fullscreen() {
                self.load_player_cover(t, true);
            }
        }
    }

    fn load_player_cover(&self, t: &Track, large: bool) {
        let size = self.size_for(if large { 400.0 } else { 96.0 });
        let weak = self.ui.clone();
        let id = t.id.clone();
        self.images.player_cover(t, size, large, move |img| {
            let Some(ui) = weak.upgrade() else { return };
            let app = ui.global::<App>();
            if app.get_track_id().as_str() != id {
                return;
            }
            if !large {
                app.set_cover(img.clone());
            } else if app.get_fullscreen() {
                app.set_cover_big(img.clone());
            }
        });
    }

    /// Текст песни грузится, только когда его показывают.
    fn sync_lyrics(self: &Rc<Self>, s: &crate::player::Shared, retry: bool) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let track = s.track.as_ref().filter(|t| t.local.is_none());
        let revision = crate::anticensor::revision();
        let stale = {
            let st = self.st.borrow();
            st.lyrics_track.as_deref().is_some_and(|key| {
                track.is_none_or(|t| t.id != key) || st.lyrics_revision != revision
            })
        };
        if stale { self.reset_lyrics(); }
        if !app.get_fullscreen() || app.get_fs_mode() != 2 || app.get_mini() || !self.window_visible(&ui) {
            if app.get_lyrics_loading() { self.reset_lyrics(); }
            return;
        }
        let Some(t) = track else { return };
        if self.st.borrow().lyrics_loaded {
            self.update_lyric_current(s.lyric_position());
            return;
        }
        let Some(net) = self.st.borrow().net.clone() else { return };
        {
            let mut st = self.st.borrow_mut();
            st.lyrics_track.get_or_insert_with(|| t.id.clone());
            st.lyrics_revision = revision;
        }
        let key = format!("lyrics:{}",t.id);
        if retry && app.get_lyrics_failed() { net.retry_failed(&key); }
        let result = net.get_with_track(&key, Some(t));
        app.set_lyrics_loading(result.is_none());
        app.set_lyrics_failed(matches!(result, Some(Err(_))));
        let Some(Ok(data)) = result else { return };
        let Data::Lyrics(lines) = &*data else { return };
        let synced = !lines.synced.is_empty();
        let items = if synced {
            lines.synced.iter().map(|l| LyricLine { text: l.text.as_str().into(), time: l.from }).collect::<Vec<_>>()
        } else {
            lines.text.iter().map(|s| LyricLine { text: s.as_str().into(), time: -1.0 }).collect()
        };
        {
            let mut st = self.st.borrow_mut();
            st.lyrics = lines.synced.iter().map(|line| (line.from, line.to)).collect();
            st.lyrics_loaded = true;
        }
        app.set_lyrics_writers(lines.writers.as_str().into());
        app.set_lyrics_source(lines.source.as_str().into());
        app.set_lyrics_scrolled(!synced && !items.is_empty());
        app.set_lyrics(ModelRc::from(Rc::new(VecModel::from(items))));
        app.set_lyrics_epoch(app.get_lyrics_epoch().wrapping_add(1));
        self.update_lyric_current(s.lyric_position());
    }

    fn catalog_changed(self: &Rc<Self>) {
        let s = self.player.state();
        if let Some(t) = &s.track {
            self.ui().global::<App>().set_has_lyrics(t.local.is_none() && crate::anticensor::has_lyrics(t));
        }
        self.reset_lyrics();
        self.sync_lyrics(&s, false);
        self.refresh();
    }

    fn reset_lyrics(&self) {
        self.lyric_tick.stop();
        {
            let mut st = self.st.borrow_mut();
            if st.lyrics_track.is_some() && !st.lyrics_loaded {
                if let Some(net) = &st.net { net.cancel_lyrics(); }
            }
            st.lyrics_track = None;
            st.lyrics_loaded = false;
            st.lyrics = Vec::new();
            st.lyrics_mouse_timer = None;
            st.lyrics_wheel_timer = None;
        }
        let ui = self.ui();
        let app = ui.global::<App>();
        app.set_lyrics(ModelRc::default());
        app.set_lyrics_loading(false);
        app.set_lyrics_failed(false);
        app.set_lyrics_writers(SharedString::new());
        app.set_lyrics_source(SharedString::new());
        app.set_lyric_current(-1);
        app.set_lyric_target(-1);
        app.set_lyric_counter(0);
        app.set_lyric_state(2);
        app.set_lyrics_upper(false);
        app.set_lyrics_scrolled(false);
        app.set_lyrics_epoch(app.get_lyrics_epoch().wrapping_add(1));
    }

    fn update_lyric_current(&self, pos: f32) {
        let st = self.st.borrow();
        let Some(&(start, _)) = st.lyrics.first() else { return };
        if !pos.is_finite() { return; }
        let (state, counter, current, target) = if pos < start {
            if start >= 3.0 && start - pos <= 3.0 {
                let ms = (start * 1000.0).round() as i64 - (pos * 1000.0).round() as i64;
                (1, ((ms + 999) / 1000).clamp(1, 3) as i32, -1, -1)
            } else {
                (0, 0, -1, -1)
            }
        } else {
            let i = st.lyrics.partition_point(|&(from, _)| from <= pos) - 1;
            let ended = st.lyrics[i].1.is_some_and(|to| pos >= to);
            if ended && i + 1 == st.lyrics.len() {
                (3, 0, -1, -1)
            } else {
                (2, 0, if ended { -1 } else { i as i32 }, i as i32)
            }
        };
        drop(st);
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_lyric_state() != state { app.set_lyric_state(state); }
        if app.get_lyric_counter() != counter { app.set_lyric_counter(counter); }
        if app.get_lyric_current() != current { app.set_lyric_current(current); }
        if app.get_lyric_target() != target { app.set_lyric_target(target); }
    }

    /// Колесо над текстом: все строки видны и кликабельны, через 3 с без прокрутки — обратно.
    fn lyrics_wheel(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if self.st.borrow().lyrics.is_empty() { return; }
        app.set_lyrics_upper(false);
        app.set_lyrics_scrolled(true);
        let w = self.ui.clone();
        let t = Timer::default();
        t.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<App>().set_lyrics_scrolled(false);
            }
        });
        self.st.borrow_mut().lyrics_wheel_timer = Some(t);
    }

    /// Мышь двигалась: на 3 с видны строки выше текущей.
    fn lyrics_mouse(self: &Rc<Self>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        if app.get_lyrics_scrolled() || self.st.borrow().lyrics.is_empty() {
            return;
        }
        app.set_lyrics_upper(true);
        if let Some(t) = &self.st.borrow().lyrics_mouse_timer {
            t.restart();
            return;
        }
        let w = self.ui.clone();
        let t = Timer::default();
        t.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
            if let Some(ui) = w.upgrade() {
                ui.global::<App>().set_lyrics_upper(false);
            }
        });
        self.st.borrow_mut().lyrics_mouse_timer = Some(t);
    }

    fn sync_likes(&self, app: &App) {
        let likes = self.player.liked_ids();
        self.tracks.update_likes(&likes);
        let tracks = |model: ModelRc<TrackItem>| sync_rows(&model, &likes, |r| r);
        let chart = |model: ModelRc<ChartRow>| sync_rows(&model, &likes, |r| &mut r.item);
        for m in [app.get_queue(), app.get_likes_preview(), app.get_ar_popular(), app.get_sr_tracks()] { tracks(m); }
        chart(app.get_chart_rows());
        chart(app.get_search_chart());
        self.sync_history_likes(app, &likes);
        for block in app.get_landing_blocks().iter() {
            tracks(block.tracks);
            chart(block.chart);
        }
    }

    fn sync_queue(self: &Rc<Self>, s: &crate::player::Shared) {
        if self.st.borrow().queue_snapshot.as_ref().is_some_and(|(tracks, source)| {
            Arc::ptr_eq(tracks, &s.upcoming) && *source == s.source
        }) { return; }
        self.st.borrow_mut().queue_snapshot = Some((s.upcoming.clone(), s.source.clone()));
        let ui = self.ui();
        let app = ui.global::<App>();
        let previous = app.get_queue();
        app.set_queue(self.track_model(&s.upcoming));
        self.images.release_models(&[previous.as_any()]);
        let (header, title) = match &s.source {
            Source::Wave => (String::new(), "Моя волна".to_string()),
            Source::Seed { header, title, .. } => (header.clone(), title.clone()),
            Source::Wheel { title, .. } | Source::SharedWave { title, .. } => (String::new(), title.clone()),
            Source::List { kind, title, .. } => (
                match kind {
                    ListKind::Album => "альбом",
                    ListKind::Artist | ListKind::Familiar => "исполнитель",
                    _ => "плейлист",
                }
                .to_string(),
                title.clone(),
            ),
        };
        app.set_queue_header(header.into());
        app.set_queue_title(title.into());
    }

    /// Пятно и фон волны: в паузе — исходная картинка и чёрный фон, во время игры — цвета трека.
    fn sync_vibe(self: &Rc<Self>, playing: bool, color: Option<[u8; 3]>) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let bucket = vibe_bucket(color.filter(|_| playing));
        let key = (playing, bucket.0);
        if self.st.borrow().vibe_key != Some(key) {
            self.st.borrow_mut().vibe_key = Some(key);
            let stops: Vec<Color> = if playing {
                bucket.4.iter().map(|c| rgb(*c)).collect()
            } else {
                vec![Color::from_rgb_u8(0, 0, 0); 16]
            };
            app.set_vibe_edge(stops[11]);
            app.set_vibe_stops(ModelRc::from(Rc::new(VecModel::from(stops))));
        }
        if app.get_wave_frame().size().width > 0 {
            if self.st.borrow_mut().blob_key.take().is_some() {
                app.set_blob(Image::default());
            }
            return;
        }
        let src = {
            let mut st = self.st.borrow_mut();
            if st.blob_key == Some(key) {
                return;
            }
            if let Some(src) = st.blob_src.clone() {
                st.blob_key = Some(key);
                Some(src)
            } else {
                if st
                    .blob_requested
                    .is_some_and(|at| at.elapsed() < Duration::from_secs(60))
                {
                    return;
                }
                st.blob_requested = Some(Instant::now());
                None
            }
        };
        if let Some(src) = src {
            app.set_blob(if playing {
                recolor(&src, bucket.4[2])
            } else {
                Image::from_rgba8(src)
            });
            return;
        }
        self.images.get(BLOB_URL, 400, move |img| {
            with_ctx(|c| {
                let Some(src) = img.to_rgba8() else { return };
                c.st.borrow_mut().blob_src = Some(src);
                let ui = c.ui();
                let app = ui.global::<App>();
                if app.get_page() == Page::Wave
                    && !app.get_logged_out()
                    && !app.get_mini()
                    && !app.get_fullscreen()
                    && !app.get_wave_fact_open()
                    && c.window_visible(&ui)
                {
                    let s = c.player.state();
                    let color = s.track.as_ref().and_then(|t| t.color);
                    let playing = s.playing && c.st.borrow().started;
                    c.sync_vibe(playing, color);
                }
            })
        });
    }

    // ---------- настройки звука ----------

    fn apply_eq(&self) {
        self.sync_eq();
        self.eq_save
            .start(TimerMode::SingleShot, Duration::from_millis(300), || {
                with_ctx(|ctx| ctx.st.borrow().cfg.save())
            });
    }

    fn sync_eq(&self) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let st = self.st.borrow();
        let c = &st.cfg;
        self.player.eq.set(c.eq_on, c.eq_preamp, &c.eq_gains, &c.eq_frequencies, &c.eq_q);
        app.set_eq_on(c.eq_on);
        app.set_eq_preamp(c.eq_preamp);
        app.set_eq_preset(c.eq_preset.min(crate::eq::PRESETS.len() - 1) as i32);
        let update = |model: ModelRc<f32>, values: &[f32]| {
            if let Some(rows) = model.as_any().downcast_ref::<VecModel<f32>>().filter(|m| m.row_count() == values.len()) {
                for (i, &value) in values.iter().enumerate() {
                    if rows.row_data(i) != Some(value) { rows.set_row_data(i, value); }
                }
                model
            } else {
                ModelRc::from(Rc::new(VecModel::from(values.to_vec())))
            }
        };
        app.set_eq_gains(update(app.get_eq_gains(), &c.eq_gains));
        app.set_eq_frequencies(update(app.get_eq_frequencies(), &c.eq_frequencies));
        app.set_eq_q(update(app.get_eq_q(), &c.eq_q));
        app.set_quality(c.quality as i32);
        crate::api::QUALITY.store(c.quality, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Ctx {
    /// Где мы сейчас: страница и её ключ — для истории переходов.
    fn here(&self) -> (Page, Option<String>) {
        let st = self.st.borrow();
        match self.ui().global::<App>().get_page() {
            Page::Search => (Page::Search, Some(self.ui().global::<App>().get_search_text().to_string())),
            Page::Artist => (Page::Artist, st.artist_key.clone()),
            Page::List => (Page::List, st.list_key.clone()),
            Page::Grid => (Page::Grid, st.grid_key.clone()),
            p => (p, None),
        }
    }

    fn go_back(self: &Rc<Self>) {
        let Some(prev) = self.st.borrow_mut().history.pop() else { return };
        let cur = self.here();
        self.st.borrow_mut().forward.push(cur);
        self.navigate(prev.0, prev.1, false);
    }

    fn go_forward(self: &Rc<Self>) {
        let Some(next) = self.st.borrow_mut().forward.pop() else { return };
        let cur = self.here();
        self.st.borrow_mut().history.push(cur);
        self.navigate(next.0, next.1, false);
    }

    /// Ушли со страницы: отдать её модели и обложки. Данные остаются в кэше сети,
    /// при возврате страница собирается заново.
    fn release_page(&self, page: Page) {
        let ui = self.ui();
        let app = ui.global::<App>();
        let mut st = self.st.borrow_mut();
        match page {
            Page::Downloads => {
                drop(st);
                self.leave_downloads();
            }
            Page::List => {
                st.list_shown = None;
                st.cards.remove("familiar-albums");
                app.set_familiar_albums(ModelRc::default());
                app.set_list_current(-1);
                drop(st);
                self.tracks.clear();
                app.set_list_cover(Image::default());
                app.set_list_artist_cover(Image::default());
            }
            Page::Artist => {
                st.artist_shown = None;
                st.artist_tracks.clear();
                st.cards.retain(|name, _| !name.starts_with("ar-"));
                drop(st);
                Self::clear_artist_view(&app);
            }
            Page::Search => {
                st.search_shown = None;
                st.chart = Arc::default();
                st.cards.retain(|name, _| !name.starts_with("search-"));
                drop(st);
                self.clear_results(&app);
                self.retain_searches();
                for f in [App::set_search_mixes, App::set_search_missed, App::set_search_newpl, App::set_search_history] {
                    f(&app, ModelRc::default());
                }
                app.set_search_chart(ModelRc::default());
            }
            Page::Collection => {
                st.coll_shown = None;
                st.playlists.clear();
                st.albums.clear();
                drop(st);
                app.set_likes_cover(Image::default());
                app.set_likes_preview(ModelRc::default());
                app.set_top_artists(ModelRc::default());
                app.set_playlists(ModelRc::default());
                app.set_albums(ModelRc::default());
            }
            Page::Trends | Page::Concerts | Page::Nonmusic => {
                drop(st);
                self.release_landing();
            }
            Page::Chart => {
                drop(st);
                self.release_chart();
            }
            Page::History => {
                drop(st);
                self.release_history();
            }
            Page::Grid => {
                st.grid.clear();
                st.tiles = None;
                drop(st);
                app.set_grid_cards(ModelRc::default());
                app.set_grid_tabs(ModelRc::default());
            }
            Page::Artists => {
                st.coll_shown = None;
                st.tiles = None;
                drop(st);
                app.set_top_artists(ModelRc::default());
                app.set_my_artists(ModelRc::default());
            }
            _ => {}
        }
        self.images.trim();
        if self.lite.get() {
            sys::release_memory();
        }
    }

    fn rate_displayed_track(self: &Rc<Self>, liked: bool) {
        let Some(track) = self.st.borrow().displayed_track.clone() else { return };
        if liked {
            self.like(track);
        } else {
            self.player.send(Cmd::Dislike(track));
        }
    }

    fn like(self: &Rc<Self>, t: Track) {
        if t.local.is_some() { self.toast("Трек хранится на устройстве"); return; }
        #[cfg(any(windows, target_os = "macos"))]
        if !self.player.is_liked(&t.id) && self.st.borrow().displayed_track.as_ref().is_some_and(|shown| shown.id == t.id) {
            self.wave_visual.like(&self.ui());
        }
        self.player.send(Cmd::LikeTrack(t));
    }

    fn like_notice(self: &Rc<Self>, t: &Track, now: bool) {
        let msg = if now {
            format!("Трек «{}» добавлен в плейлист «Мне нравится»", t.title)
        } else {
            format!("Трек «{}» удален из плейлиста «Мне нравится»", t.title)
        };
        self.toast(msg);
        let ui = self.ui();
        let app = ui.global::<App>();
        let size = self.size_for(40.0);
        if let Some(url) = t.cover_url(size) {
            app.set_toast_has_cover(true);
            let w = self.ui.clone();
            self.images.replace(ImageTarget::Notice, &url, size, move |img| {
                if let Some(ui) = w.upgrade() {
                    ui.global::<App>().set_toast_cover(img.clone());
                }
            });
        }
    }

    /// Трек из строки списка: `block` говорит, из какого.
    fn row_track(&self, block: &str, i: usize) -> Option<Track> {
        match block {
            "list" => self.view_track(i),
            "ar-popular" => self.st.borrow().artist_tracks.get(i).cloned(),
            "chart" => self.st.borrow().chart.get(i).cloned(),
            "results" => self.st.borrow().results.get(i).cloned(),
            "history" => self.history_track(i),
            "likes-preview" => {
                let data = self.collection()?;
                let Data::Collection(c) = &*data else { return None };
                c.likes_preview.get(i).cloned()
            }
            _ => self.landing_track(block, i),
        }
    }

    fn play_trailer(self: &Rc<Self>, path: String) {
        let Some(net) = self.st.borrow().net.clone() else { return };
        let player = self.player.clone();
        let request = player.select();
        let mut pending = crate::stream::Pending::default();
        let load = pending.begin();
        self.st.borrow_mut().trailer = Some((request, pending));
        crate::net::background(move || {
            if !player.selected(request) || load.cancelled() { return; }
            let res = net.api.trailer(&path, &load);
            if !player.selected(request) || load.cancelled() { return; }
            let _ = slint::invoke_from_event_loop(move || {
                with_ctx(|c| {
                    if !c.player.selected(request) || !c.current_session(&net) { return; }
                    c.st.borrow_mut().trailer = None;
                    match res {
                        Ok((title, tracks)) => {
                            c.player.send(Cmd::PlayList {
                                source: Source::List { kind: ListKind::Tracks, id: format!("trailer:{path}"), title },
                                tracks: tracks.into(),
                                start: 0,
                                selected: false,
                                after: After::Trailer,
                            });
                            c.show_started();
                        }
                        Err(e) => c.toast(format!("Трейлер недоступен: {e}")),
                    }
                })
            });
        });
    }

}

fn music_dir(cfg: &Config) -> std::path::PathBuf {
    if !cfg.download_dir.is_empty() {
        return cfg.download_dir.clone().into();
    }
    sys::music_dir().join("Яндекс Музыка")
}

/// Колбэки новых экранов: поиск, исполнитель, полноэкранный плеер, меню, настройки звука.
fn register_extra(app: &App) {
    app.on_set_crossfade_seconds(|seconds| {
        with_ctx(|ctx| {
            let mut st = ctx.st.borrow_mut();
            let seconds = seconds.clamp(1, 24) as u8;
            if seconds == st.cfg.crossfade_seconds {
                return;
            }
            st.cfg.crossfade_seconds = seconds;
            ctx.ui()
                .global::<App>()
                .set_crossfade_seconds(i32::from(seconds));
            if st.cfg.crossfade {
                ctx.player.send(Cmd::Crossfade(seconds));
            }
            st.cfg.save();
        })
    });
    app.on_quick_toggle(|| with_ctx(|c| c.quick_toggle()));
    app.on_quick_edited(|text| with_ctx(|c| c.quick_edited(&text)));
    app.on_quick_pick(|i, next| with_ctx(|c| c.quick_pick(i, next)));
    app.on_open_fullscreen(|m| with_ctx(|c| c.open_fullscreen(m)));
    app.on_open_track_menu(|x, y| with_ctx(|c| c.open_track_menu(x, y)));
    app.on_open_list_menu(|x, y| with_ctx(|c| c.open_list_menu(x, y)));
    app.on_row_menu(|block, i, x, y| {
        with_ctx(|c| {
            if let Some(t) = c.row_track(&block, i.max(0) as usize) {
                c.open_menu_for(t, x, y, true);
            }
        })
    });
    app.on_list_pin(|| {
        with_ctx(|c| {
            if let Some(t) = c.list_target() {
                c.toggle_pin(t);
            }
        })
    });
    app.on_list_like(|| with_ctx(|c| c.list_like()));
    app.on_list_save_title(|t| with_ctx(|c| c.list_save("name", t.to_string())));
    app.on_list_save_desc(|t| with_ctx(|c| c.list_save("description", t.to_string())));
    app.on_list_change_cover(|| with_ctx(|c| c.list_change_cover()));
    app.on_list_remove_track(|i| {
        if let Ok(i) = usize::try_from(i) { with_ctx(|c| c.list_remove_track(i)); }
    });
    app.on_account_action(|id| with_ctx(|c| c.account_action(&id)));
    app.on_setting(|id| with_ctx(|c| c.setting(&id)));
    app.on_open_grid(|block, title| {
        with_ctx(|c| {
            // Полки исполнителя запоминают его id: страница должна открываться и из истории.
            let key = match c.current_artist() {
                Some((id, _)) if block.starts_with("ar-") => format!("{block}:{id}"),
                _ if block.starts_with("sr-") => format!("{block}:{}", c.ui().global::<App>().get_search_text()),
                _ => block.to_string(),
            };
            let cards = match block.as_str() {
                "playlists" | "albums" | "ar-studio" | "ar-albums" | "ar-compilations" | "ar-similar" => None,
                _ => {
                    let Some(shelf) = c.st.borrow().cards.get(block.as_str()).cloned() else {
                        return;
                    };
                    Some(shelf.cards.clone())
                }
            };
            c.st.borrow_mut().grids.insert(key.clone(), GridPage { title: title.to_string(), cards });
            c.navigate(Page::Grid, Some(key), true);
        })
    });
    app.on_visible_shelf(|block, first, last| with_ctx(|c| c.visible_shelf(&block, first, last)));
    app.on_visible_cards(|block, first, last| with_ctx(|c| c.visible_cards(&block, first, last)));
    app.on_select_grid_tab(|i| {
        with_ctx(|c| {
            c.st.borrow_mut().grid_tab = i.max(0) as usize;
            c.show_grid_tab();
        })
    });
    app.on_open_cover(|what| {
        with_ctx(|c| {
            let uri = match what.as_str() {
                "artist" => c.st.borrow().artist_shown.clone().and_then(|d| match &*d {
                    Data::Artist(a) => a.cover.clone(),
                    _ => None,
                }),
                _ => c.list().and_then(|d| match &*d {
                    Data::List(l) => l.covers.first().cloned(),
                    _ => None,
                }),
            };
            let Some(uri) = uri else { return };
            let ui = c.ui();
            let app = ui.global::<App>();
            app.set_cover_view(Image::default());
            app.set_cover_open(true);
            let size = c.size_for(600.0);
            let w = c.ui.clone();
            c.images.replace(ImageTarget::Preview, &crate::api::pic(&uri, size), size, move |img| {
                if let Some(ui) = w.upgrade().filter(|ui| ui.global::<App>().get_cover_open()) {
                    ui.global::<App>().set_cover_view(img.clone());
                }
            });
        })
    });
    app.on_toggle_navbar(|| {
        with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            let v = !app.get_nav_collapsed();
            app.set_nav_collapsed(v);
            let mut st = c.st.borrow_mut();
            st.cfg.navbar_collapsed = v;
            st.cfg.save();
        })
    });
    app.on_menu_action(|id| with_ctx(|c| c.menu_action(&id)));
    library::bind(app);
    downloads::bind(app);
    app.on_login_start(|fresh| with_ctx(|c| c.login_or_retry(fresh)));
    app.on_list_open_artist(|i| {
        with_ctx(|c| {
            let Some(data) = c.list() else { return };
            let Data::List(l) = &*data else { return };
            let id = l.album.as_ref().and_then(|a| a.artist_list.get(i.max(0) as usize)).map(|a| a.id.clone());
            if let Some(id) = id {
                c.navigate(Page::Artist, Some(format!("artist:{id}")), true);
            }
        })
    });
    app.on_login_open(|| sys::open_url("https://ya.ru/device"));
    app.on_login_copy(|| {
        with_ctx(|c| {
            sys::copy_text(&c.ui().global::<App>().get_login_code());
            c.toast("Код скопирован");
        })
    });
    app.on_menu_playlist(|i| {
        if let Ok(i) = usize::try_from(i) { with_ctx(|c| c.menu_playlist(i)); }
    });
    app.on_jump_queue(|i| {
        with_ctx(|c| {
            let Ok(row) = usize::try_from(i) else { return };
            let st = c.st.borrow();
            let Some((tracks, source)) = &st.queue_snapshot else { return };
            if row < tracks.len() {
                c.player.send(Cmd::JumpUpcoming { row, tracks: tracks.clone(), source: source.clone() });
            }
        })
    });
    app.on_open_plus(|| sys::open_url("https://plus.yandex.ru/"));
    app.on_open_wave_fact(|| {
        with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            let message = app.get_wave_message();
            if app.get_page() != Page::Wave || app.get_wave_fact_open() || !message.fact || message.text.is_empty() {
                return;
            }
            app.set_wave_fact_backdrop(wave_fact_backdrop(ui.window()).unwrap_or_default());
            app.set_wave_fact_open(true);
        });
    });
    app.on_close_wave_fact(|| {
        with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            app.set_wave_fact_open(false);
            app.set_wave_fact_backdrop(Image::default());
        });
    });
    app.on_open_wave_message(|| {
        with_ctx(|c| {
            let message = c.ui().global::<App>().get_wave_message();
            if !message.action_target.is_empty() {
                c.open_landing_target(message.action_target.as_str(), message.action_title.as_str(), false);
            }
        });
    });
    app.on_open_current_album(|| {
        with_ctx(|c| {
            let track = c.player.state().track;
            if track.as_ref().is_some_and(|t| t.local.is_some()) {
                c.library_open(0);
                return;
            }
            if let Some(a) = track.and_then(|t| t.album_id) {
                c.ui().global::<App>().set_fullscreen(false);
                c.navigate(Page::List, Some(format!("album:{a}")), true);
            }
        })
    });
    app.on_open_current_artist(|i| {
        with_ctx(|c| {
            if let Some(a) = c.player.state().track.and_then(|t| t.artist_list.get(i.max(0) as usize).cloned()) {
                c.ui().global::<App>().set_fullscreen(false);
                c.navigate(Page::Artist, Some(format!("artist:{}", a.id)), true);
            }
        })
    });
    app.on_seek_lyric(|i| {
        with_ctx(|c| {
            let t = c.st.borrow().lyrics.get(i as usize).map(|l| l.0);
            if let Some(t) = t {
                let playing = c.player.state();
                if c.st.borrow().lyrics_track.as_deref() != playing.track.as_ref().map(|v| v.id.as_str()) { return; }
                c.player.send(Cmd::Seek(t));
                c.st.borrow_mut().lyrics_wheel_timer = None;
                c.ui().global::<App>().set_lyrics_scrolled(false);
                c.update_lyric_current(t);
            }
        })
    });
    app.on_retry_lyrics(|| with_ctx(|c| c.sync_lyrics(&c.player.state(), true)));
    app.on_lyrics_wheel(|| with_ctx(|c| c.lyrics_wheel()));
    app.on_lyrics_mouse(|| with_ctx(|c| c.lyrics_mouse()));

    app.on_search_edited(|text| with_ctx(|ctx| ctx.search(&text, true)));
    app.on_search_submitted(|text| with_ctx(|ctx| ctx.search(&text, false)));
    app.on_reload_search_suggest(|| with_ctx(|c| c.reload_search_suggestions()));
    app.on_open_suggest(|i| {
        with_ctx(|c| {
            let ui = c.ui();
            let app = ui.global::<App>();
            if let Some(s) = app.get_search_suggest().row_data(i.max(0) as usize) {
                app.set_search_text(s.clone());
                c.search(&s, false);
            }
        })
    });
    app.on_open_card(|block, i| with_ctx(|c| c.open_card(&block, i.max(0) as usize)));
    app.on_play_chart(|i| {
        with_ctx(|c| {
            let tracks = c.st.borrow().chart.clone();
            c.play_tracks(tracks, i as usize, ListKind::Playlist, "414787002:1076", "Чарт");
        })
    });
    app.on_like_chart(|i| {
        with_ctx(|c| {
            let Some(t) = c.st.borrow().chart.get(i.max(0) as usize).cloned() else { return };
            c.like(t);
        })
    });
    app.on_play_result(|i| {
        with_ctx(|c| {
            let Some(track) = c.st.borrow().results.get(i as usize).cloned() else { return };
            c.play_search_track(track, true);
        })
    });
    app.on_like_result(|i| {
        with_ctx(|c| {
            let Some(t) = c.st.borrow().results.get(i.max(0) as usize).cloned() else { return };
            c.like(t);
        })
    });

    app.on_artist_retry(|| {
        with_ctx(|ctx| {
            let ui = ctx.ui();
            let app = ui.global::<App>();
            if app.get_page() == Page::Artist && app.get_ar_failed() {
                let st = ctx.st.borrow();
                if let (Some(net), Some(key)) = (&st.net, &st.artist_key) {
                    net.retry_failed(key);
                }
                drop(st);
                ctx.refresh_artist();
            }
        })
    });
    app.on_artist_play(|| {
        with_ctx(|c| {
            if let Some((id, _)) = c.current_artist() {
                c.request_list(format!("artist-tracks:{id}"), None);
            }
        })
    });
    app.on_artist_play_track(|i| {
        with_ctx(|c| {
            let Some((id, _)) = c.current_artist() else { return };
            let Some(track) = c.st.borrow().artist_tracks.get(i as usize).cloned() else { return };
            let s = c.player.state();
            if c.artist_row(&s.source, s.track.as_ref()) == Some(i as usize) {
                c.player.send(Cmd::PlayPause);
            } else {
                c.request_list(format!("artist-tracks:{id}"), Some(track.id));
            }
        })
    });
    app.on_artist_like_track(|i| {
        with_ctx(|c| {
            let Some(t) = c.st.borrow().artist_tracks.get(i.max(0) as usize).cloned() else { return };
            c.like(t);
        })
    });
    app.on_artist_like(|| {
        with_ctx(|c| {
            let Some((id, name)) = c.current_artist() else { return };
            let liked = !c.st.borrow().liked_artists.contains(&id);
            c.like_entity("artists", id.clone(), id, name, liked);
        })
    });
    app.on_artist_pin(|| {
        with_ctx(|c| {
            if let Some((id, _)) = c.current_artist() {
                c.toggle_pin(format!("artist:{id}"));
            }
        })
    });
    app.on_artist_familiar(|| {
        with_ctx(|c| {
            if let Some((id, _)) = c.current_artist() {
                c.navigate(Page::List, Some(format!("familiar:{id}")), true);
            }
        })
    });

    app.on_set_quality(|q| {
        with_ctx(|c| {
            let next = q.clamp(0, 2) as u8;
            if c.st.borrow().cfg.quality == next {
                return;
            }
            c.st.borrow_mut().cfg.quality = next;
            c.apply_eq();
            c.player.send(Cmd::StreamQualityChanged);
        })
    });
    app.on_eq_toggle(|| {
        with_ctx(|c| {
            let on = !c.st.borrow().cfg.eq_on;
            c.st.borrow_mut().cfg.eq_on = on;
            c.apply_eq();
        })
    });
    app.on_eq_set_band(|i, v| {
        with_ctx(|c| {
            {
                let mut st = c.st.borrow_mut();
                let Ok(i) = usize::try_from(i) else { return };
                let Some(g) = st.cfg.eq_gains.get_mut(i) else {
                    return;
                };
                if !v.is_finite() {
                    return;
                }
                let next = (v.clamp(-12.0, 12.0) * 2.0).round() / 2.0;
                if *g == next {
                    return;
                }
                *g = next;
                st.cfg.eq_preset = 0;
            }
            c.apply_eq();
        })
    });
    app.on_eq_shape(|i, freq, q| {
        with_ctx(|c| {
            let Ok(i) = usize::try_from(i) else { return };
            if i >= 10 { return; }
            {
                let mut st = c.st.borrow_mut();
                if !freq.is_finite() || !q.is_finite() {
                    return;
                }
                let freq = freq.round().clamp(20.0, 20_000.0);
                let q = (q.clamp(0.3, 8.0) * 100.0).round() / 100.0;
                if st.cfg.eq_frequencies[i] == freq && st.cfg.eq_q[i] == q {
                    return;
                }
                st.cfg.eq_frequencies[i] = freq;
                st.cfg.eq_q[i] = q;
                st.cfg.eq_preset = 0;
            }
            c.apply_eq();
        })
    });
    app.on_eq_reset_band(|i| {
        with_ctx(|c| {
            let Ok(i) = usize::try_from(i) else { return };
            if i >= 10 { return; }
            {
                let mut st = c.st.borrow_mut();
                if st.cfg.eq_frequencies[i] == crate::eq::FREQS[i]
                    && st.cfg.eq_q[i] == crate::eq::DEFAULT_Q
                    && st.cfg.eq_gains[i] == 0.0
                {
                    return;
                }
                st.cfg.eq_frequencies[i] = crate::eq::FREQS[i];
                st.cfg.eq_q[i] = crate::eq::DEFAULT_Q;
                st.cfg.eq_gains[i] = 0.0;
                st.cfg.eq_preset = 0;
            }
            c.apply_eq();
        })
    });
    app.on_eq_set_preamp(|v| {
        with_ctx(|c| {
            if !v.is_finite() {
                return;
            }
            let next = (v.clamp(0.5, 1.5) * 20.0).round() / 20.0;
            if c.st.borrow().cfg.eq_preamp == next {
                return;
            }
            c.st.borrow_mut().cfg.eq_preamp = next;
            c.apply_eq();
        })
    });
    app.on_eq_select_preset(|i| {
        with_ctx(|c| {
            let Ok(i) = usize::try_from(i) else { return };
            if i >= crate::eq::PRESETS.len() {
                return;
            }
            {
                let mut st = c.st.borrow_mut();
                st.cfg.eq_preset = i;
                if i > 0 {
                    st.cfg.eq_gains = crate::eq::PRESETS[i].1;
                    st.cfg.eq_frequencies = crate::eq::FREQS;
                    st.cfg.eq_q = [crate::eq::DEFAULT_Q; 10];
                    st.cfg.eq_preamp = 1.0;
                }
            }
            c.apply_eq();
        })
    });
    app.on_reset_wave(|| {
        with_ctx(|c| {
            c.st.borrow_mut().trailer = None;
            c.player.send(Cmd::Wave(Source::Wave));
            c.start();
        })
    });
    app.on_open_wave_filters(|| with_ctx(|ctx| ctx.open_wave_filters()));
    app.on_close_wave_filters(|| with_ctx(|ctx| ctx.close_wave_filters()));
    app.on_select_wave_filter(|group, option| with_ctx(|ctx| ctx.select_wave_filter(group, option)));
    app.on_apply_wave_filters(|| with_ctx(|ctx| ctx.apply_wave_filters()));
    app.on_row_open_album(|block, i| {
        with_ctx(|c| {
            let Some(t) = c.row_track(&block, i.max(0) as usize) else { return };
            if let Some(a) = t.album_id {
                c.navigate(Page::List, Some(format!("album:{a}")), true);
            }
        })
    });
    app.on_row_open_artist(|block, i, j| {
        with_ctx(|c| {
            let Some(t) = c.row_track(&block, i.max(0) as usize) else { return };
            if let Some(a) = t.artist_list.get(j.max(0) as usize) {
                c.navigate(Page::Artist, Some(format!("artist:{}", a.id)), true);
            }
        })
    });
    app.on_list_trailer(|| {
        with_ctx(|c| {
            let Some(data) = c.list() else { return };
            let Data::List(l) = &*data else { return };
            let path = match (&l.playlist, &l.album) {
                (Some(p), _) => format!("users/{}/playlists/{}", p.uid, p.kind),
                (_, Some(a)) => format!("albums/{}", a.id),
                _ => return,
            };
            c.play_trailer(path);
        })
    });
    app.on_artist_trailer(|| {
        with_ctx(|c| {
            if let Some((id, _)) = c.current_artist() {
                c.play_trailer(format!("artists/{id}"));
            }
        })
    });
    app.on_list_download(|| {
        with_ctx(|c| {
            let Some(data) = c.list() else { return };
            let Data::List(l) = &*data else { return };
            c.download_tracks(Some(&l.title), l.tracks.clone());
        })
    });
    app.set_eq_presets(ModelRc::from(Rc::new(VecModel::from(
        crate::eq::PRESETS.iter().map(|p| SharedString::from(p.0)).collect::<Vec<_>>(),
    ))));
    with_ctx(|c| c.sync_eq());
}
