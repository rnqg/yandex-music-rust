use crate::client::{OAUTH_BASE, OAUTH_CLIENT_ID, OAUTH_CLIENT_SECRET};
use crate::{api::{Account, AccountError}, config::Config};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::time::Duration;

const REDIRECT_URI: &str = "https://oauth.yandex.ru/verification_code";

pub struct BrowserLogin {
    verifier: String,
}

impl BrowserLogin {
    pub fn new() -> Result<Self, String> {
        let mut bytes = [0; 32];
        getrandom::fill(&mut bytes).map_err(|_| "Не удалось начать вход. Попробуйте ещё раз.".to_string())?;
        Ok(Self { verifier: URL_SAFE_NO_PAD.encode(bytes) })
    }

    pub fn url(&self, device: &str) -> reqwest::Url {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(self.verifier.as_bytes()));
        let mut url = reqwest::Url::parse(&format!("{OAUTH_BASE}/authorize")).expect("OAuth URL");
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("client_id", OAUTH_CLIENT_ID),
            ("redirect_uri", REDIRECT_URI),
            ("code_challenge", &challenge),
            ("code_challenge_method", "S256"),
            ("device_id", device),
            ("device_name", env!("APP_NAME")),
        ]);
        url
    }

    pub fn exchange(&self, code: &str) -> Result<Token, String> {
        let code = code.trim();
        if code.is_empty() || code.len() > 512 || !code.bytes().all(|b| b.is_ascii_graphic()) {
            return Err("Введите код со страницы Яндекс ID.".into());
        }
        let v = post(&[
            ("grant_type", "authorization_code"),
            ("client_id", OAUTH_CLIENT_ID),
            ("code", code),
            ("code_verifier", &self.verifier),
            ("redirect_uri", REDIRECT_URI),
        ], "/token")?;
        token_from(&v).ok_or_else(|| match v.get("error").and_then(Value::as_str) {
            Some("invalid_grant" | "bad_verification_code") => "Код неверный или устарел. Получите новый в Яндекс ID.",
            Some("access_denied") => "Вход отменён в Яндекс ID.",
            _ => "Яндекс ID не выдал токен. Попробуйте войти ещё раз.",
        }.to_string())
    }
}

pub struct Token {
    pub access: String,
    pub refresh: Option<String>,
    pub expires_in: Option<u64>,
}

#[derive(Debug)]
pub enum RefreshError {
    Rejected,
    Unavailable(String),
}

fn client() -> reqwest::blocking::Client {
    reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(20))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("http client")
}

fn post(form: &[(&str, &str)], path: &str) -> Result<Value, String> {
    let resp = client().post(format!("{OAUTH_BASE}{path}")).form(form).send().map_err(|e| format!("сеть: {}", crate::config::chain(&e)))?;
    let status = resp.status();
    let text = resp.text().map_err(|e| format!("сеть: {}", crate::config::chain(&e)))?;
    serde_json::from_str(&text).map_err(|_| format!("Некорректный ответ OAuth (HTTP {status})"))
}

/// Постоянный id устройства: Яндекс показывает его в списке устройств аккаунта.
pub fn device_id() -> String {
    let path = crate::config::dir().join("device");
    if let Ok(id) = std::fs::read_to_string(&path) {
        let id = id.trim().to_string();
        if id.len() == 32 && id.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return id;
        }
    }
    let seed = format!("{:?}{}{}", std::time::SystemTime::now(), std::process::id(), crate::sys::hostname().unwrap_or_default());
    let id: String = {
        use md5::Md5;
        Md5::digest(seed.as_bytes()).iter().map(|x| format!("{x:02x}")).collect()
    };
    let _ = std::fs::create_dir_all(crate::config::dir());
    let _ = std::fs::write(&path, &id);
    id
}

fn token_from(v: &Value) -> Option<Token> {
    Some(Token {
        access: v.get("access_token")?.as_str()?.to_string(),
        refresh: v.get("refresh_token").and_then(|x| x.as_str()).map(String::from),
        expires_in: v.get("expires_in").and_then(|x| x.as_u64()),
    })
}

/// Отозвать токен на сервере. Яндекс отзывает только токены, выданные с device_id.
pub fn revoke(access: &str) -> Result<(), String> {
    if !crate::client::oauth_configured() {
        return Err("Для отзыва входа откройте список устройств в Яндекс ID".into());
    }
    let v = post(
        &[("access_token", access), ("client_id", OAUTH_CLIENT_ID), ("client_secret", OAUTH_CLIENT_SECRET)],
        "/revoke_token",
    )?;
    if v.get("status").and_then(|s| s.as_str()) == Some("ok") {
        Ok(())
    } else {
        Err(v.get("error_description").and_then(|e| e.as_str()).unwrap_or("Яндекс не отозвал токен").to_string())
    }
}

fn refresh(refresh_token: &str) -> Result<Token, RefreshError> {
    if !crate::client::oauth_configured() {
        return Err(RefreshError::Unavailable("В сборке не настроено продление входа".into()));
    }
    let v = post(
        &[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("client_id", OAUTH_CLIENT_ID),
            ("client_secret", OAUTH_CLIENT_SECRET),
        ],
        "/token",
    ).map_err(RefreshError::Unavailable)?;
    if let Some(token) = token_from(&v) {
        return Ok(token);
    }
    if v.get("error").and_then(Value::as_str) == Some("invalid_grant") {
        return Err(RefreshError::Rejected);
    }
    let reason = v.get("error").and_then(Value::as_str).unwrap_or("нет токена в ответе");
    Err(RefreshError::Unavailable(format!("Не удалось продлить вход: {reason}")))
}

