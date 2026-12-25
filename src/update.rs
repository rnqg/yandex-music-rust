//! Обновления через релизы GitHub, как у оригинала: проверка раз в полчаса, тост
//! «Доступна версия …» с кнопкой «Обновить». Приложение — один exe, поэтому кнопка
//! скачивает `yamusic-rs.exe` нового релиза, сверяет SHA-256 с тем, что показывает GitHub,
//! и подменяет собой запущенный файл: Windows не даёт перезаписать работающий exe, но даёт
//! его переименовать. Старый файл (`*.old.exe`) удаляется при следующем запуске.
//! Если папка недоступна для записи, кнопка открывает страницу релиза. На Linux — всегда её.

use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Как часто спрашивать GitHub. У оригинала UPDATE_POLL_INTERVAL_MS — те же 30 минут.
pub const POLL: Duration = Duration::from_secs(30 * 60);

/// Имя exe в релизе.
const ASSET: &str = concat!(env!("CARGO_PKG_NAME"), ".exe");

/// Проверка включена в настройках («Проверять обновления»).
pub static ENABLED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);
pub const REPOSITORY: &str = env!("CARGO_PKG_REPOSITORY");
pub const AVAILABLE: bool =
    !REPOSITORY.is_empty() && option_env!("MUSIC_RUST_PUBLIC_UPDATES").is_some();

pub fn releases_url() -> String {
    format!("{REPOSITORY}/releases")
}

/// Аргумент, с которым обновлённый exe ждёт, пока закроется старый.
pub const AFTER_UPDATE: &str = "--after-update";

#[derive(Clone, Debug)]
pub struct Release {
    pub version: String,
    /// Страница релиза на GitHub.
    pub page: String,
    /// Exe: адрес, размер и SHA-256. Нет — обновить можно только руками.
    pub exe: Option<(String, u64, String)>,
}

fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        // GitHub API без User-Agent отвечает 403.
        .user_agent(concat!(
            env!("CARGO_PKG_NAME"),
            "/",
            env!("CARGO_PKG_VERSION")
        ))
        .timeout(Duration::from_secs(30))
        .connect_timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())
}

/// «v1.2.3» / «1.2.3» → (1, 2, 3). Пре-релизы (`/releases/latest` их и так не отдаёт) не нужны.
fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut it = s
        .trim()
        .trim_start_matches('v')
        .split(['.', '-'])
        .map(|p| p.parse::<u32>());
    Some((
        it.next()?.ok()?,
        it.next()?.ok()?,
        it.next().unwrap_or(Ok(0)).ok()?,
    ))
}

/// Последний релиз, если он новее запущенной версии.
pub fn check() -> Result<Option<Release>, String> {
    if !AVAILABLE {
        return Ok(None);
    }
    let api = REPOSITORY.replace("https://github.com/", "https://api.github.com/repos/");
    let resp = client()?
        .get(format!("{api}/releases/latest"))
        .send()
        .map_err(|e| crate::config::chain(&e))?;
    // 404 — релизов ещё нет.
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    if !resp.status().is_success() {
        return Err(format!("GitHub: HTTP {}", resp.status()));
    }
    let v: serde_json::Value = resp.json().map_err(|e| e.to_string())?;
    let tag = v
        .get("tag_name")
        .and_then(|t| t.as_str())
        .ok_or("в релизе нет версии")?;
    let (Some(latest), Some(current)) =
        (parse_version(tag), parse_version(env!("CARGO_PKG_VERSION")))
    else {
        return Err(format!("непонятная версия {tag}"));
    };
    if latest <= current {
        return Ok(None);
    }
    #[cfg(target_os = "macos")]
    if !v
        .get("assets")
        .and_then(|assets| assets.as_array())
        .is_some_and(|assets| {
            assets.iter().any(|asset| {
                asset.get("name").and_then(|name| name.as_str())
                    == Some(concat!(env!("CARGO_PKG_NAME"), "-macos-arm64.dmg"))
            })
        })
    {
        return Ok(None);
    }
    // На Linux exe не нужен: новый пакет ставится со страницы релиза.
    let assets = v
        .get("assets")
        .and_then(|a| a.as_array())
        .filter(|_| cfg!(windows));
    let exe = assets.and_then(|assets| {
        let a = assets
            .iter()
            .find(|a| a.get("name").and_then(|n| n.as_str()) == Some(ASSET))?;
        let url = a.get("browser_download_url")?.as_str()?.to_string();
        let size = a.get("size")?.as_u64()?;
        let sha = a
            .get("digest")?
            .as_str()?
            .strip_prefix("sha256:")?
            .to_ascii_lowercase();
        Some((url, size, sha))
    });
    Ok(Some(Release {
        version: tag.trim_start_matches('v').to_string(),
        // Страницу откроет браузер системы: адрес из ответа берём, только если это https.
        page: v
            .get("html_url")
            .and_then(|u| u.as_str())
            .and_then(crate::client::browser_url)
            .unwrap_or_else(|| env!("CARGO_PKG_REPOSITORY").to_string()),
        exe,
    }))
}

