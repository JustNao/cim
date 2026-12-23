//! The agent's control channel (§19.4, `docs/arch/layers.md`): one private
//! endpoint per user and machine, which the running cim listens on and an
//! agent's `cim --mcp` bridge connects to. Newline-delimited JSON: one request
//! per line, its answer on one line.
//!
//! - **No TCP port** — several users share the server. A Unix socket in a
//!   folder only its user can enter (`$XDG_RUNTIME_DIR/cim`, else
//!   `/tmp/cim-<uid>`), named by the machine's host name so a container's
//!   never meets the host's; on Windows a named pipe `cim-<user>`, its access
//!   list the owner's alone.
//! - **The endpoint is the lock.** A cim started while it answers runs
//!   without the channel (a cim launched by hand never changes the one there);
//!   one left by a crash — a socket file nothing answers on — is taken over.
//!
//! The listener runs on a thread of its own, a thread per connection. A
//! request the app must act on goes to the UI thread as a [`Request`]
//! (`CimApp::drain_channel`), the connection waiting for its answer; what
//! needs no app state (`hello`, checking a layer's JSON) is answered here.

use std::io::{self, BufRead, BufReader, Write};
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use interprocess::local_socket::{prelude::*, ListenerOptions, Stream};
use serde_json::{json, Value as Json};

/// Where a user's cim listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    /// The socket file.
    #[cfg(unix)]
    pub path: PathBuf,
    /// The pipe's name, under `\\.\pipe\`.
    #[cfg(windows)]
    pub pipe: String,
}

/// `text` with only `[A-Za-z0-9._-]` kept, anything else `_`: a host or
/// user name made safe for a file or pipe name.
fn sanitise(text: &str) -> String {
    let s: String = text
        .chars()
        .map(|c| match c {
            'A'..='Z' | 'a'..='z' | '0'..='9' | '.' | '_' | '-' => c,
            _ => '_',
        })
        .collect();
    if s.is_empty() {
        "_".into()
    } else {
        s
    }
}

/// The socket of user `uid` on host `host`: in the runtime folder when there
/// is one (`$XDG_RUNTIME_DIR`, the user's own), else in a folder of `tmp`
/// named for the user.
#[cfg(unix)]
pub fn socket_path(runtime: Option<&Path>, tmp: &Path, uid: u32, host: &str) -> PathBuf {
    let dir = match runtime.filter(|r| r.is_absolute()) {
        Some(r) => r.join("cim"),
        None => tmp.join(format!("cim-{uid}")),
    };
    dir.join(format!("cim-{}.sock", sanitise(host)))
}

impl Endpoint {
    /// This user's endpoint on this machine.
    pub fn for_user() -> Endpoint {
        #[cfg(unix)]
        {
            let runtime = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from);
            // SAFETY: getuid has no failure mode and touches no memory of ours.
            let uid = unsafe { libc::getuid() };
            Endpoint {
                path: socket_path(runtime.as_deref(), &std::env::temp_dir(), uid, &host_name()),
            }
        }
        #[cfg(windows)]
        {
            let user = std::env::var("USERNAME").unwrap_or_default();
            Endpoint {
                pipe: format!("cim-{}", sanitise(&user)),
            }
        }
    }

    fn name(&self) -> io::Result<interprocess::local_socket::Name<'_>> {
        #[cfg(unix)]
        {
            use interprocess::local_socket::GenericFilePath;
            self.path.as_path().to_fs_name::<GenericFilePath>()
        }
        #[cfg(windows)]
        {
            use interprocess::local_socket::GenericNamespaced;
            self.pipe.as_str().to_ns_name::<GenericNamespaced>()
        }
    }

    /// An endpoint of a test's own, apart from the user's: a socket in
    /// `dir`, or a pipe named after `dir`'s last part and this process.
    #[cfg(test)]
    pub fn for_test(dir: &std::path::Path) -> Endpoint {
        #[cfg(unix)]
        {
            Endpoint {
                path: dir.join("run").join("cim-test.sock"),
            }
        }
        #[cfg(windows)]
        {
            let leaf = dir.file_name().map(|n| n.to_string_lossy().into_owned());
            Endpoint {
                pipe: format!(
                    "cim-test-{}-{}",
                    sanitise(&leaf.unwrap_or_default()),
                    std::process::id()
                ),
            }
        }
    }

    /// Where it is, for a message.
    pub fn display(&self) -> String {
        #[cfg(unix)]
        {
            self.path.display().to_string()
        }
        #[cfg(windows)]
        {
            format!(r"\\.\pipe\{}", self.pipe)
        }
    }

    /// Make the socket's folder, the user's alone: created 0700, and refused
    /// when it is a link or someone else's (another user could have made
    /// `/tmp/cim-<uid>` first, to listen in our place).
    #[cfg(unix)]
    fn prepare(&self) -> io::Result<()> {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        let Some(dir) = self.path.parent() else {
            return Ok(());
        };
        match std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
        {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let meta = std::fs::symlink_metadata(dir)?;
        // SAFETY: as in `for_user`.
        let uid = unsafe { libc::getuid() };
        if !meta.is_dir() || meta.uid() != uid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("{} is not this user's folder", dir.display()),
            ));
        }
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        }
        Ok(())
    }
}

