#[cfg(test)]
mod tests {
    use super::*;

    fn receiver(lifetime: Duration, limit: u64) -> (tempfile::TempDir, Receiver, String, String) {
        let directory = tempfile::tempdir().unwrap();
        let mut receiver = Receiver::default();
        receiver
            .start_at(
                directory.path().to_owned(),
                lifetime,
                limit,
                LanAddress {
                    ip: Ipv4Addr::LOCALHOST,
                    prefix: 8,
                },
                "我的岛 <&>".to_owned(),
                || {},
            )
            .unwrap();
        let url = receiver
            .info()
            .unwrap()
            .url
            .strip_prefix("http://")
            .unwrap();
        let (host, path) = url.split_once('/').unwrap();
        let (host, path) = (host.to_owned(), format!("/{path}"));
        (directory, receiver, host, path)
    }

    fn connect(host: &str) -> TcpStream {
        let socket = TcpStream::connect(host).unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        socket
    }

    fn request(host: &str, head: &str, bytes: &[u8]) -> String {
        let mut socket = connect(host);
        socket.write_all(head.as_bytes()).unwrap();
        socket.write_all(bytes).unwrap();
        let mut response = String::new();
        socket.read_to_string(&mut response).unwrap();
        response
    }

    fn upload_head(host: &str, path: &str, origin: &str, name: &str, len: usize) -> String {
        format!(
            "POST {path}/upload?name={name} HTTP/1.1\r\nHost: {host}\r\nOrigin: {origin}\r\nX-Daozai-Upload: 1\r\nContent-Type: application/octet-stream\r\nContent-Length: {len}\r\n\r\n"
        )
    }

