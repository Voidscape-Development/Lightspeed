//! Talks to start.gg's API: one HTTPS client kept alive, one rate limiter
//! every request goes through, retries while start.gg is rate limiting or
//! having server trouble, and typed errors.

use crate::error::{ProviderError, Result};
use lightspeed_core::json::{Object, deep_get};
use parking_lot::Mutex;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    sync::{
        Arc, LazyLock,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

/// start.gg's site API (several queries use fields the official one lacks).
pub const GQL_URL: &str = "https://www.start.gg/api/-/gql";
/// The official API, used to report sets.
pub const OFFICIAL_GQL_URL: &str = "https://api.start.gg/gql/alpha";

const HEADERS: [(&str, &str); 3] = [
    ("client-version", "20"),
    ("Content-Type", "application/json"),
    (
        "User-Agent",
        "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/144.0.0.0 Safari/537.36",
    ),
];

const RETRY_STATUS: [u16; 5] = [429, 500, 502, 503, 504];
/// start.gg answers a query it refuses with these and its "errors".
const GRAPHQL_ERROR_STATUS: [u16; 2] = [400, 422];
const MAX_RETRY_DELAY: f64 = 8.0;

// =====================================================
// Time

pub trait Clock: Send + Sync {
    fn now(&self) -> f64;
    fn sleep(&self, secs: f64);
}

pub struct RealClock(Instant);

impl Clock for RealClock {
    fn now(&self) -> f64 {
        self.0.elapsed().as_secs_f64()
    }
    fn sleep(&self, secs: f64) {
        std::thread::sleep(Duration::from_secs_f64(secs.max(0.0)));
    }
}

/// Time that only passes when slept, recording the sleeps (tests).
#[derive(Default)]
pub struct SleptClock {
    pub slept: Mutex<Vec<f64>>,
    now: Mutex<f64>,
}

impl Clock for SleptClock {
    fn now(&self) -> f64 {
        *self.now.lock()
    }
    fn sleep(&self, secs: f64) {
        self.slept.lock().push(secs);
        *self.now.lock() += secs;
    }
}

// =====================================================
// Rate limiting

thread_local! {
    static BACKGROUND: Cell<bool> = const { Cell::new(false) };
}

/// Runs `f` with this thread's requests counted as background ones
/// (pre-fetching mains): paced, and leaving a reserve for the user's.
pub fn background<T>(f: impl FnOnce() -> T) -> T {
    let before = BACKGROUND.replace(true);
    let result = f();
    BACKGROUND.set(before);
    result
}

/// A token bucket (`rate` requests every `per` seconds, `burst` at once),
/// and a time before which nothing is sent, set on a 429.
pub struct RateLimiter {
    interval: f64,
    burst: f64,
    background_interval: f64,
    reserve: f64,
    clock: Arc<dyn Clock>,
    state: Mutex<(f64, f64, f64)>, // full_at, blocked_until, next_background_at
}

impl RateLimiter {
    /// start.gg allows 80 requests a minute.
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        let now = clock.now();
        RateLimiter {
            interval: 60.0 / 80.0,
            burst: 60.0,
            background_interval: 1.5,
            reserve: 20.0,
            clock,
            state: Mutex::new((now, 0.0, 0.0)),
        }
    }

    /// Waits until a request may be sent, and counts it. Returns the wait.
    pub fn acquire(&self) -> f64 {
        let background = BACKGROUND.get();
        let (now, at) = {
            let mut s = self.state.lock();
            let now = self.clock.now();
            let keep = if background { self.reserve } else { 0.0 };
            let mut at = now.max(s.0 - (self.burst - 1.0 - keep) * self.interval).max(s.1);
            if background {
                at = at.max(s.2);
                s.2 = at + self.background_interval;
            }
            s.0 = s.0.max(at) + self.interval;
            (now, at)
        };
        let wait = at - now;
        if wait > 0.0 {
            self.clock.sleep(wait);
            let more = self.state.lock().1 - at;
            if more > 0.0 {
                self.clock.sleep(more);
            }
        }
        wait.max(0.0)
    }

    /// Nothing is sent for `secs`, by anyone.
    pub fn back_off(&self, secs: f64) {
        let mut s = self.state.lock();
        s.1 = s.1.max(self.clock.now() + secs.max(0.0));
    }
}

