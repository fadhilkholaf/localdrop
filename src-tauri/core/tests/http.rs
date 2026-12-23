//! Exercises a real server over TCP, as a phone would.

use std::{
    net::{Ipv4Addr, SocketAddr},
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use share_core::{CheckedFolder, Direction, Inbox, Library, Progress, Session, SessionConfig, StartError, TransferState};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

struct Share {
    session: Session,
    library: Arc<Library>,
    inbox: Arc<Inbox>,
    updates: Arc<Mutex<Vec<Progress>>>,
    addr: SocketAddr,
    token: String,
}

async fn share(paths: &[&Path]) -> Share {
    let library = Arc::new(Library::default());
    assert!(library.add(paths.iter().map(|p| p.to_path_buf())).is_empty());
    let inbox = Arc::new(Inbox::default());
    let updates = Arc::new(Mutex::new(Vec::new()));
    let sink = updates.clone();
    let session = Session::start(SessionConfig {
        address: Ipv4Addr::LOCALHOST,
        app_name: "Test <App>".into(),
        library: library.clone(),
        inbox: inbox.clone(),
        on_progress: Box::new(move |p| sink.lock().unwrap().push(p)),
    })
    .await
    .unwrap();
    let rest = session.url().strip_prefix("http://").unwrap();
    let (addr, token) = rest.trim_end_matches('/').split_once('/').unwrap();
    let (addr, token) = (addr.parse().unwrap(), token.to_owned());
    Share { session, library, inbox, updates, addr, token }
}

struct Reply {
    status: u16,
    head: String,
    body: Vec<u8>,
}

impl Reply {
    fn header(&self, name: &str) -> Option<&str> {
        self.head.lines().skip(1).find_map(|line| {
            let (key, value) = line.split_once(':')?;
            key.eq_ignore_ascii_case(name).then(|| value.trim())
        })
    }

    fn text(&self) -> &str {
        std::str::from_utf8(&self.body).unwrap()
    }
}

/// Sends the path exactly as given, unlike HTTP clients that normalize `..` away.
async fn send(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)]) -> Reply {
    let mut socket = TcpStream::connect(addr).await.unwrap();
    let extra: String = headers.iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
    let request = format!("{method} {path} HTTP/1.1\r\nHost: test\r\nConnection: close\r\n{extra}\r\n");
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    timeout(Duration::from_secs(20), socket.read_to_end(&mut raw)).await.unwrap().unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").expect("complete response head");
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    Reply { status, head, body: raw[split + 4..].to_vec() }
}

impl Share {
    async fn get(&self, path: &str, headers: &[(&str, &str)]) -> Reply {
        send(self.addr, "GET", &format!("/{}{path}", self.token), headers).await
    }

    fn file_path(&self) -> String {
        format!("/files/{}", self.library.list()[0].id)
    }

    /// An upload is listed as active slightly before its file exists; received bytes prove it does.
    async fn wait_for_bytes(&self) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while self.session.progress().transfers.last().is_none_or(|t| t.done == 0) {
            assert!(Instant::now() < deadline, "no data arrived");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }

    async fn wait_for(&self, state: TransferState) -> Progress {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let progress = self.session.progress();
            if progress.transfers.last().is_some_and(|t| t.state == state) {
                return progress;
            }
            assert!(Instant::now() < deadline, "never became {state:?}: {progress:?}");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}

fn write_file(dir: &Path, name: &str, content: &[u8]) -> std::path::PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, content).unwrap();
    path
}

#[tokio::test]
async fn every_route_requires_the_token() {
    let dir = tempfile::tempdir().unwrap();
    let share = share(&[&write_file(dir.path(), "secret-name.txt", b"secret-content")]).await;
    let file = share.file_path();
    let routes = ["", "/", "/style.css", "/app.js", "/api/files", &file, "/unknown", "/files/unknown", "/uploads", "/uploads?name=x"];

    let mut wrong_token = share.token.clone();
    let last = if wrong_token.pop() == Some('A') { 'B' } else { 'A' };
    wrong_token.push(last);
    let other_session = self::share(&[]).await;
    let short_token = &share.token[..share.token.len() - 1];

    for route in routes {
        for prefix in ["", "/wrong", &format!("/{wrong_token}"), &format!("/{short_token}"), &format!("/{}", other_session.token), &format!("//{}", share.token)] {
            for method in ["GET", "HEAD", "POST", "PUT", "OPTIONS"] {
                let path = if prefix.is_empty() && route.is_empty() { "/".into() } else { format!("{prefix}{route}") };
                let reply = send(share.addr, method, &path, &[]).await;
                assert_eq!(reply.status, 404, "{method} {route}");
                let body = reply.text();
                assert!(!body.contains("secret") && !reply.head.contains(&share.token), "{method} {route}");
                if method == "GET" {
                    assert!(body.contains("This link isn't active"), "{route}");
                }
            }
        }
    }
    // Rejected visitors must not look like a connected phone, or start transfers.
    assert_eq!(share.session.progress(), Progress::default());

    for (route, status) in [("", 307), ("/", 200), ("/style.css", 200), ("/app.js", 200), ("/api/files", 200), (&*file, 200), ("/unknown", 404)] {
        assert_eq!(share.get(route, &[]).await.status, status, "{route}");
    }
    assert!(share.session.progress().phone_connected);
}

