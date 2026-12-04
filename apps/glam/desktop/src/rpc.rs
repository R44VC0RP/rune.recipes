//! Off-interface-thread client for the local control engine.
//!
//! Every request is one newline-delimited JSON frame on the Unix socket. When the socket is
//! missing the worker starts the engine from the configured Python runtime, waits a bounded
//! time for it to answer a ping, then retries. Starting the engine never connects Bluetooth.

use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rune::Waker;
use serde_json::Value;

const MAX_FRAME: usize = 1024 * 1024;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(95);

#[derive(Clone, Debug)]
pub struct RpcError {
    pub code: String,
    pub message: String,
}

impl RpcError {
    fn transport(message: impl Into<String>) -> RpcError {
        RpcError { code: "transport".into(), message: message.into() }
    }
}

#[derive(Debug)]
pub enum Event {
    Response { id: u64, result: Result<Value, RpcError> },
}

enum Command {
    Run { id: u64, action: String, args: Value },
    Waker(Waker),
}

pub struct Client {
    tx: Sender<Command>,
    rx: Receiver<Event>,
    waker: Arc<Mutex<Option<Waker>>>,
}

impl Client {
    /// Starts the worker. Live mode may start the engine when the socket is absent.
    pub fn new(home: PathBuf, autostart: bool) -> Client {
        let (tx, commands) = channel();
        let (events_tx, rx) = channel();
        let waker = Arc::new(Mutex::new(None));
        let worker_waker = waker.clone();
        std::thread::Builder::new()
            .name("glam-engine-client".into())
            .spawn(move || worker(home, autostart, commands, events_tx, worker_waker))
            .expect("start control engine client thread");
        Client { tx, rx, waker }
    }

    pub fn set_waker(&self, waker: Waker) {
        if let Ok(mut slot) = self.waker.lock() {
            *slot = Some(waker.clone());
        }
        let _ = self.tx.send(Command::Waker(waker));
    }

    pub fn request(&self, id: u64, action: &str, args: Value) -> Result<(), String> {
        self.tx
            .send(Command::Run { id, action: action.into(), args })
            .map_err(|_| "The control engine worker has stopped".to_owned())
    }

    pub fn try_recv(&self) -> Option<Event> {
        self.rx.try_recv().ok()
    }
}