/// This machine's host name (a container has its own), `localhost` when it
/// can't be read.
#[cfg(unix)]
fn host_name() -> String {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is ours and its length is passed; the name is cut at
    // the first NUL below, and the last byte is never written.
    let ok = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len() - 1) } == 0;
    let end = buf.iter().position(|&b| b == 0).unwrap_or(0);
    match ok && end > 0 {
        true => String::from_utf8_lossy(&buf[..end]).into_owned(),
        false => "localhost".into(),
    }
}

/// What opening the channel came to.
pub enum Opened {
    /// This cim listens.
    Listening(Server),
    /// Another cim of this user's holds the endpoint and answers on it.
    Taken,
    /// The endpoint couldn't be opened.
    Failed(String),
}

/// The requests the app answers, as the agent's tools name them.
pub const OPS: &[&str] = &[
    "state",
    "open",
    "goto_frame",
    "set_view",
    "set_layer",
    "get_layer",
    "close",
    "capture",
    "measure",
    "capabilities",
    "playback",
    "export",
    "chat_wait",
    "chat_reply",
    "chat_status",
];

/// How long a connection waits for the app's answer: an `open` waits for its
/// media to load, a `capture` for its frame to decode.
const ANSWER_WAIT: Duration = Duration::from_secs(600);

/// Where a request's answer goes back to its connection.
pub struct Reply(mpsc::Sender<Json>);

/// Every number of `v` that is an `f32` widened (cim's coordinates, zooms
/// and the like) written as that `f32`'s shortest decimal: `9.1`, not
/// `9.100000381469728`. Nothing is lost: the `f32` is what cim holds.
fn tidy(v: &mut Json) {
    match v {
        Json::Number(n) if n.is_f64() => {
            let x = n.as_f64().unwrap_or_default();
            let f = x as f32;
            if f as f64 == x && f.is_finite() {
                if let Some(t) = f
                    .to_string()
                    .parse::<f64>()
                    .ok()
                    .and_then(serde_json::Number::from_f64)
                {
                    *n = t;
                }
            }
        }
        Json::Array(a) => a.iter_mut().for_each(tidy),
        Json::Object(o) => o.values_mut().for_each(tidy),
        _ => {}
    }
}

impl Reply {
    /// Answer with `fields` (an object) and `"ok": true`.
    pub fn ok(self, mut fields: Json) {
        if !fields.is_object() {
            fields = json!({});
        }
        fields["ok"] = json!(true);
        tidy(&mut fields);
        let _ = self.0.send(fields);
    }
    /// Answer that the request failed, and why.
    pub fn fail(self, message: impl Into<String>) {
        let _ = self.0.send(error(message.into()));
    }
}

/// A request for the app: its op (one of [`OPS`]), the whole request, and
/// where to answer.
pub struct Request {
    pub op: String,
    pub body: Json,
    pub reply: Reply,
}

/// The listening side, while this cim holds the endpoint.
pub struct Server {
    /// The requests waiting for the UI thread.
    requests: mpsc::Receiver<Request>,
    // Read by `drop` on Unix only: a Windows pipe goes with its process.
    #[cfg_attr(windows, allow(dead_code))]
    endpoint: Endpoint,
}

impl Server {
    /// The requests that came in since last asked.
    pub fn requests(&self) -> impl Iterator<Item = Request> + '_ {
        self.requests.try_iter()
    }
}