    #[test]
    fn loopback_serves_page_and_streams_files_without_overwriting() {
        let (directory, mut receiver, host, path) = receiver(Duration::from_secs(10), 512_000);
        let response = request(
            &host,
            &format!("GET {path} HTTP/1.1\r\nHost: {host}\r\n\r\n"),
            b"",
        );
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.contains("XMLHttpRequest"));
        assert!(response.contains("<title>我的岛 &lt;&amp;&gt; · 发送到电脑</title>"));
        assert!(response.contains("<p class=\"brand\">我的岛 &lt;&amp;&gt;</p>"));
        let bytes = vec![0xA5; 210_000];
        let origin = format!("http://{host}");
        let name = "%E7%85%A7%E7%89%87.jpg";
        let head = upload_head(&host, &path, &origin, name, bytes.len());
        assert!(request(&host, &head, &bytes).starts_with("HTTP/1.1 201"));
        let head = upload_head(&host, &path, &origin, name, 1);
        assert!(request(&host, &head, &[0x28]).starts_with("HTTP/1.1 201"));
        assert_eq!(fs::read(directory.path().join("照片.jpg")).unwrap(), bytes);
        assert_eq!(
            fs::read(directory.path().join("照片 (2).jpg")).unwrap(),
            [0x28]
        );
        let head = upload_head(&host, &path, &origin, "empty.txt", 0);
        assert!(request(&host, &head, b"").starts_with("HTTP/1.1 201"));
        assert!(fs::read(directory.path().join("empty.txt"))
            .unwrap()
            .is_empty());
        assert!(
            matches!(receiver.poll().as_slice(), [Event::Received(first), Event::Received(second), Event::Received(empty)]
            if first.ends_with("照片.jpg") && second.ends_with("照片 (2).jpg") && empty.ends_with("empty.txt"))
        );
    }

    #[test]
    fn mismatched_hosts_tokens_and_origins_are_rejected_before_writing() {
        let (directory, _receiver, host, path) = receiver(Duration::from_secs(10), 10);
        let origin = format!("http://{host}");
        assert!(request(
            &host,
            &upload_head(&host, "/invalid", &origin, "test", 1),
            b"a"
        )
        .starts_with("HTTP/1.1 404"));
        assert!(request(
            &host,
            &upload_head("rebinding.test", &path, &origin, "test", 1),
            b"a"
        )
        .starts_with("HTTP/1.1 421"));
        assert!(request(
            &host,
            &upload_head(&host, &path, "http://other.test", "test", 1),
            b"a"
        )
        .starts_with("HTTP/1.1 403"));
        assert!(
            request(&host, &upload_head(&host, &path, &origin, "test", 11), b"")
                .starts_with("HTTP/1.1 413")
        );
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn disconnect_and_stop_remove_incomplete_files() {
        let (directory, mut receiver, host, path) = receiver(Duration::from_secs(10), 512_000);
        let head = upload_head(
            &host,
            &path,
            &format!("http://{host}"),
            "partial.txt",
            300_000,
        );

        let mut socket = connect(&host);
        socket.write_all(head.as_bytes()).unwrap();
        socket.write_all(b"some bytes").unwrap();
        wait_until(|| fs::read_dir(directory.path()).unwrap().count() == 1);
        drop(socket);
        wait_until(|| fs::read_dir(directory.path()).unwrap().count() == 0);

        let mut socket = connect(&host);
        socket.write_all(head.as_bytes()).unwrap();
        wait_until(|| fs::read_dir(directory.path()).unwrap().count() == 1);
        receiver.stop();
        assert!(receiver.info().is_none());
        assert!(matches!(receiver.poll().as_slice(), [Event::Stopped]));
        assert!(TcpStream::connect(&host).is_err());
        assert_eq!(fs::read_dir(directory.path()).unwrap().count(), 0);
    }

    #[test]
    fn idle_session_expires_and_closes_the_listener() {
        let (_, mut receiver, host, _) = receiver(Duration::from_millis(120), 512_000);
        wait_until(|| matches!(receiver.poll().as_slice(), [Event::Stopped]));
        assert!(receiver.info().is_none());
        assert!(TcpStream::connect(&host).is_err());
    }

    #[test]
    fn windows_names_are_safe_and_extensions_are_preserved() {
        assert_eq!(
            safe_name("../\\folder:CON.txt\u{0000}"),
            "..__folder_CON.txt_"
        );
        assert_eq!(safe_name("CON .txt"), "_CON .txt");
        assert_eq!(safe_name("com¹"), "_com¹");
        assert_eq!(safe_name(" .. "), "未命名文件");
        assert_eq!(safe_name(".env"), ".env");
        let name = safe_name(&format!("{}.png", "😀".repeat(110)));
        assert!(name.ends_with(".png"));
        assert!(name.encode_utf16().count() <= MAX_FILENAME_UNITS);
    }

    fn wait_until(mut predicate: impl FnMut() -> bool) {
        let end = Instant::now() + Duration::from_secs(2);
        while !predicate() {
            assert!(Instant::now() < end, "timed out waiting for listener state");
            thread::sleep(Duration::from_millis(20));
        }
    }
}
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use base64::Engine as _;
use ring::rand::{SecureRandom, SystemRandom};

const MAX_CLIENTS: usize = 4;
const MAX_PENDING_FILES: usize = 128;
const MAX_HEADER_BYTES: usize = 8192;
const MAX_FILENAME_UNITS: usize = 180;
const SOCKET_TICK: Duration = Duration::from_millis(150);
const LISTENER_TICK: Duration = Duration::from_millis(25);
const HEADER_TIMEOUT: Duration = Duration::from_secs(5);
const BODY_TIMEOUT: Duration = Duration::from_secs(12);

#[derive(Clone, Debug)]
pub(crate) struct Options {
    pub save_dir: PathBuf,
    pub minutes: u16,
    pub file_limit_mib: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            save_dir: PathBuf::new(),
            minutes: 5,
            file_limit_mib: 256,
        }
    }
}

#[derive(Clone)]
pub(crate) struct SessionInfo {
    pub url: String,
    pub expires_at: Instant,
    pub directory: PathBuf,
}

pub(crate) enum Event {
    Received(PathBuf),
    Stopped,
}

#[derive(Default)]
pub(crate) struct Receiver {
    running: Option<Running>,
    pending: Vec<Event>,
}

