//! `rakkan-registry`: the public registry service (#8) over HTTP: the ledger, the index, terms
//! for crawlers, search and certificate pages. See `registry_api` for the API.
//!
//! ```text
//! rakkan-registry [--dir DIR] [--listen 127.0.0.1:8480]   serve (and stamp the ledger daily)
//! rakkan-registry stamp [--dir DIR]                      stamp now and upgrade pending stamps
//! ```
//!
//! The ledger's root is stamped with OpenTimestamps (#32) at most once a day (RAKKAN_STAMP_HOURS
//! changes that), when it has grown; pending stamps are upgraded every hour until Bitcoin
//! confirms them. RAKKAN_STAMP=off turns stamping off (tests, local trials).
//!
//! A prototype: one process, files on disk, plain HTTP (put it behind a TLS proxy), a simple
//! per-address rate limit. Uploads aren't tied to a subscription yet (#15).

#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use rakkan::registry_api::{MAX_BODY, Service};
use std::collections::HashMap;
use std::io::Read as _;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

/// Requests per minute per address: searches cost more, so fewer.
const PER_MINUTE: f64 = 600.0;
const SEARCHES_PER_MINUTE: f64 = 30.0;

/// A token bucket per address and kind of request.
struct Limits {
    buckets: Mutex<HashMap<(String, bool), (f64, Instant)>>,
}

impl Limits {
    fn allow(&self, addr: &str, search: bool) -> bool {
        let rate = if search { SEARCHES_PER_MINUTE } else { PER_MINUTE };
        let mut b = self.buckets.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if b.len() > 100_000 {
            b.clear(); // a crude cap on memory
        }
        let now = Instant::now();
        let e = b.entry((addr.to_string(), search)).or_insert((rate, now));
        e.0 = (e.0 + now.duration_since(e.1).as_secs_f64() * rate / 60.0).min(rate);
        e.1 = now;
        if e.0 >= 1.0 {
            e.0 -= 1.0;
            true
        } else {
            false
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let get = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let dir = PathBuf::from(get("--dir").unwrap_or_else(|| "rakkan-public-registry".into()));
    let listen = get("--listen").unwrap_or_else(|| "127.0.0.1:8480".into());
    let svc = match Service::open(&dir) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    };
    if args.first().map(String::as_str) == Some("stamp") {
        match svc.stamp_now(rakkan::ots::net::CALENDARS) {
            Ok(Some(n)) => println!("Stamped the ledger at size {n}."),
            Ok(None) => println!("Nothing new to stamp."),
            Err(e) => eprintln!("stamping failed: {e}"),
        }
        match svc.upgrade_stamps(rakkan::ots::net::UPGRADE_FROM) {
            Ok(n) => println!("{n} stamp(s) confirmed in Bitcoin since last time."),
            Err(e) => eprintln!("upgrading failed: {e}"),
        }
        return;
    }
    let server = match tiny_http::Server::http(&listen) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: can't listen on {listen}: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("Rakkan registry on http://{listen} (data in {}), log key {}", dir.display(), svc.log_key());
    let every = std::env::var("RAKKAN_STAMP_HOURS").ok().and_then(|h| h.parse::<f64>().ok()).filter(|h| *h > 0.0).unwrap_or(24.0);
    // RAKKAN_STAMP=off: no stamping (tests, and local trials that shouldn't use the public calendars)
    let stamping = std::env::var("RAKKAN_STAMP").map_or(true, |v| v != "off");
    std::thread::scope(|s| {
        if stamping {
            s.spawn(|| stamper(&svc, every));
        }
        serve(&svc, server);
    });
}

/// Stamp the ledger with OpenTimestamps every `every_hours` (when it grew), and upgrade pending
/// stamps every hour.
fn stamper(svc: &Service, every_hours: f64) {
    let mut last: Option<Instant> = None;
    loop {
        if last.is_none_or(|t| t.elapsed().as_secs_f64() >= every_hours * 3600.0) {
            match svc.stamp_now(rakkan::ots::net::CALENDARS) {
                Ok(Some(n)) => {
                    eprintln!("stamped the ledger at size {n}");
                    last = Some(Instant::now());
                }
                Ok(None) => last = Some(Instant::now()),
                Err(e) => eprintln!("stamping failed (will retry): {e}"),
            }
        }
        if let Err(e) = svc.upgrade_stamps(rakkan::ots::net::UPGRADE_FROM) {
            eprintln!("upgrading stamps failed (will retry): {e}");
        }
        std::thread::sleep(std::time::Duration::from_secs(3600));
    }
}

/// Answer requests until the server stops.
pub fn serve(svc: &Service, server: tiny_http::Server) {
    let limits = Limits { buckets: Mutex::new(HashMap::new()) };
    for mut req in server.incoming_requests() {
        let addr = req.remote_addr().map(|a| a.ip().to_string()).unwrap_or_default();
        let url = req.url().to_string();
        let method = req.method().as_str().to_string();
        let search = url.starts_with("/v1/search") || url.starts_with("/v1/check");
        let resp = if !limits.allow(&addr, search) {
            rakkan::registry_api::Response { status: 429, content_type: "application/json", body: br#"{"error":"too many requests: slow down"}"#.to_vec() }
        } else {
            let mut body = Vec::new();
            let too_big = req.body_length().is_some_and(|n| n > MAX_BODY);
            let read = req.as_reader().take(MAX_BODY as u64 + 1).read_to_end(&mut body);
            if too_big || body.len() > MAX_BODY {
                rakkan::registry_api::Response { status: 413, content_type: "application/json", body: br#"{"error":"request too big"}"#.to_vec() }
            } else if read.is_err() {
                rakkan::registry_api::Response { status: 400, content_type: "application/json", body: br#"{"error":"couldn't read the request"}"#.to_vec() }
            } else {
                // a panic in one request becomes an error for that request, not a dead server
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| svc.handle(&method, &url, &body))).unwrap_or_else(|_| rakkan::registry_api::Response {
                    status: 500,
                    content_type: "application/json",
                    body: br#"{"error":"internal error"}"#.to_vec(),
                })
            }
        };
        let mut r = tiny_http::Response::from_data(resp.body).with_status_code(resp.status);
        if let Ok(h) = tiny_http::Header::from_bytes(&b"Content-Type"[..], resp.content_type.as_bytes()) {
            r.add_header(h);
        }
        let _ = req.respond(r);
    }
}
