//! punctum-ui: the review cockpit for Punctum.
//!
//! One keystroke per screen of pictures. The page is a Svelte build served
//! from `web/dist`; this server stands between it and two daemons, because
//! neither pand nor punctumd lets a page from another address call it:
//!
//!   punctumd  slates to judge (`/queue`) and where each choice is recorded
//!             (`/trials`), always into the judge's store
//!   pand      the pictures themselves, the list of stores and their sets
//!
//! When punctumd is down, or has no `/queue` yet, the server makes REHEARSAL
//! slates: pictures drawn at random from pand. The page shows those like any
//! other slate but records nothing, because a choice on a slate punctumd did
//! not choose would enter its ledger with a sampling it cannot know.
//!
//! A picture that should not be judged at all is REJECTED (`/reject`):
//! punctumd marks it rejected in Pan, drops it from the pool, records no
//! trial, and hands back a clean slate to show instead. A reject on a
//! rehearsal slate is written to pand directly (`/pan-reject`), since the
//! picture is just as bad whoever chose the slate.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use rand::Rng;
use rand::seq::SliceRandom;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Mutex;

const ROOT: &str = "https://repolex.ai/";
const PAN: &str = "https://repolex.ai/ontology/pan/";
/// A store's picture list is asked of pand at most this often. Long on
/// purpose: pand takes about 40 s to list a 139k-picture store (measured
/// 2026-11-24 on s3lk13), and rehearsal only needs a fair random draw, not
/// the newest pictures.
const LIST_FOR: Duration = Duration::from_secs(6 * 3600);

#[derive(Parser)]
#[command(version, about)]
struct Args {
    #[arg(long, default_value_t = 8883)]
    port: u16,
    #[arg(long, default_value = "http://127.0.0.1:7406")]
    punctumd: String,
    #[arg(long, default_value = "http://127.0.0.1:7401")]
    pand: String,
    /// Whose taste is being mapped: the punctumd store every trial goes to.
    #[arg(long, default_value = "7r1pl3f0rc3/goodlux")]
    judge: String,
    /// The built page. Read off disk on every request, so a rebuild shows on reload.
    #[arg(long, default_value = "web/dist")]
    dist: PathBuf,
    #[arg(long)]
    no_open: bool,
}

type Cached = (Instant, Arc<Vec<String>>);

struct App {
    http: reqwest::Client,
    punctumd: String,
    pand: String,
    judge: String,
    dist: PathBuf,
    /// Picture ids per store ("org/store"), and per set IRI, for rehearsal.
    lists: Mutex<HashMap<String, Cached>>,
    /// Media ids rejected through this server since it started. The cached
    /// lists above can be hours old, so rehearsal checks this as well.
    rejected: Mutex<HashSet<String>>,
}

type S = State<Arc<App>>;

#[tokio::main]
async fn main() {
    let a = Args::parse();
    let app = Arc::new(App {
        http: reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(60))
            .build()
            .expect("http client"),
        punctumd: a.punctumd.trim_end_matches('/').into(),
        pand: a.pand.trim_end_matches('/').into(),
        judge: a.judge.clone(),
        dist: a.dist.clone(),
        lists: Mutex::new(HashMap::new()),
        rejected: Mutex::new(HashSet::new()),
    });
    let router = Router::new()
        .route("/api/health", get(health))
        .route("/api/stores", get(stores))
        .route("/api/sets", get(sets))
        .route("/api/queue", get(queue))
        .route("/api/trials", post(trials))
        .route("/api/reject", post(reject))
        .route("/api/pan-reject", post(pan_reject))
        .route("/media/{id}", get(media))
        .route("/media/{id}/thumbnail", get(thumb))
        .fallback(get(page))
        .with_state(app);
    let addr = format!("127.0.0.1:{}", a.port);
    let listener = tokio::net::TcpListener::bind(&addr).await.unwrap_or_else(|e| {
        eprintln!("punctum-ui: cannot listen on {addr}: {e}");
        std::process::exit(1)
    });
    println!("punctum-ui listening on http://{addr}");
    println!("punctumd {}  ·  pand {}  ·  judge {}", a.punctumd, a.pand, a.judge);
    if !a.no_open {
        let _ = open::that(format!("http://{addr}"));
    }
    axum::serve(listener, router).await.expect("serve");
}

