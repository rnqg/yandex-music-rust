//! Трей Linux по протоколу StatusNotifierItem: KDE, GNOME с расширением, waybar и другие панели.
//! Значок живёт в своём потоке, меню для него собирает поток интерфейса: там же и словарь перевода.

use super::{Event, MenuState};
use crate::config::log;
use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, StandardItem, Submenu};
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Сколько ждать панель: при входе в систему она запускается позже плеера, а ещё её перезапускают.
const PANEL_WAIT: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Item(String, bool, Event),
    Menu(String, Vec<Entry>),
    Separator,
}

struct Service {
    updates: Sender<Vec<Entry>>,
    sent: MenuState,
    panel: Arc<Panel>,
}

#[derive(Default)]
struct Panel(AtomicU8);

impl Panel {
    const STARTING: u8 = 0;
    const ONLINE: u8 = 1;
    const OFFLINE: u8 = 2;

    fn registered(&self) {
        let _ = self.0.compare_exchange(Self::STARTING, Self::ONLINE, Ordering::AcqRel, Ordering::Acquire);
    }

    fn available(&self) -> bool {
        self.0.load(Ordering::Acquire) == Self::ONLINE
    }

    fn set_available(&self, online: bool) {
        self.0.store(if online { Self::ONLINE } else { Self::OFFLINE }, Ordering::Release);
    }
}

enum WindowState {
    Shown,
    InTray,
    Waiting(Instant),
}

impl WindowState {
    fn needs_reveal(&mut self, available: bool, now: Instant) -> bool {
        if matches!(self, Self::Shown) {
            return false;
        }
        if available {
            *self = Self::InTray;
        } else if let Self::Waiting(since) = self {
            if now.duration_since(*since) >= PANEL_WAIT {
                *since = now;
                return true;
            }
        } else {
            *self = Self::Waiting(now);
        }
        false
    }
}

struct Tray {
    on_event: Rc<dyn Fn(Event)>,
    state: Box<dyn Fn() -> MenuState>,
    service: Option<Service>,
    window: WindowState,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
}

struct Icon {
    menu: Vec<Entry>,
    panel: Arc<Panel>,
}

impl Drop for Icon {
    fn drop(&mut self) {
        self.panel.set_available(false);
    }
}

impl ksni::Tray for Icon {
    fn id(&self) -> String {
        env!("CARGO_PKG_NAME").into()
    }

    fn title(&self) -> String {
        env!("APP_NAME").into()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: env!("APP_NAME").into(), ..Default::default() }
    }

    /// Картинка из программы, а не имя из темы: у AppImage и сборки из исходников значка в теме нет.
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let files: [&[u8]; 3] = [
            include_bytes!("../../packaging/icons/32.png"),
            include_bytes!("../../packaging/icons/48.png"),
            include_bytes!("../../packaging/icons/64.png"),
        ];
        files.into_iter().filter_map(|png| image::load_from_memory(png).ok()).map(|img| {
            let img = img.to_rgba8();
            let (width, height) = (img.width() as i32, img.height() as i32);
            let mut data = img.into_raw();
            for pixel in data.as_chunks_mut::<4>().0 {
                pixel.rotate_right(1);
            }
            ksni::Icon { width, height, data }
        }).collect()
    }

    fn activate(&mut self, _: i32, _: i32, _: Option<String>) {
        emit(Event::Toggle);
    }

    fn secondary_activate(&mut self, _: i32, _: i32, _: Option<String>) {
        emit(Event::PlayPause);
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        items(&self.menu)
    }

    fn tray_available(&self) {
        self.panel.set_available(true);
    }

    fn tray_unavailable(&self, _: ksni::Error) -> bool {
        self.panel.set_available(false);
        true
    }
}

fn items(entries: &[Entry]) -> Vec<MenuItem<Icon>> {
    entries.iter().map(|entry| match entry {
        Entry::Item(label, enabled, event) => {
            let event = *event;
            StandardItem {
                label: label.clone(),
                enabled: *enabled,
                activate: Box::new(move |_: &mut Icon, _| emit(event)),
                ..Default::default()
            }.into()
        }
        Entry::Menu(label, submenu) => Submenu { label: label.clone(), submenu: items(submenu), ..Default::default() }.into(),
        Entry::Separator => MenuItem::Separator,
    }).collect()
}

