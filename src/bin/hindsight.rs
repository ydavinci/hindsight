//! Hintergrunddienst und Kommandozeile.
//! Der Dienst hält den Replay-Puffer (gpu-screen-recorder) am Laufen und speichert auf Tastendruck.
#[path = "hindsight/tray.rs"]
mod tray;

use hindsight::config::Config;
use hindsight::ipc::{self, Reply, Request, Status};
use hindsight::{hypr, media, niri, portal};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, ExitCode, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

const HELP: &str = "Hindsight – Clips per Tastendruck

  hindsight daemon          Dienst im Vordergrund starten
  hindsight save [SEKUNDEN] Clip speichern (ohne Angabe: ganzer Puffer)
  hindsight start | stop    Puffer ein- oder ausschalten
  hindsight status          Zustand anzeigen
  hindsight quit            Dienst beenden

Oberfläche: hindsight-gui";

struct State {
    cfg: Config,
    wanted: bool,
    pid: Option<i32>,
    since: Option<Instant>,
    error: Option<String>,
    key_error: Option<String>,
}

struct Daemon {
    state: Mutex<State>,
    wake: Condvar,
    /// Es wird immer nur ein Clip zugleich gespeichert.
    saving: Mutex<()>,
    configure: async_channel::Sender<portal::Configure>,
}

fn gsr_socket() -> PathBuf {
    hindsight::runtime_dir().join("gsr.sock")
}

/// Name, Breite und Höhe aller Monitore.
fn monitors() -> Vec<(String, u32, u32)> {
    let out = Command::new("gpu-screen-recorder")
        .arg("--list-monitors")
        .output()
        .map(|o| o.stdout)
        .unwrap_or_default();
    let parse = |l: &str| {
        let (name, size) = l.split_once('|')?;
        let (w, h) = parse_size(size)?;
        Some((name.to_string(), w, h))
    };
    String::from_utf8_lossy(&out).lines().filter_map(parse).collect()
}

fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.trim().split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// gpu-screen-recorder würde kleinere Bilder auf die gewünschte Größe hochrechnen. Das kostet nur Leistung.
fn output_size(wanted: &str, monitor: Option<(u32, u32)>) -> &str {
    match (parse_size(wanted), monitor) {
        (Some((w, h)), Some((mw, mh))) if w >= mw && h >= mh => "0x0",
        _ => wanted,
    }
}

