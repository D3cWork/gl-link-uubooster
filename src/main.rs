//! GL-Link's UU Game Booster router extension (docs/uubooster.md): NetEase's UU router plugin
//! on or off, its version, and the game traffic it's boosting, for the apps and the router's
//! screen. It never installs, updates or removes the plugin.
//!
//! The plugin comes onto an OpenWrt router one of two ways, and the extension knows both:
//!
//! - **The `uugamebooster` package** (ImmortalWrt's; in the LEDE and ImmortalWrt feeds): uci
//!   `uugamebooster.config.enabled`, a procd service `/etc/init.d/uugamebooster`, the plugin as
//!   `/usr/bin/uugamebooster` with `/usr/share/uugamebooster/uu.conf`. Turned on and off here,
//!   through gllinkd (`router.uci.*`, `router.service`).
//! - **NetEase's own installer** (what the UU app tells you to run): a monitor script in
//!   `/usr/sbin/uu/`, started from `/etc/rc.d/S99uuplugin`, that keeps `/tmp/uu/uuplugin`
//!   running and updates it itself. No service to start or stop, so it's shown, not switched.
//!
//! Either way the plugin's process is `uuplugin` or `uugamebooster`, its config (`uu.conf`)
//! says its version, and what it boosts goes through `tun163`. Those the extension reads
//! itself from `/proc` and `/sys`, which any user may.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use gllink_router_ext::{Command, Rpc};

const NAME: &str = "UU Game Booster";
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// The package's uci config and service.
const PACKAGE: &str = "uugamebooster";
/// The package's plugin config.
const PACKAGE_CONF: &str = "usr/share/uugamebooster/uu.conf";
/// What NetEase's installer leaves.
const INSTALLER_MONITOR: &str = "usr/sbin/uu/uuplugin_monitor.sh";
/// The plugin's tunnel: what it boosts goes through it.
const TUNNEL: &str = "tun163";
/// The plugin's process name, by either install.
const PROCESSES: [&str; 2] = ["uuplugin", PACKAGE];
/// How long a job's note stays the status line.
const NOTE_SHOWN: Duration = Duration::from_secs(15);

/// How the plugin came onto the router.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Install {
    /// The `uugamebooster` package: switchable.
    Package,
    /// NetEase's install script: shown only.
    Installer,
}

impl Install {
    fn title(self) -> &'static str {
        match self {
            Install::Package => "uugamebooster package",
            Install::Installer => "UU's installer",
        }
    }
}

/// Words for gllinkd to say in the viewer's language (host API 2): `key` is the English, a
/// template with `%@` for each of `args`, translated in `locales/<lang>.json`.
fn t<const N: usize>(key: &str, args: [Value; N]) -> Value {
    json!({"key": key, "args": args.to_vec()})
}

/// The plugin as last read.
#[derive(Default)]
struct Uu {
    install: Option<Install>,
    /// `uugamebooster.config.enabled` (the package only).
    enabled: bool,
    /// The plugin's process, and the config it was started with.
    process: Option<(u32, Option<PathBuf>)>,
    version: Option<String>,
    /// Bytes through the tunnel: (into it, out of it, when).
    totals: Option<(u64, u64, Instant)>,
    /// Bytes a second: (upload, download).
    rates: Option<(f64, f64)>,
    /// Starting, stopping or restarting: what it says, until when, and what ends it: the
    /// plugin up (`Some(true)`) or gone (`Some(false)`), or (`None`) the job saying it's done.
    transition: Option<(String, Instant, Option<bool>)>,
    /// What a job said when it finished, shown for a while: "Restarted.", or why it failed.
    note: Option<(Value, Instant)>,
    declared: Vec<String>,
}

impl Uu {
    fn running(&self) -> bool {
        self.process.is_some()
    }
}

/// What a slow job says when it's done.
enum Done {
    Note(Value),
}

