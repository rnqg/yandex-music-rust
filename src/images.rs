//! Обложки: загрузка и декодирование в фоне, кэш в UI-потоке с бюджетом по байтам.
//! Последний запрос обслуживается первым — при прокрутке видимые обложки приходят раньше.

use crate::config::log;
use reqwest::blocking::Client;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Бюджет кэша и размер, до которого он ужимается после ухода со страницы.
/// В лёгком режиме вдвое меньше: обложки чаще качаются заново, зато памяти меньше.
const BUDGET: [usize; 2] = [16 << 20, 8 << 20];
const TRIMMED: [usize; 2] = [10 << 20, 4 << 20];
const WORKERS: usize = 4;

/// (адрес, размер, можно отменить при уходе со страницы)
type Queue = Arc<(Mutex<Vec<(String, u32, bool)>>, Condvar)>;
type Waiter = (bool, Box<dyn FnOnce(&Image)>);

struct Entry {
    image: Image,
    bytes: usize,
    tick: u64,
}

#[derive(Default)]
struct Inner {
    cache: HashMap<String, Entry>,
    bytes: usize,
    tick: u64,
    waiting: HashMap<String, Vec<Waiter>>,
}

#[derive(Clone)]
pub struct Images {
    inner: Rc<RefCell<Inner>>,
    queue: Queue,
    lite: Rc<Cell<bool>>,
}

thread_local! {
    static CURRENT: RefCell<Option<Images>> = const { RefCell::new(None) };
}

fn decode(bytes: &[u8], px: u32) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
    let (width,height)=image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format().ok()?.into_dimensions().ok()?;
    if px==0 || width==0 || height==0 || u64::from(width)*u64::from(height)>16_777_216 {return None;}
    let img=image::load_from_memory(bytes).ok()?;
    let img=if width>px || height>px {img.resize(px,px,image::imageops::FilterType::Triangle)}else{img};
    let img=img.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(img.as_raw(), img.width(), img.height()))
}

fn worker(http: Client, queue: Queue) {
    let mut turns=0u8;
    loop {
        let (url, px) = {
            let (lock, cv) = &*queue;
            let mut q = lock.lock().unwrap();
            while q.is_empty() {
                q = cv.wait(q).unwrap();
            }
            turns=turns.wrapping_add(1);
            let (url,px,_)=if turns.is_multiple_of(8){q.remove(0)}else{q.pop().unwrap()};
            (url, px)
        };
        let src = url.rsplit_once('#').map_or(url.as_str(), |(u, _)| u);
        let buf = http
            .get(src)
            .send()
            .and_then(|r| r.error_for_status())
            .map_err(|e| log(format!("обложка {url}: {}", crate::config::chain(&e))))
            .ok()
            .and_then(|r|{
                use std::io::Read;
                const CAP:u64=12<<20;
                if r.content_length().is_some_and(|n|n>CAP){return None;}
                let mut bytes=Vec::new();
                r.take(CAP+1).read_to_end(&mut bytes).ok()?;
                if bytes.len() as u64>CAP{return None;}
                decode(&bytes,px)
            });
        let _ = slint::invoke_from_event_loop(move || {
            CURRENT.with(|c| {
                if let Some(images) = c.borrow().as_ref() {
                    images.done(url, buf);
                }
            })
        });
    }
}

impl Images {
    pub fn new(lite: bool) -> Images {
        let http = Client::builder().timeout(Duration::from_secs(30)).build().expect("http client");
        let queue: Queue = Default::default();
        for i in 0..WORKERS {
            let (http, queue) = (http.clone(), queue.clone());
            std::thread::Builder::new().name(format!("img{i}")).spawn(move || worker(http, queue)).expect("img thread");
        }
        let images = Images { inner: Default::default(), queue, lite: Rc::new(Cell::new(lite)) };
        CURRENT.with(|c| *c.borrow_mut() = Some(images.clone()));
        images
    }