struct Running {
    session: Arc<Session>,
    thread: JoinHandle<()>,
}

#[derive(Clone, Copy)]
struct LanAddress {
    ip: Ipv4Addr,
    prefix: u8,
}

impl LanAddress {
    fn contains(self, peer: IpAddr) -> bool {
        let IpAddr::V4(peer) = peer else { return false };
        let mask = u32::MAX << (32 - self.prefix);
        u32::from(peer) & mask == u32::from(self.ip) & mask
    }
}

struct Session {
    info: SessionInfo,
    address: LanAddress,
    host: String,
    path: String,
    nonce: String,
    product_name: String,
    file_limit: u64,
    stop: AtomicBool,
    finished: AtomicBool,
    received: Mutex<VecDeque<PathBuf>>,
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Session {
    fn cancelled(&self) -> bool {
        self.stop.load(Ordering::Acquire) || Instant::now() >= self.info.expires_at
    }
}

impl Receiver {
    pub fn start(
        &mut self,
        directory: PathBuf,
        minutes: u16,
        limit_mib: u32,
        product_name: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), String> {
        if minutes == 0 || limit_mib == 0 {
            return Err("接收时长和单文件上限必须大于 0".into());
        }
        self.start_at(
            directory,
            Duration::from_secs(u64::from(minutes) * 60),
            u64::from(limit_mib) * 1024 * 1024,
            local_address()?,
            product_name,
            wake,
        )
    }

    fn start_at(
        &mut self,
        directory: PathBuf,
        lifetime: Duration,
        file_limit: u64,
        address: LanAddress,
        product_name: String,
        wake: impl Fn() + Send + Sync + 'static,
    ) -> Result<(), String> {
        if self.running.is_some() {
            return Err("已有接收会话正在运行".into());
        }
        if !directory.is_absolute() {
            return Err("请选择接收文件夹".into());
        }
        fs::create_dir_all(&directory).map_err(|error| format!("无法创建接收文件夹：{error}"))?;
        temporary_file(&directory)
            .and_then(tempfile::NamedTempFile::close)
            .map_err(|error| format!("接收文件夹无法写入：{error}"))?;

        let random = SystemRandom::new();
        let mut secrets = [0u8; 32];
        random
            .fill(&mut secrets)
            .map_err(|_| "无法生成接收链接".to_owned())?;
        let token = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&secrets[..16]);
        let nonce = base64::engine::general_purpose::STANDARD_NO_PAD.encode(&secrets[16..]);
        let listener = TcpListener::bind(SocketAddrV4::new(address.ip, 0))
            .map_err(|error| format!("无法在局域网开启接收：{error}"))?;
        listener
            .set_nonblocking(true)
            .map_err(|error| format!("无法开启接收：{error}"))?;
        let host = listener
            .local_addr()
            .map_err(|error| error.to_string())?
            .to_string();
        let path = format!("/receive/{token}");
        let info = SessionInfo {
            url: format!("http://{host}{path}"),
            expires_at: Instant::now() + lifetime,
            directory,
        };
        let session = Arc::new(Session {
            info,
            address,
            host,
            path,
            nonce,
            product_name,
            file_limit,
            stop: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            received: Mutex::new(VecDeque::new()),
            wake: Box::new(wake),
        });
        let thread_session = Arc::clone(&session);
        let thread = thread::Builder::new()
            .name("lan-receiver".into())
            .spawn(move || listen(listener, thread_session))
            .map_err(|error| format!("无法启动接收：{error}"))?;
        self.running = Some(Running { session, thread });
        Ok(())
    }

    pub fn info(&self) -> Option<&SessionInfo> {
        self.running.as_ref().map(|running| &running.session.info)
    }

    pub fn stop(&mut self) {
        if let Some(running) = self.running.take() {
            running.session.stop.store(true, Ordering::Release);
            running.thread.thread().unpark();
            let _ = running.thread.join();
            self.pending.extend(
                running
                    .session
                    .received
                    .lock()
                    .unwrap()
                    .drain(..)
                    .map(Event::Received),
            );
            self.pending.push(Event::Stopped);
        }
    }

