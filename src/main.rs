//! punctum-ui: the review cockpit for Punctum.
//!
//! One keystroke per screen of pictures. The page is a Svelte build served
//! from `web/dist`; this server stands between it and two daemons, because
//! neither pand nor punctumd lets a page from another address call it:
//!
//!   punctumd  the axes (`/axes`), slates to judge (`/queue`) and where each
//!             choice is recorded (`/trials`), always into the judge's store
//!   pand      the pictures themselves, the list of stores and their sets
//!
//! Every screen comes from punctumd. When punctumd is down the sitting does
//! not start, and when it has nothing left the page says so.
//!
//! Every choice is on one AXIS, the question being asked (`/axes`): punctum,
//! aesthetic, technical and so on. The queue, the trial and the reject all
//! carry it. A screen shows two, three or four pictures (duel, trio, quad).
//!
//! Every call to either daemon carries this server's service token when a
//! grant is in force (see `identity`): the pictures too, because a page's
//! <img> cannot send an Authorization header of its own.
//!
//! A picture that should not be judged at all is REJECTED (`/reject`):
//! punctumd marks it rejected in Pan, drops it from the pool, records no
//! trial, and hands back a clean slate to show instead.

use axum::body::Body;
use axum::extract::{Path, Query, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use clap::Parser;
use serde::Deserialize;
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

mod identity;
use identity::ServiceToken;

const ROOT: &str = "https://subtexture.org/";
const PAN: &str = "https://subtexture.org/ontology/pan/";
#[derive(Parser)]
#[command(version, about)]
struct Args {
    #[arg(long, default_value_t = 8883)]
    port: u16,
    #[arg(long, default_value = "http://127.0.0.1:7406")]
    punctumd: String,
    #[arg(long, default_value = "http://127.0.0.1:7401")]
    pand: String,
    /// Whose taste is being mapped: the punctumd store every trial goes to,
    /// as org/store. May be left out when punctumd serves exactly one store.
    #[arg(long)]
    judge: Option<String>,
    /// The built page. Read off disk on every request, so a rebuild shows on reload.
    #[arg(long, default_value = "web/dist")]
    dist: PathBuf,
    #[arg(long)]
    no_open: bool,
}

struct App {
    http: reqwest::Client,
    punctumd: String,
    pand: String,
    judge: String,
    dist: PathBuf,
    /// This server's service token, sent on every daemon call when there is one.
    identity: ServiceToken,
}

impl App {
    /// Send a request with this server's token when there is one. A daemon
    /// refuses a token it cannot verify (401); then the token is asked for
    /// once more and the request sent again, with the new token or with none.
    /// Never a stale token twice, and never a failure for the lack of one.
    async fn send(&self, build: impl Fn() -> reqwest::RequestBuilder) -> Result<reqwest::Response, reqwest::Error> {
        let token = self.identity.get().await;
        let r = with(build(), token.as_deref()).send().await?;
        if r.status() != reqwest::StatusCode::UNAUTHORIZED || token.is_none() {
            return Ok(r);
        }
        let Some(again) = self.identity.refused().await else {
            return build().send().await;
        };
        let r = with(build(), Some(&again)).send().await?;
        if r.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(r);
        }
        let why = r.headers().get(reqwest::header::WWW_AUTHENTICATE).and_then(|v| v.to_str().ok()).unwrap_or("401").to_string();
        self.identity.distrust(format!("a daemon refused this server's token: {why}")).await;
        build().send().await
    }
}

fn with(req: reqwest::RequestBuilder, token: Option<&str>) -> reqwest::RequestBuilder {
    match token {
        Some(t) => req.bearer_auth(t),
        None => req,
    }
}

type S = State<Arc<App>>;

