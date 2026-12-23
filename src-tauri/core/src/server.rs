use std::{
    fmt, io,
    net::{IpAddr, Ipv4Addr, SocketAddrV4},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::{
    Extension, Json, Router,
    body::Body,
    extract::{Path, Query, Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use futures_util::StreamExt;
use hyper_util::{
    rt::{TokioIo, TokioTimer},
    service::TowerToHyperService,
};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use tokio::{
    io::{AsyncReadExt, AsyncSeekExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::{JoinHandle, JoinSet},
    time::MissedTickBehavior,
};
use tokio_util::io::ReaderStream;

use crate::{
    filename::sanitize_filename,
    inbox::{Inbox, IncomingFile},
    library::{Library, SharedFile},
    range::{RangeOutcome, parse_range},
    token::SessionToken,
    transfers::{Progress, Transfers},
};

const CHUNK_BYTES: usize = 256 * 1024;
const PROGRESS_INTERVAL: Duration = Duration::from_millis(250);
const HEADER_TIMEOUT: Duration = Duration::from_secs(20);
/// A phone that leaves the Wi-Fi never says goodbye, so give up on a silent upload.
const UPLOAD_IDLE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_CONNECTIONS: usize = 64;

const PAGE_HTML: &str = include_str!("../phone/index.html");
const PAGE_CSS: &str = include_str!("../phone/style.css");
const PAGE_JS: &str = include_str!("../phone/app.js");
const INVALID_LINK_HTML: &str = include_str!("../phone/invalid.html");

pub struct SessionConfig {
    /// The one address to listen on. Never 0.0.0.0.
    pub address: Ipv4Addr,
    /// Shown on the phone page.
    pub app_name: String,
    pub library: Arc<Library>,
    pub inbox: Arc<Inbox>,
    /// Called at most every 250 ms, and only when something changed.
    pub on_progress: Box<dyn Fn(Progress) + Send + Sync>,
}

#[derive(Debug)]
pub enum StartError {
    /// The address would expose the server on more than the chosen adapter.
    AddressNotAllowed,
    Bind(io::Error),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AddressNotAllowed => f.write_str("That address can't be used for sharing."),
            Self::Bind(e) if e.kind() == io::ErrorKind::AddrNotAvailable => {
                f.write_str("That network is no longer connected. Choose another one and try again.")
            }
            Self::Bind(e) => write!(f, "Couldn't start sharing on that network: {e}"),
        }
    }
}

impl std::error::Error for StartError {}

struct Context {
    token: SessionToken,
    app_name: String,
    library: Arc<Library>,
    inbox: Arc<Inbox>,
    transfers: Transfers,
}

/// A running share. Dropping it, or calling [`Session::stop`], ends it.
pub struct Session {
    url: String,
    address: Ipv4Addr,
    transfers: Transfers,
    stop: oneshot::Sender<()>,
    task: JoinHandle<()>,
}

impl Session {
    pub async fn start(config: SessionConfig) -> Result<Self, StartError> {
        let SessionConfig { address, app_name, library, inbox, on_progress } = config;
        if address.is_unspecified() || address.is_broadcast() || address.is_multicast() {
            return Err(StartError::AddressNotAllowed);
        }
        // Port 0 asks the OS for any free port.
        let listener = TcpListener::bind(SocketAddrV4::new(address, 0)).await.map_err(StartError::Bind)?;
        let port = listener.local_addr().map_err(StartError::Bind)?.port();

        let token = SessionToken::generate();
        let url = format!("http://{address}:{port}/{}/", token.expose());
        let transfers = Transfers::default();
        let context = Arc::new(Context { token, app_name, library, inbox, transfers: transfers.clone() });
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(run(listener, router(context), transfers.clone(), on_progress, stopped));

        Ok(Self { url, address, transfers, stop, task })
    }

    /// Contains the session token: show it to the user, never log it.
    pub fn url(&self) -> &str {
        &self.url
    }

    pub fn address(&self) -> Ipv4Addr {
        self.address
    }

    pub fn progress(&self) -> Progress {
        self.transfers.progress()
    }

    /// Closes the port, aborts every connection, and returns once they are all gone.
    pub async fn stop(self) -> Progress {
        let _ = self.stop.send(());
        let _ = self.task.await;
        self.transfers.progress()
    }
}

async fn run(
    listener: TcpListener,
    router: Router,
    transfers: Transfers,
    on_progress: Box<dyn Fn(Progress) + Send + Sync>,
    mut stopped: oneshot::Receiver<()>,
) {
    let mut connections = JoinSet::new();
    let mut ticker = tokio::time::interval(PROGRESS_INTERVAL);
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_tick = Instant::now();

    loop {
        tokio::select! {
            // Also fires when the `Session` is dropped.
            _ = &mut stopped => break,
            _ = ticker.tick() => {
                let elapsed = last_tick.elapsed();
                last_tick = Instant::now();
                if let Some(progress) = transfers.tick(elapsed) {
                    on_progress(progress);
                }
            }
            Some(_) = connections.join_next() => {}
            accepted = listener.accept(), if connections.len() < MAX_CONNECTIONS => match accepted {
                Ok((socket, peer)) => {
                    connections.spawn(serve_connection(socket, peer.ip(), router.clone()));
                }
                // Usually a client that vanished mid-handshake. Pause so a lasting error can't spin.
                Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
            },
        }
    }

    drop(listener);
    transfers.begin_stopping();
    connections.shutdown().await;
}

#[derive(Clone, Copy)]
struct Client(IpAddr);

async fn serve_connection(socket: TcpStream, client: IpAddr, router: Router) {
    let _ = socket.set_nodelay(true);
    let service = TowerToHyperService::new(router.layer(Extension(Client(client))));
    // Errors here are clients disconnecting; the transfer list already reflects that.
    let _ = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_TIMEOUT)
        .serve_connection(TokioIo::new(socket), service)
        .await;
}

fn router(context: Arc<Context>) -> Router {
    Router::new()
        .route("/{token}", get(redirect_to_page))
        .route("/{token}/", get(page))
        .route("/{token}/style.css", get(|| async { asset("text/css; charset=utf-8", PAGE_CSS) }))
        .route("/{token}/app.js", get(|| async { asset("text/javascript; charset=utf-8", PAGE_JS) }))
        .route("/{token}/api/files", get(list_files))
        .route("/{token}/files/{id}", get(download))
        .route("/{token}/uploads", post(upload))
        .fallback(|| async { StatusCode::NOT_FOUND })
        // Wraps every route above and the fallback, so none can be reached without the token.
        .layer(middleware::from_fn_with_state(context.clone(), require_token))
        .layer(middleware::map_response(add_security_headers))
        .with_state(context)
}

async fn require_token(State(context): State<Arc<Context>>, request: Request, next: Next) -> Response {
    let candidate = request.uri().path().split('/').nth(1).unwrap_or_default();
    if !context.token.matches(candidate) {
        return (StatusCode::NOT_FOUND, Html(INVALID_LINK_HTML)).into_response();
    }
    context.transfers.mark_phone_connected();
    next.run(request).await
}

async fn add_security_headers(mut response: Response) -> Response {
    let headers = response.headers_mut();
    for (name, value) in [
        (
            header::CONTENT_SECURITY_POLICY,
            "default-src 'none'; style-src 'self'; script-src 'self'; connect-src 'self'; \
             base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        ),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        // The URL holds the token, so it must not leak through Referer.
        (header::REFERRER_POLICY, "no-referrer"),
        (HeaderName::from_static("cross-origin-resource-policy"), "same-origin"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
    headers.entry(header::CACHE_CONTROL).or_insert(HeaderValue::from_static("no-store"));
    response
}

async fn redirect_to_page(State(context): State<Arc<Context>>) -> Redirect {
    // Relative asset links on the page need the trailing slash.
    Redirect::temporary(&format!("/{}/", context.token.expose()))
}

async fn page(State(context): State<Arc<Context>>) -> Html<String> {
    Html(PAGE_HTML.replace("{{APP_NAME}}", &escape_html(&context.app_name)))
}

fn asset(content_type: &'static str, content: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, content_type)], content)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FileList {
    files: Vec<SharedFile>,
    accepts_uploads: bool,
}

async fn list_files(State(context): State<Arc<Context>>) -> Json<FileList> {
    Json(FileList { files: context.library.list(), accepts_uploads: context.inbox.folder().is_some() })
}

async fn download(
    State(context): State<Arc<Context>>,
    Extension(Client(client)): Extension<Client>,
    Path((_token, id)): Path<(String, String)>,
    method: Method,
    request_headers: HeaderMap,
) -> Response {
    let Some((shared, path)) = context.library.resolve(&id) else {
        return (StatusCode::NOT_FOUND, "This file is no longer shared.").into_response();
    };
    // Error details could contain the laptop path, so they are not sent to the phone.
    let unavailable = || (StatusCode::NOT_FOUND, "The laptop can't read this file any more.").into_response();
    let Ok(mut file) = tokio::fs::File::open(path).await else { return unavailable() };
    let Ok(metadata) = file.metadata().await else { return unavailable() };
    if !metadata.is_file() {
        return unavailable();
    }

    // The file may have changed since it was added, so trust its current size.
    let size = metadata.len();
    let etag = etag(&metadata);
    let text_header = |name| request_headers.get(name).and_then(|v: &HeaderValue| v.to_str().ok());
    // Resuming is only safe if the file is still the one the phone started downloading.
    let range_applies = text_header(header::IF_RANGE).is_none_or(|v| v == etag);
    let range = if range_applies { text_header(header::RANGE) } else { None };

    let mut headers = HeaderMap::new();
    let mut set = |name, value: String| {
        if let Ok(value) = HeaderValue::from_str(&value) {
            headers.insert(name, value);
        }
    };
    set(header::ACCEPT_RANGES, "bytes".into());
    let (status, start, end) = match parse_range(range, size) {
        RangeOutcome::Full => (StatusCode::OK, 0, size),
        RangeOutcome::Partial { start, end } => {
            set(header::CONTENT_RANGE, format!("bytes {start}-{}/{size}", end - 1));
            (StatusCode::PARTIAL_CONTENT, start, end)
        }
        RangeOutcome::Unsatisfiable => {
            set(header::CONTENT_RANGE, format!("bytes */{size}"));
            return (StatusCode::RANGE_NOT_SATISFIABLE, headers).into_response();
        }
    };
    set(header::ETAG, etag);
    set(header::CONTENT_LENGTH, (end - start).to_string());
    // Never a renderable type: a shared HTML file must not run on this origin.
    set(header::CONTENT_TYPE, "application/octet-stream".into());
    set(header::CONTENT_DISPOSITION, content_disposition(&shared.name));
    // Browsers may refuse to resume a "no-store" download.
    set(header::CACHE_CONTROL, "private, no-cache".into());

    if method == Method::HEAD {
        return (status, headers).into_response();
    }
    if start > 0 && file.seek(io::SeekFrom::Start(start)).await.is_err() {
        return unavailable();
    }
    let guard = context.transfers.open(&shared, size, client, start);
    let body = ReaderStream::with_capacity(file.take(end - start), CHUNK_BYTES).map(move |chunk| {
        if let Ok(bytes) = &chunk {
            guard.advance(bytes.len() as u64);
        }
        chunk
    });
    (status, headers, Body::from_stream(body)).into_response()
}

#[derive(Deserialize)]
struct UploadQuery {
    name: String,
}

#[derive(Serialize)]
struct Uploaded {
    /// May differ from the requested name.
    name: String,
}

/// Saves one file, sent as the raw request body.
async fn upload(
    State(context): State<Arc<Context>>,
    Extension(Client(client)): Extension<Client>,
    Query(query): Query<UploadQuery>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let Some(folder) = context.inbox.write_folder() else {
        return (StatusCode::CONFLICT, "The laptop isn't accepting files.").into_response();
    };
    // Browsers always send the size. It is needed to tell a complete file from a cut-off one.
    let size = headers.get(header::CONTENT_LENGTH).and_then(|v| v.to_str().ok()).and_then(|v| v.parse().ok());
    let Some(size) = size else {
        return StatusCode::LENGTH_REQUIRED.into_response();
    };

    let name = sanitize_filename(&query.name);
    let transfer = context.transfers.open_upload(&name, size, client);
    match receive(folder, &name, size, body, |bytes| transfer.advance(bytes)).await {
        Ok(name) => {
            transfer.saved(name.clone());
            (StatusCode::CREATED, Json(Uploaded { name })).into_response()
        }
        Err(UploadError::PhoneLeft) => StatusCode::REQUEST_TIMEOUT.into_response(),
        Err(UploadError::Disk(error)) => {
            // Only the kind of error is shown: the details could contain a laptop path.
            let (status, reason) = match error.kind() {
                io::ErrorKind::StorageFull => {
                    (StatusCode::INSUFFICIENT_STORAGE, "There isn't enough free space in the save folder.")
                }
                io::ErrorKind::FileTooLarge => {
                    (StatusCode::INSUFFICIENT_STORAGE, "The file is too large for the drive with the save folder.")
                }
                io::ErrorKind::NotFound => (StatusCode::INTERNAL_SERVER_ERROR, "The save folder is missing."),
                io::ErrorKind::PermissionDenied => {
                    (StatusCode::INTERNAL_SERVER_ERROR, "The laptop isn't allowed to write to the save folder.")
                }
                _ => (StatusCode::INTERNAL_SERVER_ERROR, "The laptop couldn't save the file."),
            };
            transfer.failed(reason);
            (status, reason).into_response()
        }
    }
}

enum UploadError {
    PhoneLeft,
    Disk(io::Error),
}

impl From<io::Error> for UploadError {
    fn from(error: io::Error) -> Self {
        Self::Disk(error)
    }
}

async fn receive(
    folder: PathBuf,
    name: &str,
    size: u64,
    body: Body,
    on_bytes: impl Fn(u64),
) -> Result<String, UploadError> {
    // From here on, returning early or being aborted deletes the temporary file.
    let mut file = IncomingFile::create(folder, size).await?;
    let mut chunks = body.into_data_stream();
    let mut received = 0;
    loop {
        match tokio::time::timeout(UPLOAD_IDLE_TIMEOUT, chunks.next()).await {
            Ok(Some(Ok(chunk))) => {
                file.write(&chunk).await?;
                received += chunk.len() as u64;
                on_bytes(chunk.len() as u64);
            }
            Ok(None) => break,
            Ok(Some(Err(_))) | Err(_) => return Err(UploadError::PhoneLeft),
        }
    }
    if received != size {
        return Err(UploadError::PhoneLeft);
    }
    Ok(file.save(name).await?)
}

fn etag(metadata: &std::fs::Metadata) -> String {
    let modified = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .unwrap_or_default();
    format!("\"{:x}-{:x}\"", metadata.len(), modified.as_nanos())
}

/// Plain ASCII fallback plus the exact UTF-8 name (RFC 6266).
fn content_disposition(name: &str) -> String {
    const ATTR_CHAR: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'.').remove(b'_').remove(b'~');
    let fallback: String = name
        .chars()
        .map(|c| if c.is_ascii_graphic() && !matches!(c, '"' | '\\' | '%') || c == ' ' { c } else { '_' })
        .collect();
    format!("attachment; filename=\"{fallback}\"; filename*=UTF-8''{}", utf8_percent_encode(name, ATTR_CHAR))
}

fn escape_html(text: &str) -> String {
    text.chars().fold(String::with_capacity(text.len()), |mut out, c| {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
        out
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_disposition_cannot_be_broken_out_of() {
        let value = content_disposition("a\"; x=\"é\r\n.txt");
        assert_eq!(value, "attachment; filename=\"a_; x=____.txt\"; filename*=UTF-8''a%22%3B%20x%3D%22%C3%A9%0D%0A.txt");
        assert!(HeaderValue::from_str(&value).is_ok());
    }

    #[test]
    fn escapes_html() {
        assert_eq!(escape_html("<b a='\"&"), "&lt;b a=&#39;&quot;&amp;");
    }
}
