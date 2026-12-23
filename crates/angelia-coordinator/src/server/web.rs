//! The web client, served from the build in `ANGELIA_WEB_DIR` under ADR 0031.
//!
//! Every `GET` or `HEAD` outside `/api/` lands here. A path that names a file
//! in the build gets that file. A path that names no file and has no
//! extension is a route of the client, so it gets `index.html` and the client
//! router takes over. A missing file with an extension, or one below
//! `/assets/`, is a 404, so a stale script reference never receives HTML.
//!
//! - **Containment.** The path is percent-decoded and split into segments.
//!   A segment of `.` or `..`, one that starts with a dot, or one holding a
//!   backslash or NUL is refused with 404. The file found is resolved through
//!   symbolic links and must still lie inside the canonical build directory.
//! - **Caching.** Vite writes content-hashed names below `/assets/`, so those
//!   are `immutable` for a year. Every other file, `index.html` among them,
//!   is `no-cache` with a SHA-256 `ETag`, so a new build reaches the browser
//!   on its next load and an unchanged one costs a 304.
//! - **Headers.** Each answer carries `X-Content-Type-Options: nosniff`, and
//!   HTML carries a content security policy that allows only the
//!   coordinator's own origin and forbids framing.

use std::io;
use std::path::{Path, PathBuf};

use base64ct::{Base64UrlUnpadded, Encoding as _};
use http_body_util::Full;
use hyper::body::{Bytes, Incoming};
use hyper::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, ETAG, HeaderValue, IF_NONE_MATCH,
    X_CONTENT_TYPE_OPTIONS,
};
use hyper::{Request, Response, StatusCode};
use percent_encoding::percent_decode_str;
use sha2::{Digest as _, Sha256};

use super::Server;
use super::http::{self, Body};

/// The path prefix the coordinator keeps for its own endpoints.
const API_PREFIX: &str = "/api/";

/// Where Vite writes content-hashed assets.
const ASSETS_PREFIX: &str = "/assets/";

/// The file a client route falls back to.
const INDEX: &str = "index.html";

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const REVALIDATE: &str = "no-cache";

/// Only the coordinator's own origin, which `'self'` also covers for `ws:`
/// and `wss:` in current browsers.
const POLICY: &str = "default-src 'self'; base-uri 'none'; form-action 'self'; frame-ancestors 'none'; object-src 'none'";

/// The canonical directory of a web build.
#[derive(Debug, Clone)]
pub struct WebDir {
    root: PathBuf,
}

impl WebDir {
    /// Opens the build in `dir`, which must be a directory holding `index.html`.
    pub fn open(dir: &Path) -> io::Result<Self> {
        let root = dir.canonicalize()?;
        if !root.join(INDEX).is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("{} holds no {INDEX}", root.display()),
            ));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Finds what a request path resolves to.
    fn resolve(&self, path: &str) -> Resolved {
        let Ok(decoded) = percent_decode_str(path).decode_utf8() else {
            return Resolved::Missing;
        };
        let mut file = self.root.clone();
        let mut last = "";
        for segment in decoded.split('/').filter(|segment| !segment.is_empty()) {
            if segment.starts_with('.') || segment.contains(['\\', '\0']) {
                return Resolved::Missing;
            }
            file.push(segment);
            last = segment;
        }
        if last.is_empty() {
            return Resolved::File(self.root.join(INDEX));
        }
        match file.canonicalize() {
            Ok(found) if found.starts_with(&self.root) && found.is_file() => Resolved::File(found),
            Ok(_) => Resolved::Missing,
            Err(_) if last.contains('.') || decoded.starts_with(ASSETS_PREFIX) => Resolved::Missing,
            Err(_) => Resolved::File(self.root.join(INDEX)),
        }
    }
}

enum Resolved {
    File(PathBuf),
    Missing,
}

impl Server {
    /// Serves the web build in `dir` for every path outside `/api/`. Without
    /// it those paths are 404s. A second call is ignored.
    pub fn serve_web(&self, dir: WebDir) {
        tracing::info!(dir = %dir.root.display(), "serving the web client");
        let _ = self.web.set(dir);
    }
}

/// Whether a path belongs to the web client rather than the API.
pub(super) fn serves(path: &str) -> bool {
    path != "/api" && !path.starts_with(API_PREFIX)
}

/// Answers a `GET` or `HEAD` for `path`, which [`serves`] accepted.
pub(super) async fn serve(server: &Server, request: &Request<Incoming>) -> Response<Body> {
    let Some(web) = server.web.get() else {
        return http::error(
            StatusCode::NOT_FOUND,
            "no_web_client",
            "this coordinator serves no web client. Set `ANGELIA_WEB_DIR` to a web build",
        );
    };
    let path = request.uri().path();
    let Resolved::File(file) = web.resolve(path) else {
        return http::error(StatusCode::NOT_FOUND, "not_found", "no such file");
    };
    let contents = match tokio::fs::read(&file).await {
        Ok(contents) => contents,
        Err(error) => {
            tracing::warn!(file = %file.display(), %error, "cannot read a file of the web build");
            return http::error(StatusCode::NOT_FOUND, "not_found", "no such file");
        }
    };

    let immutable = path.starts_with(ASSETS_PREFIX);
    let etag = (!immutable).then(|| {
        let digest = Sha256::digest(&contents);
        format!("\"{}\"", Base64UrlUnpadded::encode_string(&digest[..16]))
    });
    let fresh = etag.as_deref().is_some_and(|etag| {
        request
            .headers()
            .get_all(IF_NONE_MATCH)
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .any(|tag| {
                let tag = tag.trim();
                tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == etag
            })
    });

    let content_type = content_type(&file);
    let mut response = if fresh {
        let mut response = Response::new(Full::new(Bytes::new()));
        *response.status_mut() = StatusCode::NOT_MODIFIED;
        response
    } else {
        let mut response = Response::new(Full::new(Bytes::from(contents)));
        response
            .headers_mut()
            .insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        response
    };
    let headers = response.headers_mut();
    headers.insert(
        CACHE_CONTROL,
        HeaderValue::from_static(if immutable { IMMUTABLE } else { REVALIDATE }),
    );
    if let Some(value) = etag.and_then(|etag| HeaderValue::from_str(&etag).ok()) {
        headers.insert(ETAG, value);
    }
    headers.insert(X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    if content_type.starts_with("text/html") {
        headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(POLICY));
    }
    response
}