fn old_path(exe: &Path) -> PathBuf {
    exe.with_extension("old.exe")
}

/// Скачать новый exe, проверить и поставить на место запущенного. Долго: звать из фонового
/// потока. После успеха нужно запустить [`relaunch`] и закрыться.
pub fn install(r: &Release) -> Result<PathBuf, String> {
    let (url, size, sha) = r.exe.as_ref().ok_or("у релиза нет exe")?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut response = client()?
        .get(url)
        .timeout(Duration::from_secs(600))
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|e| crate::config::chain(&e))?;
    let dir = exe.parent().ok_or("Недоступен каталог программы")?;
    let mut new = tempfile::NamedTempFile::new_in(dir).map_err(|e| e.to_string())?;
    verify_stream(&mut response, new.as_file_mut(), *size, sha)?;
    new.as_file_mut().sync_all().map_err(|e| e.to_string())?;
    let old = old_path(&exe);
    if old.exists() {
        return Err("Предыдущее обновление ещё не завершено".into());
    }
    std::fs::rename(&exe, &old).map_err(|e| format!("Не удалось заменить приложение: {e}"))?;
    if let Err(e) = new.persist_noclobber(&exe) {
        std::fs::rename(&old, &exe)
            .map_err(|err| format!("Не удалось восстановить {}: {err}", old.display()))?;
        return Err(format!("Не удалось заменить приложение: {}", e.error));
    }
    Ok(exe)
}

fn verify_stream(
    r: &mut impl std::io::Read,
    w: &mut impl std::io::Write,
    size: u64,
    sha: &str,
) -> Result<(), String> {
    let mut hash = Sha256::new();
    let mut received = 0u64;
    let mut data = [0u8; 65536];
    loop {
        let n = r.read(&mut data).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        received += n as u64;
        if received > size {
            return Err("Размер файла превышает ожидаемый".into());
        }
        hash.update(&data[..n]);
        w.write_all(&data[..n]).map_err(|e| e.to_string())?;
    }
    if received != size || format!("{:x}", hash.finalize()) != sha {
        return Err("Файл обновления повреждён".into());
    }
    Ok(())
}

pub fn rollback(exe: &Path) -> Result<(), String> {
    let old = old_path(exe);
    if !old.is_file() {
        return Err("Предыдущая версия отсутствует".into());
    }
    let candidate = tempfile::tempdir_in(exe.parent().ok_or("Нет папки приложения")?)
        .map_err(|e| e.to_string())?;
    let failed = candidate.path().join("failed.exe");
    std::fs::rename(exe, &failed).map_err(|e| e.to_string())?;
    if let Err(e) = std::fs::rename(&old, exe) {
        std::fs::rename(&failed, exe)
            .map_err(|err| format!("Восстановление не удалось: {e}, {err}"))?;
        return Err(e.to_string());
    }
    Ok(())
}

pub fn relaunch(exe: &Path) -> Result<(), String> {
    std::process::Command::new(exe)
        .arg(AFTER_UPDATE)
        .spawn()
        .map(|_| ())
        .map_err(|e| match rollback(exe) {
            Ok(()) => format!("Новая версия не запустилась: {e}"),
            Err(err) => format!("Ошибка запуска: {e}. Ошибка восстановления: {err}"),
        })
}

/// Убрать exe прошлой версии, оставшийся после обновления. Старый процесс может ещё
/// завершаться и держать файл, поэтому пробуем несколько раз в фоне.
pub fn cleanup() {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let old = old_path(&exe);
    if !old.exists() {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..10 {
            if std::fs::remove_file(&old).is_ok() || !old.exists() {
                return;
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn update_stream_checks_size_digest_and_rollback() {
        let bytes = b"release";
        let sha = format!("{:x}", Sha256::digest(bytes));
        let mut out = Vec::new();
        verify_stream(&mut &bytes[..], &mut out, 7, &sha).unwrap();
        assert_eq!(out, bytes);
        for (size, digest) in [(6, sha.as_str()), (8, &sha), (7, "wrong")] {
            assert!(verify_stream(&mut &bytes[..], &mut Vec::new(), size, digest).is_err());
        }
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("test.exe");
        std::fs::write(&exe, b"broken").unwrap();
        std::fs::write(old_path(&exe), b"working").unwrap();
        rollback(&exe).unwrap();
        assert_eq!(std::fs::read(exe).unwrap(), b"working");
    }

    #[test]
    fn versions() {
        assert_eq!(parse_version("v0.2.0"), Some((0, 2, 0)));
        assert_eq!(parse_version("1.10"), Some((1, 10, 0)));
        assert!(parse_version("v0.10.0") > parse_version("0.9.9"));
        assert_eq!(parse_version("latest"), None);
    }

    #[test]
    fn paths() {
        assert_eq!(
            old_path(Path::new(r"C:\a\music-rust.exe")),
            Path::new(r"C:\a\music-rust.old.exe")
        );
        assert_eq!(ASSET, "music-rust.exe");
    }
}