fn entries(s: &MenuState) -> Vec<Entry> {
    let item = |text: &str, enabled, event| Entry::Item(crate::i18n::tr(text), enabled, event);
    vec![
        item(if s.minimized { "Развернуть" } else { "Свернуть" }, true, Event::Toggle),
        item("Проверить обновления", true, Event::Updates),
        Entry::Separator,
        item(if s.playing { "Пауза" } else { "Воспроизведение" }, true, Event::PlayPause),
        item("Предыдущая песня", s.can_prev, Event::Prev),
        item("Следующая песня", s.can_next, Event::Next),
        Entry::Separator,
        Entry::Menu(crate::i18n::tr("О приложении"), vec![
            item("Пользовательское соглашение", true, Event::Terms),
            item("Правила рекомендаций", true, Event::Recommendations),
            item("Чат с поддержкой", true, Event::Support),
        ]),
        Entry::Separator,
        item("Закрыть приложение", true, Event::Quit),
    ]
}

/// Запомнить обработчики. Сам значок появляется после `set_visible(true)`.
pub fn install(on_event: impl Fn(Event) + 'static, state: impl Fn() -> MenuState + 'static) {
    TRAY.with(|t| *t.borrow_mut() = Some(Tray {
        on_event: Rc::new(on_event),
        state: Box::new(state),
        service: None,
        window: WindowState::Shown,
    }));
}

pub fn set_visible(on: bool) {
    TRAY.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return };
        if !on {
            // Поток значка завершится, когда закроется канал.
            t.service = None;
        } else if t.service.is_none() {
            let sent = (t.state)();
            let (updates, rx) = channel();
            let panel = Arc::new(Panel::default());
            let icon = Icon { menu: entries(&sent), panel: panel.clone() };
            match std::thread::Builder::new().name("tray".into()).spawn(move || serve(icon, rx)) {
                Ok(_) => t.service = Some(Service { updates, sent, panel }),
                Err(e) => log(format!("Трей: поток не запустился: {e}")),
            }
        }
    });
}

fn serve(icon: Icon, updates: Receiver<Vec<Entry>>) {
    let panel = icon.panel.clone();
    let handle = match icon.assume_sni_available(true).spawn() {
        Ok(handle) => handle,
        Err(e) => {
            log(format!("Трей: {e}"));
            return;
        }
    };
    panel.registered();
    while let Ok(menu) = updates.recv() {
        if handle.update(|icon| icon.menu = menu).is_none() {
            return;
        }
    }
    handle.shutdown().wait();
}

/// Обновить меню, если с прошлого раза изменились плеер, окно или язык.
pub fn sync() {
    sync_at(Instant::now());
}

fn sync_at(now: Instant) {
    let reveal = TRAY.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut() else { return false };
        let available = t.service.as_mut().is_some_and(|service| {
            if !service.panel.available() {
                return false;
            }
            let state = (t.state)();
            if state != service.sent {
                if service.updates.send(entries(&state)).is_err() {
                    service.panel.set_available(false);
                    return false;
                }
                service.sent = state;
            }
            true
        });
        t.window.needs_reveal(available, now)
    });
    if reveal {
        dispatch(Event::Show);
    }
}

/// Виден ли значок: включён ли он и есть ли панель с треем.
pub fn ensure_icon() -> bool {
    TRAY.with(|t| t.borrow().as_ref().and_then(|t| t.service.as_ref()).is_some_and(|s| s.panel.available()))
}

pub fn begin_hidden_start() -> bool {
    TRAY.with(|t| {
        let mut t = t.borrow_mut();
        let Some(t) = t.as_mut().filter(|t| t.service.is_some()) else { return false };
        t.window = WindowState::Waiting(Instant::now());
        true
    })
}

pub fn window_hidden() {
    TRAY.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            t.window = WindowState::InTray;
        }
    });
}

pub fn window_shown() {
    TRAY.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            t.window = WindowState::Shown;
        }
    });
}

fn emit(e: Event) {
    let _ = slint::invoke_from_event_loop(move || dispatch(e));
}

