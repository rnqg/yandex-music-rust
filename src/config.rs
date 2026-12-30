//! Настройки (config.json), папка данных приложения и лог.

use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::PathBuf;

#[derive(Serialize, Deserialize, Clone)]
#[serde(default)]
pub struct Config {
    /// Токен OAuth в памяти. На диске лежит только зашифрованным (`token_sealed`).
    #[serde(skip)]
    pub token: Option<String>,
    #[serde(skip)]
    pub refresh_token: Option<String>,
    /// Токены под DPAPI или в связке ключей Linux (src/secret.rs).
    #[cfg(not(target_os = "macos"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    token_sealed: Option<String>,
    #[cfg(not(target_os = "macos"))]
    #[serde(skip_serializing_if = "Option::is_none")]
    refresh_sealed: Option<String>,
    /// Токен открытым текстом: старый формат или Linux без связки ключей. Как только спрятать есть
    /// куда, при запуске переносится туда.
    #[cfg(not(target_os = "macos"))]
    #[serde(rename = "token", skip_serializing)]
    token_plain: Option<String>,
    /// Unix-время, когда токен истечёт.
    pub token_expires: Option<u64>,
    pub volume: f32,
    /// Значок в трее. Без него сворачивание в трей не работает.
    pub tray: bool,
    pub close_to_tray: bool,
    /// При запуске вместе с системой не показывать окно.
    pub start_in_tray: bool,
    pub discord_enabled: bool,
    pub discord_app_id: String,
    /// system / light / dark
    pub theme: String,
    /// 0 превосходное, 1 оптимальное, 2 экономичное
    pub quality: u8,
    pub crossfade: bool,
    pub crossfade_seconds: u8,
    pub advanced_automix: bool,
    pub anticensor: bool,
    pub eq_on: bool,
    pub eq_preset: usize,
    pub eq_preamp: f32,
    pub eq_gains: [f32; 10],
    pub eq_frequencies: [f32; 10],
    pub eq_q: [f32; 10],
    /// Язык интерфейса Яндекса: ru, en, uz, kk — уходит в Accept-Language.
    pub lang: String,
    pub navbar_collapsed: bool,
    /// smooth — все анимации, lite — без анимаций и с урезанными кэшами.
    pub mode: String,
    /// Куда скачивать треки. Пусто — Музыка\Яндекс Музыка.
    pub download_dir: String,
    /// Скачивать FLAC, если он есть у трека.
    pub download_flac: bool,
    /// Блоки главной и «Книг и подкастов», которые скрыл пользователь.
    pub hidden_blocks: Vec<HiddenBlock>,
    /// Раз в полчаса спрашивать GitHub о новой версии.
    pub check_updates: bool,
    star_prompt: StarPrompt,
    /// «Треки 18+» в меню профиля.
    pub allow_explicit: bool,
    pub playback_rules: crate::playback_rules::PlaybackRules,
    /// Обычное окно при выходе, в пикселях экрана. На Wayland места окна не узнать.
    pub window_pos: Option<[i32; 2]>,
    pub window_size: Option<[u32; 2]>,
    pub window_maximized: bool,
    /// Место мини-плеера при выходе.
    pub mini_pos: Option<[i32; 2]>,
}

/// Блок запоминается по id из скелета: он постоянный («recommended_playlists»), а заголовок
/// меняется («Летняя» → «Осенняя»). Заголовок — только чтобы показать список в настройках.
#[derive(Serialize, Deserialize, Clone, Default)]
pub struct HiddenBlock {
    pub id: String,
    pub title: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            token: None,
            refresh_token: None,
            #[cfg(not(target_os = "macos"))]
            token_sealed: None,
            #[cfg(not(target_os = "macos"))]
            refresh_sealed: None,
            #[cfg(not(target_os = "macos"))]
            token_plain: None,
            token_expires: None,
            volume: 0.6,
            tray: true,
            close_to_tray: false,
            // На Windows автозапуск всегда был скрытым, на Linux — с окном.
            start_in_tray: cfg!(windows),
            discord_enabled: true,
            discord_app_id: String::new(),
            theme: "system".into(),
            quality: 0,
            crossfade: true,
            crossfade_seconds: 6,
            advanced_automix: false,
            anticensor: true,
            eq_on: false,
            eq_preset: 1,
            eq_preamp: 1.0,
            eq_gains: [0.0; 10],
            eq_frequencies: crate::eq::FREQS,
            eq_q: [crate::eq::DEFAULT_Q; 10],
            lang: "ru".into(),
            navbar_collapsed: false,
            mode: "smooth".into(),
            download_dir: String::new(),
            download_flac: false,
            hidden_blocks: Vec::new(),
            check_updates: true,
            star_prompt: StarPrompt::default(),
            allow_explicit: true,
            playback_rules: Default::default(),
            window_pos: None,
            window_size: None,
            window_maximized: false,
            mini_pos: None,
        }
    }
}

