//! A loopback server that scripts and records the OAuth endpoints' answers,
//! shared by the token, registration and metadata tests (docs/mcp-auth.md).

use std::sync::{Arc, Mutex, OnceLock};

/// What the server answers for one request.
pub(crate) struct Reply {
    pub status: u16,
    pub location: Option<String>,
    pub body: String,
}

impl Reply {
    pub(crate) fn json(body: &serde_json::Value) -> Self {
        Self {
            status: 200,
            location: None,
            body: body.to_string(),
        }
    }

    pub(crate) fn redirect(status: u16, location: impl Into<String>) -> Self {
        Self {
            status,
            location: Some(location.into()),
            body: String::new(),
        }
    }

    pub(crate) fn not_found() -> Self {
        Self {
            status: 404,
            location: None,
            body: String::new(),
        }
    }
}

/// A running server. It lives until the test's runtime ends.
pub(crate) struct Server {
    /// `http://127.0.0.1:<port>`, no trailing slash.
    pub base: String,
    /// The port alone, for building a URL on another spelling of this host.
    pub port: u16,
    requests: Arc<Mutex<Vec<(String, String)>>>,
}

impl Server {
    /// Every `(method, path)` the server has received, in order.
    pub(crate) fn requests(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }
}

/// Serve on an ephemeral loopback port. `respond` receives the server's base
/// URL and the request path.
pub(crate) async fn serve<F>(respond: F) -> Server
where
    F: Fn(&str, &str) -> Reply + Send + Sync + 'static,
{
    let base = Arc::new(OnceLock::<String>::new());
    let requests = Arc::new(Mutex::new(Vec::new()));
    let handle = trillium_tokio::config()
        .without_signals()
        .listeners()
        .bind_tcp(("127.0.0.1", 0))
        .unwrap()
        .spawn({
            let base = Arc::clone(&base);
            let requests = Arc::clone(&requests);
            let respond = Arc::new(respond);
            move |conn: trillium::Conn| {
                let base = Arc::clone(&base);
                let requests = Arc::clone(&requests);
                let respond = Arc::clone(&respond);
                async move {
                    let base = base.get().cloned().unwrap_or_default();
                    let path = conn.path().to_string();
                    requests
                        .lock()
                        .unwrap()
                        .push((conn.method().to_string(), path.clone()));
                    let reply = respond(&base, &path);
                    let mut conn = conn.with_status(reply.status);
                    if let Some(location) = reply.location {
                        conn = conn.with_response_header("location", location);
                    }
                    conn.with_response_header("content-type", "application/json")
                        .with_body(reply.body)
                }
            }
        });
    let info = handle.info().await;
    let addr = info.tcp_socket_addr().expect("a TCP listener");
    let origin = format!("http://{addr}");
    base.set(origin.clone()).unwrap();
    Server {
        base: origin,
        port: addr.port(),
        requests,
    }
}