fn recorder(cfg: &Config) -> Result<Command, String> {
    let all = monitors();
    let monitor = if cfg.monitor.is_empty() {
        let largest = all.iter().max_by_key(|m| m.1 as u64 * m.2 as u64);
        largest
            .map(|m| m.0.clone())
            .ok_or("Kein Monitor gefunden (ist gpu-screen-recorder installiert?)")?
    } else {
        cfg.monitor.clone()
    };
    let size = output_size(&cfg.resolution, all.iter().find(|m| m.0 == monitor).map(|m| (m.1, m.2)));
    // Erst in einen versteckten Ordner auf demselben Laufwerk, danach umbenennen.
    let tmp = cfg.save_dir.join(".hindsight");
    std::fs::create_dir_all(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
    let _ = std::fs::remove_file(gsr_socket());
    let yn = |b| if b { "yes" } else { "no" };
    let nvidia = cfg.constant_quality && !cfg.cpu_encoder && hindsight::config::nvidia_encoder();
    let mut c = Command::new("gpu-screen-recorder");
    c.args(["-w", &monitor, "-c", "mp4", "-ac", "opus", "-ab", "160", "-v", "no", "-fm", "vfr"])
        .args(["-s", size, "-f", &cfg.fps.to_string()])
        .args(cfg.video_args(nvidia)?)
        .args(["-keyint", "1"])
        .args(["-r", &cfg.buffer_seconds.to_string()])
        .args(["-replay-storage", if cfg.buffer_on_disk { "disk" } else { "ram" }])
        .args(["-cursor", yn(cfg.cursor), "-fallback-cpu-encoding", "no"])
        .arg("-ipc")
        .arg(gsr_socket())
        .arg("-o")
        .arg(&tmp);
    for a in cfg.audio_args() {
        c.args(["-a", &a]);
    }
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
    unsafe {
        c.pre_exec(|| {
            // Stirbt der Dienst, stirbt auch die Aufnahme.
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGINT);
            let mut set = std::mem::zeroed();
            libc::sigemptyset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    Ok(c)
}

impl Daemon {
    /// Läuft für immer: startet die Aufnahme, wenn sie gewünscht ist, und fängt Abstürze ab.
    fn supervise(&self) {
        let mut failures = 0u32;
        loop {
            let mut st = self.state.lock().unwrap();
            while !st.wanted {
                st = self.wake.wait(st).unwrap();
            }
            let cfg = st.cfg.clone();
            drop(st);

            let spawned = recorder(&cfg).and_then(|mut c| c.spawn().map_err(|e| format!("gpu-screen-recorder: {e}")));
            let started = Instant::now();
            let error = match spawned {
                Err(e) => e,
                Ok(mut child) => {
                    let pid = child.id() as i32;
                    {
                        let mut st = self.state.lock().unwrap();
                        st.pid = Some(pid);
                        st.since = Some(started);
                        // Zwischenzeitlich gestoppt oder umgestellt?
                        if !st.wanted || st.cfg.needs_restart(&cfg) {
                            unsafe { libc::kill(pid, libc::SIGINT) };
                        }
                    }
                    let mut last = String::new();
                    for l in BufReader::new(child.stderr.take().unwrap()).lines().map_while(Result::ok) {
                        if l.contains("gsr error") {
                            last = l.replace("gsr error: ", "");
                        }
                    }
                    // Erst unter der Sperre einsammeln, damit niemand eine fremde PID trifft.
                    unsafe {
                        let mut info = std::mem::zeroed();
                        libc::waitid(libc::P_PID, pid as u32, &mut info, libc::WEXITED | libc::WNOWAIT);
                    }
                    let mut st = self.state.lock().unwrap();
                    let _ = child.wait();
                    st.pid = None;
                    st.since = None;
                    if !st.wanted || st.cfg.needs_restart(&cfg) {
                        st.error = None;
                        failures = 0;
                        continue;
                    }
                    if last.is_empty() {
                        "Die Aufnahme wurde unerwartet beendet".into()
                    } else {
                        last
                    }
                }
            };
            if started.elapsed() > Duration::from_secs(60) {
                failures = 0;
            }
            eprintln!("Aufnahme: {error}");
            failures += 1;
            let mut st = self.state.lock().unwrap();
            if failures == 1 && st.cfg.notify {
                notify("Aufnahme läuft nicht", &error);
            }
            st.error = Some(error);
            let pause = Duration::from_secs((2u64 << failures.min(4)).min(30));
            drop(self.wake.wait_timeout(st, pause).unwrap());
        }
    }

    fn stop_recorder(st: &State) {
        if let Some(pid) = st.pid {
            unsafe { libc::kill(pid, libc::SIGINT) };
        }
    }

    fn set_wanted(&self, wanted: bool) -> Reply {
        let mut st = self.state.lock().unwrap();
        st.wanted = wanted;
        st.error = None;
        if !wanted {
            Self::stop_recorder(&st);
        }
        self.wake.notify_all();
        Reply {
            ok: true,
            message: if wanted { "Puffer an" } else { "Puffer aus" }.into(),
            ..Reply::default()
        }
    }

    fn reload(&self) -> Reply {
        let new = match Config::load() {
            Ok(c) => c,
            Err(message) => {
                return Reply {
                    message,
                    ..Reply::default()
                };
            }
        };
        let mut st = self.state.lock().unwrap();
        let restart = st.cfg.needs_restart(&new);
        st.cfg = new;
        st.error = None;
        if restart {
            Self::stop_recorder(&st);
        }
        self.wake.notify_all();
        drop(st);
        if !portal::active() {
            self.bind_key();
        }
        Reply {
            ok: true,
            message: "Einstellungen übernommen".into(),
            ..Reply::default()
        }
    }

    fn bind_key(&self) {
        let key = self.state.lock().unwrap().cfg.key.clone();
        let exe = std::env::current_exe().unwrap_or_else(|_| "hindsight".into());
        let r = if niri::active() {
            niri::bind(&key, &exe)
        } else {
            let cmd = format!("'{}' save", exe.display().to_string().replace('\'', r"'\''"));
            hypr::bind(&key, &cmd)
        };
        if let Err(e) = &r {
            eprintln!("Taste: {e}");
        }
        self.state.lock().unwrap().key_error = r.err();
    }

    /// Nach jedem Neuladen der Hyprland-Config ist die Taste weg und muss neu angemeldet werden.
    fn watch_hyprland(&self) {
        while let Some(s) = hypr::events() {
            for l in BufReader::new(s).lines().map_while(Result::ok) {
                if l.starts_with("configreloaded") {
                    self.bind_key();
                }
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    }

    fn status(&self) -> Status {
        let st = self.state.lock().unwrap();
        let filled = st.since.map_or(0, |s| (s.elapsed().as_secs() as u32).min(st.cfg.buffer_seconds));
        Status {
            recording: st.pid.is_some(),
            wanted: st.wanted,
            filled_seconds: filled,
            // Läuft die Aufnahme wieder stabil, ist der alte Fehler erledigt.
            error: st.error.clone().filter(|_| st.since.is_none_or(|s| s.elapsed().as_secs() < 4)),
            key_error: st.key_error.clone(),
        }
    }

    fn save(&self, seconds: Option<u32>) -> Reply {
        // Das Fenster zählt, das beim Tastendruck vorne war.
        let win = if niri::active() {
            niri::active_window()
        } else if portal::active() {
            hypr::Window::default()
        } else {
            hypr::active_window()
        };
        let _one = self.saving.lock().unwrap();
        let (cfg, running) = {
            let st = self.state.lock().unwrap();
            (st.cfg.clone(), st.pid.is_some())
        };
        let result = if running {
            self.save_file(&cfg, &win, seconds)
        } else {
            Err("Der Puffer ist aus".into())
        };
        match result {
            Ok(path) => {
                if cfg.notify {
                    notify_saved(path.clone());
                }
                Reply {
                    ok: true,
                    message: "Clip gespeichert".into(),
                    path: Some(path),
                    ..Reply::default()
                }
            }
            Err(message) => {
                if cfg.notify {
                    notify("Clip nicht gespeichert", &message);
                }
                Reply {
                    message,
                    ..Reply::default()
                }
            }
        }
    }

    fn save_file(&self, cfg: &Config, win: &hypr::Window, seconds: Option<u32>) -> Result<PathBuf, String> {
        let req = serde_json::json!({ "id": 1, "name": "save-replay", "data": { "seconds": seconds } });
        let r: serde_json::Value = ipc::exchange(&gsr_socket(), &req.to_string(), Duration::from_secs(60))?;
        let data = r["data"].as_str().unwrap_or("Speichern fehlgeschlagen");
        if r["result"] != "ok" {
            return Err(data.into());
        }
        let tmp = PathBuf::from(data);
        // Fenstertitel nur bei Spielen: sonst landen Chat- oder Seitennamen im Dateinamen.
        let title = if win.is_game() {
            media::safe_name(&win.title)
        } else {
            "Desktop".into()
        };
        // gpu-screen-recorder nennt die Datei "Replay_JJJJ-MM-TT_hh-mm-ss.mp4".
        let stem = tmp
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .replace("Replay_", "")
            .replace('_', " ");
        let dir = cfg.save_dir.join(&title);
        std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        let dst = media::unique(dir.join(format!("{title} - {stem}.mp4")));
        std::fs::rename(&tmp, &dst).map_err(|e| format!("{}: {e}", dst.display()))?;
        Ok(dst)
    }

    fn quit(&self) -> ! {
        if niri::active() {
            niri::unbind();
        } else if !portal::active() {
            hypr::unbind();
        }
        let mut st = self.state.lock().unwrap();
        st.wanted = false;
        Self::stop_recorder(&st);
        for _ in 0..60 {
            if st.pid.is_none() {
                break;
            }
            drop(st);
            std::thread::sleep(Duration::from_millis(50));
            st = self.state.lock().unwrap();
        }
        let _ = std::fs::remove_file(ipc::socket_path());
        let _ = std::fs::remove_file(gsr_socket());
        std::process::exit(0)
    }

    fn handle(&self, mut s: UnixStream) {
        let mut line = String::new();
        s.set_read_timeout(Some(Duration::from_secs(5))).ok();
        if BufReader::new(&s).read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut quit = false;
        let reply = match serde_json::from_str(&line) {
            Ok(Request::Save { seconds }) => self.save(seconds.filter(|s| *s > 0)),
            Ok(Request::Status) => Reply {
                ok: true,
                status: Some(self.status()),
                ..Reply::default()
            },
            Ok(Request::Reload) => self.reload(),
            Ok(Request::ConfigureShortcut) => {
                let (tx, rx) = std::sync::mpsc::channel();
                let result = self
                    .configure
                    .try_send(tx)
                    .map_err(|_| "Desktop-Portal nicht verfügbar".to_string())
                    .and_then(|_| {
                        rx.recv_timeout(Duration::from_secs(5))
                            .unwrap_or_else(|_| Err("Bitte den offenen Desktop-Dialog prüfen".into()))
                    });
                Reply {
                    ok: result.is_ok(),
                    message: result.err().unwrap_or_default(),
                    ..Default::default()
                }
            }
            Ok(Request::Start) => self.set_wanted(true),
            Ok(Request::Stop) => self.set_wanted(false),
            Ok(Request::Quit) => {
                quit = true;
                Reply {
                    ok: true,
                    message: "Dienst beendet".into(),
                    ..Reply::default()
                }
            }
            Err(e) => Reply {
                message: format!("Unbekannter Befehl: {e}"),
                ..Reply::default()
            },
        };
        let _ = writeln!(s, "{}", serde_json::to_string(&reply).unwrap());
        if quit {
            self.quit();
        }
    }
}

fn notify(title: &str, body: &str) {
    let r = Command::new("notify-send")
        .args(["-a", "Hindsight", "-i", "hindsight", "--", title, body])
        .spawn();
    if let Ok(mut c) = r {
        std::thread::spawn(move || c.wait());
    }
}

/// Meldung mit Knopf: ein Klick öffnet den Clip direkt im Editor.
fn notify_saved(path: PathBuf) {
    std::thread::spawn(move || {
        let mb = path.metadata().map(|m| m.len() / 1_000_000).unwrap_or(0);
        let body = format!("{} · {mb} MB", path.file_stem().unwrap_or_default().to_string_lossy());
        let out = Command::new("notify-send")
            .args([
                "-a",
                "Hindsight",
                "-i",
                "hindsight",
                "-t",
                "5000",
                "-A",
                "default=Öffnen",
                "-A",
                "edit=Zuschneiden",
            ])
            .args(["--", "Clip gespeichert", &body])
            .output();
        if out.is_ok_and(|o| !o.stdout.trim_ascii().is_empty()) {
            open_gui(Some(path), None);
        }
    });
}

fn open_gui(edit: Option<PathBuf>, token: Option<String>) {
    let gui = std::env::current_exe()
        .ok()
        .map(|e| e.with_file_name("hindsight-gui"))
        .filter(|p| p.exists());
    let mut command = Command::new(gui.unwrap_or_else(|| "hindsight-gui".into()));
    if let Some(path) = edit {
        command.arg("--edit").arg(path);
    }
    if let Some(token) = token {
        command.env("XDG_ACTIVATION_TOKEN", token);
    }
    if let Err(e) = command.process_group(0).status() {
        eprintln!("Hindsight-Fenster: {e}");
    }
}

fn daemon() -> Result<(), String> {
    // Beim Anmelden kann der Dienst vor dem Desktop starten; systemd versucht es dann erneut.
    if std::env::var_os("WAYLAND_DISPLAY").is_none() && std::env::var_os("DISPLAY").is_none() {
        return Err("Keine grafische Sitzung gefunden".into());
    }
    let cfg = Config::load()?;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(hindsight::runtime_dir())
        .map_err(|e| e.to_string())?;
    if ipc::send(&Request::Status).is_some() {
        return Err("Der Dienst läuft schon".into());
    }
    let _ = std::fs::remove_file(ipc::socket_path());
    let listener = UnixListener::bind(ipc::socket_path()).map_err(|e| e.to_string())?;

    // Vor dem ersten Thread sperren, damit nur `sigwait` die Signale bekommt.
    let signals = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        libc::sigemptyset(&mut set);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::sigaddset(&mut set, s);
        }
        libc::pthread_sigmask(libc::SIG_BLOCK, &set, std::ptr::null_mut());
        set
    };
    let state = State {
        cfg,
        wanted: true,
        pid: None,
        since: None,
        error: None,
        key_error: None,
    };
    let (configure, requests) = async_channel::bounded(1);
    let d = Arc::new(Daemon {
        state: Mutex::new(state),
        wake: Condvar::new(),
        saving: Mutex::new(()),
        configure,
    });
    if portal::active() {
        let d = d.clone();
        let key = d.state.lock().unwrap().cfg.key.clone();
        std::thread::spawn(move || {
            portal::run(
                &key,
                requests,
                |error| d.state.lock().unwrap().key_error = error,
                || {
                    let d = d.clone();
                    std::thread::spawn(move || d.save(None));
                },
            );
        });
    } else {
        drop(requests);
        d.bind_key();
    }
    let run = |f: fn(&Daemon)| {
        let d = d.clone();
        std::thread::spawn(move || f(&d))
    };
    run(Daemon::supervise);
    run(tray::run);
    if !niri::active() && !portal::active() {
        run(Daemon::watch_hyprland);
    }
    let sd = d.clone();
    std::thread::spawn(move || {
        let mut sig = 0;
        unsafe { libc::sigwait(&signals, &mut sig) };
        sd.quit()
    });
    for s in listener.incoming().flatten() {
        let d = d.clone();
        std::thread::spawn(move || d.handle(s));
    }
    Ok(())
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let req = match args.first().map(String::as_str) {
        Some("daemon") => {
            return match daemon() {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("{e}");
                    ExitCode::FAILURE
                }
            };
        }
        Some("save") => match args.get(1).map(|s| s.parse::<u32>()) {
            Some(Err(_)) => {
                eprintln!("Sekunden müssen eine Zahl sein");
                return ExitCode::FAILURE;
            }
            n => Request::Save {
                seconds: n.and_then(Result::ok),
            },
        },
        Some("start") => Request::Start,
        Some("stop") => Request::Stop,
        Some("status") => Request::Status,
        Some("quit") => Request::Quit,
        _ => {
            println!("{HELP}");
            return ExitCode::SUCCESS;
        }
    };
    let Some(r) = ipc::send(&req) else {
        eprintln!("Der Dienst läuft nicht. Start mit: hindsight daemon");
        if matches!(req, Request::Save { .. }) {
            notify("Clip nicht gespeichert", "Hindsight läuft nicht");
        }
        return ExitCode::FAILURE;
    };
    if let Some(s) = &r.status {
        println!(
            "Puffer: {}",
            if s.recording {
                format!("an, {} s gefüllt", s.filled_seconds)
            } else {
                "aus".into()
            }
        );
        for e in s.error.iter().chain(&s.key_error) {
            println!("Problem: {e}");
        }
    } else if let Some(p) = &r.path {
        println!("{}", p.display());
    } else if r.ok {
        println!("{}", r.message);
    } else {
        eprintln!("{}", r.message);
    }
    if r.ok { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(test)]
mod tests {
    use super::output_size;

    #[test]
    fn never_scales_up() {
        let monitor = Some((2560, 1440));
        assert_eq!(output_size("3840x2160", monitor), "0x0");
        assert_eq!(output_size("2560x1440", monitor), "0x0");
        assert_eq!(output_size("1920x1080", monitor), "1920x1080");
        assert_eq!(output_size("0x0", monitor), "0x0");
        assert_eq!(output_size("1920x1080", None), "1920x1080");
    }
}