    /// `px` — сторона в физических пикселях. Колбэк вызывается сразу, если картинка уже в кэше.
    pub fn get(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, false, f)
    }

    /// То же, но запрос снимается `cancel_pending`, если до него не дошла очередь.
    pub fn get_cancellable(&self, url: &str, px: u32, f: impl FnOnce(&Image) + 'static) {
        self.request(url, px, true, f)
    }

    fn request(&self, url: &str, px: u32, cancellable: bool, f: impl FnOnce(&Image) + 'static) {
        if url.trim_start_matches("https://").is_empty() {
            return;
        }
        // Один адрес в разных размерах — разные записи: картинка декодируется точно под место.
        let key = format!("{url}#{px}");
        let url = key.as_str();
        let mut inner = self.inner.borrow_mut();
        inner.tick += 1;
        let tick = inner.tick;
        if let Some(e) = inner.cache.get_mut(url) {
            e.tick = tick;
            let image = e.image.clone();
            drop(inner);
            f(&image);
            return;
        }
        let first = !inner.waiting.contains_key(url);
        inner.waiting.entry(url.to_string()).or_default().push((cancellable,Box::new(f)));
        drop(inner);
        let (lock,cv)=&*self.queue;
        if first {
            let mut queue=lock.lock().unwrap();
            if queue.len()>=1024 {
                if let Some(idx)=queue.iter().position(|v|v.2) {
                    let dropped=queue.remove(idx);
                    self.inner.borrow_mut().waiting.remove(&dropped.0);
                } else if cancellable {
                    self.inner.borrow_mut().waiting.remove(url);
                    return;
                }
            }
            queue.push((url.to_string(),px,cancellable));
            cv.notify_one();
        } else if !cancellable {
            if let Some(entry)=lock.lock().unwrap().iter_mut().find(|e|e.0==url){entry.2=false;}
        }
    }

    /// Убрать из очереди отменяемые запросы, которые ещё не начали качать (ушли со страницы).
    pub fn cancel_pending(&self) {
        let (lock, _) = &*self.queue;
        let mut q = lock.lock().unwrap();
        let dropped: Vec<String> = q.iter().filter(|e| e.2).map(|e| e.0.clone()).collect();
        q.retain(|e| !e.2);
        drop(q);
        let mut inner = self.inner.borrow_mut();
        for group in inner.waiting.values_mut(){group.retain(|(cancel,_)| !cancel);}
        for u in dropped {
            inner.waiting.remove(&u);
        }
    }

    pub fn clear(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.cache.clear();
        inner.bytes = 0;
    }

    /// Ушли со страницы: выкинуть самые старые обложки сверх `TRIMMED`.
    pub fn trim(&self) {
        let mut inner = self.inner.borrow_mut();
        Self::evict(&mut inner, TRIMMED[self.lite.get() as usize]);
    }

    /// Сменился режим работы: в лёгком кэш сразу ужимается до его бюджета.
    pub fn set_lite(&self, lite: bool) {
        self.lite.set(lite);
        let mut inner = self.inner.borrow_mut();
        Self::evict(&mut inner, BUDGET[lite as usize]);
    }

    fn evict(inner: &mut Inner, limit: usize) {
        while inner.bytes > limit && inner.cache.len() > 1 {
            let oldest = inner.cache.iter().min_by_key(|(_, e)| e.tick).map(|(k, _)| k.clone()).unwrap();
            let e = inner.cache.remove(&oldest).unwrap();
            inner.bytes -= e.bytes;
        }
    }

    fn done(&self, url: String, buf: Option<SharedPixelBuffer<Rgba8Pixel>>) {
        let mut inner = self.inner.borrow_mut();
        let waiters = inner.waiting.remove(&url).unwrap_or_default();
        let Some(buf) = buf else { return };
        let bytes = buf.as_bytes().len();
        let image = Image::from_rgba8(buf);
        inner.tick += 1;
        let tick = inner.tick;
        inner.bytes += bytes;
        inner.cache.insert(url, Entry { image: image.clone(), bytes, tick });
        Self::evict(&mut inner, BUDGET[self.lite.get() as usize]);
        drop(inner);
        for (_,w) in waiters {
            w(&image);
        }
    }
}

#[test]
fn shared_cover_keeps_persistent_subscribers_in_either_order(){
    for first in [true,false] {
        let a=Images{inner:Default::default(),queue:Default::default(),lite:Default::default()};
        a.request("cover",80,first,|_|{});
        a.request("cover",80,!first,|_|{});
        a.get_cancellable("old",80,|_|{});
        a.cancel_pending();
        assert_eq!(a.queue.0.lock().unwrap().len(),1);
        assert_eq!(a.inner.borrow().waiting["cover#80"].len(),1);
        assert!(!a.inner.borrow().waiting.contains_key("old#80"));
    }
}