/// Shared by every client: start.gg counts the requests of the whole app.
static LIMITER: LazyLock<Arc<RateLimiter>> = LazyLock::new(|| Arc::new(RateLimiter::new(Arc::new(RealClock(Instant::now())))));

// =====================================================
// Transport

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
}

/// A request to send, built with `Request::post(url).json(..)`.
#[derive(Clone, Debug)]
pub struct Request {
    pub method: Method,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub json: Option<Value>,
    pub params: Object,
    pub retries: u32,
    pub timeout: Option<Duration>,
}

impl Request {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Request {
            method,
            url: url.into(),
            headers: vec![],
            json: None,
            params: Object::new(),
            retries: 5,
            timeout: None,
        }
    }
    pub fn get(url: impl Into<String>) -> Self {
        Self::new(Method::Get, url)
    }
    pub fn post(url: impl Into<String>) -> Self {
        Self::new(Method::Post, url)
    }
    pub fn json(mut self, body: Value) -> Self {
        self.json = Some(body);
        self
    }
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }
    pub fn param(mut self, name: &str, value: impl Into<Value>) -> Self {
        self.params.insert(name.into(), value.into());
        self
    }
    pub fn retries(mut self, retries: u32) -> Self {
        self.retries = retries;
        self
    }
    pub fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }
    fn name(&self) -> String {
        self.json
            .as_ref()
            .and_then(|j| j.get("operationName"))
            .and_then(Value::as_str)
            .unwrap_or(&self.url)
            .to_owned()
    }
}

pub struct Response {
    pub status: u16,
    pub retry_after: Option<String>,
    pub text: String,
}

pub enum TransportError {
    /// Already waited a while: not retried.
    Timeout(String),
    /// Dropped or refused: usually transient, retried.
    Connection(String),
    Other(String),
}

pub trait Transport: Send + Sync {
    fn send(&self, request: &Request, timeout: Duration) -> std::result::Result<Response, TransportError>;
}

pub struct HttpTransport(reqwest::blocking::Client);

impl HttpTransport {
    pub fn new() -> Self {
        HttpTransport(
            reqwest::blocking::Client::builder()
                .pool_max_idle_per_host(16)
                .build()
                .expect("HTTP client"),
        )
    }
}

impl Default for HttpTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for HttpTransport {
    fn send(&self, r: &Request, timeout: Duration) -> std::result::Result<Response, TransportError> {
        let mut builder = match r.method {
            Method::Get => self.0.get(&r.url),
            Method::Post => self.0.post(&r.url),
        }
        .timeout(timeout)
        .query(
            &r.params
                .iter()
                .map(|(k, v)| (k, v.as_str().map(String::from).unwrap_or(v.to_string())))
                .collect::<Vec<_>>(),
        );
        for (k, v) in &r.headers {
            builder = builder.header(k, v);
        }
        if let Some(body) = &r.json {
            builder = builder.body(body.to_string());
        }
        let error = |e: reqwest::Error| match () {
            _ if e.is_timeout() => TransportError::Timeout(e.to_string()),
            _ if e.is_connect() || e.is_request() => TransportError::Connection(e.to_string()),
            _ => TransportError::Other(e.to_string()),
        };
        let response = builder.send().map_err(error)?;
        let status = response.status().as_u16();
        let retry_after = response
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .map(String::from);
        Ok(Response {
            status,
            retry_after,
            text: response.text().map_err(error)?,
        })
    }
}

static TRANSPORT: LazyLock<Arc<HttpTransport>> = LazyLock::new(|| Arc::new(HttpTransport::new()));

// =====================================================
// Client

#[derive(Clone)]
pub struct Client {
    pub timeout: Duration,
    transport: Arc<dyn Transport>,
    clock: Arc<dyn Clock>,
    limiter: Arc<RateLimiter>,
}

