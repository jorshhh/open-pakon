//! The routes without a scanner: request and response shapes as
//! `web/app.py` gives them (the full comparison against the Python server is
//! a script that runs both). No device commands are sent: the scan routes
//! are only called with arguments they refuse.

use std::path::PathBuf;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use http_body_util::BodyExt;
use pakon_web::App;
use serde_json::{json, Value};
use tower::ServiceExt;

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pakon-web-api-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.canonicalize().unwrap()
}

/// (status, body: JSON, or the SSE events as a JSON list).
async fn call(app: &axum::Router, method: &str, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
    let req = Request::builder().method(method).uri(uri).header("content-type", "application/json");
    let req = req.body(body.map_or(Body::empty(), |b| Body::from(b.to_string()))).unwrap();
    let resp = app.clone().oneshot(req).await.unwrap();
    let status = resp.status();
    let sse = resp.headers().get("content-type").is_some_and(|c| c.to_str().unwrap().starts_with("text/event-stream"));
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let text = String::from_utf8_lossy(&bytes);
    if sse {
        let events: Vec<Value> = text.split("\n\n").filter_map(|c| c.strip_prefix("data: ")).map(|j| serde_json::from_str(j).unwrap()).collect();
        return (status, Value::Array(events));
    }
    (status, serde_json::from_str(&text).unwrap_or(Value::String(text.into_owned())))
}