fn main() {
    let root = Path::new("/");
    let (rpc, commands) = Rpc::start(NAME, VERSION);
    let (done_tx, done_rx) = mpsc::channel::<Done>();
    let mut uu = Uu::default();
    let mut last_poll = Instant::now() - Duration::from_secs(3600);
    loop {
        let every = if uu.transition.is_some() {
            Duration::from_secs(2)
        } else if uu.install.is_none() {
            // Looking costs little; someone installing it wants to see it soon.
            Duration::from_secs(60)
        } else {
            Duration::from_secs(5)
        };
        if last_poll.elapsed() >= every {
            poll(&rpc, root, &mut uu);
            publish(&rpc, &mut uu);
            last_poll = Instant::now();
        }
        match wait(&commands, &done_rx, Duration::from_millis(500)) {
            Some(Event::Command(cmd)) => {
                handle(&rpc, &mut uu, cmd, &done_tx);
                publish(&rpc, &mut uu);
            }
            Some(Event::Done(Done::Note(text))) => {
                uu.transition = None;
                uu.note = Some((text, Instant::now()));
                last_poll = Instant::now() - Duration::from_secs(3600);
            }
            None => {}
        }
    }
}

enum Event {
    Command(Command),
    Done(Done),
}

fn wait(commands: &Receiver<Command>, done: &Receiver<Done>, within: Duration) -> Option<Event> {
    if let Ok(d) = done.try_recv() {
        return Some(Event::Done(d));
    }
    match commands.recv_timeout(within) {
        Ok(c) => Some(Event::Command(c)),
        Err(RecvTimeoutError::Timeout) => None,
        Err(RecvTimeoutError::Disconnected) => std::process::exit(0),
    }
}

/// Reads the package's settings (through gllinkd), and the plugin's process, config and
/// tunnel (directly).
fn poll(rpc: &Rpc, root: &Path, uu: &mut Uu) {
    let uci = rpc.request(
        "router.uci.show",
        json!({"config": PACKAGE}),
        Duration::from_secs(15),
    );
    let package = match uci {
        Ok(Value::Object(map)) => Some(map),
        _ => None,
    };
    uu.enabled = package
        .as_ref()
        .and_then(|m| m.get("config.enabled"))
        .and_then(Value::as_str)
        == Some("1");
    uu.process = find_process(root);
    uu.install = if package.is_some() {
        Some(Install::Package)
    } else if root.join(INSTALLER_MONITOR).exists() || uu.process.is_some() {
        Some(Install::Installer)
    } else {
        None
    };
    let conf = uu
        .process
        .as_ref()
        .and_then(|(_, c)| c.as_ref())
        .map(|c| root.join(c.strip_prefix("/").unwrap_or(c)))
        .or_else(|| (uu.install == Some(Install::Package)).then(|| root.join(PACKAGE_CONF)));
    // NetEase's plugin leaves nothing that says its version while it's stopped.
    let running = uu.running();
    uu.version = conf
        .and_then(|c| conf_version(&c))
        .or_else(|| uu.version.take().filter(|_| running));
    if let Some((_, until, on)) = &uu.transition {
        if Some(uu.running()) == *on || Instant::now() > *until {
            uu.transition = None;
        }
    }
    match (uu.running(), tunnel_bytes(root)) {
        (true, Some((tx, rx))) => {
            let now = Instant::now();
            if let Some((pt, pr, at)) = uu.totals {
                let secs = now.duration_since(at).as_secs_f64().max(0.5);
                uu.rates = Some((
                    tx.saturating_sub(pt) as f64 / secs,
                    rx.saturating_sub(pr) as f64 / secs,
                ));
            }
            uu.totals = Some((tx, rx, now));
        }
        (true, None) => {
            // Running, nothing boosted: no tunnel until a game is.
            uu.totals = None;
            uu.rates = Some((0.0, 0.0));
        }
        (false, _) => {
            uu.totals = None;
            uu.rates = None;
        }
    }
}

/// The plugin's process: its pid and the config it was given (the argument ending in `.conf`).
fn find_process(root: &Path) -> Option<(u32, Option<PathBuf>)> {
    let proc = root.join("proc");
    let mut found = None;
    for entry in std::fs::read_dir(&proc).ok()?.flatten() {
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|n| n.parse::<u32>().ok())
        else {
            continue;
        };
        let comm = std::fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        if !PROCESSES.contains(&comm.trim()) {
            continue;
        }
        let cmdline = std::fs::read(entry.path().join("cmdline")).unwrap_or_default();
        let conf = cmdline
            .split(|b| *b == 0)
            .skip(1)
            .find(|a| a.ends_with(b".conf"))
            .map(|a| PathBuf::from(String::from_utf8_lossy(a).into_owned()));
        // The lowest pid: the plugin, not a short-lived child of it.
        if found.as_ref().is_none_or(|(p, _)| pid < *p) {
            found = Some((pid, conf));
        }
    }
    found
}