fn gateway(msg: impl ToString) -> Response {
    (StatusCode::BAD_GATEWAY, Json(json!({ "error": msg.to_string() }))).into_response()
}

fn bad(msg: impl ToString) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": msg.to_string() }))).into_response()
}

/// Both halves of "org/store" must be plain names: they go into URLs and SPARQL.
fn valid_store(s: &str) -> bool {
    let ok = |p: &str| !p.is_empty() && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.');
    s.split_once('/').is_some_and(|(o, n)| ok(o) && ok(n))
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

async fn get_json(app: &App, url: &str) -> Result<(u16, Value), String> {
    let r = app.http.get(url).send().await.map_err(|e| e.to_string())?;
    let code = r.status().as_u16();
    let v = r.json::<Value>().await.unwrap_or(Value::Null);
    Ok((code, v))
}

// ---- health -------------------------------------------------------------

async fn health(State(app): S) -> Response {
    let pu = format!("{}/punctum/health", app.punctumd);
    let pa = format!("{}/pan/health", app.pand);
    let qu = format!("{}/punctum/{}/queue?format=solo&limit=1", app.punctumd, app.judge);
    let (p, a, q) = tokio::join!(get_json(&app, &pu), get_json(&app, &pa), get_json(&app, &qu));
    let up = |r: &Result<(u16, Value), String>| matches!(r, Ok((c, _)) if *c < 300);
    let version = |r: &Result<(u16, Value), String>| r.as_ref().ok().and_then(|(_, v)| v.get("version").cloned());
    Json(json!({
        "judge": app.judge,
        "punctum": { "up": up(&p), "version": version(&p), "queue": up(&q),
                     "error": p.as_ref().err() },
        "pan": { "up": up(&a), "version": version(&a), "error": a.as_ref().err() },
    }))
    .into_response()
}

// ---- stores and sets (pand) ----------------------------------------------

async fn stores(State(app): S) -> Response {
    match get_json(&app, &format!("{}/pan/stores", app.pand)).await {
        Ok((200, Value::Array(rows))) => {
            let out: Vec<Value> = rows
                .iter()
                .filter_map(|r| {
                    let (o, s) = (r.get("org")?.as_str()?, r.get("store")?.as_str()?);
                    let id = format!("{o}/{s}");
                    valid_store(&id).then(|| json!({ "id": id, "org": o, "store": s }))
                })
                .collect();
            Json(out).into_response()
        }
        Ok((c, v)) => gateway(format!("pand /pan/stores answered {c}: {v}")),
        Err(e) => gateway(format!("pand is not answering: {e}")),
    }
}

async fn select(app: &App, store: &str, query: &str) -> Result<Vec<Value>, String> {
    let r = app
        .http
        .post(format!("{}/pan/{store}/sparql", app.pand))
        .header(header::CONTENT_TYPE, "application/sparql-query")
        .header(header::ACCEPT, "application/sparql-results+json")
        .body(query.to_string())
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !r.status().is_success() {
        return Err(format!("pand sparql answered {}", r.status()));
    }
    let v: Value = r.json().await.map_err(|e| e.to_string())?;
    Ok(v["results"]["bindings"].as_array().cloned().unwrap_or_default())
}

#[derive(Deserialize)]
struct StoreQ {
    store: String,
}

/// The sets in one store with how many pictures each holds, biggest first.
async fn sets(State(app): S, Query(q): Query<StoreQ>) -> Response {
    if !valid_store(&q.store) {
        return bad("store must be org/store");
    }
    let prefix = format!("{ROOT}{}/pan/ImageSet/", q.store);
    let query = format!(
        "PREFIX pan: <{PAN}> SELECT ?s (COUNT(?m) AS ?n) WHERE {{ ?m pan:relatedToId ?s . \
         FILTER(STRSTARTS(STR(?s), \"{prefix}\")) }} GROUP BY ?s ORDER BY DESC(?n)"
    );
    match select(&app, &q.store, &query).await {
        Ok(rows) => {
            let out: Vec<Value> = rows
                .iter()
                .filter_map(|b| {
                    let s = b["s"]["value"].as_str()?;
                    let n: u64 = b["n"]["value"].as_str()?.parse().ok()?;
                    Some(json!({ "id": s, "name": s.strip_prefix(&prefix).unwrap_or(s), "count": n }))
                })
                .collect();
            Json(out).into_response()
        }
        Err(e) => gateway(e),
    }
}

// ---- queue ----------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueQ {
    format: String,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    pan_store: Option<String>,
    #[serde(default)]
    set_id: Option<String>,
    /// Comma-separated media ids punctumd should leave out: pictures the page
    /// already holds, has just shown, or has rejected.
    #[serde(default)]
    exclude_ids: Option<String>,
}