impl Drop for Server {
    /// Leave no socket file behind on a clean exit (a crash leaves one, which
    /// the next cim finds unanswered and takes).
    fn drop(&mut self) {
        #[cfg(unix)]
        let _ = std::fs::remove_file(&self.endpoint.path);
    }
}

/// Whether a cim answers at `endpoint`: a connection is taken. A socket file
/// left by a crash refuses it; a live but busy cim still has it queued.
pub fn answers(endpoint: &Endpoint) -> bool {
    endpoint.name().and_then(Stream::connect).is_ok()
}

/// Listen at this user's endpoint; `wake` is repainted when a request comes.
pub fn listen(wake: Option<eframe::egui::Context>) -> Opened {
    listen_at(Endpoint::for_user(), wake)
}

/// Listen at `endpoint`: take it, or find it held, or take it back from a
/// crashed cim.
pub fn listen_at(endpoint: Endpoint, wake: Option<eframe::egui::Context>) -> Opened {
    #[cfg(unix)]
    if let Err(e) = endpoint.prepare() {
        return Opened::Failed(e.to_string());
    }
    let create = || -> io::Result<interprocess::local_socket::Listener> {
        let opts = ListenerOptions::new()
            .name(endpoint.name()?)
            // The socket file is removed by `Server::drop`, not the listener,
            // which lives on its thread until the process ends.
            .reclaim_name(false);
        #[cfg(unix)]
        let opts = {
            use interprocess::os::unix::local_socket::ListenerOptionsExt;
            // Write access is what lets a process connect: the owner's alone.
            opts.mode(0o600)
        };
        #[cfg(windows)]
        let opts = {
            use interprocess::os::windows::{
                local_socket::ListenerOptionsExt, security_descriptor::SecurityDescriptor,
            };
            // Protected DACL: the pipe's owner (the user) and the system only.
            let sddl = widestring::U16CString::from_str("D:P(A;;GA;;;OW)(A;;GA;;;SY)")
                .map_err(io::Error::other)?;
            opts.security_descriptor(SecurityDescriptor::deserialize(&sddl)?)
        };
        opts.create_sync()
    };
    let listener = match create() {
        Ok(l) => l,
        Err(e) if e.kind() == io::ErrorKind::AddrInUse => {
            if answers(&endpoint) {
                return Opened::Taken;
            }
            // Nothing answers: a crashed cim's socket file. Take it back.
            #[cfg(unix)]
            let _ = std::fs::remove_file(&endpoint.path);
            match create() {
                Ok(l) => l,
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => return Opened::Taken,
                Err(e) => return Opened::Failed(e.to_string()),
            }
        }
        Err(e) => return Opened::Failed(e.to_string()),
    };
    let (tx, requests) = mpsc::channel();
    let spawned = std::thread::Builder::new()
        .name("cim-channel".into())
        .spawn(move || {
            for conn in listener.incoming().filter_map(Result::ok) {
                let (tx, wake) = (tx.clone(), wake.clone());
                let _ = std::thread::Builder::new()
                    .name("cim-channel-conn".into())
                    .spawn(move || serve(conn, &tx, wake.as_ref()));
            }
        });
    match spawned {
        Ok(_) => Opened::Listening(Server { requests, endpoint }),
        Err(e) => Opened::Failed(e.to_string()),
    }
}

/// Answer one connection's requests, a line each, until it closes.
fn serve(conn: Stream, app: &mpsc::Sender<Request>, wake: Option<&eframe::egui::Context>) {
    let mut reader = BufReader::new(&conn);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        if line.trim().is_empty() {
            continue;
        }
        let answer = match serde_json::from_str::<Json>(&line) {
            Ok(req) => handle(req, app, wake),
            Err(e) => error(format!("not JSON: {e}")),
        };
        let mut out = answer.to_string();
        out.push('\n');
        if (&conn).write_all(out.as_bytes()).is_err() {
            return;
        }
    }
}

/// A failed request's answer.
fn error(message: String) -> Json {
    json!({"ok": false, "error": message})
}

