// Short-lived, one-read mailbox. Only encrypted session descriptions travel here.
use axum::{
    Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    routing::get,
};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
type Boxes = Arc<Mutex<HashMap<String, (Instant, String)>>>;
fn exchange(boxes: &Boxes, id: String, body: Option<String>) -> Result<String, StatusCode> {
    if id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let mut boxes = boxes.lock().unwrap();
    boxes.retain(|_, (start, _)| start.elapsed() < Duration::from_secs(180));
    if let Some(data) = body {
        if boxes.contains_key(&id) {
            return Err(StatusCode::CONFLICT);
        }
        if boxes.len() >= 2048 {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        boxes.insert(id, (Instant::now(), data));
        Ok(String::new())
    } else {
        boxes
            .remove(&id)
            .map(|(_, data)| data)
            .ok_or(StatusCode::NOT_FOUND)
    }
}
pub async fn run() {
    let app =
        Router::new()
            .route(
                "/pair/{id}",
                get(
                    |State(s): State<Boxes>, Path(id): Path<String>| async move {
                        exchange(&s, id, None)
                    },
                )
                .post(
                    |State(s): State<Boxes>, Path(id): Path<String>, body: String| async move {
                        exchange(&s, id, Some(body))
                    },
                ),
            )
            .layer(DefaultBodyLimit::max(32768))
            .layer(axum::middleware::from_fn(
                |req: axum::extract::Request, next: axum::middleware::Next| async move {
                    let mut res = next.run(req).await;
                    res.headers_mut()
                        .insert("access-control-allow-origin", "*".parse().unwrap());
                    res.headers_mut()
                        .insert("cache-control", "no-store".parse().unwrap());
                    res
                },
            ))
            .with_state(Boxes::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:8787")
        .await
        .unwrap();
    axum::serve(listener, app).await.unwrap();
}
#[test]
fn single_use() {
    let s = Boxes::default();
    let k = "a".repeat(64);
    assert!(exchange(&s, k.clone(), Some("x".into())).is_ok());
    assert_eq!(
        exchange(&s, k.clone(), Some("y".into())),
        Err(StatusCode::CONFLICT)
    );
    assert_eq!(exchange(&s, k.clone(), None).unwrap(), "x");
    assert_eq!(exchange(&s, k, None), Err(StatusCode::NOT_FOUND));
}