fn per_slate(format: &str) -> Option<usize> {
    match format {
        "solo" => Some(1),
        "duel" => Some(2),
        "trio" => Some(3),
        "quad" => Some(4),
        _ => None,
    }
}

/// The media id inside a Pan image address: `.../pan/Image/<id>`.
fn media_id(iri: &str) -> Option<&str> {
    let t = iri.trim_start_matches('<').trim_end_matches('>');
    // Full (`https://.../pan/Image/x`) or short (`pan/Image/x`), as pand lists them.
    let at = t.rfind("pan/Image/")?;
    if at > 0 && !t[..at].ends_with('/') {
        return None;
    }
    let id = &t[at + "pan/Image/".len()..];
    valid_id(id).then_some(id)
}

async fn queue(State(app): S, Query(q): Query<QueueQ>) -> Response {
    let Some(k) = per_slate(&q.format) else {
        return bad("format must be solo, duel, trio or quad");
    };
    let limit = q.limit.unwrap_or(20).clamp(1, 50);
    if let Some(s) = &q.pan_store {
        if !valid_store(s) {
            return bad("panStore must be org/store");
        }
    }
    // punctumd first: its slates are the real ones.
    let mut url = format!("{}/punctum/{}/queue?format={}&limit={limit}", app.punctumd, app.judge, q.format);
    if let Some(s) = &q.pan_store {
        url.push_str(&format!("&panStore={s}"));
    }
    if let Some(s) = &q.set_id {
        url.push_str("&setId=");
        url.push_str(&s.replace('%', "%25").replace('&', "%26").replace('#', "%23").replace('?', "%3F"));
    }
    if let Some(ex) = &q.exclude_ids {
        let ids: Vec<&str> = ex.split(',').filter(|id| valid_id(id)).collect();
        if !ids.is_empty() {
            url.push_str("&excludeIds=");
            url.push_str(&ids.join(","));
        }
    }
    let why = match get_json(&app, &url).await {
        Ok((200, v)) => {
            let rows = v.get("slates").cloned().unwrap_or(v);
            let slates = normalise(&rows, k);
            if !slates.is_empty() {
                return Json(json!({ "source": "punctum", "slates": slates })).into_response();
            }
            "punctumd's /queue returned no usable slates".to_string()
        }
        Ok((c, _)) => format!("punctumd's /queue answered {c}"),
        Err(e) => format!("punctumd is not answering: {e}"),
    };
    match rehearsal(&app, k, limit, q.pan_store.as_deref(), q.set_id.as_deref()).await {
        Ok(slates) => Json(json!({ "source": "rehearsal", "why": why, "slates": slates })).into_response(),
        Err(e) => gateway(format!("{why}; and no rehearsal slates either: {e}")),
    }
}

/// punctumd's slates, cut down to what the page needs. A slate whose
/// candidates do not match the format, or whose image address has no media
/// id in it, is dropped rather than half-shown.
fn normalise(rows: &Value, k: usize) -> Vec<Value> {
    let Some(rows) = rows.as_array() else { return vec![] };
    rows.iter()
        .filter_map(|s| {
            let cands = s.get("candidates")?.as_array()?;
            if cands.len() != k {
                return None;
            }
            let mut out = Vec::new();
            for (i, c) in cands.iter().enumerate() {
                let image = c.get("imageId")?.as_str()?;
                out.push(json!({
                    "imageId": image.trim_start_matches('<').trim_end_matches('>'),
                    "mediaId": media_id(image)?,
                    "slotIndex": c.get("slotIndex").and_then(Value::as_u64).unwrap_or(i as u64),
                    "priorScore": c.get("priorScore").cloned().unwrap_or(Value::Null),
                }));
            }
            out.sort_by_key(|c| c["slotIndex"].as_u64());
            Some(json!({
                "samplingStrategy": s.get("samplingStrategy").cloned().unwrap_or(Value::Null),
                "stimulusId": s.get("stimulusId").cloned().unwrap_or(Value::Null),
                "candidates": out,
            }))
        })
        .collect()
}