/// The media type of a file from its extension.
fn content_type(file: &Path) -> &'static str {
    let extension = file
        .extension()
        .and_then(|extension| extension.to_str())
        .map(str::to_ascii_lowercase);
    match extension.as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "map") => "application/json",
        Some("webmanifest") => "application/manifest+json",
        Some("txt") => "text/plain; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("avif") => "image/avif",
        Some("ico") => "image/x-icon",
        Some("woff") => "font/woff",
        Some("woff2") => "font/woff2",
        Some("ttf") => "font/ttf",
        Some("otf") => "font/otf",
        Some("wasm") => "application/wasm",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn build() -> (TempDir, WebDir) {
        let dir = TempDir::new();
        let web = dir.subdir("web");
        web.write("index.html", "<!doctype html>");
        web.write("favicon.svg", "<svg/>");
        web.write(".env", "SECRET=1");
        let assets = web.subdir("assets");
        assets.write("index-abc123.js", "export {}");
        dir.write("outside.txt", "outside");
        let opened = WebDir::open(web.path()).unwrap();
        (dir, opened)
    }

    fn file(resolved: Resolved) -> Option<PathBuf> {
        match resolved {
            Resolved::File(path) => Some(path),
            Resolved::Missing => None,
        }
    }

    #[test]
    fn files_in_the_build_are_found() {
        let (_dir, web) = build();
        let root = web.root().to_path_buf();
        assert_eq!(file(web.resolve("/")), Some(root.join("index.html")));
        assert_eq!(
            file(web.resolve("/favicon.svg")),
            Some(root.join("favicon.svg"))
        );
        assert_eq!(
            file(web.resolve("/assets/index-abc123.js")),
            Some(root.join("assets/index-abc123.js"))
        );
        assert_eq!(
            file(web.resolve("/assets/index%2Dabc123.js")),
            Some(root.join("assets/index-abc123.js"))
        );
    }

    #[test]
    fn client_routes_fall_back_to_the_index() {
        let (_dir, web) = build();
        let index = web.root().join("index.html");
        assert_eq!(file(web.resolve("/login")), Some(index.clone()));
        assert_eq!(file(web.resolve("/setup/")), Some(index.clone()));
        assert_eq!(file(web.resolve("/threads/th-01")), Some(index));
    }

    #[test]
    fn missing_files_are_not_answered_with_the_index() {
        let (_dir, web) = build();
        assert!(file(web.resolve("/missing.js")).is_none());
        assert!(file(web.resolve("/assets/gone")).is_none());
        // A directory is not a file.
        assert!(file(web.resolve("/assets")).is_none());
    }

    #[test]
    fn nothing_outside_the_build_is_served() {
        let (_dir, web) = build();
        for path in [
            "/../outside.txt",
            "/assets/../../outside.txt",
            "/%2e%2e/outside.txt",
            "/%2E%2E%2Foutside.txt",
            "/..%5Coutside.txt",
            "/.env",
            "/%2eenv",
            "/index.html%00",
            "/%ff",
        ] {
            assert!(file(web.resolve(path)).is_none(), "{path} was served");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symbolic_link_out_of_the_build_is_refused() {
        let (dir, web) = build();
        std::os::unix::fs::symlink(
            dir.path().join("outside.txt"),
            web.root().join("linked.txt"),
        )
        .unwrap();
        assert!(file(web.resolve("/linked.txt")).is_none());
    }

    #[test]
    fn a_build_needs_an_index() {
        let dir = TempDir::new();
        assert!(WebDir::open(dir.path()).is_err());
        assert!(WebDir::open(&dir.path().join("missing")).is_err());
    }

    #[test]
    fn the_api_prefix_is_not_the_web_client() {
        assert!(serves("/"));
        assert!(serves("/login"));
        assert!(serves("/apis"));
        assert!(!serves("/api"));
        assert!(!serves("/api/v1/status"));
        assert!(!serves("/api/v2/anything"));
    }

    #[test]
    fn content_types_follow_the_extension() {
        assert_eq!(
            content_type(Path::new("a/index.html")),
            "text/html; charset=utf-8"
        );
        assert_eq!(
            content_type(Path::new("a/x.JS")),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(
            content_type(Path::new("a/x.css")),
            "text/css; charset=utf-8"
        );
        assert_eq!(content_type(Path::new("a/x.woff2")), "font/woff2");
        assert_eq!(content_type(Path::new("a/x")), "application/octet-stream");
    }
}