pub enum LoginStorage {
    Current,
    #[cfg(not(target_os = "macos"))]
    NeedsSealing,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    Unavailable,
}

/// %APPDATA%\yamusic-rs или ~/.config/yamusic-rs. Папка прежнего названия (yamusic-lite, ещё раньше yawave) переносится
/// молча, вместе с токеном и настройками. Если её держит запущенная старая версия, этот запуск
/// работает со старой папкой, а перенос повторится в следующий раз.
pub fn dir() -> PathBuf {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let base = crate::sys::config_base();
        #[cfg(windows)]
        return base.join(env!("CARGO_PKG_NAME"));
        #[cfg(not(windows))]
        {
            let dir = base.join("yamusic-rs");
            if !dir.exists() {
                if let Some(old) = ["yamusic-lite", "yawave"].iter().map(|n| base.join(n)).find(|p| p.exists()) {
                    if std::fs::rename(&old, &dir).is_err() {
                        return old;
                    }
                }
            }
            dir
        }
    })
    .clone()
}

/// Скачанные шрифты и значки. На Windows лежат рядом с настройками, на Linux — в ~/.cache.
pub fn cache_dir() -> PathBuf {
    #[cfg(windows)]
    return crate::sys::cache_base().join(env!("CARGO_PKG_NAME"));
    #[cfg(not(windows))]
    return crate::sys::cache_base().join("yamusic-rs");
}

#[derive(Serialize, Deserialize, Clone, Copy, Default)]
enum StarPrompt {
    #[default]
    New,
    Waiting(u64),
    Shown,
}

type SaveTask=Box<dyn FnOnce()->std::io::Result<()>+Send>;
enum SaveRequest {
    Write(PathBuf,SaveTask),
    Flush(std::sync::mpsc::Sender<()>),
}

static SAVE_ERROR:std::sync::atomic::AtomicBool=std::sync::atomic::AtomicBool::new(false);
static WRITER:std::sync::LazyLock<std::sync::mpsc::Sender<SaveRequest>>=std::sync::LazyLock::new(||{
    let (tx,rx)=std::sync::mpsc::channel();
    std::thread::spawn(move||{
        while let Ok(first)=rx.recv(){
            let mut work=std::collections::BTreeMap::new();
            let mut done=None;
            for req in std::iter::once(first).chain(rx.try_iter()).take(128) {
                match req {
                    SaveRequest::Write(path,f)=>{work.insert(path,f);}
                    SaveRequest::Flush(reply)=>{done=Some(reply);break;}
                }
            }
            for job in work.into_values(){
                if let Err(e)=job(){
                    log(format!("Не удалось сохранить данные: {e}"));
                    SAVE_ERROR.store(true,std::sync::atomic::Ordering::Release);
                }
            }
            if let Some(reply)=done{let _=reply.send(());}
        }
    });
    tx
});

pub(crate) fn enqueue_write(path:PathBuf,task:impl FnOnce()->std::io::Result<()>+Send+'static){
    if WRITER.send(SaveRequest::Write(path,Box::new(task))).is_err(){
        SAVE_ERROR.store(true,std::sync::atomic::Ordering::Release);
    }
}

fn pending_writes() -> std::sync::mpsc::Receiver<()> {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = WRITER.send(SaveRequest::Flush(tx));
    rx
}