pub fn restore_account(cfg: &mut Config) -> (bool, Result<Account, AccountError>) {
    let check = |token: &str| crate::api::Api::new(token).account();
    if !crate::client::oauth_configured() {
        return (false, cfg.token.as_deref().ok_or(AccountError::Unauthorized).and_then(check));
    }
    prepare_account(cfg, crate::config::now_secs(), refresh, check)
}

fn prepare_account(
    cfg: &mut Config,
    now: u64,
    exchange: impl Fn(&str) -> Result<Token, RefreshError>,
    account: impl Fn(&str) -> Result<Account, AccountError>,
) -> (bool, Result<Account, AccountError>) {
    let refresh_first = cfg.token.is_none()
        || cfg.token_expires.is_some_and(|expires| expires <= now.saturating_add(30 * 86400));
    let early = cfg.refresh_token.as_deref().filter(|_| refresh_first).map(&exchange);
    let checked = match early {
        Some(Ok(token)) => return (true, account(accept_refresh(cfg, token, now))),
        _ => cfg.token.as_deref().ok_or(AccountError::Unauthorized).and_then(&account),
    };
    if !matches!(checked, Err(AccountError::Unauthorized)) {
        return (false, checked);
    }
    match early.or_else(|| cfg.refresh_token.as_deref().map(exchange)) {
        Some(Ok(token)) => (true, account(accept_refresh(cfg, token, now))),
        Some(Err(RefreshError::Unavailable(error))) => (false, Err(AccountError::Unavailable(error))),
        Some(Err(RefreshError::Rejected)) | None => (false, checked),
    }
}

fn accept_refresh(cfg: &mut Config, token: Token, now: u64) -> &str {
    let access = cfg.token.insert(token.access);
    if let Some(refresh) = token.refresh {
        cfg.refresh_token = Some(refresh);
    }
    cfg.token_expires = token.expires_in.map(|expires| now.saturating_add(expires));
    access
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_login_binds_the_code_to_this_attempt() {
        let first = BrowserLogin::new().unwrap();
        let other = BrowserLogin::new().unwrap();
        assert_ne!(first.verifier, other.verifier);
        assert_eq!(first.verifier.len(), 43);
        let url = first.url("test-device");
        let fields: std::collections::HashMap<_, _> = url.query_pairs().collect();
        assert_eq!(url.origin().ascii_serialization(), OAUTH_BASE);
        assert_eq!(fields["client_id"], OAUTH_CLIENT_ID);
        assert!(!fields["client_id"].is_empty());
        assert_eq!(fields["redirect_uri"], REDIRECT_URI);
        assert_eq!(fields["code_challenge_method"], "S256");
        assert_eq!(fields["code_challenge"], URL_SAFE_NO_PAD.encode(Sha256::digest(first.verifier.as_bytes())));
        assert!(!fields.contains_key("scope"));
        assert!(!url.as_str().contains(&first.verifier));
    }

    fn account() -> Account {
        Account { uid: "42".into(), login: "fixture".into(), has_plus: true }
    }

    fn renewed(refresh: Option<&str>) -> Token {
        Token { access: "new-access".into(), refresh: refresh.map(str::to_owned), expires_in: Some(60) }
    }

    #[test]
    fn expired_access_is_replaced_before_checking_account() {
        let mut cfg = Config::test_session(Some("expired"), "saved-refresh", Some(10));
        let (changed, result) = prepare_account(&mut cfg, 20, |key| {
            assert_eq!(key, "saved-refresh");
            Ok(renewed(Some("rotated-refresh")))
        }, |key| {
            assert_eq!(key, "new-access");
            Ok(account())
        });
        assert!(changed);
        assert_eq!(result.ok().unwrap().uid, "42");
        assert_eq!(cfg.token.as_deref(), Some("new-access"));
        assert_eq!(cfg.refresh_token.as_deref(), Some("rotated-refresh"));
        assert_eq!(cfg.token_expires, Some(80));
    }

    #[test]
    fn unauthorized_access_without_expiration_renews_once() {
        let mut cfg = Config::test_session(Some("expired"), "saved-refresh", None);
        let attempts = std::cell::Cell::new(0);
        let (changed, result) = prepare_account(&mut cfg, 20, |_| {
            attempts.set(attempts.get() + 1);
            Ok(renewed(None))
        }, |key| {
            if key == "expired" { Err(AccountError::Unauthorized) } else { Ok(account()) }
        });
        assert!(changed && result.is_ok());
        assert_eq!(attempts.get(), 1);
        assert_eq!(cfg.refresh_token.as_deref(), Some("saved-refresh"));
    }

    #[test]
    fn temporary_refresh_error_preserves_saved_login_for_retry() {
        let mut cfg = Config::test_session(None, "saved-refresh", None);
        let (changed, result) = prepare_account(&mut cfg, 20, |_| {
            Err(RefreshError::Unavailable("offline".into()))
        }, |_| panic!("there is no access token"));
        assert!(!changed);
        assert!(matches!(result, Err(AccountError::Unavailable(error)) if error == "offline"));
        assert_eq!(cfg.refresh_token.as_deref(), Some("saved-refresh"));
    }

    #[test]
    fn rejected_refresh_can_fall_back_to_current_access() {
        let mut cfg = Config::test_session(Some("valid"), "revoked-refresh", Some(60));
        let (changed, result) = prepare_account(&mut cfg, 20, |_| Err(RefreshError::Rejected), |key| {
            assert_eq!(key, "valid");
            Ok(account())
        });
        assert!(!changed && result.is_ok());
        assert_eq!(cfg.token.as_deref(), Some("valid"));
    }
}