#[tokio::test]
async fn routes_without_a_scanner() {
    let data = temp("data");
    // SAFETY: the only test in this binary.
    unsafe {
        std::env::set_var("PAKON_DATA", &data);
        std::env::set_var("PAKON_UPDATE_CHECK", "0");
        std::env::set_var("PAKON_TELEMETRY", "0");
    }
    let app = App::new(repo());
    let r = pakon_web::router(app.clone());

    let (s, st) = call(&r, "GET", "/api/status", None).await;
    assert_eq!(s, StatusCode::OK);
    for key in ["state", "state_error", "scan_file", "scan_bytes", "work_dir", "next_order", "frame_count", "processing", "eeprom", "eeprom_unit", "firmware_hex", "update", "telemetry", "low_memory", "version"] {
        assert!(st.get(key).is_some(), "status has {key}");
    }
    assert_eq!(st["telemetry"], json!({"available": false, "asked": false, "usage": false, "crashes": false}));
    assert_eq!(st["low_memory"], json!(false));

    // performance setting (Auto vs Low-memory mode)
    let (s, v) = call(&r, "POST", "/api/settings/performance", Some(json!({"low_memory": true}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"low_memory": true})));
    let (_, st2) = call(&r, "GET", "/api/status", None).await;
    assert_eq!(st2["low_memory"], json!(true));
    let (s, v) = call(&r, "POST", "/api/settings/performance", Some(json!({"low_memory": false}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"low_memory": false})));
    let (s, _) = call(&r, "POST", "/api/settings/performance", Some(json!({}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);

    // the work folder and the order counter
    let work = temp("work");
    let (s, v) = call(&r, "POST", "/api/workdir", Some(json!({"path": work}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"work_dir": work, "next_order": "000001"})));
    let (s, v) = call(&r, "POST", "/api/workdir", Some(json!({"path": "/no/such"}))).await;
    assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({"error": "not a directory: /no/such"})));
    let (s, _) = call(&r, "POST", "/api/workdir", Some(json!({}))).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);

    // the folder browser
    std::fs::create_dir_all(work.join("b")).unwrap();
    std::fs::create_dir_all(work.join("A")).unwrap();
    std::fs::create_dir_all(work.join(".hidden")).unwrap();
    std::fs::write(work.join("x.RAW"), b"").unwrap();
    std::fs::write(work.join("y.txt"), b"").unwrap();
    let (_, v) = call(&r, "GET", &format!("/api/browse?raws=true&path={}", work.display()), None).await;
    assert_eq!(v["dirs"], json!(["A", "b"]));
    assert_eq!(v["files"], json!(["x.RAW"]));
    assert_eq!(v["parent"], json!(work.parent().unwrap()));
    assert_eq!(v["virtual"], false);
    let (_, v) = call(&r, "GET", &format!("/api/browse?path={}", work.display()), None).await;
    assert_eq!(v["files"], json!([]));

    let (s, v) = call(&r, "POST", "/api/mkdir", Some(json!({"path": work, "name": " new "}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"path": work.join("new")})));
    let (s, v) = call(&r, "POST", "/api/mkdir", Some(json!({"path": work, "name": "new"}))).await;
    assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({"error": "folder already exists"})));
    let (s, v) = call(&r, "POST", "/api/mkdir", Some(json!({"path": work, "name": ".."}))).await;
    assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({"error": "invalid folder name"})));

    // the colour engines, the default first; none for slide; adjustable depends on the archive here
    let (s, v) = call(&r, "GET", "/api/engines", None).await;
    assert_eq!(s, StatusCode::OK);
    let ids: Vec<&str> = v.as_array().unwrap().iter().map(|e| e["id"].as_str().unwrap()).collect();
    assert_eq!(ids, ["psi3", "psi3premium", "psi24"]);
    assert_eq!(v[1]["name"], json!("PSI 3 Premium"));
    assert_eq!(v[2]["name"], json!("PSI 2.4"));
    assert!(v.as_array().unwrap().iter().all(|e| e["about"].is_string() && e["adjustable"].is_boolean()));
    let (_, v) = call(&r, "GET", "/api/engines?film=slide", None).await;
    assert_eq!(v, json!([]));
    let (s, v) = call(&r, "GET", "/api/engines?film=kodachrome", None).await;
    assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({"error": "unknown film: kodachrome"})));

    // nothing to work on yet
    let (_, v) = call(&r, "POST", "/api/process", Some(json!({}))).await;
    assert_eq!(v, json!([{"type": "error", "message": "No raw file — run a scan or open a .raw file"}]));
    let (s, v) = call(&r, "POST", "/api/autoframe", Some(json!({"format": "full"}))).await;
    assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({"error": "Process a roll first"})));
    let (_, v) = call(&r, "POST", "/api/adjust/open", Some(json!({"centres": [1], "color_engine": "psi24"}))).await;
    assert_eq!(v, json!([{"type": "error", "message": "Run a scan/process first"}]));
    let (_, v) = call(&r, "POST", "/api/export_frames", Some(json!({"centres": [1], "color_engine": "psi24"}))).await;
    assert_eq!(v, json!([{"type": "error", "message": "Run a scan/process first"}]));
    let (_, v) = call(&r, "POST", "/api/save", Some(json!({"fmt": "bmp"}))).await;
    assert_eq!(v, json!([{"type": "error", "message": "unknown format: bmp"}]));
    let (_, v) = call(&r, "POST", "/api/save", Some(json!({"fmt": "jpeg"}))).await;
    assert_eq!(v, json!([{"type": "error", "message": "Export the frames first"}]));
    let (_, v) = call(&r, "GET", "/api/frames", None).await;
    assert_eq!(v["frames"], json!([]));
    assert_eq!(v["folder"], Value::Null);
    let (s, _) = call(&r, "GET", "/api/frames/1/thumb", None).await;
    assert_eq!(s, StatusCode::NOT_FOUND);

    // opening a raw (in place) reads the film recorded beside it; an older
    // build's file per kind is folded into the sidecar
    let raw = work.join("roll.raw");
    std::fs::write(&raw, b"").unwrap();
    std::fs::write(work.join("roll.raw.film"), "slide\n").unwrap();
    std::fs::write(work.join("roll.raw.format"), "half\n").unwrap();
    let (s, v) = call(&r, "POST", "/api/open", Some(json!({"path": raw}))).await;
    assert_eq!((s, v), (StatusCode::OK, json!({"path": raw, "film": "slide", "format": "half", "dx": null, "planar": false})));
    assert!(!work.join("roll.raw.film").exists() && !work.join("roll.raw.format").exists());
    let sidecar: Value = serde_json::from_str(&std::fs::read_to_string(work.join("roll.raw.json")).unwrap()).unwrap();
    assert_eq!(sidecar, json!({"version": 1, "film": "slide", "format": "half"}));
    let (s, v) = call(&r, "POST", "/api/open", Some(json!({"path": work.join("y.txt")}))).await;
    assert_eq!(s, StatusCode::BAD_REQUEST);
    assert!(v["error"].as_str().unwrap().starts_with("not a .raw file: "));
    let (_, v) = call(&r, "GET", "/api/frames", None).await;
    assert_eq!(v["folder"], json!(work.join("roll")));

    // scans refused before the scanner is touched
    let (s, v) = call(&r, "POST", "/api/scan", Some(json!({"film": "kodachrome"}))).await;
    assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({"error": "unknown film type: kodachrome"})));
    let (s, v) = call(&r, "POST", "/api/scan", Some(json!({"base": 5}))).await;
    assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({"error": "unknown resolution: Base 5"})));
    let (s, _) = call(&r, "GET", "/api/loupe?row=0&column=0&rows=240", None).await;
    assert_eq!(s, StatusCode::UNPROCESSABLE_ENTITY);
    let (s, _) = call(&r, "GET", "/api/loupe?row=0&column=0&rows=240&columns=160", None).await;
    assert_eq!(s, StatusCode::CONFLICT);
    let (s, v) = call(&r, "POST", "/api/scan/stop", None).await;
    assert_eq!((s, v), (StatusCode::CONFLICT, json!({"error": "no scan is running"})));

    // reveal only inside the work folder; no window to focus
    let (s, v) = call(&r, "POST", "/api/reveal", Some(json!({"path": "/etc"}))).await;
    assert_eq!((s, v), (StatusCode::BAD_REQUEST, json!({"error": "not available"})));
    let (s, v) = call(&r, "POST", "/api/app/focus", None).await;
    assert_eq!((s, v), (StatusCode::NOT_FOUND, json!({"error": "no app window"})));
    // no native dialog either: the page uses /api/browse
    let (s, v) = call(&r, "POST", "/api/pick", Some(json!({"kind": "raw"}))).await;
    assert_eq!((s, v), (StatusCode::NOT_FOUND, json!({"error": "no app window"})));

    // the telemetry choice is kept even where nothing is sent
    let (_, v) = call(&r, "POST", "/api/telemetry/consent", Some(json!({"usage": true, "crashes": false}))).await;
    assert_eq!(v, json!({"available": false, "asked": true, "usage": true, "crashes": false}));
    let (_, v) = call(&r, "POST", "/api/telemetry/page", Some(json!({"page": "scan"}))).await;
    assert_eq!(v, json!({"ok": true}));

    // the page: built (web/, npm run build; CI builds it first), or how to
    // build it
    let (s, v) = call(&r, "GET", "/", None).await;
    let html = v.as_str().unwrap().to_string();
    if repo().join("web/static/index.html").is_file() {
        assert_eq!(s, StatusCode::OK);
        assert!(html.contains(r#"id="app""#));
        // and its script, beside it
        let script = html.split(r#"src="./"#).nth(1).and_then(|t| t.split('"').next()).expect("a script in the page");
        let (s, v) = call(&r, "GET", &format!("/{script}"), None).await;
        assert_eq!(s, StatusCode::OK);
        assert!(v.as_str().unwrap().contains("/api/status"));
    } else {
        assert_eq!(s, StatusCode::SERVICE_UNAVAILABLE);
        assert!(html.contains("npm run build"));
    }

    test_live_preview_endpoint(&app, &r).await;

    let _ = std::fs::remove_dir_all(&work);
    let _ = std::fs::remove_dir_all(&data);
}

async fn test_live_preview_endpoint(app: &std::sync::Arc<App>, router: &axum::Router) {
    use std::sync::Arc;
    use pakon_image::live::LiveConfig;
    use pakon_web::preview::LivePreviewHandle;

    // 1. Idle: 404
    let resp = router
        .clone()
        .oneshot(Request::builder().method("GET").uri("/api/scan/live-preview").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 2. Active handle with < 2 columns: 404
    let handle = Arc::new(LivePreviewHandle::new_configured(LiveConfig {
        row_samples: 8000,
        ir_lane: true,
        is_negative: true,
        grey: false,
        flat_dark: Vec::new(),
        flat_gain: Vec::new(),
    }));
    app.set_live_preview(handle.clone());
    assert_eq!(app.live_preview_seq(), 0);

    let resp = router
        .clone()
        .oneshot(Request::builder().method("GET").uri("/api/scan/live-preview").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);

    // 3. Populate with >= 2 columns of synthetic 8000-sample Base 16 + IR film bytes (30 rows -> 2 cols)
    let row_samples = 8000usize;
    let mut row = vec![0u16; row_samples];
    let mut raw = Vec::with_capacity(30 * row_samples * 2);
    for r in 0..30usize {
        for (i, slot) in row.iter_mut().enumerate() {
            *slot = (((r * 13 + i * 7) % 40000) as u16) & !1;
        }
        row[1] |= 1;
        for &w in &row {
            raw.extend_from_slice(&w.to_le_bytes());
        }
    }
    for chunk in raw.chunks(20480) {
        handle.push_bytes(chunk);
    }
    assert!(app.live_preview_seq() >= 2);

    let resp = router
        .clone()
        .oneshot(Request::builder().method("GET").uri("/api/scan/live-preview").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(resp.headers().get("content-type").and_then(|v| v.to_str().ok()), Some("image/jpeg"));
    assert_eq!(resp.headers().get("cache-control").and_then(|v| v.to_str().ok()), Some("no-store"));
    let body = resp.into_body().collect().await.unwrap().to_bytes();
    assert!(body.len() > 3 && body[..3] == [0xFF, 0xD8, 0xFF], "expected JPEG SOI magic");

    // 4. Clearing handle returns to 404
    app.clear_live_preview();
    assert_eq!(app.live_preview_seq(), 0);
    let resp = router
        .clone()
        .oneshot(Request::builder().method("GET").uri("/api/scan/live-preview").body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn csrf_guard_and_details_status() {
    let app = App::new(repo());
    let router = pakon_web::router(app);

    // /api/details with no roll open returns JSON 409 Conflict (not an SSE stream)
    let (s, v) = call(&router, "POST", "/api/details", Some(json!({"film": "Portra 400"}))).await;
    assert_eq!(s, StatusCode::CONFLICT);
    assert_eq!(v, json!({"error": "No roll open"}));

    // Cross-origin POST is refused
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/mkdir")
                .header("host", "127.0.0.1:8000")
                .header("origin", "https://evil.example")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"path":"/tmp","name":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Cross-site Sec-Fetch-Site is refused
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/mkdir")
                .header("host", "127.0.0.1:8000")
                .header("sec-fetch-site", "cross-site")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"path":"/tmp","name":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Non-JSON Content-Type (CORS-safelisted text/plain) is refused
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/mkdir")
                .header("host", "127.0.0.1:8000")
                .header("content-type", "text/plain")
                .body(Body::from(r#"{"path":"/tmp","name":"x"}"#))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);

    // Same-origin JSON POST passes the guard (reaches handler -> 409 No roll open)
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/details")
                .header("host", "127.0.0.1:8000")
                .header("origin", "http://127.0.0.1:8000")
                .header("sec-fetch-site", "same-origin")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);

    // Loopback dev-proxy JSON POST (Vite on :5173 -> pakon_web on :8000) passes the guard
    let resp = router
        .clone()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/api/details")
                .header("host", "127.0.0.1:8000")
                .header("origin", "http://localhost:5173")
                .header("sec-fetch-site", "same-origin")
                .header("content-type", "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CONFLICT);
}