    pub fn poll(&mut self) -> Vec<Event> {
        if let Some(running) = &self.running {
            if running.session.finished.load(Ordering::Acquire) {
                self.stop();
            } else {
                self.pending.extend(
                    running
                        .session
                        .received
                        .lock()
                        .unwrap()
                        .drain(..)
                        .map(Event::Received),
                );
            }
        }
        std::mem::take(&mut self.pending)
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        self.stop();
    }
}

fn listen(listener: TcpListener, session: Arc<Session>) {
    let mut workers = Vec::<JoinHandle<()>>::new();
    while !session.cancelled() {
        let mut index = 0;
        while index < workers.len() {
            if workers[index].is_finished() {
                let _ = workers.swap_remove(index).join();
            } else {
                index += 1;
            }
        }
        if workers.len() == MAX_CLIENTS {
            thread::park_timeout(LISTENER_TICK);
            continue;
        }
        match listener.accept() {
            Ok((stream, peer)) if session.address.contains(peer.ip()) => {
                let session = Arc::clone(&session);
                if let Ok(worker) = thread::Builder::new()
                    .name("lan-upload".into())
                    .spawn(move || serve(stream, &session))
                {
                    workers.push(worker);
                }
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::park_timeout(LISTENER_TICK)
            }
            Err(_) => break,
        }
    }
    drop(listener);
    session.stop.store(true, Ordering::Release);
    for worker in workers {
        let _ = worker.join();
    }
    session.finished.store(true, Ordering::Release);
    (session.wake)();
}

fn serve(mut socket: TcpStream, session: &Session) {
    if socket.set_read_timeout(Some(SOCKET_TICK)).is_err()
        || socket.set_write_timeout(Some(SOCKET_TICK)).is_err()
    {
        return;
    }
    let mut buffer = [0u8; MAX_HEADER_BYTES];
    let mut filled = 0;
    let deadline = Instant::now() + HEADER_TIMEOUT;
    loop {
        if filled == buffer.len() {
            let _ = respond(
                &mut socket,
                "431 Request Header Fields Too Large",
                "请求头过大",
            );
            return;
        }
        match read_until(&mut socket, &mut buffer[filled..], session, deadline) {
            Ok(0) | Err(_) => return,
            Ok(size) => filled += size,
        }
        let mut fields = [httparse::EMPTY_HEADER; 32];
        let mut request = httparse::Request::new(&mut fields);
        match request.parse(&buffer[..filled]) {
            Ok(httparse::Status::Complete(end)) => {
                let _ = handle_request(&mut socket, session, &request, &buffer[end..filled]);
                return;
            }
            Ok(httparse::Status::Partial) => {}
            Err(_) => {
                let _ = respond(&mut socket, "400 Bad Request", "请求格式无效");
                return;
            }
        }
    }
}

fn read_until(
    socket: &mut TcpStream,
    buffer: &mut [u8],
    session: &Session,
    deadline: Instant,
) -> io::Result<usize> {
    loop {
        if session.cancelled() || Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "receiving session or socket timed out",
            ));
        }
        match socket.read(buffer) {
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                        | io::ErrorKind::Interrupted
                ) => {}
            result => return result,
        }
    }
}

fn header<'a>(headers: &[httparse::Header<'a>], name: &str) -> Result<Option<&'a [u8]>, ()> {
    let mut values = headers
        .iter()
        .filter(|field| field.name.eq_ignore_ascii_case(name));
    let value = values.next().map(|field| field.value);
    if values.next().is_some() {
        Err(())
    } else {
        Ok(value)
    }
}