pub(crate) fn flush() {
    let _ = pending_writes().recv();
}

pub(crate) fn flush_on_exit(timeout: std::time::Duration) -> bool {
    pending_writes().recv_timeout(timeout).is_ok()
}

pub(crate) fn write_failed()->bool{
    SAVE_ERROR.swap(false,std::sync::atomic::Ordering::AcqRel)
}

impl Config {
    pub fn start_star_prompt(&mut self, now: u64) -> bool {
        if now == 0 || !matches!(self.star_prompt, StarPrompt::New) {
            return false;
        }
        self.star_prompt = StarPrompt::Waiting(now.saturating_add(7 * 24 * 60 * 60));
        true
    }

    pub fn star_prompt_due(&self, now: u64) -> bool {
        matches!(self.star_prompt, StarPrompt::Waiting(after) if now >= after)
    }

    pub fn mark_star_prompt_shown(&mut self) {
        self.star_prompt = StarPrompt::Shown;
    }

    #[cfg(test)]
    pub(crate) fn test_session(token: Option<&str>, refresh: &str, expires: Option<u64>) -> Self {
        Self {
            token: token.map(str::to_owned),
            refresh_token: Some(refresh.into()),
            token_expires: expires,
            ..Default::default()
        }
    }

    pub fn load_settings() -> Self {
        std::fs::read_to_string(dir().join("config.json"))
            .ok()
            .and_then(|s| Self::parse_settings(&s).ok())
            .unwrap_or_default()
    }

    fn parse_settings(data: &str) -> serde_json::Result<Self> {
        let mut cfg: Self = serde_json::from_str(data).or_else(|error| {
            let mut fields =
                serde_json::from_str::<serde_json::Map<String, serde_json::Value>>(data)?;
            let mut repaired = false;
            for key in ["volume", "eq_preamp", "eq_gains", "eq_frequencies", "eq_q"] {
                if fields.get(key).is_some_and(serde_json::Value::is_null) {
                    fields.remove(key);
                    repaired = true;
                }
            }
            for (key, defaults) in [
                ("eq_gains", [0.0; 10]),
                ("eq_frequencies", crate::eq::FREQS),
                ("eq_q", [crate::eq::DEFAULT_Q; 10]),
            ] {
                if let Some(values) = fields
                    .get_mut(key)
                    .and_then(serde_json::Value::as_array_mut)
                {
                    for (value, default) in values.iter_mut().zip(defaults) {
                        if value.is_null() {
                            *value = default.into();
                            repaired = true;
                        }
                    }
                }
            }
            if !repaired {
                return Err(error);
            }
            serde_json::from_value(serde_json::Value::Object(fields))
        })?;
        cfg.volume = if cfg.volume.is_finite() {
            cfg.volume.clamp(0.0, 1.0)
        } else {
            Self::default().volume
        };
        if cfg.quality > 2 {
            cfg.quality = Self::default().quality;
        }
        if cfg.eq_preset >= crate::eq::PRESETS.len() {
            cfg.eq_preset = 0;
        }
        crate::eq::normalize(
            &mut cfg.eq_preamp,
            &mut cfg.eq_gains,
            &mut cfg.eq_frequencies,
            &mut cfg.eq_q,
        );
        Ok(cfg)
    }

    #[cfg(target_os = "macos")]
    pub fn has_saved_login(&self) -> bool {
        crate::session_file::exists(&crate::session_file::directory())
    }

    #[cfg(not(target_os = "macos"))]
    pub fn has_saved_login(&self) -> bool {
        self.token_sealed.is_some() || self.refresh_sealed.is_some()
            || self.token_plain.as_deref().is_some_and(|token| !token.trim().is_empty())
    }

