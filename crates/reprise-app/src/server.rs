//! The local web API and the configuration page, on 127.0.0.1 only.

use std::io::Read;
use std::sync::Arc;

use anyhow::{anyhow, bail, Context, Result};
use reprise_core::cubase;
use reprise_core::profile::Profile;
use serde::Deserialize;
use serde_json::{json, Value};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::runtime::{Command, Handle};
use crate::store::{Settings, Store};

pub const DEFAULT_PORT: u16 = 17643;
const PAGE: &str = include_str!("../ui/index.html");

/// The Contenu typefaces (SIL Open Font License), served to the page.
fn font(name: &str) -> Option<&'static [u8]> {
    Some(match name {
        "Inter-Regular.ttf" => include_bytes!("../ui/fonts/Inter-Regular.ttf"),
        "Inter-SemiBold.ttf" => include_bytes!("../ui/fonts/Inter-SemiBold.ttf"),
        "InterDisplay-SemiBold.ttf" => include_bytes!("../ui/fonts/InterDisplay-SemiBold.ttf"),
        "JetBrainsMono-Medium.ttf" => include_bytes!("../ui/fonts/JetBrainsMono-Medium.ttf"),
        "Inter-OFL.txt" => include_bytes!("../ui/fonts/Inter-OFL.txt"),
        "JetBrainsMono-OFL.txt" => include_bytes!("../ui/fonts/JetBrainsMono-OFL.txt"),
        _ => return None,
    })
}
const MAX_BODY: u64 = 1 << 20;

pub struct App {
    pub store: Arc<Store>,
    pub runtime: Handle,
    pub port: u16,
}

/// Binds the server. Fails when the port is taken, usually by a running Reprise.
pub fn bind(port: u16) -> Result<Server> {
    Server::http(("127.0.0.1", port)).map_err(|e| anyhow!("cannot listen on port {port}: {e}"))
}

/// Answers requests until the server is dropped.
pub fn serve(server: Server, app: App) {
    for request in server.incoming_requests() {
        handle(&app, request);
    }
}