fn handle_request(
    socket: &mut TcpStream,
    session: &Session,
    request: &httparse::Request<'_, '_>,
    buffered_body: &[u8],
) -> io::Result<()> {
    let field = |name| header(request.headers, name);
    if field("Host") != Ok(Some(session.host.as_bytes())) {
        return respond(socket, "421 Misdirected Request", "请打开电脑上显示的接收链接");
    }
    if session.cancelled() {
        return respond(socket, "410 Gone", "接收已结束");
    }
    let url = request.path.unwrap_or_default();
    if request.method == Some("GET") && url == session.path {
        return serve_page(socket, session);
    }
    let query = url.split_once('?').and_then(|(path, query)| {
        (path.strip_prefix(&session.path) == Some("/upload")).then_some(query)
    });
    let (Some("POST"), Some(query)) = (request.method, query) else {
        return respond(socket, "404 Not Found", "接收链接无效或已结束");
    };
    let origin = format!("http://{}", session.host);
    let same_origin = match field("Origin") {
        Ok(Some(value)) => value == origin.as_bytes(),
        Ok(None) => field("Referer") == Ok(Some(session.info.url.as_bytes())),
        Err(()) => false,
    };
    if !same_origin
        || !matches!(field("Sec-Fetch-Site"), Ok(None | Some(b"same-origin")))
        || field("X-Daozai-Upload") != Ok(Some(b"1"))
    {
        return respond(socket, "403 Forbidden", "请从接收页面选择文件");
    }
    if field("Transfer-Encoding") != Ok(None)
        || field("Expect") != Ok(None)
        || field("Content-Type") != Ok(Some(b"application/octet-stream"))
    {
        return respond(socket, "400 Bad Request", "请求格式无效");
    }
    let Some(length) = field("Content-Length").ok().flatten().and_then(|value| {
        let value = std::str::from_utf8(value).ok()?;
        if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
            return None;
        }
        value.parse::<u64>().ok()
    }) else {
        return respond(socket, "411 Length Required", "无法读取文件大小");
    };
    if length > session.file_limit {
        return respond(
            socket,
            "413 Content Too Large",
            "文件超过单个文件的大小上限",
        );
    }
    if buffered_body.len() as u64 > length {
        return respond(socket, "400 Bad Request", "文件大小与请求不符");
    }
    let mut parameters = url::form_urlencoded::parse(query.as_bytes());
    let Some((key, value)) = parameters.next() else {
        return respond(socket, "400 Bad Request", "缺少文件名");
    };
    if key != "name" || parameters.next().is_some() {
        return respond(socket, "400 Bad Request", "请求格式无效");
    }
    let filename = safe_name(&value);
    let mut partial = match temporary_file(&session.info.directory) {
        Ok(file) => file,
        Err(_) => return respond(socket, "507 Insufficient Storage", "电脑无法写入接收文件夹"),
    };
    if partial.write_all(buffered_body).is_err() {
        return respond(socket, "507 Insufficient Storage", "电脑无法写入文件");
    }
    let mut remaining = length - buffered_body.len() as u64;
    let mut chunk = [0u8; 64 * 1024];
    while remaining > 0 {
        let read_size = remaining.min(chunk.len() as u64) as usize;
        let count = read_until(
            socket,
            &mut chunk[..read_size],
            session,
            Instant::now() + BODY_TIMEOUT,
        )?;
        if count == 0 {
            return Ok(());
        }
        if partial.write_all(&chunk[..count]).is_err() {
            return respond(socket, "507 Insufficient Storage", "电脑无法写入文件");
        }
        remaining -= count as u64;
    }
    if partial.as_file().sync_all().is_err() {
        return respond(socket, "507 Insufficient Storage", "电脑无法保存文件");
    }
    let saved = {
        let mut events = session.received.lock().unwrap();
        if session.cancelled() {
            return respond(socket, "410 Gone", "接收已结束");
        }
        if events.len() == MAX_PENDING_FILES {
            return respond(
                socket,
                "503 Service Unavailable",
                "电脑正在处理已接收的文件，请稍后重试",
            );
        }
        match persist(partial, &session.info.directory, &filename) {
            Ok(path) => {
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                events.push_back(path);
                name
            }
            Err(_) => return respond(socket, "507 Insufficient Storage", "电脑无法保存文件"),
        }
    };
    (session.wake)();
    respond(socket, "201 Created", &saved)
}