#[tokio::test]
async fn token_elsewhere_in_the_request_is_not_accepted() {
    let share = share(&[]).await;
    for path in [format!("/api/files?token={}", share.token), format!("/x/{}/api/files", share.token)] {
        let cookie = format!("token={}", share.token);
        assert_eq!(send(share.addr, "GET", &path, &[("Cookie", &cookie)]).await.status, 404);
    }
}

#[tokio::test]
async fn page_is_self_contained_and_locked_down() {
    let share = share(&[]).await;
    let page = share.get("/", &[]).await;
    assert!(page.text().contains("<h1>Test &lt;App&gt;</h1>"));
    assert_eq!(page.header("referrer-policy"), Some("no-referrer"));
    assert_eq!(page.header("cache-control"), Some("no-store"));
    assert!(page.header("content-security-policy").unwrap().starts_with("default-src 'none'"));
    for route in ["/", "/style.css", "/app.js"] {
        let reply = share.get(route, &[]).await;
        assert!(!reply.text().contains("http://") && !reply.text().contains("https://"), "{route} loads something remote");
    }
}

#[tokio::test]
async fn laptop_paths_are_neither_exposed_nor_accepted() {
    let dir = tempfile::tempdir().unwrap();
    let path = write_file(dir.path(), "a.txt", b"hello");
    write_file(dir.path(), "private.txt", b"private");
    let share = share(&[&path]).await;

    let list = share.get("/api/files", &[]).await;
    let json: serde_json::Value = serde_json::from_slice(&list.body).unwrap();
    let id = share.library.list()[0].id.clone();
    assert_eq!(json, serde_json::json!({ "files": [{ "id": id, "name": "a.txt", "size": 5 }], "acceptsUploads": false }));

    let absolute: String = path.to_str().unwrap().bytes().map(|b| format!("%{b:02X}")).collect();
    for attempt in ["a.txt", "0", "..%2Fprivate.txt", "../private.txt", "..%5Cprivate.txt", &absolute, &format!("{id}/../private.txt"), &format!("{id}%00")] {
        let reply = share.get(&format!("/files/{attempt}"), &[]).await;
        assert_eq!(reply.status, 404, "{attempt}");
        assert!(!reply.text().contains("private"), "{attempt}");
    }

    std::fs::remove_file(&path).unwrap();
    let gone = share.get(&share.file_path(), &[]).await;
    assert_eq!(gone.status, 404);
    assert!(!gone.text().contains("a.txt"));
}

#[tokio::test]
async fn downloads_a_whole_file_and_reports_progress() {
    let dir = tempfile::tempdir().unwrap();
    let content: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let share = share(&[&write_file(dir.path(), "naïve 📷.bin", &content)]).await;

    let head = send(share.addr, "HEAD", &format!("/{}{}", share.token, share.file_path()), &[]).await;
    assert_eq!((head.status, head.header("content-length"), head.body.len()), (200, Some("3000000"), 0));
    assert!(share.session.progress().transfers.is_empty(), "HEAD is not a transfer");

    let reply = share.get(&share.file_path(), &[]).await;
    assert_eq!(reply.status, 200);
    assert!(reply.body == content);
    assert_eq!(reply.header("accept-ranges"), Some("bytes"));
    assert_eq!(reply.header("content-type"), Some("application/octet-stream"));
    assert_eq!(
        reply.header("content-disposition"),
        Some("attachment; filename=\"na_ve _.bin\"; filename*=UTF-8''na%C3%AFve%20%F0%9F%93%B7.bin")
    );

    let progress = share.wait_for(TransferState::Completed).await;
    assert_eq!((progress.transfers.len(), progress.transfers[0].done), (1, 3_000_000));
    tokio::time::sleep(Duration::from_millis(600)).await;
    let updates = share.updates.lock().unwrap();
    assert_eq!(updates.last(), Some(&progress));
    assert!(updates.len() <= 4, "progress is throttled, got {} updates", updates.len());
}