/// Every picture id in one store, from pand's change feed read from the start.
async fn store_list(app: &App, store: &str) -> Result<Arc<Vec<String>>, String> {
    if let Some((at, l)) = app.lists.lock().await.get(store) {
        if at.elapsed() < LIST_FOR {
            return Ok(l.clone());
        }
    }
    let (code, v) = get_json(app, &format!("{}/pan/{store}/images", app.pand)).await?;
    if code != 200 {
        return Err(format!("pand /pan/{store}/images answered {code}"));
    }
    let ids: Vec<String> = v["images"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter(|r| !r["is_rejected"].as_bool().unwrap_or(false))
                .filter_map(|r| media_id(r["id"].as_str()?).map(String::from))
                .collect()
        })
        .unwrap_or_default();
    let l = Arc::new(ids);
    app.lists.lock().await.insert(store.to_string(), (Instant::now(), l.clone()));
    Ok(l)
}

async fn set_list(app: &App, store: &str, set: &str) -> Result<Arc<Vec<String>>, String> {
    let key = format!("set {set}");
    if let Some((at, l)) = app.lists.lock().await.get(&key) {
        if at.elapsed() < LIST_FOR {
            return Ok(l.clone());
        }
    }
    if !set.starts_with(&format!("{ROOT}{store}/pan/ImageSet/")) || set.contains(['>', '"', ' ', '\n']) {
        return Err("setId must be an image set address in the chosen store".into());
    }
    // Rejected pictures are never drawn, the same as punctumd's own queue.
    let q = format!(
        "PREFIX pan: <{PAN}> SELECT ?m WHERE {{ ?m pan:relatedToId <{set}> . \
         FILTER NOT EXISTS {{ ?m pan:isRejected true }} }}"
    );
    let rows = select(app, store, &q).await?;
    let ids: Vec<String> = rows.iter().filter_map(|b| media_id(b["m"]["value"].as_str()?).map(String::from)).collect();
    let l = Arc::new(ids);
    app.lists.lock().await.insert(key, (Instant::now(), l.clone()));
    Ok(l)
}

/// Random slates from pand. With no store chosen, a store is drawn in
/// proportion to its size for each picture, so every picture in the squad
/// is equally likely; the k pictures on one slate are always different.
async fn rehearsal(app: &App, k: usize, limit: usize, store: Option<&str>, set: Option<&str>) -> Result<Vec<Value>, String> {
    let pools: Vec<(String, Arc<Vec<String>>)> = match (store, set) {
        (Some(s), Some(set)) => vec![(s.to_string(), set_list(app, s, set).await?)],
        (Some(s), None) => vec![(s.to_string(), store_list(app, s).await?)],
        (None, _) => {
            let (code, v) = get_json(app, &format!("{}/pan/stores", app.pand)).await?;
            if code != 200 {
                return Err(format!("pand /pan/stores answered {code}"));
            }
            // All at once: the slowest store sets the wait, not the sum of them.
            let ids: Vec<String> = v
                .as_array()
                .cloned()
                .unwrap_or_default()
                .iter()
                .filter_map(|r| Some(format!("{}/{}", r["org"].as_str()?, r["store"].as_str()?)))
                .filter(|id| valid_store(id))
                .collect();
            let lists = futures_util::future::join_all(ids.iter().map(|id| store_list(app, id))).await;
            ids.into_iter().zip(lists).filter_map(|(id, l)| Some((id, l.ok()?))).collect()
        }
    };
    let gone = app.rejected.lock().await.clone();
    let pools: Vec<(String, Arc<Vec<String>>)> = if gone.is_empty() {
        pools
    } else {
        pools.into_iter().map(|(s, l)| (s, Arc::new(l.iter().filter(|id| !gone.contains(*id)).cloned().collect()))).collect()
    };
    let total: usize = pools.iter().map(|(_, l)| l.len()).sum();
    if total < k {
        return Err(format!("only {total} pictures to draw from"));
    }
    let mut rng = rand::thread_rng();
    let mut slates = Vec::new();
    for _ in 0..limit {
        let mut picked: Vec<(String, String)> = Vec::new();
        let mut tries = 0;
        while picked.len() < k && tries < 100 {
            tries += 1;
            let mut n = rng.gen_range(0..total);
            let (store, list) = pools.iter().find(|(_, l)| if n < l.len() { true } else { n -= l.len(); false }).unwrap();
            let id = list[n].clone();
            if !picked.iter().any(|(_, x)| *x == id) {
                picked.push((store.clone(), id));
            }
        }
        picked.shuffle(&mut rng);
        let cands: Vec<Value> = picked
            .iter()
            .enumerate()
            .map(|(i, (s, id))| json!({ "imageId": format!("{ROOT}{s}/pan/Image/{id}"), "mediaId": id, "slotIndex": i, "priorScore": null }))
            .collect();
        slates.push(json!({ "samplingStrategy": null, "stimulusId": null, "candidates": cands }));
    }
    Ok(slates)
}