    #[cfg(target_os = "macos")]
    pub fn resolve_login(&mut self) -> LoginStorage {
        if self.token.is_some() || self.refresh_token.is_some() {
            return LoginStorage::Current;
        }
        match crate::session_file::load(&crate::session_file::directory()) {
            Ok(saved) => {
                self.token = saved.token;
                self.refresh_token = saved.refresh;
                self.token_expires = saved.expires;
                LoginStorage::Current
            }
            Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::InvalidData) => LoginStorage::Current,
            Err(_) => LoginStorage::Unavailable,
        }
    }

    #[cfg(not(target_os = "macos"))]
    pub fn resolve_login(&mut self) -> LoginStorage {
        self.resolve_stored_login(crate::secret::open)
    }

    #[cfg(not(target_os = "macos"))]
    fn resolve_stored_login(
        &mut self,
        mut open: impl FnMut(&str) -> crate::secret::Opened,
    ) -> LoginStorage {
        use crate::secret::Opened;
        for (token, stored) in [
            (&mut self.token, &self.token_sealed),
            (&mut self.refresh_token, &self.refresh_sealed),
        ] {
            let (None, Some(value)) = (&*token, stored.as_deref()) else {
                continue;
            };
            match open(value) {
                Opened::Value(value) => *token = Some(value),
                Opened::Missing => {}
                #[cfg(target_os = "linux")]
                Opened::Unavailable => return LoginStorage::Unavailable,
            }
        }
        if let Some(plain) = self.token_plain.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            if self.token.is_none() {
                self.token = Some(plain.to_owned());
            }
            return LoginStorage::NeedsSealing;
        }
        LoginStorage::Current
    }

    pub fn apply_login(&mut self, resolved: Self, sealed: Option<bool>) -> bool {
        self.token = resolved.token;
        self.refresh_token = resolved.refresh_token;
        self.token_expires = resolved.token_expires;
        let Some(sealed) = sealed else { return true };
        if !sealed {
            #[cfg(not(target_os="macos"))]
            {
                self.token_sealed=None;
                self.token_plain=None;
                self.refresh_sealed=None;
                self.save();
            }
            return false;
        }
        #[cfg(not(target_os = "macos"))]
        {
            self.token_sealed = resolved.token_sealed;
            self.refresh_sealed = resolved.refresh_sealed;
            self.token_plain = resolved.token_plain;
        }
        self.write_config()
    }

    #[cfg(target_os = "macos")]
    pub fn seal_credentials(&mut self) -> bool {
        crate::session_file::save(&crate::session_file::directory(), &crate::session_file::SavedLogin {
            token: self.token.clone(),
            refresh: self.refresh_token.clone(),
            expires: self.token_expires,
        }).is_ok()
    }

    #[cfg(not(target_os = "macos"))]
    pub fn seal_credentials(&mut self) -> bool {
        let access=self.token.as_deref().and_then(|v|crate::secret::seal("token",v));
        let refresh=self.refresh_token.as_deref().and_then(|v|crate::secret::seal("refresh",v));
        self.token_plain=None;
        self.token_sealed=access;
        self.refresh_sealed=refresh;
        (self.token.is_none() || self.token_sealed.is_some()) && (self.refresh_token.is_none() || self.refresh_sealed.is_some())
    }

    pub fn save(&self){
        let snapshot=self.clone();
        enqueue_write(dir().join("config.json"),move||{
            if snapshot.persist(){Ok(())}else{Err(std::io::Error::other("config.json"))}
        });
    }

    fn write_config(&self)->bool{
        flush();
        self.persist()
    }

    fn persist(&self) -> bool {
        let dir = dir();
        let Ok(s) = serde_json::to_string_pretty(self) else { return false };
        let tmp = dir.join("config.json.tmp");
        let saved = std::fs::create_dir_all(&dir)
            .and_then(|_| write_private(&tmp, s.as_bytes()))
            .and_then(|_| std::fs::rename(&tmp, dir.join("config.json")));
        if let Err(error) = saved {
            let _ = std::fs::remove_file(&tmp);
            log(format!("не удалось записать настройки: {error}"));
            return false;
        }
        true
    }

    pub fn forget_login(&mut self) -> bool {
        let mut cleared=self.clone();
        cleared.token=None;
        cleared.refresh_token=None;
        cleared.token_expires=None;
        #[cfg(not(target_os="macos"))]
        {
            cleared.token_sealed=None;
            cleared.token_plain=None;
            cleared.refresh_sealed=None;
        }
        if !cleared.write_config(){return false;}
        #[cfg(target_os="macos")]
        if crate::session_file::remove(&crate::session_file::directory()).is_err(){return false;}
        #[cfg(not(target_os="macos"))]
        {
            let access = crate::secret::forget("token", self.token_sealed.is_some());
            let refresh = crate::secret::forget("refresh", self.refresh_sealed.is_some());
            if !access || !refresh { return false; }
        }
        *self=cleared;
        true
    }
}