fn dispatch(e: Event) {
    let f = TRAY.with(|t| t.borrow().as_ref().map(|t| t.on_event.clone()));
    if let Some(f) = f {
        f(e);
    }
}

#[test]
fn menu_follows_the_player_and_the_window() {
    let state = |minimized, playing, track| MenuState { lang: "ru".into(), minimized, playing, can_prev: track, can_next: track };
    let find = |menu: &[Entry], event| {
        menu.iter().find_map(|e| match e {
            Entry::Item(label, enabled, e) if *e == event => Some((label.clone(), *enabled)),
            _ => None,
        }).unwrap()
    };
    let idle = entries(&state(true, false, false));
    assert_eq!(find(&idle, Event::Toggle).0, "Развернуть");
    assert_eq!(find(&idle, Event::PlayPause).0, "Воспроизведение");
    assert!(!find(&idle, Event::Next).1 && !find(&idle, Event::Prev).1);
    let playing = entries(&state(false, true, true));
    assert_eq!(find(&playing, Event::Toggle).0, "Свернуть");
    assert_eq!(find(&playing, Event::PlayPause).0, "Пауза");
    assert!(find(&playing, Event::Next).1 && find(&playing, Event::Prev).1);
    assert_eq!(items(&playing).len(), playing.len());
}

#[test]
fn registration_never_overrides_an_absent_panel() {
    use ksni::Tray as _;

    let panel = Arc::new(Panel::default());
    let icon = Icon { menu: vec![], panel: panel.clone() };
    assert!(!panel.available());
    assert!(icon.tray_unavailable(ksni::Error::NoHost));
    panel.registered();
    assert!(!panel.available());
    icon.tray_available();
    assert!(panel.available());
    assert!(icon.tray_unavailable(ksni::Error::NoWatcher));
    assert!(!panel.available());
    icon.tray_available();
    drop(icon);
    assert!(!panel.available());
}

#[test]
fn only_windows_hidden_in_the_tray_are_restored_after_continuous_panel_loss() {
    use std::cell::Cell;

    let shows = Rc::new(Cell::new(0));
    let count = shows.clone();
    let state = MenuState { lang: "ru".into(), minimized: true, playing: false, can_prev: false, can_next: false };
    let current = Rc::new(RefCell::new(state.clone()));
    let snapshot = current.clone();
    install(move |event| {
        assert_eq!(event, Event::Show);
        count.set(count.get() + 1);
        window_shown();
    }, move || snapshot.borrow().clone());
    assert!(!begin_hidden_start());
    let panel = Arc::new(Panel::default());
    let (updates, rx) = channel();
    TRAY.with(|t| {
        t.borrow_mut().as_mut().unwrap().service = Some(Service { updates, sent: state, panel: panel.clone() });
    });
    assert!(!ensure_icon());
    assert!(begin_hidden_start());
    let start = Instant::now();
    sync_at(start);
    assert_eq!(shows.get(), 0);
    sync_at(start + PANEL_WAIT);
    assert_eq!(shows.get(), 1);
    panel.registered();
    assert!(ensure_icon());
    let now = start + PANEL_WAIT;
    sync_at(now);
    assert!(rx.try_recv().is_err());
    current.borrow_mut().playing = true;
    sync_at(now);
    assert!(rx.try_recv().is_ok());
    current.borrow_mut().lang = "en".into();
    sync_at(now);
    assert!(rx.try_recv().is_ok());
    sync_at(now);
    assert!(rx.try_recv().is_err());
    panel.set_available(false);
    sync_at(now);
    sync_at(now + PANEL_WAIT);
    assert_eq!(shows.get(), 1);
    window_hidden();
    let now = now + PANEL_WAIT;
    sync_at(now);
    panel.set_available(true);
    sync_at(now + PANEL_WAIT / 2);
    panel.set_available(false);
    sync_at(now + PANEL_WAIT);
    assert_eq!(shows.get(), 1);
    sync_at(now + PANEL_WAIT * 2);
    assert_eq!(shows.get(), 2);
    window_hidden();
    sync_at(now + PANEL_WAIT * 3);
    window_shown();
    sync_at(now + PANEL_WAIT * 4);
    assert_eq!(shows.get(), 2);
    TRAY.with(|t| t.borrow_mut().take());
}