#[tokio::test]
async fn range_requests() {
    let dir = tempfile::tempdir().unwrap();
    let share = share(&[&write_file(dir.path(), "digits.txt", b"0123456789")]).await;
    let path = share.file_path();

    for (range, body, content_range) in [
        ("bytes=0-3", "0123", "bytes 0-3/10"),
        ("bytes=4-", "456789", "bytes 4-9/10"),
        ("bytes=-2", "89", "bytes 8-9/10"),
        ("bytes=8-99", "89", "bytes 8-9/10"),
    ] {
        let reply = share.get(&path, &[("Range", range)]).await;
        assert_eq!((reply.status, reply.text()), (206, body), "{range}");
        assert_eq!(reply.header("content-range"), Some(content_range));
        assert_eq!(reply.header("content-length"), Some(body.len().to_string().as_str()));
    }

    let beyond = share.get(&path, &[("Range", "bytes=10-")]).await;
    assert_eq!((beyond.status, beyond.header("content-range")), (416, Some("bytes */10")));
    for ignored in ["bytes=5-2", "bytes=0-1,3-4", "nonsense"] {
        let reply = share.get(&path, &[("Range", ignored)]).await;
        assert_eq!((reply.status, reply.text()), (200, "0123456789"), "{ignored}");
    }
}

#[tokio::test]
async fn resuming_a_changed_file_starts_over() {
    let dir = tempfile::tempdir().unwrap();
    let file = write_file(dir.path(), "a.txt", b"0123456789");
    let share = share(&[&file]).await;
    let path = share.file_path();
    let etag = share.get(&path, &[]).await.header("etag").unwrap().to_owned();

    let resumed = share.get(&path, &[("Range", "bytes=5-"), ("If-Range", &etag)]).await;
    assert_eq!((resumed.status, resumed.text()), (206, "56789"));

    std::fs::write(&file, "a different file").unwrap();
    let restarted = share.get(&path, &[("Range", "bytes=5-"), ("If-Range", &etag)]).await;
    assert_eq!((restarted.status, restarted.text()), (200, "a different file"));
}

#[tokio::test]
async fn ranges_work_past_4_gib() {
    // On the project's drive: this reserves 5 GiB, though it writes almost nothing.
    let dir = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let path = dir.path().join("huge.bin");
    let size = 5u64 << 30;
    std::fs::File::create(&path).unwrap().set_len(size).unwrap();
    let share = share(&[&path]).await;

    let start = size - 3;
    let reply = share.get(&share.file_path(), &[("Range", &format!("bytes={start}-"))]).await;
    assert_eq!((reply.status, reply.body.len()), (206, 3));
    assert_eq!(reply.header("content-range"), Some(format!("bytes {start}-{}/{size}", size - 1).as_str()));
}

#[tokio::test]
async fn stopping_ends_active_transfers_and_invalidates_the_url() {
    const SIZE: u64 = 200 << 20;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.bin");
    std::fs::File::create(&path).unwrap().set_len(SIZE).unwrap();
    let share = share(&[&path]).await;
    let request_path = format!("/{}{}", share.token, share.file_path());

    // Start a download and read only its beginning, leaving the rest in flight.
    let mut phone = TcpStream::connect(share.addr).await.unwrap();
    phone.write_all(format!("GET {request_path} HTTP/1.1\r\nHost: test\r\n\r\n").as_bytes()).await.unwrap();
    phone.read_exact(&mut [0; 100_000]).await.unwrap();
    // An idle connection must not hold up stopping either.
    let mut idle = TcpStream::connect(share.addr).await.unwrap();
    share.wait_for(TransferState::Active).await;

    let (addr, old_token) = (share.addr, share.token.clone());
    let progress = timeout(Duration::from_secs(2), share.session.stop()).await.expect("stops promptly");
    assert_eq!(progress.transfers[0].state, TransferState::Cancelled);
    assert!(progress.transfers[0].done < SIZE);

    // The phone sees a truncated download, not a complete one.
    let mut received = 100_000;
    let mut buffer = vec![0; 1 << 16];
    while let Ok(Ok(n @ 1..)) = timeout(Duration::from_secs(2), phone.read(&mut buffer)).await {
        received += n as u64;
    }
    assert!(received < SIZE);
    assert!(matches!(timeout(Duration::from_secs(2), idle.read(&mut buffer)).await, Ok(Ok(0) | Err(_))));

    let refused = timeout(Duration::from_secs(5), TcpStream::connect(addr)).await;
    assert!(!matches!(refused, Ok(Ok(_))), "the port is closed");

    // The old token is useless in a new session as well.
    let next = self::share(&[&path]).await;
    assert_ne!(next.token, old_token);
    assert_eq!(send(next.addr, "GET", &format!("/{old_token}/api/files"), &[]).await.status, 404);
}