/// `version=v14.12.2` in a `uu.conf`: "14.12.2".
fn conf_version(path: &Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines()
        .find_map(|l| l.trim().strip_prefix("version="))
        .map(|v| v.trim().trim_start_matches('v').to_owned())
        .filter(|v| !v.is_empty())
}

/// Bytes the tunnel has carried: (sent into it, the upload; out of it, the download).
fn tunnel_bytes(root: &Path) -> Option<(u64, u64)> {
    let stats = root.join("sys/class/net").join(TUNNEL).join("statistics");
    let read = |f: &str| {
        std::fs::read_to_string(stats.join(f))
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
    };
    Some((read("tx_bytes")?, read("rx_bytes")?))
}

/// Declares what changed shape, then every value.
fn publish(rpc: &Rpc, uu: &mut Uu) {
    let mut want: Vec<Value> = Vec::new();
    if let Some(install) = uu.install {
        want.push(
            json!({"id":"running","kind":"switch","name":"UU Game Booster",
            "symbol":"gamecontroller.fill",
            "confirm":"Games lose UU's boost until it's back on."}),
        );
        want.push(
            json!({"id":"down","kind":"reading","name":"Boosted Download","unit":"B/s",
            "history":true,"symbol":"arrow.down"}),
        );
        want.push(
            json!({"id":"up","kind":"reading","name":"Boosted Upload","unit":"B/s",
            "history":true,"symbol":"arrow.up"}),
        );
        want.push(json!({"id":"version","kind":"reading","name":"Plugin","symbol":"cpu"}));
        want.push(
            json!({"id":"installed_by","kind":"reading","name":"Installed By",
            "symbol":"shippingbox"}),
        );
        if install == Install::Package {
            want.push(json!({"id":"restart","kind":"button","name":"Restart UU",
                "symbol":"arrow.clockwise",
                "confirm":"Games being boosted lose their connection for a moment."}));
        }
    }
    let ids: Vec<String> = want
        .iter()
        .map(|e| e["id"].as_str().unwrap_or_default().to_owned())
        .collect();
    if ids != uu.declared {
        let gone: Vec<&String> = uu.declared.iter().filter(|d| !ids.contains(d)).collect();
        if !gone.is_empty() {
            rpc.notify("entities.remove", json!(gone));
        }
        rpc.notify("entities.declare", Value::Array(want));
        if uu.install.is_some() {
            rpc.notify(
                "cards.declare",
                json!([{"id":"main","title":"UU Game Booster","symbol":"gamecontroller.fill",
                    "entities":["running","down","up"]}]),
            );
        }
        uu.declared = ids;
    }
    let Some(install) = uu.install else {
        rpc.notify(
            "status",
            json!({"text": "UU Game Booster isn't installed on this router."}),
        );
        return;
    };
    let shown_on = uu
        .transition
        .as_ref()
        .and_then(|(_, _, on)| *on)
        .unwrap_or(uu.running());
    let (up, down) = uu.rates.map_or((Value::Null, Value::Null), |(u, d)| {
        (json!(u.round()), json!(d.round()))
    });
    let state: BTreeMap<&str, Value> = [
        ("running", json!(shown_on)),
        ("down", down),
        ("up", up),
        ("version", json!(uu.version)),
        ("installed_by", json!(install.title())),
    ]
    .into_iter()
    .collect();
    rpc.notify("state", json!(state));
    let switchable = install == Install::Package && uu.transition.is_none();
    let available: BTreeMap<&str, bool> = [
        ("running", switchable),
        ("down", uu.running()),
        ("up", uu.running()),
        ("restart", switchable && uu.running()),
    ]
    .into_iter()
    .collect();
    rpc.notify("available", json!(available));
    rpc.notify("status", json!({"text": status_text(uu, install)}));
}

