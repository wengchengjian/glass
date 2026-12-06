#![allow(dead_code)]

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, to_bytes};
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{HeaderMap, Request, StatusCode};
use axum::response::Response;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use glass_core::config::GlassConfig;
use glass_core::db_sea::{SeaCatalog, SeaRuntime};
use glass_proto::{HostMessage, MasterMessage, decode_frame, encode_frame};
use serde_json::{Value, json};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream};
use tower::ServiceExt;

use glass_master::routes::build_test_router;
use glass_master::state::MasterState;
use glass_master::totp;

pub type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;
pub type WsWrite = SplitSink<WsStream, Message>;
pub type WsRead = SplitStream<WsStream>;

pub async fn default_test_state() -> Arc<MasterState> {
    let mut cfg = GlassConfig::default();
    cfg.master.cluster_token = "test-cluster-secret".to_owned();
    cfg.master.credential_key = "test-cred-passphrase".to_owned();
    let catalog = Arc::new(SeaCatalog::open_in_memory().await.expect("catalog"));
    let runtime = Arc::new(SeaRuntime::open_in_memory().await.expect("runtime"));
    Arc::new(MasterState::new(cfg, catalog, runtime).await)
}

pub struct TestClient {
    pub state: Arc<MasterState>,
    pub app: Router,
    pub cookie: Option<String>,
}

impl TestClient {
    pub async fn new() -> Self {
        Self::from_state(default_test_state().await)
    }

    pub fn from_state(state: Arc<MasterState>) -> Self {
        let app = build_test_router(Arc::clone(&state));
        Self {
            state,
            app,
            cookie: None,
        }
    }

    pub fn extract_cookie(resp: &Response) -> String {
        resp.headers()
            .get(SET_COOKIE)
            .expect("set-cookie")
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_owned()
    }