#[tokio::test]
async fn a_dropped_connection_is_reported_as_interrupted() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.bin");
    std::fs::File::create(&path).unwrap().set_len(200 << 20).unwrap();
    let share = share(&[&path]).await;

    let mut phone = TcpStream::connect(share.addr).await.unwrap();
    let request = format!("GET /{}{} HTTP/1.1\r\nHost: test\r\n\r\n", share.token, share.file_path());
    phone.write_all(request.as_bytes()).await.unwrap();
    phone.read_exact(&mut [0; 1000]).await.unwrap();
    drop(phone);
    share.wait_for(TransferState::Interrupted).await;
}

#[tokio::test]
async fn refuses_to_listen_on_all_adapters() {
    let result = Session::start(SessionConfig {
        address: Ipv4Addr::UNSPECIFIED,
        app_name: String::new(),
        library: Arc::default(),
        inbox: Arc::default(),
        on_progress: Box::new(|_| {}),
    })
    .await;
    assert!(matches!(result, Err(StartError::AddressNotAllowed)));
}

async fn upload(share: &Share, name: &str, content: &[u8]) -> Reply {
    let mut phone = begin_upload(share, name, content.len() as u64).await;
    phone.write_all(content).await.unwrap();
    let mut raw = Vec::new();
    timeout(Duration::from_secs(10), phone.read_to_end(&mut raw)).await.unwrap().unwrap();
    let split = raw.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8(raw[..split].to_vec()).unwrap();
    Reply { status: head.split(' ').nth(1).unwrap().parse().unwrap(), head, body: raw[split + 4..].to_vec() }
}

/// Sends the request head only, promising `size` bytes.
async fn begin_upload(share: &Share, name: &str, size: u64) -> TcpStream {
    let name: String = name.bytes().map(|b| format!("%{b:02X}")).collect();
    let mut phone = TcpStream::connect(share.addr).await.unwrap();
    let head = format!(
        "POST /{}/uploads?name={name} HTTP/1.1\r\nHost: test\r\nConnection: close\r\nContent-Length: {size}\r\n\r\n",
        share.token
    );
    phone.write_all(head.as_bytes()).await.unwrap();
    phone
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<_> =
        std::fs::read_dir(folder).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    names.sort();
    names
}