/// The answer to request `req` (`{"op": …}`): here, or the app's.
fn handle(
    mut req: Json,
    app: &mpsc::Sender<Request>,
    wake: Option<&eframe::egui::Context>,
) -> Json {
    let op = match req.get("op").and_then(Json::as_str) {
        Some("hello") => {
            return json!({
                "ok": true,
                "app": "cim",
                "version": env!("CARGO_PKG_VERSION"),
                "pid": std::process::id(),
            })
        }
        Some(op) if OPS.contains(&op) => op.to_string(),
        Some(op) => return error(format!("unknown op {op:?}")),
        None => return error("no op".into()),
    };
    if op == "set_layer" {
        if let Err(e) = check_layer(&mut req) {
            return error(e);
        }
    }
    // The external tools video needs, looked for here, off the UI thread.
    if op == "capabilities" {
        req["tools"] = tools_found();
    }
    let (tx, rx) = mpsc::channel();
    let sent = app.send(Request {
        op,
        body: req,
        reply: Reply(tx),
    });
    if sent.is_err() {
        return error("cim is closing".into());
    }
    if let Some(ctx) = wake {
        ctx.request_repaint();
    }
    rx.recv_timeout(ANSWER_WAIT)
        .unwrap_or_else(|_| error("cim did not answer".into()))
}

/// Whether `ffmpeg` (export to video, video frames) and `ffprobe` (opening
/// a video) run, asked once a process.
fn tools_found() -> Json {
    static FOUND: std::sync::OnceLock<Json> = std::sync::OnceLock::new();
    FOUND
        .get_or_init(|| {
            let runs = |tool: &str| {
                std::process::Command::new(tool)
                    .arg("-version")
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status()
                    .is_ok_and(|s| s.success())
            };
            json!({"ffmpeg": runs("ffmpeg"), "ffprobe": runs("ffprobe")})
        })
        .clone()
}

/// Check a `set_layer` request here, off the UI thread: a name (no `#`,
/// which names a group), and a JSON annotation document that reads — or
/// none, `null`, to remove the layer. The document is kept as text
/// (`"text"`), as the app holds it.
fn check_layer(req: &mut Json) -> Result<(), String> {
    let name = req.get("name").and_then(Json::as_str).unwrap_or_default();
    if name.trim().is_empty() {
        return Err("set_layer needs a name, without '#'".into());
    }
    let text = match req.get("doc") {
        None | Some(Json::Null) => return Ok(()),
        Some(_) if name.contains('#') => {
            return Err("set_layer needs a name, without '#'".into());
        }
        Some(Json::String(s)) => s.clone(),
        Some(doc) => doc.to_string(),
    };
    let checked = crate::layers::check_json(&text)?;
    req["text"] = json!(text);
    req["items"] = json!(checked.items);
    req["ignored"] = json!(checked.ignored);
    // Where the marks lie, for the app to tell those off every image.
    req["marks"] = checked
        .marks
        .into_iter()
        .map(|(at, [x0, y0, x1, y1], upright)| json!([at, x0, y0, x1, y1, upright]))
        .collect();
    Ok(())
}

