//! Serves a small web build through the client server, with raw HTTP/1.1
//! requests so paths reach the server exactly as written.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use angelia_coordinator::auth::Accounts;
use angelia_coordinator::server::Server;
use angelia_coordinator::server::client_address::TrustedProxies;
use angelia_coordinator::server::web::WebDir;
use angelia_coordinator::storage::{SqliteStorage, Storage};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::oneshot;

const INDEX: &str = "<!doctype html><title>Angelia</title>";
const SCRIPT: &str = "export const hello = 1;";

/// A directory under the system temporary directory, removed on drop.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "angelia-coordinator-web-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Self(path)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write(path: &Path, contents: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, contents).unwrap();
}

struct Running {
    address: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    _dir: TempDir,
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
    }
}

async fn start(with_web: bool) -> Running {
    let dir = TempDir::new();
    let web = dir.0.join("web");
    write(&web.join("index.html"), INDEX);
    write(&web.join("assets/index-Bc4dE.js"), SCRIPT);
    write(&web.join("assets/index-Bc4dE.css"), "body{}");
    write(&web.join("favicon.svg"), "<svg/>");
    write(&dir.0.join("secret.txt"), "outside the build");

    let storage: Arc<dyn Storage> = Arc::new(
        SqliteStorage::open(&dir.0.join("coordinator.db"))
            .await
            .unwrap(),
    );
    let accounts = Accounts::new(Arc::clone(&storage));
    let server = Server::new(storage, accounts, None, TrustedProxies::default());
    if with_web {
        server.serve_web(WebDir::open(&web).unwrap());
    }
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel();
    tokio::spawn(server.serve(listener, async {
        let _ = stopped.await;
    }));
    Running {
        address,
        stop: Some(stop),
        _dir: dir,
    }
}

struct Answer {
    status: u16,
    head: String,
    body: String,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }
}

impl Running {
    async fn request(&self, method: &str, path: &str, headers: &[(&str, &str)]) -> Answer {
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nhost: {}\r\nconnection: close\r\n",
            self.address
        );
        for (name, value) in headers {
            request.push_str(&format!("{name}: {value}\r\n"));
        }
        request.push_str("\r\n");
        let mut stream = TcpStream::connect(self.address).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let raw = String::from_utf8(raw).unwrap();
        let (head, body) = raw.split_once("\r\n\r\n").unwrap();
        let status = head.split(' ').nth(1).unwrap().parse().unwrap();
        Answer {
            status,
            head: head.replace("\r\n", "\n"),
            body: body.to_owned(),
        }
    }

    async fn get(&self, path: &str) -> Answer {
        self.request("GET", path, &[]).await
    }
}

#[tokio::test]
async fn the_index_is_served_with_revalidation() {
    let running = start(true).await;
    let answer = running.get("/").await;
    assert_eq!(answer.status, 200, "{}", answer.head);
    assert_eq!(answer.body, INDEX);
    assert_eq!(
        answer.header("content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(answer.header("cache-control"), Some("no-cache"));
    assert_eq!(answer.header("x-content-type-options"), Some("nosniff"));
    assert!(
        answer
            .header("content-security-policy")
            .is_some_and(|policy| policy.contains("frame-ancestors 'none'"))
    );

    let etag = answer.header("etag").unwrap().to_owned();
    let again = running
        .request("GET", "/", &[("if-none-match", &etag)])
        .await;
    assert_eq!(again.status, 304, "{}", again.head);
    assert_eq!(again.body, "");
    assert_eq!(again.header("etag"), Some(etag.as_str()));

    let changed = running
        .request("GET", "/", &[("if-none-match", "\"other\"")])
        .await;
    assert_eq!(changed.status, 200);
}

#[tokio::test]
async fn hashed_assets_are_immutable() {
    let running = start(true).await;
    let script = running.get("/assets/index-Bc4dE.js").await;
    assert_eq!(script.status, 200, "{}", script.head);
    assert_eq!(script.body, SCRIPT);
    assert_eq!(
        script.header("content-type"),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        script.header("cache-control"),
        Some("public, max-age=31536000, immutable")
    );
    assert_eq!(script.header("etag"), None);
    assert_eq!(script.header("content-security-policy"), None);

    let style = running.get("/assets/index-Bc4dE.css").await;
    assert_eq!(
        style.header("content-type"),
        Some("text/css; charset=utf-8")
    );

    let icon = running.get("/favicon.svg").await;
    assert_eq!(icon.header("content-type"), Some("image/svg+xml"));
    assert_eq!(icon.header("cache-control"), Some("no-cache"));
}

#[tokio::test]
async fn client_routes_get_the_index() {
    let running = start(true).await;
    for path in ["/login", "/setup", "/threads/th-01", "/login?redirect=%2F"] {
        let answer = running.get(path).await;
        assert_eq!(answer.status, 200, "{path}: {}", answer.head);
        assert_eq!(answer.body, INDEX, "{path}");
        assert_eq!(answer.header("cache-control"), Some("no-cache"));
    }
}

#[tokio::test]
async fn missing_files_are_404_and_not_html() {
    let running = start(true).await;
    for path in ["/assets/index-Old.js", "/missing.css", "/assets/gone"] {
        let answer = running.get(path).await;
        assert_eq!(answer.status, 404, "{path}: {}", answer.head);
        assert_eq!(answer.header("content-type"), Some("application/json"));
    }
}

#[tokio::test]
async fn nothing_outside_the_build_is_served() {
    let running = start(true).await;
    for path in [
        "/../secret.txt",
        "/assets/../../secret.txt",
        "/%2e%2e/secret.txt",
        "/%2e%2e%2fsecret.txt",
        "/..%5csecret.txt",
        "//secret.txt",
    ] {
        let answer = running.get(path).await;
        assert!(
            !answer.body.contains("outside the build"),
            "{path} reached a file outside the build"
        );
        assert_ne!(answer.status, 200, "{path}: {}", answer.head);
    }
}

#[tokio::test]
async fn head_answers_without_a_body() {
    let running = start(true).await;
    let answer = running.request("HEAD", "/", &[]).await;
    assert_eq!(answer.status, 200, "{}", answer.head);
    assert_eq!(answer.body, "");
    assert_eq!(
        answer.header("content-type"),
        Some("text/html; charset=utf-8")
    );
}

#[tokio::test]
async fn the_api_keeps_its_own_answers() {
    let running = start(true).await;
    let status = running.get("/api/v1/status").await;
    assert_eq!(status.status, 200);
    assert!(status.body.contains("owner_exists"), "{}", status.body);

    let unknown = running.get("/api/v1/missing").await;
    assert_eq!(unknown.status, 404);
    assert!(unknown.body.contains("\"not_found\""), "{}", unknown.body);

    let posted = running.request("POST", "/login", &[]).await;
    assert_eq!(posted.status, 404);
}

#[tokio::test]
async fn without_a_build_only_the_api_answers() {
    let running = start(false).await;
    let answer = running.get("/").await;
    assert_eq!(answer.status, 404);
    assert!(answer.body.contains("no_web_client"), "{}", answer.body);
    assert_eq!(running.get("/api/v1/status").await.status, 200);
}