#[tokio::main]
async fn main() {
    let a = Args::parse();
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(2))
        .timeout(Duration::from_secs(60))
        .build()
        .expect("http client");
    let punctumd: String = a.punctumd.trim_end_matches('/').into();
    // punctumd is only asked which stores it serves when no judge was named.
    let listed = match a.judge {
        Some(_) => Ok(Vec::new()),
        None => listed_stores(&http, &punctumd).await,
    };
    let judge = pick_judge(a.judge.as_deref(), listed).unwrap_or_else(|e| {
        eprintln!("punctum-ui: {e}");
        std::process::exit(2)
    });
    let app = Arc::new(App {
        http,
        punctumd,
        pand: a.pand.trim_end_matches('/').into(),
        judge: judge.clone(),
        dist: a.dist.clone(),
        identity: ServiceToken::from_git_lex(),
    });
    let router = Router::new()
        .route("/api/health", get(health))
        .route("/api/stores", get(stores))
        .route("/api/sets", get(sets))
        .route("/api/axes", get(axes))
        .route("/api/queue", get(queue))
        .route("/api/trials", post(trials))
        .route("/api/reject", post(reject))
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
    println!("punctumd {}  ·  pand {}  ·  judge {}", a.punctumd, a.pand, judge);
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

/// The stores punctumd serves, as org/store.
async fn listed_stores(http: &reqwest::Client, punctumd: &str) -> Result<Vec<String>, String> {
    let url = format!("{punctumd}/punctum/stores");
    let r = http.get(&url).send().await.map_err(|e| format!("punctumd is not answering at {url}: {e}"))?;
    let v = r.json::<Value>().await.map_err(|e| format!("{url} did not answer with a list: {e}"))?;
    let rows = v.as_array().ok_or_else(|| format!("{url} did not answer with a list"))?;
    Ok(rows
        .iter()
        .filter_map(|r| Some(format!("{}/{}", r.get("org")?.as_str()?, r.get("store")?.as_str()?)))
        .filter(|id| valid_store(id))
        .collect())
}

/// Which store the choices go to. A named judge is used as given. With none
/// named, punctumd's only store is the judge; with several, or none, there
/// is nothing to choose by, and the reply says what to pass.
fn pick_judge(given: Option<&str>, listed: Result<Vec<String>, String>) -> Result<String, String> {
    if let Some(j) = given {
        return if valid_store(j) { Ok(j.into()) } else { Err(format!("--judge must be org/store, got {j:?}")) };
    }
    let mut stores = listed.map_err(|e| format!("{e}\nname the judge's store with --judge org/store"))?;
    stores.sort();
    match stores.len() {
        1 => Ok(stores.remove(0)),
        0 => Err("punctumd serves no stores yet; name the judge's store with --judge org/store".into()),
        _ => Err(format!(
            "punctumd serves {} stores; name the judge's with --judge org/store. One of:\n  {}",
            stores.len(),
            stores.join("\n  ")
        )),
    }
}

fn valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 128 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

async fn get_json(app: &App, url: &str) -> Result<(u16, Value), String> {
    let r = app.send(|| app.http.get(url)).await.map_err(|e| e.to_string())?;
    let code = r.status().as_u16();
    let v = r.json::<Value>().await.unwrap_or(Value::Null);
    Ok((code, v))
}

// ---- health -------------------------------------------------------------