// ---- trials ---------------------------------------------------------------

/// The page's choice, passed to punctumd unchanged, into the judge's store.
async fn trials(State(app): S, Json(body): Json<Value>) -> Response {
    let url = format!("{}/punctum/{}/trials", app.punctumd, app.judge);
    match app.http.post(&url).json(&body).send().await {
        Ok(r) => {
            let code = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
            let v = r.json::<Value>().await.unwrap_or(Value::Null);
            (code, Json(v)).into_response()
        }
        Err(e) => gateway(format!("punctumd is not answering: {e}")),
    }
}

// ---- rejects --------------------------------------------------------------

/// A picture that should never have been on screen (broken, blank, not a
/// picture at all). punctumd marks it rejected in its own Pan store, takes it
/// out of every future slate, and records no trial for the slate it was on.
/// When the format is given, punctumd answers with a clean slate to show in
/// its place; that slate is cut down here the same way `/queue` slates are.
async fn reject(State(app): S, Json(body): Json<Value>) -> Response {
    let Some(image) = body.get("imageId").and_then(Value::as_str) else {
        return bad("imageId is required");
    };
    if media_id(image).is_none() {
        return bad("imageId must be a Pan image address");
    }
    let k = body.get("format").and_then(Value::as_str).and_then(per_slate);
    let url = format!("{}/punctum/{}/reject", app.punctumd, app.judge);
    let r = match app.http.post(&url).json(&body).send().await {
        Ok(r) => r,
        Err(e) => return gateway(format!("punctumd is not answering: {e}")),
    };
    let code = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let mut v = r.json::<Value>().await.unwrap_or(Value::Null);
    if code.is_success() {
        let slate = match (k, v.get("replacementSlate")) {
            (Some(k), Some(s)) if !s.is_null() => normalise(&json!([s]), k).pop().unwrap_or(Value::Null),
            _ => Value::Null,
        };
        if let Some(o) = v.as_object_mut() {
            o.insert("replacementSlate".into(), slate);
        }
    }
    (code, Json(v)).into_response()
}