/// `bytes` in standard base64 (with padding): how a capture's PNG travels.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for k in 0..4 {
            if k <= chunk.len() {
                out.push(ABC[(n >> (18 - 6 * k) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// Send `req` to the cim at `endpoint` and read its answer — what the bridge
/// does for every tool.
pub fn request(endpoint: &Endpoint, req: &Json) -> io::Result<Json> {
    let conn = Stream::connect(endpoint.name()?)?;
    let mut line = req.to_string();
    line.push('\n');
    (&conn).write_all(line.as_bytes())?;
    let mut answer = String::new();
    BufReader::new(&conn).read_line(&mut answer)?;
    serde_json::from_str(&answer).map_err(io::Error::other)
}

#[cfg(test)]
mod tidy_tests {
    use super::*;

    /// An `f32` widened prints as the `f32`; a true `f64` and integers stay.
    #[test]
    fn f32_numbers_print_as_written() {
        let mut v = json!({"a": [9.1f32 as f64, 0.25], "b": {"c": 1.0f64 / 3.0}, "n": 7});
        tidy(&mut v);
        assert_eq!(
            v.to_string(),
            r#"{"a":[9.1,0.25],"b":{"c":0.3333333333333333},"n":7}"#
        );
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    /// A fresh folder for one test's endpoint, under the test run's own.
    fn endpoint(name: &str) -> Endpoint {
        let dir = crate::testutil::fixture_dir(name).join("run");
        let _ = std::fs::remove_dir_all(&dir);
        Endpoint {
            path: dir.join("cim-test.sock"),
        }
    }

    #[test]
    fn the_socket_is_the_users_and_the_hosts() {
        let tmp = Path::new("/tmp");
        assert_eq!(
            socket_path(Some(Path::new("/run/user/1000")), tmp, 1000, "box"),
            Path::new("/run/user/1000/cim/cim-box.sock")
        );
        assert_eq!(
            socket_path(None, tmp, 1000, "a3f/x y"),
            Path::new("/tmp/cim-1000/cim-a3f_x_y.sock")
        );
        assert_eq!(
            socket_path(Some(Path::new("")), tmp, 7, ""),
            Path::new("/tmp/cim-7/cim-_.sock"),
            "an empty runtime folder is none"
        );
    }

    #[test]
    fn one_cim_holds_the_endpoint_and_answers_on_it() {
        let ep = endpoint("channel_lock");
        let Opened::Listening(server) = listen_at(ep.clone(), None) else {
            panic!("the first cim listens");
        };
        let dir = ep.path.parent().unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(dir), 0o700);
        assert_eq!(mode(&ep.path) & 0o077, 0, "the owner's alone");

        let hello = request(&ep, &json!({"op": "hello"})).unwrap();
        assert_eq!(hello["ok"], true);
        assert_eq!(hello["pid"], std::process::id());
        let unknown = request(&ep, &json!({"op": "nope"})).unwrap();
        assert_eq!(unknown["ok"], false);

        assert!(
            matches!(listen_at(ep.clone(), None), Opened::Taken),
            "a second cim runs without the channel"
        );
        assert!(answers(&ep), "and the first still answers");

        drop(server);
        assert!(!ep.path.exists(), "a clean exit leaves no socket");
    }

    #[test]
    fn a_crashed_cims_socket_is_taken_over() {
        let ep = endpoint("channel_stale");
        ep.prepare().unwrap();
        // A socket file nothing listens on any more, as a crash leaves it.
        drop(std::os::unix::net::UnixListener::bind(&ep.path).unwrap());
        assert!(ep.path.exists() && !answers(&ep));
        let Opened::Listening(_server) = listen_at(ep.clone(), None) else {
            panic!("the stale socket is taken over");
        };
        assert_eq!(request(&ep, &json!({"op": "hello"})).unwrap()["ok"], true);
    }

    #[test]
    fn someone_elses_folder_is_refused() {
        let ep = endpoint("channel_link");
        let dir = ep.path.parent().unwrap();
        let real = dir.with_file_name("elsewhere");
        std::fs::create_dir_all(&real).unwrap();
        std::os::unix::fs::symlink(&real, dir).unwrap();
        assert!(matches!(listen_at(ep, None), Opened::Failed(_)), "a link");
    }

    #[test]
    fn base64_pads_as_the_standard_does() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(base64(&[255, 254, 253]), "//79");
    }

    /// A request for the app reaches it, the connection waiting for its
    /// answer; a bad layer is refused before it gets there.
    #[test]
    fn the_app_answers_its_requests() {
        let ep = endpoint("channel_requests");
        let Opened::Listening(server) = listen_at(ep.clone(), None) else {
            panic!("listening");
        };
        let asked = std::thread::spawn({
            let ep = ep.clone();
            move || request(&ep, &json!({"op": "goto_frame", "frame": 3})).unwrap()
        });
        let req = loop {
            if let Some(r) = server.requests().next() {
                break r;
            }
            std::thread::sleep(Duration::from_millis(1));
        };
        assert_eq!(req.op, "goto_frame");
        assert_eq!(req.body["frame"], 3);
        req.reply.ok(json!({"frame": 3}));
        let answer = asked.join().unwrap();
        assert_eq!(
            (answer["ok"].clone(), answer["frame"].clone()),
            (json!(true), json!(3))
        );

        let bad = request(
            &ep,
            &json!({"op": "set_layer", "name": "m", "doc": {"x": 1}}),
        )
        .unwrap();
        assert_eq!(bad["ok"], false, "{bad}");
        let unnamed = request(&ep, &json!({"op": "set_layer", "doc": null})).unwrap();
        assert_eq!(unnamed["ok"], false);
        assert!(
            server.requests().next().is_none(),
            "neither reached the app"
        );
    }
}