async fn health(State(app): S) -> Response {
    let pu = format!("{}/punctum/health", app.punctumd);
    let pa = format!("{}/pan/health", app.pand);
    let qu = format!("{}/punctum/{}/queue?format=duel&limit=1", app.punctumd, app.judge);
    let (p, a, q) = tokio::join!(get_json(&app, &pu), get_json(&app, &pa), get_json(&app, &qu));
    let why_not = app.identity.why_not().await;
    let up = |r: &Result<(u16, Value), String>| matches!(r, Ok((c, _)) if *c < 300);
    let version = |r: &Result<(u16, Value), String>| r.as_ref().ok().and_then(|(_, v)| v.get("version").cloned());
    Json(json!({
        "judge": app.judge,
        "identity": { "service": identity::SERVICE, "sending": why_not.is_none(), "whyNot": why_not },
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
    let url = format!("{}/pan/{store}/sparql", app.pand);
    let r = app
        .send(|| {
            app.http
                .post(&url)
                .header(header::CONTENT_TYPE, "application/sparql-query")
                .header(header::ACCEPT, "application/sparql-results+json")
                .body(query.to_string())
        })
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

// ---- axes ------------------------------------------------------------------

/// The questions a picture can be judged on (punctum, aesthetic, technical,
/// ...), each with its prompt and how many trials it has, from punctumd.
async fn axes(State(app): S) -> Response {
    match get_json(&app, &format!("{}/punctum/{}/axes", app.punctumd, app.judge)).await {
        Ok((200, v)) => Json(v).into_response(),
        Ok((c, _)) => gateway(format!("punctumd's /axes answered {c}")),
        Err(e) => gateway(format!("punctumd is not answering: {e}")),
    }
}

// ---- queue ----------------------------------------------------------------

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct QueueQ {
    format: String,
    #[serde(default)]
    limit: Option<usize>,
    /// The axis slug being judged; punctumd's queue is per axis.
    #[serde(default)]
    axis: Option<String>,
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
        return bad("format must be duel, trio or quad");
    };
    let limit = q.limit.unwrap_or(20).clamp(1, 50);
    if let Some(s) = &q.pan_store {
        if !valid_store(s) {
            return bad("panStore must be org/store");
        }
    }
    let mut url = format!("{}/punctum/{}/queue?format={}&limit={limit}", app.punctumd, app.judge, q.format);
    if let Some(a) = &q.axis {
        if !valid_id(a) {
            return bad("axis must be an axis slug");
        }
        url.push_str(&format!("&axis={a}"));
    }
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
    // An empty list is an answer: punctumd has nothing left to show.
    match get_json(&app, &url).await {
        Ok((200, v)) => {
            let rows = v.get("slates").cloned().unwrap_or(v);
            Json(json!({ "slates": normalise(&rows, k) })).into_response()
        }
        Ok((c, _)) => gateway(format!("punctumd's /queue answered {c}")),
        Err(e) => gateway(format!("punctumd is not answering: {e}")),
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

// ---- trials ---------------------------------------------------------------

/// The page's choice, passed to punctumd unchanged, into the judge's store.
async fn trials(State(app): S, Json(body): Json<Value>) -> Response {
    let url = format!("{}/punctum/{}/trials", app.punctumd, app.judge);
    match app.send(|| app.http.post(&url).json(&body)).await {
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
    let r = match app.send(|| app.http.post(&url).json(&body)).await {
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
    let url = format!("{}/pan/media/{id}{tail}", app.pand);
    let r = match app.send(|| app.http.get(&url)).await {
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
        assert_eq!(media_id("https://subtexture.org/o/s/pan/Image/abc123"), Some("abc123"));
        assert_eq!(media_id("<pan/Image/abc123>"), Some("abc123"));
        assert_eq!(media_id("https://subtexture.org/x/y/pan/ImageSet/a"), None);
        assert_eq!(media_id("https://subtexture.org/x/y/pan/Image/a b"), None);
    }

    #[test]
    fn a_punctum_slate_with_the_wrong_count_is_dropped_and_slots_are_ordered() {
        let rows = json!([
            { "samplingStrategy": "gray-zone", "candidates": [
                { "imageId": "https://subtexture.org/o/s/pan/Image/b", "slotIndex": 1, "priorScore": 0.4 },
                { "imageId": "https://subtexture.org/o/s/pan/Image/a", "slotIndex": 0, "priorScore": 0.6 } ] },
            { "samplingStrategy": "explore", "candidates": [
                { "imageId": "https://subtexture.org/o/s/pan/Image/c", "slotIndex": 0 } ] }
        ]);
        let out = normalise(&rows, 2);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["candidates"][0]["mediaId"], "a");
        assert_eq!(out[0]["samplingStrategy"], "gray-zone");
    }

    #[test]
    fn the_judge_is_the_one_named_or_the_only_store_and_never_a_guess() {
        let two = || Ok(vec!["squad/beta".to_string(), "squad/alpha".to_string()]);
        assert_eq!(pick_judge(Some("squad/alpha"), two()).unwrap(), "squad/alpha");
        assert!(pick_judge(Some("alpha"), two()).unwrap_err().contains("org/store"));
        assert_eq!(pick_judge(None, Ok(vec!["squad/alpha".into()])).unwrap(), "squad/alpha");
        let e = pick_judge(None, two()).unwrap_err();
        assert!(e.contains("2 stores") && e.contains("squad/alpha\n  squad/beta"));
        assert!(pick_judge(None, Ok(vec![])).unwrap_err().contains("no stores"));
        assert!(pick_judge(None, Err("down".into())).unwrap_err().contains("--judge"));
    }

    #[test]
    fn store_names_that_could_break_a_url_or_a_query_are_refused() {
        assert!(valid_store("squad/alpha"));
        assert!(!valid_store("alpha"));
        assert!(!valid_store("a/b\"> }"));
        assert!(!valid_store("a/../b"));
    }
}