/// A reject made on a rehearsal slate. punctumd did not choose that slate
/// and may not be running, but the picture is still bad, so it is marked
/// rejected in Pan directly: `pan:isRejected true`, the same fact punctumd
/// writes (goodlux, 2026-11-27: a rejected picture is always left out).
async fn pan_reject(State(app): S, Json(body): Json<Value>) -> Response {
    let Some(image) = body.get("imageId").and_then(Value::as_str) else {
        return bad("imageId is required");
    };
    let Some(id) = media_id(image).map(String::from) else {
        return bad("imageId must be a Pan image address");
    };
    let at = image.trim_start_matches('<').trim_end_matches('>');
    let enc: String = at.bytes().map(|b| if b.is_ascii_alphanumeric() || b"-._~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect();
    let url = format!("{}/pan/media/{enc}/set", app.pand);
    let r = match app.http.post(&url).json(&json!({ "isRejected": true })).send().await {
        Ok(r) => r,
        Err(e) => return gateway(format!("pand is not answering: {e}")),
    };
    let code = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    if code.is_success() {
        app.rejected.lock().await.insert(id);
        return Json(json!({ "rejectedInPan": true })).into_response();
    }
    let v = r.json::<Value>().await.unwrap_or(Value::Null);
    (code, Json(v)).into_response()
}

// ---- pictures (pand) ------------------------------------------------------

async fn media(State(app): S, Path(id): Path<String>) -> Response {
    picture(&app, &id, "").await
}

async fn thumb(State(app): S, Path(id): Path<String>) -> Response {
    picture(&app, &id, "/thumbnail").await
}

/// A picture never changes under its id, so the browser may keep it a year.
async fn picture(app: &App, id: &str, tail: &str) -> Response {
    if !valid_id(id) {
        return bad("not a media id");
    }
    let r = match app.http.get(format!("{}/pan/media/{id}{tail}", app.pand)).send().await {
        Ok(r) => r,
        Err(e) => return gateway(format!("pand is not answering: {e}")),
    };
    if !r.status().is_success() {
        return (StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY), "").into_response();
    }
    let ct = r.headers().get(header::CONTENT_TYPE).cloned();
    let mut out = Response::builder().header(header::CACHE_CONTROL, "private, max-age=31536000, immutable");
    if let Some(ct) = ct {
        out = out.header(header::CONTENT_TYPE, ct);
    }
    out.body(Body::from_stream(r.bytes_stream())).unwrap()
}

// ---- the page -------------------------------------------------------------

async fn page(State(app): S, uri: axum::http::Uri) -> Response {
    let rel = uri.path().trim_start_matches('/');
    let rel = if rel.is_empty() || rel.contains("..") { "index.html" } else { rel };
    let path = app.dist.join(rel);
    let (path, rel) = if path.is_file() { (path, rel) } else { (app.dist.join("index.html"), "index.html") };
    match tokio::fs::read(&path).await {
        Ok(b) => {
            let ct = match rel.rsplit('.').next() {
                Some("html") => "text/html; charset=utf-8",
                Some("js") => "text/javascript",
                Some("css") => "text/css",
                Some("svg") => "image/svg+xml",
                _ => "application/octet-stream",
            };
            ([(header::CONTENT_TYPE, ct), (header::CACHE_CONTROL, "no-cache")], b).into_response()
        }
        Err(_) => (StatusCode::NOT_FOUND, "no page built: run `npm run build` in web/").into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn media_id_comes_out_of_any_spelling_of_an_image_address() {
        assert_eq!(media_id("https://repolex.ai/7r1pl3f0rc3/kira/pan/Image/2buymfzp"), Some("2buymfzp"));
        assert_eq!(media_id("<pan/Image/2buymfzp>"), Some("2buymfzp"));
        assert_eq!(media_id("https://repolex.ai/x/y/pan/ImageSet/a"), None);
        assert_eq!(media_id("https://repolex.ai/x/y/pan/Image/a b"), None);
    }

    #[test]
    fn a_punctum_slate_with_the_wrong_count_is_dropped_and_slots_are_ordered() {
        let rows = json!([
            { "samplingStrategy": "gray-zone", "candidates": [
                { "imageId": "https://repolex.ai/o/s/pan/Image/b", "slotIndex": 1, "priorScore": 0.4 },
                { "imageId": "https://repolex.ai/o/s/pan/Image/a", "slotIndex": 0, "priorScore": 0.6 } ] },
            { "samplingStrategy": "explore", "candidates": [
                { "imageId": "https://repolex.ai/o/s/pan/Image/c", "slotIndex": 0 } ] }
        ]);
        let out = normalise(&rows, 2);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["candidates"][0]["mediaId"], "a");
        assert_eq!(out[0]["samplingStrategy"], "gray-zone");
    }

    #[test]
    fn store_names_that_could_break_a_url_or_a_query_are_refused() {
        assert!(valid_store("7r1pl3f0rc3/goodlux"));
        assert!(!valid_store("goodlux"));
        assert!(!valid_store("a/b\"> }"));
        assert!(!valid_store("a/../b"));
    }
}
