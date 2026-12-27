use axum::{
    extract::DefaultBodyLimit,
    http::{HeaderValue, Method, header::CONTENT_TYPE},
};
use tower_http::cors::CorsLayer;

pub const MAX_REQUEST_SIZE: usize = 1024 * 1024;

pub fn cors_layer() -> Result<CorsLayer, axum::http::header::InvalidHeaderValue> {
    let cors = CorsLayer::new()
        .allow_origin("https://example.com".parse::<HeaderValue>()?)
        .allow_methods([Method::GET, Method::POST, Method::PUT, Method::DELETE])
        .allow_headers([CONTENT_TYPE]);
    Ok(cors)
}

pub fn body_limit_layer() -> DefaultBodyLimit {
    DefaultBodyLimit::max(MAX_REQUEST_SIZE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        body::{Body, Bytes},
        http::{Request, StatusCode},
        routing::post,
    };
    use tower::ServiceExt;

    async fn echo(_body: Bytes) -> &'static str {
        "ok"
    }

    #[tokio::test]
    async fn rejects_request_larger_than_limit() {
        let app = Router::new()
            .route("/", post(echo))
            .layer(body_limit_layer());

        let request = Request::builder()
            .method("POST")
            .uri("/")
            .body(Body::from(vec![b'a'; MAX_REQUEST_SIZE + 1]))
            .unwrap();

        let response = app.oneshot(request).await.unwrap();

        assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
    }
}