async fn wait_until_empty(folder: &Path) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !names(folder).is_empty() {
        assert!(Instant::now() < deadline, "left behind: {:?}", names(folder));
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn uploads_need_a_save_folder() {
    let share = share(&[]).await;
    assert_eq!(upload(&share, "a.txt", b"").await.status, 409);

    let folder = tempfile::tempdir().unwrap();
    share.inbox.set_folder(CheckedFolder::check(folder.path().to_owned()).unwrap());
    let list: serde_json::Value = serde_json::from_slice(&share.get("/api/files", &[]).await.body).unwrap();
    assert_eq!(list, serde_json::json!({ "files": [], "acceptsUploads": true }), "the folder path is not sent");
    assert_eq!(upload(&share, "a.txt", b"").await.status, 201);

    share.inbox.clear_folder();
    assert_eq!(upload(&share, "b.txt", b"").await.status, 409);
    assert_eq!(names(folder.path()), ["a.txt"]);
}

#[tokio::test]
async fn uploads_are_saved_intact_and_never_overwrite() {
    let folder = tempfile::tempdir().unwrap();
    write_file(folder.path(), "photo.jpg", b"already here");
    let share = share(&[]).await;
    share.inbox.set_folder(CheckedFolder::check(folder.path().to_owned()).unwrap());

    let content: Vec<u8> = (0..3_000_000u32).map(|i| (i % 251) as u8).collect();
    let reply = upload(&share, "photo.jpg", &content).await;
    assert_eq!((reply.status, reply.text()), (201, r#"{"name":"photo (1).jpg"}"#));
    assert_eq!(upload(&share, "photo.jpg", b"third").await.text(), r#"{"name":"photo (2).jpg"}"#);

    assert_eq!(names(folder.path()), ["photo (1).jpg", "photo (2).jpg", "photo.jpg"]);
    assert_eq!(std::fs::read(folder.path().join("photo.jpg")).unwrap(), b"already here");
    assert!(std::fs::read(folder.path().join("photo (1).jpg")).unwrap() == content);

    let transfer = &share.wait_for(TransferState::Completed).await.transfers[0];
    assert_eq!((transfer.direction, transfer.done), (Direction::ToLaptop, 3_000_000));
    assert_eq!(transfer.name, "photo (1).jpg");
}

#[tokio::test]
async fn uploads_cannot_leave_the_save_folder() {
    let outer = tempfile::tempdir().unwrap();
    let folder = outer.path().join("inbox");
    std::fs::create_dir(&folder).unwrap();
    let share = share(&[]).await;
    share.inbox.set_folder(CheckedFolder::check(folder.clone()).unwrap());

    let absolute = outer.path().join("absolute.txt");
    for (name, saved) in [
        ("../up.txt", "up.txt"),
        (r"..\..\back.txt", "back.txt"),
        (absolute.to_str().unwrap(), "absolute.txt"),
        ("NUL.txt", "_NUL.txt"),
        ("stream.txt:hidden", "stream.txt_hidden"),
        ("..", "file"),
        ("", "file (1)"),
    ] {
        let reply = upload(&share, name, b"x").await;
        assert_eq!((reply.status, reply.text()), (201, format!(r#"{{"name":"{saved}"}}"#).as_str()), "{name}");
        assert_eq!(std::fs::read(folder.join(saved)).unwrap(), b"x", "{name}");
    }
    assert_eq!(names(outer.path()), ["inbox"]);
    assert_eq!(names(&folder).len(), 7);
}

#[tokio::test]
async fn an_upload_cut_off_by_the_phone_leaves_nothing() {
    let folder = tempfile::tempdir().unwrap();
    let share = share(&[]).await;
    share.inbox.set_folder(CheckedFolder::check(folder.path().to_owned()).unwrap());

    let mut phone = begin_upload(&share, "big.bin", 50 << 20).await;
    phone.write_all(&[7; 2_000_000]).await.unwrap();
    share.wait_for_bytes().await;
    let partial = names(folder.path());
    assert!(partial.len() == 1 && partial[0].ends_with(".part"), "{partial:?}");
    drop(phone);
    share.wait_for(TransferState::Interrupted).await;
    wait_until_empty(folder.path()).await;
}

#[tokio::test]
async fn stopping_cancels_uploads_and_deletes_partial_files() {
    let folder = tempfile::tempdir().unwrap();
    let share = share(&[]).await;
    share.inbox.set_folder(CheckedFolder::check(folder.path().to_owned()).unwrap());

    let mut phone = begin_upload(&share, "big.bin", 50 << 20).await;
    phone.write_all(&[7; 2_000_000]).await.unwrap();
    share.wait_for_bytes().await;
    let progress = timeout(Duration::from_secs(2), share.session.stop()).await.expect("stops promptly");
    assert_eq!(progress.transfers[0].state, TransferState::Cancelled);
    wait_until_empty(folder.path()).await;
}

#[tokio::test]
async fn a_missing_save_folder_is_reported_without_its_path() {
    let outer = tempfile::tempdir().unwrap();
    let folder = outer.path().join("private-folder");
    std::fs::create_dir(&folder).unwrap();
    let share = share(&[]).await;
    share.inbox.set_folder(CheckedFolder::check(folder.clone()).unwrap());
    std::fs::remove_dir(&folder).unwrap();

    let reply = upload(&share, "a.txt", b"").await;
    assert_eq!((reply.status, reply.text()), (500, "The save folder is missing."));
    let transfer = &share.wait_for(TransferState::Failed).await.transfers[0];
    assert_eq!(transfer.error, Some("The save folder is missing."));
}

// Only Windows reserves the space up front.
#[cfg(windows)]
#[tokio::test]
async fn an_upload_too_big_for_the_disk_fails_before_sending() {
    let folder = tempfile::tempdir().unwrap();
    let share = share(&[]).await;
    share.inbox.set_folder(CheckedFolder::check(folder.path().to_owned()).unwrap());
    // Only the head is sent: the answer must come without waiting for the body.
    let mut phone = begin_upload(&share, "huge.bin", 1 << 60).await;
    let mut reply = [0; 12];
    timeout(Duration::from_secs(5), phone.read_exact(&mut reply)).await.unwrap().unwrap();
    assert!(reply.starts_with(b"HTTP/1.1 50"), "{:?}", String::from_utf8_lossy(&reply));
    share.wait_for(TransferState::Failed).await;
    wait_until_empty(folder.path()).await;
}