/// Plain text is looked up in locales/ as it is.
fn status_text(uu: &Uu, install: Install) -> Value {
    if let Some((what, _, _)) = &uu.transition {
        return json!(what);
    }
    if let Some((note, at)) = &uu.note {
        if at.elapsed() < NOTE_SHOWN {
            return note.clone();
        }
    }
    let version = uu.version.as_deref();
    match (uu.running(), install, version) {
        (true, Install::Package, Some(v)) if !uu.enabled => t(
            "Running · v%@ · off in its settings, so it won't start again",
            [json!(v)],
        ),
        (true, Install::Package, None) if !uu.enabled => {
            json!("Running · off in its settings, so it won't start again")
        }
        (true, _, Some(v)) => t("Running · v%@", [json!(v)]),
        (true, _, None) => json!("Running"),
        (false, Install::Package, _) => json!("Off"),
        // Its monitor restarts the plugin within a minute; if it's off for longer, the
        // monitor isn't running.
        (false, Install::Installer, _) => {
            json!("Not running. Installed by UU's script, which starts it again by itself; reinstall it from the UU app if it stays off.")
        }
    }
}

/// A control set or pressed from an app or the screen. Answered at once (gllinkd waits 10 s
/// at most); starting and stopping report through the status line.
fn handle(rpc: &Arc<Rpc>, uu: &mut Uu, cmd: Command, done: &Sender<Done>) {
    let result: Result<(), String> = match (cmd.method.as_str(), cmd.entity.as_str()) {
        ("entity.set", "running") | ("entity.press", "restart")
            if uu.install != Some(Install::Package) =>
        {
            Err("Installed by UU's own script, which has no off switch. The uugamebooster package does.".into())
        }
        (_, "running" | "restart") if uu.transition.is_some() => {
            Err("Already starting or stopping.".into())
        }
        ("entity.set", "running") => {
            let on = cmd.value.as_bool().unwrap_or(false);
            uu.transition = Some((
                if on { "Starting…" } else { "Stopping…" }.to_owned(),
                Instant::now() + Duration::from_secs(if on { 60 } else { 30 }),
                Some(on),
            ));
            let (r, d) = (rpc.clone(), done.clone());
            std::thread::spawn(move || {
                // The init script starts it only while `enabled` is 1, and procd keeps it so
                // over a reboot.
                let set = r.request(
                    "router.uci.set",
                    json!({"config": PACKAGE, "section": "config", "option": "enabled",
                        "value": if on { "1" } else { "0" }}),
                    Duration::from_secs(15),
                );
                let out = set.and_then(|_| {
                    r.request(
                        "router.service",
                        json!({"name": PACKAGE, "action": if on { "start" } else { "stop" }}),
                        Duration::from_secs(130),
                    )
                });
                let failed = match out {
                    Ok(v) if v["code"] == 0 => None,
                    Ok(v) => Some(t("its service said exit %@", [v["code"].clone()])),
                    // gllinkd's own words: as they are.
                    Err(e) => Some(json!(e)),
                };
                if let Some(why) = failed {
                    if on {
                        // Off it stays, in its settings too: it shouldn't start at the next boot
                        // while every app shows it off.
                        let _ = r.request(
                            "router.uci.set",
                            json!({"config": PACKAGE, "section": "config", "option": "enabled",
                                "value": "0"}),
                            Duration::from_secs(15),
                        );
                    }
                    let _ = d.send(Done::Note(t(
                        if on {
                            "UU Game Booster didn't start: %@"
                        } else {
                            "UU Game Booster didn't stop: %@"
                        },
                        [why],
                    )));
                }
            });
            Ok(())
        }
        ("entity.press", "restart") => {
            uu.transition = Some((
                "Restarting…".into(),
                Instant::now() + Duration::from_secs(140),
                None,
            ));
            let (r, d) = (rpc.clone(), done.clone());
            std::thread::spawn(move || {
                let out = r.request(
                    "router.service",
                    json!({"name": PACKAGE, "action": "restart"}),
                    Duration::from_secs(130),
                );
                let note = match out {
                    Ok(v) if v["code"] == 0 => json!("Restarted."),
                    Ok(v) => t("Restarting failed (exit %@).", [v["code"].clone()]),
                    Err(e) => t("Restarting failed: %@", [json!(e)]),
                };
                let _ = d.send(Done::Note(note));
            });
            Ok(())
        }
        _ => Err("Not one of its controls.".into()),
    };
    rpc.answer(cmd.id, result);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in router's files.
    fn root(name: &str) -> PathBuf {
        let r = std::env::temp_dir().join(format!("ext-uubooster-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(r.join("proc")).unwrap();
        r
    }

    fn write(root: &Path, path: &str, bytes: &[u8]) {
        let p = root.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, bytes).unwrap();
    }

    #[test]
    fn finds_the_plugin_by_either_install() {
        let r = root("process");
        assert!(find_process(&r).is_none());
        write(&r, "proc/1/comm", b"procd\n");
        write(&r, "proc/812/comm", b"uuplugin\n");
        write(
            &r,
            "proc/812/cmdline",
            b"/tmp/uu/uuplugin\0/tmp/uu/uu.conf\0",
        );
        write(&r, "proc/900/comm", b"uuplugin\n");
        write(&r, "proc/self/comm", b"uuplugin\n");
        let (pid, conf) = find_process(&r).unwrap();
        assert_eq!(pid, 812);
        assert_eq!(conf.as_deref(), Some(Path::new("/tmp/uu/uu.conf")));

        let r = root("package");
        write(&r, "proc/77/comm", b"uugamebooster\n");
        write(
            &r,
            "proc/77/cmdline",
            b"/usr/bin/uugamebooster\0/usr/share/uugamebooster/uu.conf\0",
        );
        assert_eq!(find_process(&r).unwrap().0, 77);
    }

    #[test]
    fn reads_the_version_and_the_tunnel() {
        let r = root("files");
        write(&r, PACKAGE_CONF, b"log_level=info\nversion=v14.12.2\n");
        assert_eq!(
            conf_version(&r.join(PACKAGE_CONF)).as_deref(),
            Some("14.12.2")
        );
        assert!(conf_version(&r.join("missing")).is_none());
        assert!(tunnel_bytes(&r).is_none());
        write(&r, "sys/class/net/tun163/statistics/tx_bytes", b"1200\n");
        write(&r, "sys/class/net/tun163/statistics/rx_bytes", b"98000\n");
        assert_eq!(tunnel_bytes(&r), Some((1200, 98000)));
    }

    /// What gllinkd says in English: the template filled.
    fn en(v: &Value) -> String {
        match v {
            Value::String(s) => s.clone(),
            Value::Object(o) => {
                let mut out = o["key"].as_str().unwrap().to_owned();
                for a in o["args"].as_array().unwrap() {
                    out = out.replacen("%@", &en(a), 1);
                }
                out
            }
            other => other.to_string(),
        }
    }

    #[test]
    fn says_what_it_can_and_cant_do() {
        let mut uu = Uu {
            install: Some(Install::Installer),
            ..Uu::default()
        };
        assert!(en(&status_text(&uu, Install::Installer)).starts_with("Not running"));
        uu.process = Some((1, None));
        uu.version = Some("14.12.2".into());
        assert_eq!(en(&status_text(&uu, Install::Installer)), "Running · v14.12.2");
        uu.install = Some(Install::Package);
        assert!(en(&status_text(&uu, Install::Package)).contains("won't start again"));
        uu.enabled = true;
        assert_eq!(en(&status_text(&uu, Install::Package)), "Running · v14.12.2");
        uu.process = None;
        assert_eq!(en(&status_text(&uu, Install::Package)), "Off");
        uu.note = Some((
            t(
                "UU Game Booster didn't start: %@",
                [t("its service said exit %@", [json!(1)])],
            ),
            Instant::now(),
        ));
        assert!(en(&status_text(&uu, Install::Package)).contains("didn't start"));
        uu.note = Some((json!("old"), Instant::now() - NOTE_SHOWN));
        assert_eq!(en(&status_text(&uu, Install::Package)), "Off");
        uu.transition = Some(("Restarting…".into(), Instant::now(), None));
        assert_eq!(en(&status_text(&uu, Install::Package)), "Restarting…");
    }
}