fn worker(
    home: PathBuf,
    autostart: bool,
    commands: Receiver<Command>,
    events: Sender<Event>,
    waker: Arc<Mutex<Option<Waker>>>,
) {
    let mut last_poll = Instant::now();
    let mut poll_period = Duration::from_secs(3);
    let mut next_auto = 1_000_000_u64;
    let mut launch_at: Option<Instant> = None;
    loop {
        let wait = poll_period.saturating_sub(last_poll.elapsed()).min(Duration::from_millis(500));
        match commands.recv_timeout(wait) {
            Ok(Command::Waker(w)) => {
                if let Ok(mut slot) = waker.lock() {
                    *slot = Some(w.clone());
                }
                w();
            }
            Ok(Command::Run { id, action, args }) => {
                let result = execute(&home, autostart, &action, &args, &mut launch_at);
                if result.is_ok() {
                    poll_period = Duration::from_secs(3);
                }
                if events.send(Event::Response { id, result }).is_err() {
                    return;
                }
                wake(&waker);
                last_poll = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {
                if last_poll.elapsed() >= poll_period {
                    let id = next_auto;
                    next_auto = next_auto.saturating_add(1);
                    let result = execute(&home, autostart, "snapshot", &Value::Object(Default::default()), &mut launch_at);
                    if result.is_err() {
                        poll_period = Duration::from_secs(8);
                    }
                    if events.send(Event::Response { id, result }).is_err() {
                        return;
                    }
                    wake(&waker);
                    last_poll = Instant::now();
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

fn wake(waker: &Arc<Mutex<Option<Waker>>>) {
    if let Ok(slot) = waker.lock() {
        if let Some(w) = slot.as_ref() {
            w();
        }
    }
}

fn execute(
    home: &Path,
    autostart: bool,
    action: &str,
    args: &Value,
    launch_at: &mut Option<Instant>,
) -> Result<Value, RpcError> {
    match request_once(home, action, args) {
        Ok(value) => Ok(value),
        Err(Failure::Remote(error)) => Err(error),
        Err(Failure::Unavailable(_)) if autostart => {
            let recent = launch_at.is_some_and(|at| at.elapsed() < Duration::from_secs(8));
            if !recent {
                start_engine(home).map_err(|error| RpcError {
                    code: "engine_start_failed".into(),
                    message: error,
                })?;
                *launch_at = Some(Instant::now());
            }
            match request_once(home, action, args) {
                Ok(value) => Ok(value),
                Err(Failure::Remote(error)) => Err(error),
                Err(Failure::Unavailable(error)) => Err(RpcError {
                    code: "engine_unavailable".into(),
                    message: format!("{error} (engine log: {})", home.join("engine.log").display()),
                }),
            }
        }
        Err(Failure::Unavailable(detail)) => Err(RpcError {
            code: "engine_unavailable".into(),
            message: format!("{detail} (engine log: {})", home.join("engine.log").display()),
        }),
    }
}

enum Failure {
    Remote(RpcError),
    Unavailable(String),
}

fn request_once(home: &Path, action: &str, args: &Value) -> Result<Value, Failure> {
    let path = home.join("control.sock");
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(&path).map_err(|error| {
            Failure::Unavailable(format!(
                "The control engine is not listening at {}: {error}",
                path.display()
            ))
        })?;
        stream.set_read_timeout(Some(REQUEST_TIMEOUT)).ok();
        stream.set_write_timeout(Some(REQUEST_TIMEOUT)).ok();
        let id = 0_u64;
        let frame = serde_json::json!({ "id": id, "action": action, "args": args });
        let mut encoded = serde_json::to_vec(&frame).map_err(|error| Failure::Remote(RpcError::transport(error.to_string())))?;
        if encoded.len() > MAX_FRAME {
            return Err(Failure::Remote(RpcError {
                code: "frame_too_large".into(),
                message: "Request exceeds 1 MiB".into(),
            }));
        }
        encoded.push(b'\n');
        stream.write_all(&encoded).map_err(|error| Failure::Unavailable(format!("Writing to the control engine failed: {error}")))?;
        stream.flush().ok();
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        let read = reader.read_until(b'\n', &mut line)
            .map_err(|error| Failure::Unavailable(format!("Reading from the control engine failed: {error}")))?;
        if read == 0 {
            return Err(Failure::Unavailable("The control engine closed the connection".into()));
        }
        if line.len() > MAX_FRAME + 1 || !line.ends_with(b"\n") {
            return Err(Failure::Remote(RpcError {
                code: "invalid_response".into(),
                message: "The control engine returned an invalid response".into(),
            }));
        }
        let value: Value = serde_json::from_slice(&line).map_err(|error| Failure::Remote(RpcError {
            code: "invalid_response".into(),
            message: format!("The control engine returned invalid JSON: {error}"),
        }))?;
        if value.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(value.get("result").cloned().unwrap_or(Value::Null))
        } else {
            let error = value.get("error");
            Err(Failure::Remote(RpcError {
                code: error.and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("error").into(),
                message: error
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("The control engine rejected the request")
                    .into(),
            }))
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (home, action, args, path);
        Err(Failure::Unavailable("The control engine socket is only available on Unix".into()))
    }
}

pub fn app_home() -> PathBuf {
    if let Some(path) = std::env::var_os("AMARAN_HOME") {
        return PathBuf::from(path);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Library/Application Support/Glam")
}

fn start_engine(home: &Path) -> Result<(), String> {
    let runtime = find_runtime()?;
    std::fs::create_dir_all(home).map_err(|error| format!("Cannot create {}: {error}", home.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(home, std::fs::Permissions::from_mode(0o700))
            .map_err(|error| format!("Cannot secure {}: {error}", home.display()))?;
    }
    let log_path = home.join("engine.log");
    let log = open_log(&log_path)?;
    let err_log = log.try_clone().map_err(|error| format!("Cannot open {}: {error}", log_path.display()))?;

    let mut command = std::process::Command::new(&runtime.path);
    // The shared CLI owns LaunchServices: it detects the signed helper app, asks open to
    // start it in the background and waits for the socket. This process must not launch the
    // Python daemon directly on macOS, where TCC would attribute Bluetooth to the caller.
    command
        .arg("-m")
        .arg("amaran_cli.app_cli")
        .arg("--home")
        .arg(home)
        .arg("daemon")
        .arg("start")
        .current_dir(home)
        .env("AMARAN_HOME", home)
        .stdin(Stdio::null())
        .stdout(Stdio::from(log))
        .stderr(Stdio::from(err_log));
    // The bundled native launcher configures PYTHONHOME, PYTHONPATH, AMARAN_SDK_PATH and
    // AMARAN_CATALOG_PATH itself, and carries the Info.plist that makes Bluetooth TCC work.
    // Overriding those variables here would bypass the launcher's setup.
    if !runtime.launcher {
        if let Some(backend) = std::env::var_os("AMARAN_BACKEND").map(PathBuf::from).filter(|path| path.is_dir()) {
            command.env("PYTHONPATH", merge_paths(&[backend], std::env::var_os("PYTHONPATH")));
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    let mut child = command.spawn().map_err(|error| format!("Cannot start the control engine with {}: {error}", runtime.path.display()))?;

    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if ping(home).is_ok() {
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            // A concurrent launch may hold the lock and already be starting. Give it the rest
            // of the readiness window before reporting failure.
            if status.success() && ping(home).is_ok() {
                return Ok(());
            }
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    Err(format!(
        "The control engine did not become ready. See {}",
        log_path.display()
    ))
}

fn ping(home: &Path) -> Result<(), ()> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let path = home.join("control.sock");
        let mut stream = UnixStream::connect(path).map_err(|_| ())?;
        stream.set_read_timeout(Some(Duration::from_millis(500))).ok();
        let frame = b"{\"id\":\"ping\",\"action\":\"ping\",\"args\":{}}\n";
        stream.write_all(frame).map_err(|_| ())?;
        let mut reader = BufReader::new(stream);
        let mut line = Vec::new();
        reader.read_until(b'\n', &mut line).map_err(|_| ())?;
        let value: Value = serde_json::from_slice(&line).map_err(|_| ())?;
        if value.get("ok").and_then(Value::as_bool) == Some(true) { Ok(()) } else { Err(()) }
    }
    #[cfg(not(unix))]
    {
        let _ = home;
        Err(())
    }
}

struct EngineRuntime {
    path: PathBuf,
    launcher: bool,
}

fn find_runtime() -> Result<EngineRuntime, String> {
    if let Some(app) = std::env::var_os("AMARAN_ENGINE_APP").map(PathBuf::from).filter(|path| !path.as_os_str().is_empty()) {
        let launcher = app.join("Contents/MacOS/amaran-engine");
        if launcher.is_file() {
            return Ok(EngineRuntime { path: launcher, launcher: true });
        }
        return Err(format!(
            "AMARAN_ENGINE_APP points to an app without Contents/MacOS/amaran-engine: {}",
            app.display()
        ));
    }
    if let Some(path) = std::env::var_os("AMARAN_PYTHON").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()) {
        if path.exists() {
            return Ok(EngineRuntime { path, launcher: false });
        }
        return Err(format!("AMARAN_PYTHON points to a missing runtime: {}", path.display()));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let launcher = parent.join("amaran-engine");
        if launcher.is_file() {
            return Ok(EngineRuntime { path: launcher, launcher: true });
        }
    }
    if bundle_resources().is_some_and(|resources| resources.join("runtime/bin").is_dir()) {
        return Err(
            "The bundled signed engine launcher (Contents/MacOS/amaran-engine) is missing. A plain Python runtime is intentionally not used for Bluetooth because it lacks the required TCC Info.plist."
                .into(),
        );
    }
    if std::env::var_os("PYTHONPATH").is_some() {
        return Ok(EngineRuntime { path: PathBuf::from("python3"), launcher: false });
    }
    Err("No engine runtime configured. Set AMARAN_PYTHON to the development 3.11 interpreter, or package the app with Contents/MacOS/amaran-engine.".into())
}

fn bundle_resources() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    // .../Contents/MacOS/glam-app -> .../Contents/Resources
    let macos = exe.parent()?;
    if macos.file_name()?.to_str()? == "MacOS" {
        let resources = macos.parent()?.join("Resources");
        if resources.is_dir() {
            return Some(resources);
        }
    }
    None
}

fn merge_paths(prefix: &[PathBuf], existing: Option<std::ffi::OsString>) -> std::ffi::OsString {
    let mut parts: Vec<PathBuf> = prefix.to_vec();
    if let Some(existing) = existing {
        parts.extend(std::env::split_paths(&existing));
    }
    std::env::join_paths(parts).unwrap_or_else(|_| std::ffi::OsString::new())
}

fn open_log(path: &Path) -> Result<std::fs::File, String> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path).map_err(|error| format!("Cannot open {}: {error}", path.display()))
}