fn write_private(path: &std::path::Path, data: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
        // Права задаются только новому файлу, у оставшегося старого .tmp они бы не поменялись.
        let _ = std::fs::remove_file(path);
    }
    o.open(path)?.write_all(data)
}

/// Ошибка вместе с причинами. reqwest сам пишет только «error sending request», а что
/// случилось на самом деле (DNS, TLS, прокси, таймаут), лежит в source().
pub fn chain(e: &dyn std::error::Error) -> String {
    let mut s = e.to_string();
    let mut src = e.source();
    while let Some(x) = src {
        s.push_str(": ");
        s.push_str(&x.to_string());
        src = x.source();
    }
    s
}

/// Лог в log.txt папки настроек.
pub fn log(msg: impl AsRef<str>) {
    let msg = msg.as_ref();
    #[cfg(debug_assertions)]
    eprintln!("{msg}");
    let _ = std::fs::create_dir_all(dir());
    let path = dir().join("log.txt");
    if std::fs::metadata(&path).map(|m| m.len() > 512 * 1024).unwrap_or(false) {
        let _ = std::fs::remove_file(&path);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{t}] {msg}");
    }
}

pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn shutdown_limits_waiting_for_a_stalled_write() {
        let timeout = std::time::Duration::from_secs(3);
        let (started, ready) = std::sync::mpsc::channel();
        let (finish, release) = std::sync::mpsc::channel();
        let dir = tempfile::tempdir().unwrap();
        super::enqueue_write(dir.path().join("blocked"), move || {
            started.send(()).unwrap();
            let _ = release.recv_timeout(timeout);
            Ok(())
        });
        ready.recv_timeout(timeout).unwrap();
        assert!(!super::flush_on_exit(std::time::Duration::from_millis(10)));
        finish.send(()).unwrap();
        assert!(super::flush_on_exit(timeout));
    }

    #[test]
    fn flushing_saves_latest_snapshot_for_each_file() {
        let root = tempfile::tempdir().unwrap();
        for n in 0..300u32 {
            for name in ["history", "settings"] {
                let file = root.path().join(name);
                super::enqueue_write(file.clone(), move || std::fs::write(file, n.to_le_bytes()));
            }
        }
        super::flush();
        for name in ["history", "settings"] {
            assert_eq!(std::fs::read(root.path().join(name)).unwrap(), 299u32.to_le_bytes());
        }
    }

    use super::Config;

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn legacy_token_never_goes_back_into_settings() {
        let mut cfg: Config = serde_json::from_str(r#"{"token":"temporary-test-value"}"#).unwrap();
        assert!(matches!(cfg.resolve_login(), super::LoginStorage::NeedsSealing));
        assert_eq!(cfg.token.as_deref(), Some("temporary-test-value"));
        assert!(!serde_json::to_string(&cfg).unwrap().contains("temporary-test-value"));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn keyring_recovers_on_retry_without_losing_the_stored_session() {
        use super::LoginStorage;
        use crate::secret::Opened;
        for failure in ["keyring:token", "keyring:refresh"] {
            let mut cfg: Config = serde_json::from_str(
                r#"{"token_sealed":"keyring:token","refresh_sealed":"keyring:refresh"}"#,
            )
            .unwrap();
            let saved = serde_json::to_value(&cfg).unwrap();
            let mut requests = Vec::new();
            let status = cfg.resolve_stored_login(|name| {
                requests.push(name.to_owned());
                if name == failure {
                    Opened::Unavailable
                } else {
                    Opened::Value("session-fixture".into())
                }
            });
            assert!(matches!(status, LoginStorage::Unavailable));
            assert_eq!(requests.last().unwrap(), failure);
            assert_eq!(serde_json::to_value(&cfg).unwrap(), saved);
            assert_eq!(cfg.token.is_some(), failure == "keyring:refresh");
            let status = cfg.resolve_stored_login(|name| {
                requests.push(name.to_owned());
                Opened::Value(
                    if name == "keyring:token" {
                        "session-fixture"
                    } else {
                        "refresh-fixture"
                    }
                    .into(),
                )
            });
            assert!(matches!(status, LoginStorage::Current));
            assert_eq!(requests.len(), 3);
            assert_eq!(cfg.token.as_deref(), Some("session-fixture"));
            assert_eq!(cfg.refresh_token.as_deref(), Some("refresh-fixture"));
            assert_eq!(serde_json::to_value(&cfg).unwrap(), saved);
        }
    }

    #[cfg(not(target_os = "macos"))]
    #[test]
    fn missing_access_entry_still_checks_the_saved_refresh() {
        use crate::secret::Opened;
        let mut cfg: Config =
            serde_json::from_str(r#"{"token_sealed":"a","refresh_sealed":"b"}"#).unwrap();
        let storage = cfg.resolve_stored_login(|name| match name {
            "a" => Opened::Missing,
            "b" => Opened::Value("refresh-fixture".into()),
            _ => unreachable!(),
        });
        assert!(matches!(storage, super::LoginStorage::Current));
        assert!(cfg.token.is_none());
        assert_eq!(cfg.refresh_token.as_deref(), Some("refresh-fixture"));
    }

    #[test]
    fn star_prompt_runs_once_after_a_week_across_restarts() {
        let reload = |cfg: &Config| serde_json::from_str::<Config>(&serde_json::to_string(cfg).unwrap()).unwrap();
        let mut cfg: Config = serde_json::from_str(r#"{"crossfade":false}"#).unwrap();
        assert!(!cfg.start_star_prompt(0));
        assert!(cfg.start_star_prompt(1000));
        let mut cfg = reload(&cfg);
        assert!(!cfg.start_star_prompt(2000));
        assert!(!cfg.star_prompt_due(500));
        assert!(!cfg.star_prompt_due(605799));
        assert!(cfg.star_prompt_due(605800));
        cfg.mark_star_prompt_shown();
        let mut cfg = reload(&cfg);
        assert!(!cfg.start_star_prompt(700000));
        assert!(!cfg.star_prompt_due(3000000));
        assert!(!cfg.crossfade);
    }

    #[test]
    fn extreme_equalizer_values_do_not_erase_other_settings_on_the_next_save() {
        let cfg = Config::parse_settings(
            r#"{
            "close_to_tray":true,"discord_enabled":false,"volume":0.73,
            "eq_on":true,"eq_preset":500,"eq_preamp":1e100,"quality":244,
            "eq_gains":[-40,15,0,-0.5,2,1.3,1e100,2,-2,4.5],
            "eq_frequencies":[0,1e100,310,600,1000,3000,6000,12000,14000,24000],
            "eq_q":[0,8.5,1.7,1.4,-1e100,2.4,1.3,1.1,2.1,3.8]
        }"#,
        )
        .unwrap();
        assert_eq!(cfg.eq_preamp, 1.0);
        assert_eq!(
            cfg.eq_gains,
            [-12.0, 12.0, 0.0, -0.5, 2.0, 1.3, 0.0, 2.0, -2.0, 4.5]
        );
        assert_eq!(cfg.eq_frequencies[0], 20.0);
        assert_eq!(cfg.eq_frequencies[1], crate::eq::FREQS[1]);
        assert_eq!(cfg.eq_frequencies[9], 20000.0);
        assert_eq!(cfg.eq_q[0], 0.3);
        assert_eq!(cfg.eq_q[1], 8.0);
        assert_eq!(cfg.eq_q[4], crate::eq::DEFAULT_Q);
        assert_eq!(cfg.eq_preset, 0);
        assert_eq!(cfg.quality, Config::default().quality);
        let restored = Config::parse_settings(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(restored.close_to_tray && !restored.discord_enabled && restored.eq_on);
        assert_eq!(restored.volume, 0.73);
        assert_eq!(restored.eq_gains, cfg.eq_gains);
    }

    #[test]
    fn an_old_null_equalizer_setting_does_not_discard_the_rest_of_the_profile() {
        let cfg = Config::parse_settings(
            r#"{
            "eq_preamp":null,"eq_q":null,"eq_gains":[-3,1,null,2,1.5,1.0,0,0,0,4],
            "eq_frequencies":[34,140,null,500,700,2450,3000,6000,10000,16000],
            "volume":0.0,"close_to_tray":true,"discord_enabled":false,"crossfade":false
        }"#,
        )
        .unwrap();
        assert!(cfg.close_to_tray && !cfg.discord_enabled && !cfg.crossfade);
        assert_eq!(cfg.volume, 0.0);
        assert_eq!(cfg.eq_preamp, 1.0);
        assert_eq!(cfg.eq_gains[2], 0.0);
        assert_eq!(cfg.eq_gains[3], 2.0);
        assert_eq!(cfg.eq_frequencies[2], crate::eq::FREQS[2]);
        assert_eq!(cfg.eq_frequencies[3], 500.0);
        assert_eq!(cfg.eq_q, [crate::eq::DEFAULT_Q; 10]);
        assert!(Config::parse_settings(r#"{"volume":null,"theme":[]}"#).is_err());
        assert!(Config::parse_settings("{").is_err());
    }

    #[test]
    fn close_to_tray_requires_opt_in_and_survives_reload() {
        let mut cfg: Config = serde_json::from_str(r#"{"discord_enabled":false}"#).unwrap();
        assert!(cfg.tray && !cfg.close_to_tray);
        assert_eq!(cfg.start_in_tray, cfg!(windows));
        cfg.close_to_tray = true;
        let restored: Config = serde_json::from_slice(&serde_json::to_vec(&cfg).unwrap()).unwrap();
        assert!(restored.close_to_tray);
        assert!(!restored.discord_enabled);
    }

    #[test]
    fn automix_defaults_and_saved_preferences_survive_loading() {
        let fresh = Config::default();
        assert!(fresh.crossfade && !fresh.advanced_automix);
        let legacy: Config = serde_json::from_str(r#"{"crossfade":false,"crossfade_seconds":9}"#).unwrap();
        assert!(!legacy.crossfade && !legacy.advanced_automix);
        let opted: Config = serde_json::from_str(r#"{"crossfade":true,"advanced_automix":true}"#).unwrap();
        let saved: Config = serde_json::from_str(&serde_json::to_string(&opted).unwrap()).unwrap();
        assert!(saved.crossfade && saved.advanced_automix);
    }

    #[test]
    fn restored_login_preserves_changes_to_settings() {
        let mut cfg: Config = serde_json::from_str(r#"{"token_sealed":"fixture","volume":0.5}"#).unwrap();
        #[cfg(not(target_os = "macos"))]
        assert!(cfg.has_saved_login());
        let mut resolved = cfg.clone();
        resolved.token = Some("access-fixture".into());
        resolved.refresh_token = Some("refresh-fixture".into());

        cfg.volume = 0.8;
        assert!(cfg.apply_login(resolved, None));

        assert_eq!(cfg.volume, 0.8);
        assert_eq!(cfg.token.as_deref(), Some("access-fixture"));
        assert_eq!(cfg.refresh_token.as_deref(), Some("refresh-fixture"));
        #[cfg(not(target_os = "macos"))]
        assert_eq!(cfg.token_sealed.as_deref(), Some("fixture"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn settings_ignore_legacy_keychain_and_plaintext_credentials() {
        let mut cfg: Config = serde_json::from_str(r#"{"session_sealed":true,"token_sealed":"keyring:token","refresh_sealed":"keyring:refresh","token":"old-fixture","volume":0.3}"#).unwrap();
        assert!(cfg.token.is_none() && cfg.refresh_token.is_none());
        cfg.token = Some("new-fixture".into());
        let disk = serde_json::to_value(&cfg).unwrap();
        assert_eq!(cfg.volume, 0.3);
        for field in ["token", "refresh_token", "token_sealed", "refresh_sealed", "session_sealed"] {
            assert!(disk.get(field).is_none());
        }
    }
}