    pub fn try_extract_cookie(headers: &HeaderMap) -> Option<String> {
        headers
            .get(SET_COOKIE)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(';').next())
            .map(str::to_owned)
    }

    pub async fn body_json(resp: Response) -> Value {
        let bytes = to_bytes(resp.into_body(), 4 * 1024 * 1024)
            .await
            .expect("read body");
        if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(Value::Null)
        }
    }

    pub async fn send(&self, req: Request<Body>) -> Response {
        self.app.clone().oneshot(req).await.unwrap()
    }

    pub async fn request_with_headers(
        &self,
        method: &str,
        uri: &str,
        cookie: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> Response {
        let mut builder = Request::builder().method(method).uri(uri);
        if let Some(c) = cookie.filter(|s| !s.is_empty()) {
            builder = builder.header(COOKIE, c);
        }
        let mut has_ct = false;
        for (k, v) in headers {
            builder = builder.header(*k, *v);
            if k.eq_ignore_ascii_case("content-type") {
                has_ct = true;
            }
        }
        if body.is_some() && !has_ct {
            builder = builder.header("content-type", "application/json");
        }
        let req = builder
            .body(body.map_or_else(Body::empty, |v| Body::from(v.to_string())))
            .unwrap();
        self.send(req).await
    }

    pub async fn request(
        &self,
        method: &str,
        uri: &str,
        cookie: Option<&str>,
        body: Option<Value>,
    ) -> Response {
        self.request_with_headers(method, uri, cookie, &[], body)
            .await
    }

    pub async fn call(
        &self,
        method: &str,
        uri: &str,
        cookie: Option<&str>,
        headers: &[(&str, &str)],
        body: Option<Value>,
    ) -> (StatusCode, HeaderMap, Value) {
        let resp = self
            .request_with_headers(method, uri, cookie, headers, body)
            .await;
        let status = resp.status();
        let resp_headers = resp.headers().clone();
        (status, resp_headers, Self::body_json(resp).await)
    }

    pub async fn get(&self, uri: &str) -> Response {
        self.request("GET", uri, self.cookie.as_deref(), None).await
    }

    pub async fn post_json(&self, uri: &str, body: Value) -> Response {
        self.request("POST", uri, self.cookie.as_deref(), Some(body))
            .await
    }

    pub async fn put_json(&self, uri: &str, body: Value) -> Response {
        self.request("PUT", uri, self.cookie.as_deref(), Some(body))
            .await
    }

    pub async fn patch_json(&self, uri: &str, body: Value) -> Response {
        self.request("PATCH", uri, self.cookie.as_deref(), Some(body))
            .await
    }

    pub async fn delete(&self, uri: &str) -> Response {
        self.request("DELETE", uri, self.cookie.as_deref(), None)
            .await
    }

    pub async fn get_json(&self, uri: &str) -> (StatusCode, Value) {
        let resp = self.get(uri).await;
        (resp.status(), Self::body_json(resp).await)
    }

    pub async fn post_json_body(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let resp = self.post_json(uri, body).await;
        (resp.status(), Self::body_json(resp).await)
    }

    pub async fn put_json_body(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let resp = self.put_json(uri, body).await;
        (resp.status(), Self::body_json(resp).await)
    }

    pub async fn patch_json_body(&self, uri: &str, body: Value) -> (StatusCode, Value) {
        let resp = self.patch_json(uri, body).await;
        (resp.status(), Self::body_json(resp).await)
    }

    pub async fn delete_json(&self, uri: &str) -> (StatusCode, Value) {
        let resp = self.delete(uri).await;
        (resp.status(), Self::body_json(resp).await)
    }

    pub async fn bootstrap_admin(&mut self, username: &str, password: &str) -> String {
        let resp = self
            .request(
                "POST",
                "/api/auth/bootstrap",
                None,
                Some(json!({ "username": username, "password": password })),
            )
            .await;
        assert_eq!(resp.status(), StatusCode::OK, "bootstrap admin");
        let cookie = Self::extract_cookie(&resp);
        self.cookie = Some(cookie.clone());
        cookie
    }

    pub async fn bootstrap_admin_with_id(
        &mut self,
        username: &str,
        password: &str,
    ) -> (String, i64) {
        let (status, headers, body) = self
            .call(
                "POST",
                "/api/auth/bootstrap",
                None,
                &[],
                Some(json!({ "username": username, "password": password })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "bootstrap admin: {body}");
        let cookie = Self::try_extract_cookie(&headers).expect("bootstrap cookie");
        self.cookie = Some(cookie.clone());
        let user_id = body["user"]["id"].as_i64().expect("user id");
        (cookie, user_id)
    }

    pub async fn login(&mut self, username: &str, password: &str) -> Response {
        let resp = self
            .request(
                "POST",
                "/api/auth/login",
                None,
                Some(json!({ "username": username, "password": password })),
            )
            .await;
        if resp.status() == StatusCode::OK
            && let Some(cookie) = Self::try_extract_cookie(resp.headers())
        {
            self.cookie = Some(cookie);
        }
        resp
    }

    pub async fn reauth_grant(&self, scope: &str, password: &str) -> String {
        let (status, body) = self
            .post_json_body(
                "/api/auth/reauth",
                json!({ "scope": scope, "password": password }),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "reauth for {scope}: {body}");
        body["reauth_token"]
            .as_str()
            .expect("reauth token")
            .to_owned()
    }

    pub async fn enroll_totp(&self, cookie: &str) -> (String, u64, String) {
        let (status, _, setup) = self
            .call("POST", "/api/auth/totp/setup", Some(cookie), &[], None)
            .await;
        assert_eq!(status, StatusCode::OK, "totp setup: {setup}");
        let secret = setup["secret"].as_str().expect("secret").to_owned();
        let step = totp::current_step();
        let code = totp::code_at(&secret, step, totp::DIGITS).expect("code");
        let (status, headers, body) = self
            .call(
                "POST",
                "/api/auth/totp/confirm",
                Some(cookie),
                &[],
                Some(json!({ "code": code })),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "totp confirm: {body}");
        let rotated = Self::try_extract_cookie(&headers).expect("confirm must rotate cookie");
        (secret, step, rotated)
    }

    pub async fn wait_for_audit(&self, action: &str) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let rows = self
                .state
                .runtime
                .list_audit_events(100, None, Some(action), None)
                .await
                .expect("list audit");
            if !rows.is_empty() {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    }

    pub async fn spawn_ws_server(&self) -> (SocketAddr, JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr = listener.local_addr().expect("addr");
        let app = self.app.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (addr, server)
    }
}

pub async fn ws_connect(addr: SocketAddr, token: &str) -> (WsWrite, WsRead) {
    let url = format!("ws://{addr}/ws/host");
    let mut req = url.into_client_request().unwrap();
    req.headers_mut()
        .insert("Authorization", format!("Bearer {token}").parse().unwrap());
    let (ws, _) = timeout(
        Duration::from_secs(5),
        tokio_tungstenite::connect_async(req),
    )
    .await
    .expect("connect timeout")
    .expect("connect");
    ws.split()
}

pub async fn ws_send(write: &mut WsWrite, msg: &HostMessage) {
    write
        .send(Message::Binary(encode_frame(msg).unwrap().into()))
        .await
        .unwrap();
}

pub async fn ws_recv(read: &mut WsRead) -> MasterMessage {
    let msg = timeout(Duration::from_secs(5), read.next())
        .await
        .expect("ws recv timeout")
        .expect("ws stream ended")
        .expect("ws frame error");
    let Message::Binary(bytes) = msg else {
        panic!("expected binary WS frame, got {msg:?}");
    };
    decode_frame::<MasterMessage>(&bytes).unwrap()
}