struct Reply {
    status: u16,
    body: Vec<u8>,
    content_type: &'static str,
    extra: Vec<(&'static str, String)>,
}

impl Reply {
    fn json(value: Value) -> Self {
        Reply {
            status: 200,
            body: value.to_string().into_bytes(),
            content_type: "application/json",
            extra: vec![],
        }
    }
    fn error(status: u16, message: String) -> Self {
        let mut r = Reply::json(json!({ "error": message }));
        r.status = status;
        r
    }
}

fn header(request: &Request, name: &str) -> Option<String> {
    request
        .headers()
        .iter()
        .find(|h| h.field.as_str().as_str().eq_ignore_ascii_case(name))
        .map(|h| h.value.as_str().to_owned())
}

/// Only pages served by Reprise itself may use the API: the Host header
/// must name this machine (no DNS rebinding) and changes need a header a
/// foreign web page cannot send without a preflight we never grant.
fn allowed(app: &App, request: &Request) -> bool {
    let host_ok = header(request, "Host")
        .is_some_and(|h| h == format!("127.0.0.1:{}", app.port) || h == format!("localhost:{}", app.port));
    if !host_ok {
        return false;
    }
    let reads = matches!(request.method(), Method::Get | Method::Head);
    reads || header(request, "X-Reprise").as_deref() == Some("1")
}

fn handle(app: &App, mut request: Request) {
    let reply = if !allowed(app, &request) {
        Reply::error(403, "forbidden".into())
    } else {
        let mut body = String::new();
        let read = request.as_reader().take(MAX_BODY).read_to_string(&mut body);
        match read {
            Err(e) => Reply::error(400, format!("cannot read request: {e}")),
            Ok(_) => route(app, request.method().clone(), request.url(), &body)
                .unwrap_or_else(|e| Reply::error(400, format!("{e:#}"))),
        }
    };
    let mut response = Response::from_data(reply.body).with_status_code(reply.status);
    let mut headers = vec![
        ("Content-Type", reply.content_type.to_owned()),
        ("Cache-Control", "no-store".to_owned()),
        ("X-Content-Type-Options", "nosniff".to_owned()),
    ];
    headers.extend(reply.extra);
    for (name, value) in headers {
        if let Ok(h) = Header::from_bytes(name.as_bytes(), value.as_bytes()) {
            response.add_header(h);
        }
    }
    let _ = request.respond(response);
}

#[derive(Deserialize)]
struct FileArg {
    file: String,
}

fn route(app: &App, method: Method, url: &str, body: &str) -> Result<Reply> {
    let path = url.split('?').next().unwrap_or(url);
    let parts: Vec<&str> = path.trim_matches('/').split('/').collect();
    let store = &app.store;
    Ok(match (&method, parts.as_slice()) {
        (Method::Get, [""]) | (Method::Get, ["index.html"]) => Reply {
            status: 200,
            body: PAGE.replace("__VERSION__", env!("CARGO_PKG_VERSION")).into_bytes(),
            content_type: "text/html; charset=utf-8",
            extra: vec![],
        },
        (Method::Get, ["favicon.ico"]) | (Method::Get, ["icon.png"]) => Reply {
            status: 200,
            body: include_bytes!("../ui/icon32.png").to_vec(),
            content_type: "image/png",
            extra: vec![("Cache-Control", "max-age=86400".into())],
        },
        (Method::Get, ["fonts", name]) => match font(name) {
            Some(bytes) => Reply {
                status: 200,
                body: bytes.to_vec(),
                content_type: if name.ends_with(".txt") { "text/plain; charset=utf-8" } else { "font/ttf" },
                extra: vec![("Cache-Control", "max-age=86400".into())],
            },
            None => Reply::error(404, format!("no font {name}")),
        },
        (Method::Get, ["api", "state"]) => {
            let mut state = serde_json::to_value(app.runtime.live())?;
            // Lets an open window notice that a newer Reprise serves it now.
            state["page"] = json!(format!("{}-{}", env!("CARGO_PKG_VERSION"), PAGE.len()));
            Reply::json(state)
        }
        (Method::Get, ["api", "profiles"]) => Reply::json(json!({
            "profiles": store.list(),
            "settings": store.settings(),
            "home": store.dir().display().to_string(),
            "platform": std::env::consts::OS,
            "notes": crate::notes::all(),
        })),
        (Method::Post, ["api", "profiles"]) => {
            let profile = parse_profile(body)?;
            let file = store.create(&profile)?;
            app.runtime.send(Command::ProfilesChanged);
            Reply::json(json!({ "file": file }))
        }
        (Method::Get, ["api", "profiles", file]) => Reply::json(serde_json::to_value(store.load(file)?)?),
        (Method::Put, ["api", "profiles", file]) => {
            let profile = parse_profile(body)?;
            store.save(file, &profile)?;
            app.runtime.send(Command::ProfilesChanged);
            // The settings, not the runtime's published state, which can lag a switch.
            if store.settings().active.as_deref() == Some(*file) {
                app.runtime.send(Command::Apply { file: file.to_string(), profile });
            }
            Reply::json(json!({ "ok": true }))
        }
        (Method::Delete, ["api", "profiles", file]) => {
            if store.settings().active.as_deref() == Some(*file) {
                bail!("this profile is in use; switch to another one first");
            }
            store.delete(file)?;
            app.runtime.send(Command::ProfilesChanged);
            Reply::json(json!({ "ok": true }))
        }
        (Method::Post, ["api", "activate"]) => {
            let FileArg { file } = serde_json::from_str(body)?;
            let profile = store.load(&file)?;
            store.update_settings(|s| s.active = Some(file.clone()))?;
            app.runtime.send(Command::Apply { file, profile });
            Reply::json(json!({ "ok": true }))
        }
        (Method::Put, ["api", "settings"]) => {
            let new: Settings = serde_json::from_str(body).context("settings are not valid")?;
            if ![0, 90, 180, 270].contains(&new.display_rotate) {
                bail!("display rotation must be 0, 90, 180 or 270");
            }
            crate::autostart::set(new.start_with_windows)?;
            let settings = store.update_settings(|s| {
                // The active profile is chosen through /api/activate only.
                let active = s.active.take();
                *s = new;
                s.active = active;
            })?;
            app.runtime.send(Command::Settings(settings));
            Reply::json(json!({ "ok": true }))
        }
        (Method::Post, ["api", "power"]) => {
            let on = serde_json::from_str::<Value>(body)?.get("on").and_then(Value::as_bool).unwrap_or(true);
            app.runtime.send(Command::Power(on));
            Reply::json(json!({ "ok": true }))
        }
        (Method::Post, ["api", "redraw"]) => {
            app.runtime.send(Command::Redraw);
            Reply::json(json!({ "ok": true }))
        }
        (Method::Get, ["api", "midi-ports"]) => {
            let mut outputs = reprise_core::midi::output_names().unwrap_or_default();
            outputs.retain(|name| !crate::store::is_core_port(name));
            Reply::json(json!({ "outputs": outputs }))
        }
        (Method::Get, ["api", "cubase", file]) => {
            let (_, script) = cubase_script(app, file)?;
            Reply {
                status: 200,
                body: script.into_bytes(),
                content_type: "text/javascript; charset=utf-8",
                extra: vec![(
                    "Content-Disposition",
                    "attachment; filename=\"contenu_reprise.js\"".to_owned(),
                )],
            }
        }
        (Method::Post, ["api", "cubase", file]) => {
            let (_, script) = cubase_script(app, file)?;
            let documents = crate::paths::documents_dir().context("cannot find the Documents folder")?;
            let path = documents.join(cubase::script_path());
            if let Some(dir) = path.parent() {
                std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
            }
            std::fs::write(&path, script).with_context(|| format!("cannot write {}", path.display()))?;
            Reply::json(json!({ "path": path.display().to_string() }))
        }
        _ => Reply::error(404, format!("nothing at {method} {path}")),
    })
}

fn parse_profile(body: &str) -> Result<Profile> {
    let profile: Profile = serde_json::from_str(body).context("profile is not valid")?;
    profile.validate()?;
    Ok(profile)
}

fn cubase_script(app: &App, file: &str) -> Result<(Profile, String)> {
    let mut profile = app.store.load(file)?;
    // The app sends on the Reprise port, so that is the port the script names.
    profile.route = reprise_core::profile::Route::Computer;
    let settings = app.store.settings();
    let computer_port = settings.midi_port_name();
    let port = cubase::port_name(&profile, &computer_port);
    let script = cubase::script(&profile, &port);
    Ok((profile, script))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::net::TcpStream;

    fn request(port: u16, method: &str, path: &str, body: &str, guard: bool) -> (u16, String) {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
        let guard = if guard { "X-Reprise: 1\r\n" } else { "" };
        write!(
            stream,
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{guard}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        let status = text[9..12].parse().unwrap();
        let body = text.split("\r\n\r\n").nth(1).unwrap_or("").to_owned();
        (status, body)
    }

    #[test]
    fn api_saves_switches_and_guards_changes() {
        let home = std::env::temp_dir().join(format!("reprise-test-server-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let store = Arc::new(Store::at(&home).unwrap());
        let runtime = crate::runtime::start(store.clone(), true).unwrap();
        let server = bind(0).unwrap();
        let port = server.server_addr().to_ip().unwrap().port();
        let app = App { store: store.clone(), runtime, port };
        std::thread::spawn(move || serve(server, app));

        let (status, page) = request(port, "GET", "/", "", false);
        assert_eq!(status, 200);
        assert!(page.contains("<title>Reprise</title>"));

        let mut profile = Profile::builtin();
        profile.name = "Strings".into();
        let text = serde_json::to_string(&profile).unwrap();
        assert_eq!(request(port, "POST", "/api/profiles", &text, false).0, 403);
        let (status, body) = request(port, "POST", "/api/profiles", &text, true);
        assert_eq!(status, 200, "{body}");
        assert!(body.contains("strings.json"));

        let bad = text.replace("\"midi_channel\":1", "\"midi_channel\":17");
        let (status, body) = request(port, "PUT", "/api/profiles/strings.json", &bad, true);
        assert_eq!(status, 400);
        assert!(body.contains("outside 1 to 16"), "{body}");

        assert_eq!(request(port, "POST", "/api/activate", r#"{"file":"strings.json"}"#, true).0, 200);
        assert_eq!(store.settings().active.as_deref(), Some("strings.json"));
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        while request(port, "GET", "/api/state", "", false).1.find("\"active\":\"strings.json\"").is_none() {
            assert!(std::time::Instant::now() < deadline, "runtime did not switch");
            std::thread::sleep(std::time::Duration::from_millis(30));
        }
        // The profile in use cannot be deleted.
        assert_eq!(request(port, "DELETE", "/api/profiles/strings.json", "", true).0, 400);

        let (status, script) = request(port, "GET", "/api/cubase/strings.json", "", false);
        assert_eq!(status, 200);
        assert!(script.contains("midiremote_api_v1"));
        let _ = std::fs::remove_dir_all(home);
    }
}