impl Default for Client {
    fn default() -> Self {
        Client {
            timeout: Duration::from_secs(20),
            transport: TRANSPORT.clone(),
            clock: Arc::new(RealClock(Instant::now())),
            limiter: LIMITER.clone(),
        }
    }
}

impl Client {
    /// A client with its own transport, and its own budget on `clock` (tests).
    pub fn with(transport: Arc<dyn Transport>, clock: Arc<dyn Clock>) -> Self {
        let limiter = Arc::new(RateLimiter::new(clock.clone()));
        Client {
            timeout: Duration::from_secs(20),
            transport,
            clock,
            limiter,
        }
    }

    /// Sends a request and returns its JSON object. Waits for the rate
    /// limiter, and retries (with backoff) rate limits and server errors.
    /// A query start.gg refused comes back with its "errors", like any answer.
    pub fn query(&self, request: Request) -> Result<Object> {
        let name = request.name();
        let mut request = request;
        request.headers.extend(HEADERS.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let timeout = request.timeout.unwrap_or(self.timeout);

        let mut response = None;
        for attempt in 0..=request.retries {
            let last = attempt == request.retries;
            let backoff = (0.5 * 2f64.powi(attempt as i32)).min(MAX_RETRY_DELAY);
            self.limiter.acquire();
            let r = match self.transport.send(&request, timeout) {
                Ok(r) => r,
                Err(TransportError::Connection(e)) if !last => {
                    log::warn!("start.gg {name}: {e}, retrying");
                    self.clock.sleep(backoff);
                    continue;
                }
                Err(TransportError::Timeout(e) | TransportError::Connection(e) | TransportError::Other(e)) => {
                    return Err(ProviderError::transient(format!("start.gg {name}: {e}")));
                }
            };
            if r.status == 200 || !RETRY_STATUS.contains(&r.status) || last {
                response = Some(r);
                break;
            }
            let delay = retry_after(&r).unwrap_or(backoff);
            log::warn!("start.gg {name} returned {}, retrying in {delay}s", r.status);
            if r.status == 429 {
                self.limiter.back_off(delay); // everyone waits, this one at its next acquire
            } else {
                self.clock.sleep(delay);
            }
        }
        let r = response.expect("a response");
        let status = r.status;
        if status == 429 {
            self.limiter.back_off(retry_after(&r).unwrap_or(MAX_RETRY_DELAY));
        }
        let body = match serde_json::from_str::<Value>(&r.text) {
            Ok(Value::Object(body)) => body,
            Ok(_) | Err(_) if status != 200 => {
                return Err(ProviderError::from_status(
                    status,
                    format!("start.gg {name} returned {status}"),
                    None,
                    retry_after(&r),
                ));
            }
            _ => return Err(ProviderError::transient(format!("start.gg {name} didn't return a JSON object"))),
        };
        let has_errors = body.get("errors").is_some_and(|e| !e.is_null() && e != &json!([]));
        if status != 200 && !(GRAPHQL_ERROR_STATUS.contains(&status) && has_errors) {
            let message = body
                .get("message")
                .or(body.get("errors"))
                .map(|m| m.as_str().map(String::from).unwrap_or(m.to_string()))
                .unwrap_or_default();
            let text = format!("start.gg {name} returned {status} {message}").trim().to_owned();
            return Err(ProviderError::from_status(status, text, Some(Value::Object(body)), retry_after(&r)));
        }
        if has_errors {
            log::warn!("start.gg {name} returned errors: {}", body["errors"]);
        }
        Ok(body)
    }

    /// `query()` for callers that don't tell a failure from an empty answer:
    /// the answer if it was a JSON object (whatever its status), else {}.
    pub fn request(&self, request: Request) -> Object {
        self.query(request).unwrap_or_else(|e| {
            log::error!("{e}");
            e.response.and_then(|r| r.as_object().cloned()).unwrap_or_default()
        })
    }

    /// Posts one of the queries (see `queries::get`) to the site API.
    pub fn gql(&self, operation: &str, query: &str, variables: Value) -> Result<Object> {
        self.query(Request::post(GQL_URL).json(json!({"operationName": operation, "variables": variables, "query": query})))
    }
}

/// start.gg's Retry-After, up to twice the longest backoff.
fn retry_after(r: &Response) -> Option<f64> {
    r.retry_after
        .as_deref()?
        .trim()
        .parse::<f64>()
        .ok()
        .map(|s| s.min(MAX_RETRY_DELAY * 2.0))
}

/// `[fetch(1), fetch(2)...]`: page 1 tells how many pages there are (at the
/// dotted `total_path`), the rest are fetched 4 at a time, kept in order.
pub fn fetch_all_pages<F>(fetch: F, total_path: &str, cancelled: impl Fn() -> bool) -> Result<Vec<Object>>
where
    F: Fn(u64) -> Result<Object> + Sync,
{
    let first = fetch(1)?;
    let total = deep_get(&first, total_path).and_then(Value::as_u64).unwrap_or(1).max(1);
    if total == 1 || cancelled() {
        return Ok(vec![first]);
    }
    let rest: Vec<u64> = (2..=total).collect();
    let mut pages = vec![first];
    pages.extend(par_map(&rest, 4, |p| fetch(*p)).into_iter().collect::<Result<Vec<_>>>()?);
    Ok(pages)
}

/// `items.map(f)` on `workers` threads, results in the items' order.
pub fn par_map<T: Sync, R: Send>(items: &[T], workers: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Vec<Mutex<Option<R>>> = items.iter().map(|_| Mutex::new(None)).collect();
    std::thread::scope(|s| {
        for _ in 0..workers.min(items.len()) {
            s.spawn(|| {
                while let Some(i) = Some(next.fetch_add(1, Ordering::Relaxed)).filter(|i| *i < items.len()) {
                    *results[i].lock() = Some(f(&items[i]));
                }
            });
        }
    });
    results.into_iter().map(|r| r.into_inner().expect("done")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    type Answer = std::result::Result<(u16, Option<&'static str>, String), TransportError>;

    /// Answers each request with the next answer, recording them.
    #[derive(Default)]
    struct Fake {
        answers: Mutex<Vec<Answer>>,
        requests: Mutex<Vec<(Method, Duration)>>,
    }

    impl Transport for Fake {
        fn send(&self, r: &Request, timeout: Duration) -> std::result::Result<Response, TransportError> {
            self.requests.lock().push((r.method, timeout));
            assert!(r.headers.iter().any(|(k, v)| k == "client-version" && v == "20"));
            let (status, retry_after, text) = self.answers.lock().remove(0)?;
            Ok(Response {
                status,
                retry_after: retry_after.map(String::from),
                text,
            })
        }
    }

    fn ok(status: u16) -> Answer {
        Ok((status, None, json!({"data": {"status": status}}).to_string()))
    }

    fn client(answers: Vec<Answer>) -> (Client, Arc<Fake>, Arc<SleptClock>) {
        let fake = Arc::new(Fake {
            answers: Mutex::new(answers),
            ..Default::default()
        });
        let clock = Arc::new(SleptClock::default());
        (Client::with(fake.clone(), clock.clone()), fake, clock)
    }

    fn post() -> Request {
        Request::post(GQL_URL).json(json!({"operationName": "Q", "variables": {}, "query": "{ a }"}))
    }

    #[test]
    fn answers() {
        let (c, fake, clock) = client(vec![ok(200)]);
        assert_eq!(c.request(post())["data"]["status"], 200);
        assert_eq!(fake.requests.lock()[0], (Method::Post, Duration::from_secs(20)));
        assert!(clock.slept.lock().is_empty());
        let (c, fake, _) = client(vec![ok(200)]);
        c.request(Request::get("https://x").param("p", 1).timeout(Duration::from_secs(3)));
        assert_eq!(fake.requests.lock()[0], (Method::Get, Duration::from_secs(3)));
    }

    #[test]
    fn retries() {
        let (c, fake, clock) = client(vec![ok(429), ok(503), ok(200)]);
        assert_eq!(c.request(post())["data"]["status"], 200);
        assert_eq!(fake.requests.lock().len(), 3);
        assert_eq!(*clock.slept.lock(), [0.5, 1.0]);

        let ra = |s| Ok((429, Some(s), "{}".to_owned()));
        let (c, _, clock) = client(vec![ra("3"), ra("60"), ra("soon"), ok(200)]);
        c.request(post());
        assert_eq!(*clock.slept.lock(), [3.0, 16.0, 2.0]);

        let (c, _, clock) = client((0..6).map(|_| ok(500)).collect());
        c.request(post());
        assert_eq!(*clock.slept.lock(), [0.5, 1.0, 2.0, 4.0, 8.0]);
    }

    #[test]
    fn no_retries() {
        let (c, fake, clock) = client(vec![Ok((400, None, r#"{"errors": ["bad"]}"#.into()))]);
        assert_eq!(Value::Object(c.request(post())), json!({"errors": ["bad"]}));
        assert_eq!(fake.requests.lock().len(), 1);
        assert!(clock.slept.lock().is_empty());

        let (c, _, _) = client(vec![ok(502), Ok((502, None, r#"{"data": "last"}"#.into()))]);
        assert_eq!(c.request(post().retries(1))["data"], "last");

        let (c, _, _) = client(vec![Ok((404, None, "{}".into()))]);
        assert_eq!(c.query(post()).unwrap_err().kind, crate::ErrorKind::NotFound);
        let (c, _, _) = client(vec![Ok((401, None, "nope".into()))]);
        assert_eq!(c.query(post()).unwrap_err().kind, crate::ErrorKind::Auth);
    }

    #[test]
    fn connections() {
        let (c, fake, clock) = client(vec![Err(TransportError::Connection("reset".into())), ok(200)]);
        assert_eq!(c.request(post())["data"]["status"], 200);
        assert_eq!((fake.requests.lock().len(), clock.slept.lock().clone()), (2, vec![0.5]));

        let (c, fake, _) = client(vec![Err(TransportError::Timeout("slow".into())), ok(200)]);
        assert!(c.request(post()).is_empty());
        assert_eq!(fake.requests.lock().len(), 1);

        let (c, fake, _) = client((0..3).map(|_| Err(TransportError::Connection("reset".into()))).collect());
        assert!(c.request(post().retries(2)).is_empty());
        assert_eq!(fake.requests.lock().len(), 3);

        let (c, _, _) = client(vec![Ok((200, None, "<html>".into()))]);
        assert!(c.request(post()).is_empty());
    }

    #[test]
    fn paging() {
        let asked = Mutex::new(vec![]);
        let page = |n: u64| {
            asked.lock().push(n);
            Ok(json!({"data": {"page": n, "info": {"total": 4}}}).as_object().unwrap().clone())
        };
        let pages = fetch_all_pages(page, "data.info.total", || false).unwrap();
        assert_eq!(
            pages.iter().map(|p| p["data"]["page"].as_u64().unwrap()).collect::<Vec<_>>(),
            [1, 2, 3, 4]
        );
        asked.lock().clear();
        assert_eq!(fetch_all_pages(page, "data.info.total", || true).unwrap().len(), 1);
        assert_eq!(*asked.lock(), [1]);
    }

    #[test]
    fn limiter_paces_and_backs_off() {
        let clock = Arc::new(SleptClock::default());
        let limiter = RateLimiter::new(clock.clone());
        for _ in 0..60 {
            assert_eq!(limiter.acquire(), 0.0);
        }
        assert!((limiter.acquire() - 0.75).abs() < 1e-9);
        limiter.back_off(10.0);
        assert!(limiter.acquire() > 9.0);
        // Background requests leave a reserve and are spaced out
        let clock = Arc::new(SleptClock::default());
        let limiter = RateLimiter::new(clock);
        background(|| {
            assert_eq!(limiter.acquire(), 0.0);
            assert_eq!(limiter.acquire(), 1.5);
        });
    }
}