fn temporary_file(directory: &Path) -> io::Result<tempfile::NamedTempFile> {
    tempfile::Builder::new()
        .prefix(".daozai-upload-")
        .suffix(".part")
        .tempfile_in(directory)
}

fn persist(
    mut partial: tempfile::NamedTempFile,
    directory: &Path,
    name: &str,
) -> io::Result<PathBuf> {
    let (stem, ext) = filename_parts(name);
    for number in 1..=9999 {
        let candidate = if number == 1 {
            directory.join(name)
        } else {
            directory.join(format!("{stem} ({number}){ext}"))
        };
        match partial.persist_noclobber(&candidate) {
            Ok(_) => return Ok(candidate),
            Err(error)
                if error.error.kind() == io::ErrorKind::AlreadyExists
                    || fs::symlink_metadata(&candidate).is_ok() =>
            {
                partial = error.file
            }
            Err(error) => return Err(error.error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "could not choose an unused file name",
    ))
}

fn safe_name(name: &str) -> String {
    let filtered: String = name.chars().map(|character| {
        if character.is_control() || matches!(character, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}') {
            '_'
        } else {
            character
        }
    }).collect();
    let name = filtered
        .trim_start()
        .trim_end_matches(|character: char| character == '.' || character.is_whitespace());
    if name.is_empty() {
        return "未命名文件".into();
    }
    let first_component = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let serial_device = ["COM", "LPT"].iter().any(|prefix| {
        first_component.strip_prefix(prefix).is_some_and(|serial| {
            matches!(
                serial,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    });
    let reserved = serial_device
        || matches!(
            first_component.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        );
    let (stem, ext) = filename_parts(name);
    let mut result = String::new();
    if reserved {
        result.push('_');
    }
    let mut budget = MAX_FILENAME_UNITS - result.len() - ext.encode_utf16().count();
    for character in stem.chars() {
        if character.len_utf16() > budget {
            break;
        }
        result.push(character);
        budget -= character.len_utf16();
    }
    if ext.is_empty() {
        result.truncate(
            result
                .trim_end_matches(|character: char| character == '.' || character.is_whitespace())
                .len(),
        );
    }
    result.push_str(ext);
    if result.is_empty() {
        "未命名文件".into()
    } else {
        result
    }
}

fn filename_parts(name: &str) -> (&str, &str) {
    if let Some(dot) = name.rfind('.') {
        if dot > 0 && name[dot..].encode_utf16().count() <= 20 {
            return name.split_at(dot);
        }
    }
    (name, "")
}

fn serve_page(socket: &mut TcpStream, session: &Session) -> io::Result<()> {
    let product_name = session.product_name.replace('&', "&amp;")
        .replace('<', "&lt;").replace('>', "&gt;");
    let page = include_str!("lan_upload.html")
        .replace("{{NONCE}}", &session.nonce)
        .replace("{{FILE_LIMIT}}", &session.file_limit.to_string())
        .replace("{{PRODUCT_NAME}}", &product_name);
    let policy = format!("default-src 'none'; script-src 'nonce-{}'; style-src 'nonce-{}'; connect-src 'self'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'", session.nonce, session.nonce);
    write_response(socket, "200 OK", "text/html; charset=utf-8", &policy, &page)
}

fn respond(socket: &mut TcpStream, status: &str, body: &str) -> io::Result<()> {
    write_response(
        socket,
        status,
        "text/plain; charset=utf-8",
        "default-src 'none'; frame-ancestors 'none'",
        body,
    )
}

fn write_response(
    socket: &mut TcpStream,
    status: &str,
    content_type: &str,
    csp: &str,
    body: &str,
) -> io::Result<()> {
    write!(socket, "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\nX-Frame-Options: DENY\r\nReferrer-Policy: same-origin\r\nContent-Security-Policy: {csp}\r\n\r\n", body.len())?;
    socket.write_all(body.as_bytes())
}

#[cfg(windows)]
fn local_address() -> Result<LanAddress, String> {
    use std::mem::{size_of, MaybeUninit};
    use windows::Win32::Foundation::{ERROR_BUFFER_OVERFLOW, NO_ERROR};
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GetIfEntry2, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, IF_TYPE_ETHERNET_CSMACD, IF_TYPE_IEEE80211,
        IP_ADAPTER_ADDRESSES_LH, MIB_IF_ROW2,
    };
    use windows::Win32::NetworkManagement::Ndis::IfOperStatusUp;
    use windows::Win32::Networking::WinSock::{IpDadStatePreferred, AF_INET, SOCKADDR_IN};

    let unavailable = || "未找到可用的局域网 IPv4 地址。请连接 Wi-Fi 或有线网络。".to_owned();
    let mut bytes = 15_360u32;
    let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
    for _ in 0..3 {
        if bytes > 1_048_576 {
            break;
        }
        let count = (bytes as usize).div_ceil(size_of::<IP_ADAPTER_ADDRESSES_LH>());
        let mut buffer = vec![MaybeUninit::<IP_ADAPTER_ADDRESSES_LH>::uninit(); count];
        let head = buffer.as_mut_ptr().cast::<IP_ADAPTER_ADDRESSES_LH>();
        // The aligned buffer owns the returned structs and linked pointers for the whole walk.
        let result = unsafe {
            GetAdaptersAddresses(u32::from(AF_INET.0), flags, None, Some(head), &mut bytes)
        };
        if result == ERROR_BUFFER_OVERFLOW.0 {
            continue;
        }
        if result != NO_ERROR.0 {
            break;
        }

        let mut best = None;
        let mut current = head;
        while let Some(adapter) = unsafe { current.as_ref() } {
            current = adapter.Next;
            if adapter.OperStatus != IfOperStatusUp
                || !matches!(adapter.IfType, IF_TYPE_ETHERNET_CSMACD | IF_TYPE_IEEE80211)
            {
                continue;
            }
            let mut row = MIB_IF_ROW2 {
                InterfaceLuid: adapter.Luid,
                ..Default::default()
            };
            // MIB_IF_ROW2.InterfaceAndOperStatusFlags starts with the HardwareInterface bit.
            const HARDWARE_INTERFACE: u8 = 1;
            if unsafe { GetIfEntry2(&mut row) } != NO_ERROR
                || row.InterfaceAndOperStatusFlags._bitfield & HARDWARE_INTERFACE == 0
            {
                continue;
            }
            let mut unicast = adapter.FirstUnicastAddress;
            while let Some(address) = unsafe { unicast.as_ref() } {
                unicast = address.Next;
                let prefix = address.OnLinkPrefixLength;
                if address.DadState != IpDadStatePreferred
                    || !(1..=31).contains(&prefix)
                    || address.Address.iSockaddrLength < size_of::<SOCKADDR_IN>() as i32
                {
                    continue;
                }
                let Some(sockaddr) =
                    (unsafe { address.Address.lpSockaddr.cast::<SOCKADDR_IN>().as_ref() })
                else {
                    continue;
                };
                if sockaddr.sin_family != AF_INET {
                    continue;
                }
                let ip = Ipv4Addr::from(unsafe { sockaddr.sin_addr.S_un.S_addr }.to_ne_bytes());
                if ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast()
                {
                    continue;
                }

                let rank = (
                    ip.is_link_local(),
                    adapter.IfType != IF_TYPE_IEEE80211,
                    adapter.Ipv4Metric,
                );
                if best.as_ref().is_none_or(|(prior, _)| rank < *prior) {
                    best = Some((rank, LanAddress { ip, prefix }));
                }
            }
        }
        return best.map(|(_, address)| address).ok_or_else(unavailable);
    }
    Err(unavailable())
}

#[cfg(not(windows))]
fn local_address() -> Result<LanAddress, String> {
    Err("局域网接收目前支持 Windows。".into())
}
