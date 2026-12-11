mod vault;
mod adblock_native;
mod native;
mod extensions;

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};
use std::sync::Mutex;
use std::path::{Path, PathBuf};

use tauri::{State,
    webview::{DownloadEvent, PageLoadEvent, WebviewBuilder},
    window::WindowBuilder,
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, Rect, Url, Webview, WebviewUrl,
    WindowEvent,
};

const RAIL_W: f64 = 58.0;
const TOP_H: f64 = 94.0;
const PANEL_W: f64 = 380.0;
const ZEN_MS: f64 = 240.0;
const MINI_W: f64 = 380.0;
const MINI_H: f64 = 184.0;
const MINI_H_BIG: f64 = 480.0;

const HOME: &str = "https://www.google.com/";

static NEXT_ID: AtomicU32 = AtomicU32::new(1);
static ADBLOCK: AtomicBool = AtomicBool::new(false);
static KEYS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static ALLOW: Mutex<Vec<String>> = Mutex::new(Vec::new());
/// Exceptions déjà transmises à uBlock Origin Lite pendant cette session.
static UBOL_SYNCED: Mutex<Option<Vec<String>>> = Mutex::new(None);
static PROFILE: Mutex<String> = Mutex::new(String::new());
static DL_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);
static DL_ASK: AtomicBool = AtomicBool::new(false);
static CLEAR_ON_EXIT: AtomicBool = AtomicBool::new(false);
static ACTIVE_TAB: AtomicU32 = AtomicU32::new(0);
static ACTIVE_PANEL: Mutex<Option<String>> = Mutex::new(None);
/// Onglet dont une vidéo (ou un élément) est en plein écran : il couvre alors toute la fenêtre.
static FS_TAB: AtomicU32 = AtomicU32::new(0);

const PAGE_JS: &str = include_str!("page.js");
const ADBLOCK_JS: &str = include_str!("adblock.js");

fn keys_snapshot() -> Vec<String> {
    KEYS.lock().map(|k| k.clone()).unwrap_or_default()
}

fn allow_snapshot() -> Vec<String> {
    ALLOW.lock().map(|k| k.clone()).unwrap_or_default()
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 40 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

fn profile_id() -> String {
    let p = PROFILE.lock().map(|p| p.clone()).unwrap_or_default();
    if valid_id(&p) { p } else { "default".to_string() }
}

fn browsing_root(app: &AppHandle) -> Option<PathBuf> {
    app.path().app_local_data_dir().ok().map(|d| d.join("browsing"))
}

fn profile_dir(app: &AppHandle) -> Option<PathBuf> {
    let dir = browsing_root(app)?.join(profile_id());
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

fn clear_data(app: &AppHandle) -> Result<(), String> {
    let mut found = false;
    let mut first_err = None;
    for (label, wv) in app.webviews() {
        if label.starts_with("tab-") || label.starts_with("panel-") {
            found = true;
            if let Err(e) = wv.clear_all_browsing_data() {
                first_err.get_or_insert(e.to_string());
            }
        }
    }
    // Aucun onglet ouvert : aucun moteur web ne tient le dossier du profil,
    // on peut donc le supprimer directement.
    if !found {
        if let Some(dir) = browsing_root(app).map(|r| r.join(profile_id())) {
            if dir.is_dir() {
                std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
            }
        }
    }
    first_err.map_or(Ok(()), Err)
}

fn page_script(restore: Option<&serde_json::Value>) -> String {
    let cfg = serde_json::json!({
        "keys": keys_snapshot(),
        "allow": allow_snapshot(),
        "restore": restore,
    });
    let extra = if ADBLOCK.load(Ordering::SeqCst) { ADBLOCK_JS } else { "" };
    format!("window.__TWEAX_CFG = {cfg};\n{PAGE_JS}{extra}")
}

/// État d'une page mise en veille (adresse, défilement, position de la vidéo),
/// nettoyé avant d'être réinjecté dans le nouvel onglet.
fn clean_restore(r: Option<serde_json::Value>) -> Option<serde_json::Value> {
    let r = r?;
    let url = r.get("url")?.as_str()?;
    if url.is_empty() || url.len() > 4000 {
        return None;
    }
    let num = |k: &str, max: f64| r.get(k).and_then(|v| v.as_f64()).filter(|v| v.is_finite()).unwrap_or(0.0).clamp(0.0, max);
    Some(serde_json::json!({ "url": url, "y": num("y", 1e7).round(), "t": num("t", 1e6).floor() }))
}

fn unique_path(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let stem = Path::new(name).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = Path::new(name).extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    let mut n = 1;
    loop {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

#[derive(Clone, serde::Serialize)]
struct DownloadInfo {
    url: String,
    path: Option<String>,
    success: Option<bool>,
}
static PANEL_OPEN: AtomicBool = AtomicBool::new(false);

static ZEN: AtomicBool = AtomicBool::new(false);
static AUTO_HIDE_ENABLED: AtomicBool = AtomicBool::new(false);
static ZEN_GEN: AtomicU32 = AtomicU32::new(0);
static RAIL_CUR: AtomicU64 = AtomicU64::new(RAIL_W.to_bits());
static TOP_CUR: AtomicU64 = AtomicU64::new(TOP_H.to_bits());

fn rail_cur() -> f64 {
    f64::from_bits(RAIL_CUR.load(Ordering::SeqCst))
}
fn top_cur() -> f64 {
    f64::from_bits(TOP_CUR.load(Ordering::SeqCst))
}

#[derive(Clone, serde::Serialize)]
struct TabUpdate {
    id: u32,
    url: String,
    loading: bool,
}

fn normalize(input: &str) -> Url {
    let s = input.trim();
    if s.is_empty() {
        return Url::parse(HOME).unwrap();
    }
    if s == "about:blank" {
        return Url::parse("about:blank").unwrap();
    }
    if s.starts_with("http://") || s.starts_with("https://") || s.starts_with("file://") {
        if let Ok(u) = Url::parse(s) {
            return u;
        }
    }
    if !s.contains(' ') {
        let host = s.split(['/', '?', '#']).next().unwrap_or("");
        let host = host.rsplit_once('@').map(|(_, h)| h).unwrap_or(host);
        let bare = if host.starts_with('[') {
            host.split(']').next().map(|h| h.trim_start_matches('['))
        } else {
            host.split(':').next()
        }
        .unwrap_or("")
        .to_ascii_lowercase();
        // Machine locale ou adresse IP : presque toujours servie en HTTP (dev, routeur, NAS).
        let local = bare == "localhost"
            || bare.ends_with(".localhost")
            || bare.parse::<std::net::IpAddr>().is_ok();
        if local || s.contains('.') {
            let scheme = if local { "http" } else { "https" };
            if let Ok(u) = Url::parse(&format!("{scheme}://{s}")) {
                return u;
            }
        }
    }
    Url::parse_with_params("https://www.google.com/search", &[("q", s)]).unwrap()
}

/// Page servie par l'application elle-même (et non par un site web).
fn is_app_url(u: &Url) -> bool {
    u.scheme() == "tauri" || (matches!(u.scheme(), "http" | "https") && u.host_str() == Some("tauri.localhost"))
}

fn is_home_url(u: &Url) -> bool {
    is_app_url(u) && u.path() == "/home.html"
}

/// Un onglet ou un panneau ne doit jamais charger une page interne de Tweax
/// (index.html, music.html…) : seule la page d'accueil y est autorisée.
fn allowed_in_tab(u: &Url) -> bool {
    !is_app_url(u) || is_home_url(u)
}

fn tab(app: &AppHandle, id: u32) -> Result<Webview, String> {
    app.get_webview(&format!("tab-{id}"))
        .ok_or_else(|| format!("onglet {id} introuvable"))
}

fn content_rect(win_w: f64, win_h: f64) -> (f64, f64, f64, f64) {
    let fs = FS_TAB.load(Ordering::SeqCst);
    if fs != 0 && fs == ACTIVE_TAB.load(Ordering::SeqCst) {
        return (0.0, 0.0, win_w.max(1.0), win_h.max(1.0));
    }
    let left = rail_cur() + if PANEL_OPEN.load(Ordering::SeqCst) { PANEL_W } else { 0.0 };
    let top = top_cur();
    (left, top, (win_w - left).max(1.0), (win_h - top).max(1.0))
}

fn panel_rect(win_h: f64) -> (f64, f64, f64, f64) {
    let top = top_cur();
    (rail_cur(), top, PANEL_W, (win_h - top).max(1.0))
}

fn place(wv: &Webview, r: (f64, f64, f64, f64)) {
    let _ = wv.set_bounds(Rect {
        position: LogicalPosition::new(r.0, r.1).into(),
        size: LogicalSize::new(r.2, r.3).into(),
    });
}

fn window_size(app: &AppHandle) -> Option<(f64, f64)> {
    let window = app.get_window("main")?;
    let scale = window.scale_factor().ok()?;
    let s = window.inner_size().ok()?.to_logical::<f64>(scale);
    Some((s.width, s.height))
}

fn layout(app: &AppHandle) {
    let Some((w, h)) = window_size(app) else { return };
    for (label, wv) in app.webviews() {
        if label == "ui" {
            place(&wv, (0.0, 0.0, w, h));
        } else if label.starts_with("panel-") {
            place(&wv, panel_rect(h));
        } else if label.starts_with("tab-") {
            place(&wv, content_rect(w, h));
        }
    }
}

fn layout_visible(app: &AppHandle) {
    let Some((w, h)) = window_size(app) else { return };
    if let Some(ui) = app.get_webview("ui") {
        place(&ui, (0.0, 0.0, w, h));
    }
    let tab_id = ACTIVE_TAB.load(Ordering::SeqCst);
    if tab_id != 0 {
        if let Some(wv) = app.get_webview(&format!("tab-{tab_id}")) {
            place(&wv, content_rect(w, h));
        }
    }
    let panel = ACTIVE_PANEL.lock().ok().and_then(|p| p.clone());
    if let Some(label) = panel {
        if let Some(wv) = app.get_webview(&label) {
            place(&wv, panel_rect(h));
        }
    }
}

fn hide_all_tabs(app: &AppHandle) {
    let prev = ACTIVE_TAB.swap(0, Ordering::SeqCst);
    leave_fullscreen(app);
    for (label, wv) in app.webviews() {
        if label.starts_with("tab-") {
            let _ = wv.hide();
        }
    }
    // L'onglet qu'on quitte passe en mémoire réduite (rétabli quand on y revient).
    if prev != 0 {
        if let Some(wv) = app.get_webview(&format!("tab-{prev}")) {
            native::set_low_memory(&wv, true);
        }
    }
}

/// Une page demande (ou quitte) le plein écran : la fenêtre passe en plein écran
/// et l'onglet la couvre entièrement, sans barres autour.
fn set_tab_fullscreen(app: &AppHandle, id: u32, on: bool) {
    if on {
        if ACTIVE_TAB.load(Ordering::SeqCst) != id {
            return;
        }
        FS_TAB.store(id, Ordering::SeqCst);
    } else if FS_TAB.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst).is_err() {
        return;
    }
    if let Some(win) = app.get_window("main") {
        let _ = win.set_fullscreen(on);
    }
    layout_visible(app);
}

/// Sort du plein écran (changement ou fermeture d'onglet, réglages…).
fn leave_fullscreen(app: &AppHandle) {
    let id = FS_TAB.swap(0, Ordering::SeqCst);
    if id == 0 {
        return;
    }
    if let Some(win) = app.get_window("main") {
        let _ = win.set_fullscreen(false);
    }
    if let Some(wv) = app.get_webview(&format!("tab-{id}")) {
        let _ = wv.eval("document.fullscreenElement && document.exitFullscreen().catch(() => {})");
    }
}

fn hide_all_panels(app: &AppHandle) {
    if let Ok(mut p) = ACTIVE_PANEL.lock() {
        *p = None;
    }
    for (label, wv) in app.webviews() {
        if label.starts_with("panel-") {
            let _ = wv.hide();
        }
    }
}

fn set_edge_hint(wv: &Webview, show: bool) {
    let js = if show {
        r#"(() => {
          let h = document.getElementById('tweax-edge-hint');
          if (!h) {
            h = document.createElement('div');
            h.id = 'tweax-edge-hint';
            h.textContent = '↑ Survolez le bord supérieur ou gauche pour réafficher les barres';
            Object.assign(h.style, {
              position:'fixed', top:'12px', left:'50%', transform:'translateX(-50%)',
              zIndex:'2147483647', padding:'9px 14px',
              border:'1px solid rgba(255,255,255,.22)', borderRadius:'999px',
              background:'rgba(18,18,18,.48)', color:'#fff',
              font:'12px Segoe UI, sans-serif', boxShadow:'0 5px 22px rgba(0,0,0,.22)',
              pointerEvents:'none', backdropFilter:'blur(22px)',
              opacity:'0', transition:'opacity .22s ease'
            });
            (document.documentElement || document.body).appendChild(h);
            requestAnimationFrame(() => { h.style.opacity = '1'; });
          }
          clearTimeout(window.__tweaxHintTimer);
          window.__tweaxHintTimer = setTimeout(() => {
            const hint = document.getElementById('tweax-edge-hint');
            if (hint) {
              hint.style.opacity = '0';
              setTimeout(() => hint.remove(), 240);
            }
          }, 5000);
        })();"#
    } else {
        r#"clearTimeout(window.__tweaxHintTimer); document.getElementById('tweax-edge-hint')?.remove();"#
    };
    let _ = wv.eval(js);
}

fn watch_zen_edges(app: AppHandle) {
    std::thread::spawn(move || {
        let mut away_since: Option<Instant> = None;
        let mut sent_enter = false;
        let mut sent_exit = false;
        loop {
            let idle = !ZEN.load(Ordering::SeqCst) && !AUTO_HIDE_ENABLED.load(Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(if idle { 400 } else { 60 }));
            let Some(win) = app.get_window("main") else { return };
            if idle {
                away_since = None; sent_enter = false; sent_exit = false;
                continue;
            }
            let (Ok(cur), Ok(pos), Ok(size)) = (win.cursor_position(), win.inner_position(), win.inner_size()) else { continue };
            let x = cur.x - pos.x as f64;
            let y = cur.y - pos.y as f64;
            let inside = x >= 0.0 && y >= 0.0 && x < size.width as f64 && y < size.height as f64;
            if !inside { away_since = None; sent_enter = false; sent_exit = false; continue; }
            if ZEN.load(Ordering::SeqCst) {
                away_since = None; sent_enter = false;
                if (x <= 14.0 || y <= 14.0) && !sent_exit {
                    sent_exit = true; let _ = app.emit("zen-exit", ());
                } else if x > 24.0 && y > 24.0 { sent_exit = false; }
            } else {
                sent_exit = false;
                let in_chrome = x <= RAIL_W + 4.0 || y <= TOP_H + 4.0;
                if in_chrome || !AUTO_HIDE_ENABLED.load(Ordering::SeqCst) {
                    away_since = None;
                    sent_enter = false;
                } else {
                    if away_since.is_none() { away_since = Some(Instant::now()); }
                    if !sent_enter && away_since.map(|t| t.elapsed() >= Duration::from_millis(750)).unwrap_or(false) {
                        sent_enter = true; let _ = app.emit("zen-enter", ());
                    }
                }
            }
        }
    });
}

#[tauri::command]
async fn new_tab(
    app: AppHandle,
    url: Option<String>,
    private: Option<bool>,
    restore: Option<serde_json::Value>,
) -> Result<u32, String> {
    let private = private.unwrap_or(false);
    let window = app.get_window("main").ok_or("fenêtre introuvable")?;
    let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
    let url = url.unwrap_or_default();
    let is_home = url.trim().is_empty();
    let target = if is_home {
        WebviewUrl::App("home.html".into())
    } else {
        WebviewUrl::External(normalize(&url))
    };

    hide_all_tabs(&app);

    let (w, h) = window_size(&app).ok_or("taille introuvable")?;
    let (x, y, cw, ch) = content_rect(w, h);

    let handle = app.clone();
    let popup_handle = app.clone();
    let key_handle = app.clone();
    let dl_handle = app.clone();
    let current_host: std::sync::Arc<std::sync::Mutex<String>> =
        std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let host_for_load = current_host.clone();
    let mut builder = WebviewBuilder::new(format!("tab-{id}"), target)
        .initialization_script(page_script(clean_restore(restore).as_ref()))
        .incognito(private)
        .browser_extensions_enabled(true)
        .on_document_title_changed(move |_wv, title| {
            if let Some(rest) = title.strip_prefix("\u{200b}tweax-key:") {
                let combo = rest.rsplit_once(':').map(|(c, _)| c).unwrap_or(rest);
                let _ = key_handle.emit("page-key", combo.to_string());
            } else if let Some(rest) = title.strip_prefix("\u{200b}tweax-media:") {
                let _ = key_handle.emit("tab-media", serde_json::json!({ "id": id, "on": rest.starts_with('1') }));
            } else if !title.starts_with('\u{200b}') {
                let clean: String = title.trim().chars().take(300).collect();
                let _ = key_handle.emit("tab-title", serde_json::json!({ "id": id, "title": clean }));
            }
        })
        .on_navigation(|url| allowed_in_tab(url))
        .on_download(move |_wv, event| {
            match event {
                DownloadEvent::Requested { url, destination } => {
                    let name = destination
                        .file_name()
                        .map(|n| n.to_owned())
                        .unwrap_or_else(|| "telechargement".into());
                    let custom = DL_DIR.lock().ok().and_then(|d| d.clone()).filter(|d| d.is_dir());
                    if let Some(dir) = custom.or_else(|| dl_handle.path().download_dir().ok()) {
                        *destination = unique_path(&dir, &name);
                    }
                    if DL_ASK.load(Ordering::SeqCst) {
                        let mut dialog = rfd::FileDialog::new().set_file_name(name.to_string_lossy().to_string());
                        if let Some(dir) = destination.parent() {
                            dialog = dialog.set_directory(dir);
                        }
                        if let Some(win) = dl_handle.get_window("main") {
                            dialog = dialog.set_parent(&win);
                        }
                        match dialog.save_file() {
                            Some(chosen) => *destination = chosen,
                            None => return false,
                        }
                    }
                    let _ = dl_handle.emit(
                        "download-started",
                        DownloadInfo {
                            url: url.to_string(),
                            path: Some(destination.to_string_lossy().into_owned()),
                            success: None,
                        },
                    );
                }
                DownloadEvent::Finished { url, path, success } => {
                    let _ = dl_handle.emit(
                        "download-done",
                        DownloadInfo {
                            url: url.to_string(),
                            path: path.map(|p| p.to_string_lossy().into_owned()),
                            success: Some(success),
                        },
                    );
                }
                _ => {}
            }
            true
        })
        .on_new_window(move |url, _features| {
            let _ = popup_handle.emit("new-window", url.to_string());
            tauri::webview::NewWindowResponse::Deny
        })
        .transparent(cfg!(target_os = "windows"))
        .background_color(if is_home && cfg!(target_os = "windows") {
            tauri::webview::Color(0, 0, 0, 0)
        } else {
            tauri::webview::Color(255, 255, 255, 255)
        })
        .on_page_load(move |wv, payload| {
            if let Ok(mut h) = host_for_load.lock() {
                *h = payload.url().host_str().unwrap_or("").to_lowercase();
            }
            #[cfg(target_os = "windows")]
            {
                use tauri::webview::Color;
                if is_home_url(payload.url()) {
                    let _ = wv.set_background_color(Some(Color(0, 0, 0, 0)));
                } else {
                    let _ = wv.set_background_color(Some(Color(255, 255, 255, 255)));
                }
            }
            if ZEN.load(Ordering::SeqCst) { set_edge_hint(&wv, true); }
            #[cfg(not(target_os = "windows"))]
            let _ = &wv;
            let _ = handle.emit(
                "tab-updated",
                TabUpdate {
                    id,
                    url: payload.url().to_string(),
                    loading: matches!(payload.event(), PageLoadEvent::Started),
                },
            );
        });

    if !private {
        if let Some(dir) = profile_dir(&app) {
            builder = builder.data_directory(dir);
        }
    }

    let wv = window
        .add_child(builder, LogicalPosition::new(x, y), LogicalSize::new(cw, ch))
        .map_err(|e| e.to_string())?;
    adblock_native::install(&wv, current_host);
    extensions::apply(&wv);
    let ev_handle = app.clone();
    native::install(&wv, move |ev| match ev {
        native::TabEvent::Url(url) => {
            let _ = ev_handle.emit("tab-url", serde_json::json!({ "id": id, "url": url }));
        }
        native::TabEvent::Audio(on) => {
            let _ = ev_handle.emit("tab-audio", serde_json::json!({ "id": id, "playing": on }));
        }
        native::TabEvent::FullScreen(on) => {
            // Rappel venu du fil principal : on change la fenêtre depuis un autre fil.
            let h = ev_handle.clone();
            std::thread::spawn(move || set_tab_fullscreen(&h, id, on));
        }
    });
    if is_home {
        let _ = wv.hide();
    } else {
        ACTIVE_TAB.store(id, Ordering::SeqCst);
    }

    Ok(id)
}

#[tauri::command]
async fn switch_tab(app: AppHandle, id: u32) -> Result<(), String> {
    let wv = tab(&app, id)?;
    hide_all_tabs(&app);
    if let Some((w, h)) = window_size(&app) {
        place(&wv, content_rect(w, h));
    }
    native::set_low_memory(&wv, false);
    wv.show().map_err(|e| e.to_string())?;
    ACTIVE_TAB.store(id, Ordering::SeqCst);
    let _ = wv.set_focus();
    Ok(())
}

#[tauri::command]
async fn set_muted(app: AppHandle, id: u32, muted: bool) -> Result<(), String> {
    native::set_muted(&tab(&app, id)?, muted)
}

/// Lit l'état de la page (adresse, défilement, position de la vidéo) juste
/// avant sa mise en veille, pour la rouvrir exactement au même endroit.
#[tauri::command]
async fn capture_tab(app: AppHandle, id: u32) -> Result<Option<serde_json::Value>, String> {
    let wv = tab(&app, id)?;
    let json = tauri::async_runtime::spawn_blocking(move || {
        native::eval_result(&wv, "window.__tweaxState ? window.__tweaxState() : null", Duration::from_millis(1500))
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(json
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .filter(|v| v.is_object()))
}

#[tauri::command]
async fn set_adblock(app: AppHandle, enabled: bool, allow: Option<Vec<String>>, ublock: Option<bool>) -> Result<(), String> {
    ADBLOCK.store(enabled, Ordering::SeqCst);
    let ublock_on = enabled && ublock.unwrap_or(true);
    let ublock_changed = extensions::UBLOCK.swap(ublock_on, Ordering::SeqCst) != ublock_on;
    let list: Vec<String> = allow
        .unwrap_or_default()
        .into_iter()
        .map(|h| h.trim().to_lowercase())
        .filter(|h| !h.is_empty() && h.len() <= 120 && h.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-'))
        .take(200)
        .collect();
    let script = format!(
        "window.__tweaxAllow = {};window.__tweaxAdSync && window.__tweaxAdSync();",
        serde_json::to_string(&list).map_err(|e| e.to_string())?
    );
    // Les exceptions valent aussi pour uBlock Origin Lite : on ne les lui
    // retransmet que si elles ont changé (ou s'il vient d'être activé).
    if let Ok(mut last) = UBOL_SYNCED.lock() {
        if !ublock_on {
            *last = None;
        } else if last.as_ref() != Some(&list) {
            *last = Some(list.clone());
            extensions::sync_allow(&app, profile_dir(&app), list.clone());
        }
    }
    if let Ok(mut a) = ALLOW.lock() {
        *a = list;
    }
    for (label, wv) in app.webviews() {
        if label.starts_with("tab-") {
            let _ = wv.eval(&script);
        }
        if ublock_changed && (label.starts_with("tab-") || label.starts_with("panel-")) {
            extensions::apply(&wv);
        }
    }
    Ok(())
}

#[tauri::command]
async fn set_profile(id: String) -> Result<(), String> {
    if !valid_id(&id) {
        return Err("profil invalide".into());
    }
    if let Ok(mut p) = PROFILE.lock() {
        *p = id;
    }
    Ok(())
}

#[tauri::command]
async fn delete_profile_data(app: AppHandle, id: String) -> Result<(), String> {
    if !valid_id(&id) || id == "default" || id == profile_id() {
        return Err("profil invalide".into());
    }
    if let Some(root) = browsing_root(&app) {
        let dir = root.join(&id);
        if dir.is_dir() {
            std::fs::remove_dir_all(dir).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

#[tauri::command]
async fn set_downloads(dir: Option<String>, ask: bool) -> Result<(), String> {
    let path = dir.map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).map(PathBuf::from);
    if let Ok(mut d) = DL_DIR.lock() {
        *d = path;
    }
    DL_ASK.store(ask, Ordering::SeqCst);
    Ok(())
}

#[tauri::command]
async fn pick_folder(app: AppHandle) -> Result<Option<String>, String> {
    let mut dialog = rfd::AsyncFileDialog::new();
    if let Some(win) = app.get_window("main") {
        dialog = dialog.set_parent(&win);
    }
    Ok(dialog.pick_folder().await.map(|h| h.path().to_string_lossy().into_owned()))
}

#[tauri::command]
async fn save_text_file(app: AppHandle, name: String, content: String) -> Result<String, String> {
    let clean: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if clean.is_empty() || content.len() > 20_000_000 {
        return Err("fichier invalide".into());
    }
    let custom = DL_DIR.lock().ok().and_then(|d| d.clone()).filter(|d| d.is_dir());
    let dir = custom
        .or_else(|| app.path().download_dir().ok())
        .ok_or("dossier introuvable")?;
    let target = unique_path(&dir, std::ffi::OsStr::new(&clean));
    std::fs::write(&target, content).map_err(|e| e.to_string())?;
    Ok(target.to_string_lossy().into_owned())
}

#[tauri::command]
async fn clear_browsing_data(app: AppHandle) -> Result<(), String> {
    clear_data(&app)
}

#[tauri::command]
async fn set_clear_on_exit(app: AppHandle, enabled: bool) -> Result<(), String> {
    CLEAR_ON_EXIT.store(enabled, Ordering::SeqCst);
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let marker = dir.join("clear_on_exit");
    if enabled {
        std::fs::write(marker, b"1").map_err(|e| e.to_string())
    } else if marker.exists() {
        std::fs::remove_file(marker).map_err(|e| e.to_string())
    } else {
        Ok(())
    }
}

#[tauri::command]
async fn set_hw_accel(app: AppHandle, enabled: bool) -> Result<(), String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let marker = dir.join("no_hw_accel");
    if enabled {
        if marker.exists() {
            std::fs::remove_file(marker).map_err(|e| e.to_string())
        } else {
            Ok(())
        }
    } else {
        std::fs::write(marker, b"1").map_err(|e| e.to_string())
    }
}

#[tauri::command]
async fn get_hw_accel(app: AppHandle) -> Result<bool, String> {
    let dir = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(!dir.join("no_hw_accel").exists())
}

#[tauri::command]
async fn reader_mode(app: AppHandle, id: u32) -> Result<(), String> {
    tab(&app, id)?
        .eval("window.__tweaxReader && window.__tweaxReader.toggle()")
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_shortcuts(app: AppHandle, keys: Vec<String>) -> Result<(), String> {
    let script = format!(
        "window.__tweaxKeys = {};",
        serde_json::to_string(&keys).map_err(|e| e.to_string())?
    );
    if let Ok(mut k) = KEYS.lock() {
        *k = keys;
    }
    for (label, wv) in app.webviews() {
        if label.starts_with("tab-") {
            let _ = wv.eval(&script);
        }
    }
    Ok(())
}

#[tauri::command]
async fn find_in_page(app: AppHandle, id: u32) -> Result<(), String> {
    tab(&app, id)?
        .eval("window.__tweaxFind && window.__tweaxFind.open()")
        .map_err(|e| e.to_string())
}

/// N'accepte qu'un chemin absolu vers un fichier ou dossier existant.
fn existing_path(path: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(path.trim());
    if !p.is_absolute() || !p.exists() {
        return Err("fichier introuvable".into());
    }
    p.canonicalize().map_err(|e| e.to_string())
}

#[cfg(target_os = "windows")]
fn shell_open(target: &Path, params: Option<&str>) -> Result<(), String> {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    // canonicalize() renvoie un chemin \\?\ que l'Explorateur gère mal.
    let s = target.to_string_lossy();
    let s = match s.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
    };
    let (file, args) = match params {
        Some(prefix) => (HSTRING::from("explorer.exe"), Some(HSTRING::from(format!("{prefix}\"{s}\"")))),
        None => (HSTRING::from(s), None),
    };
    // ShellExecute, et non `cmd /C start` : aucun interpréteur de commandes
    // ne relit le nom de fichier (qui vient du serveur et peut contenir & ^ %).
    let r = unsafe {
        ShellExecuteW(
            None,
            &HSTRING::from("open"),
            &file,
            args.as_ref().map_or(PCWSTR::null(), |a| PCWSTR(a.as_ptr())),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if r.0 as isize > 32 { Ok(()) } else { Err("ouverture impossible".into()) }
}

#[tauri::command]
async fn reveal_path(path: String) -> Result<(), String> {
    let p = existing_path(&path)?;
    #[cfg(target_os = "windows")]
    {
        shell_open(&p, Some("/select,"))?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg("-R").arg(&p).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let dir = p.parent().map(|d| d.to_path_buf()).unwrap_or(p);
        std::process::Command::new("xdg-open").arg(dir).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn open_path(path: String) -> Result<(), String> {
    let p = existing_path(&path)?;
    #[cfg(target_os = "windows")]
    {
        shell_open(&p, None)?;
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(&p).spawn().map_err(|e| e.to_string())?;
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(&p).spawn().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn hide_all_tabs_cmd(app: AppHandle) -> Result<(), String> {
    hide_all_tabs(&app);
    if let Some(ui) = app.get_webview("ui") {
        let _ = ui.set_focus();
    }
    Ok(())
}

#[tauri::command]
async fn hide_tabs_quiet(app: AppHandle) -> Result<(), String> {
    hide_all_tabs(&app);
    Ok(())
}

#[tauri::command]
async fn close_tab(app: AppHandle, id: u32) -> Result<(), String> {
    if FS_TAB.load(Ordering::SeqCst) == id {
        leave_fullscreen(&app);
    }
    let _ = ACTIVE_TAB.compare_exchange(id, 0, Ordering::SeqCst, Ordering::SeqCst);
    tab(&app, id)?.close().map_err(|e| e.to_string())
}

#[tauri::command]
async fn navigate(app: AppHandle, id: u32, url: String) -> Result<(), String> {
    tab(&app, id)?
        .navigate(normalize(&url))
        .map_err(|e| e.to_string())
}

/// Précédent / suivant gérés par le moteur (et non par du JS injecté dans la
/// page, qui échoue si la page est bloquée ou redéfinit `history`).
fn history_step(wv: &Webview, back: bool) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        wv.with_webview(move |pw| unsafe {
            if let Ok(core) = pw.controller().CoreWebView2() {
                let _ = if back { core.GoBack() } else { core.GoForward() };
            }
        })
        .map_err(|e| e.to_string())
    }
    #[cfg(not(target_os = "windows"))]
    {
        wv.eval(if back { "history.back()" } else { "history.forward()" }).map_err(|e| e.to_string())
    }
}

#[tauri::command]
async fn go_back(app: AppHandle, id: u32) -> Result<(), String> {
    history_step(&tab(&app, id)?, true)
}

#[tauri::command]
async fn go_forward(app: AppHandle, id: u32) -> Result<(), String> {
    history_step(&tab(&app, id)?, false)
}

#[tauri::command]
async fn reload(app: AppHandle, id: u32) -> Result<(), String> {
    tab(&app, id)?.reload().map_err(|e| e.to_string())
}

#[tauri::command]
async fn go_home(app: AppHandle, id: u32) -> Result<(), String> {
    let base = app
        .get_webview("ui")
        .ok_or("interface introuvable")?
        .url()
        .map_err(|e| e.to_string())?;
    let home = base.join("home.html").map_err(|e| e.to_string())?;
    tab(&app, id)?.navigate(home).map_err(|e| e.to_string())
}

fn main_window(app: &AppHandle) -> Result<tauri::Window, String> {
    app.get_window("main").ok_or_else(|| "fenêtre introuvable".to_string())
}

#[tauri::command]
async fn win_minimize(app: AppHandle) -> Result<(), String> {
    main_window(&app)?.minimize().map_err(|e| e.to_string())
}

#[tauri::command]
async fn win_toggle_max(app: AppHandle) -> Result<(), String> {
    let w = main_window(&app)?;
    if w.is_maximized().map_err(|e| e.to_string())? {
        w.unmaximize().map_err(|e| e.to_string())
    } else {
        w.maximize().map_err(|e| e.to_string())
    }
}

#[tauri::command]
async fn win_close(app: AppHandle) -> Result<(), String> {
    if CLEAR_ON_EXIT.load(Ordering::SeqCst) {
        let _ = clear_data(&app);
    }
    app.exit(0);
    Ok(())
}

#[tauri::command]
async fn win_drag(app: AppHandle) -> Result<(), String> {
    main_window(&app)?.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
async fn mini_open(app: AppHandle) -> Result<bool, String> {
    if let Some(w) = app.get_webview_window("mini") {
        let _ = w.show();
        let _ = w.set_always_on_top(true);
        return Ok(true);
    }
    let (x, y) = match app.primary_monitor() {
        Ok(Some(m)) => {
            let f = m.scale_factor();
            let pos = m.position().to_logical::<f64>(f);
            let size = m.size().to_logical::<f64>(f);
            (pos.x + size.width - MINI_W - 16.0, pos.y + size.height - MINI_H - 64.0)
        }
        _ => (80.0, 80.0),
    };
    tauri::WebviewWindowBuilder::new(&app, "mini", WebviewUrl::App("mini.html".into()))
        .title("Tweax Musique")
        .browser_extensions_enabled(true)
        .inner_size(MINI_W, MINI_H)
        .position(x, y)
        .resizable(false)
        .maximizable(false)
        .minimizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .skip_taskbar(true)
        .focused(false)
        .build()
        .map_err(|e| e.to_string())?;
    Ok(true)
}

#[tauri::command]
async fn mini_close(app: AppHandle) -> Result<(), String> {
    if let Some(w) = app.get_webview_window("mini") {
        w.destroy().map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
async fn mini_toggle(app: AppHandle) -> Result<bool, String> {
    if app.get_webview_window("mini").is_some() {
        mini_close(app).await?;
        Ok(false)
    } else {
        mini_open(app).await
    }
}

#[tauri::command]
async fn mini_resize(app: AppHandle, big: bool) -> Result<(), String> {
    let w = app.get_webview_window("mini").ok_or("lecteur introuvable")?;
    let h = if big { MINI_H_BIG } else { MINI_H };
    w.set_size(LogicalSize::new(MINI_W, h)).map_err(|e| e.to_string())
}

#[tauri::command]
async fn mini_drag(app: AppHandle) -> Result<(), String> {
    let w = app.get_webview_window("mini").ok_or("lecteur introuvable")?;
    w.start_dragging().map_err(|e| e.to_string())
}

#[tauri::command]
async fn mini_show_main(app: AppHandle) -> Result<(), String> {
    let w = main_window(&app)?;
    let _ = w.unminimize();
    let _ = w.show();
    w.set_focus().map_err(|e| e.to_string())
}

#[tauri::command]
async fn set_tint(app: AppHandle, dark: bool, tint: Option<Vec<u8>>) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        use tauri::window::{Color, Effect, EffectsBuilder};
        let color = match tint.as_deref() {
            Some([r, g, b, a]) => Color(*r, *g, *b, *a),
            _ => {
                if dark { Color(0, 0, 0, 24) } else { Color(255, 255, 255, 150) }
            }
        };
        main_window(&app)?
            .set_effects(EffectsBuilder::new().effect(Effect::Acrylic).color(color).build())
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (app, dark, tint);
    }
    Ok(())
}

#[tauri::command]
async fn hide_tabs(app: AppHandle) -> Result<(), String> {
    hide_all_tabs(&app);
    hide_all_panels(&app);
    if let Some(ui) = app.get_webview("ui") {
        let _ = ui.set_focus();
    }
    Ok(())
}

#[tauri::command]
async fn set_zen(app: AppHandle, on: bool, auto_hide: Option<bool>) -> Result<(), String> {
    ZEN.store(on, Ordering::SeqCst);
    if let Some(enabled) = auto_hide {
        AUTO_HIDE_ENABLED.store(enabled, Ordering::SeqCst);
    }
    let gen = ZEN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let (from_r, from_t) = (rail_cur(), top_cur());
    let (to_r, to_t) = if on { (0.0, 0.0) } else { (RAIL_W, TOP_H) };
    for (label, wv) in app.webviews() {
        if label.starts_with("tab-") { set_edge_hint(&wv, on); }
    }
    std::thread::spawn(move || {
        let start = Instant::now();
        loop {
            if ZEN_GEN.load(Ordering::SeqCst) != gen {
                return;
            }
            let t = (start.elapsed().as_secs_f64() * 1000.0 / ZEN_MS).min(1.0);
            let e = 1.0 - (1.0 - t).powi(3);
            RAIL_CUR.store((from_r + (to_r - from_r) * e).to_bits(), Ordering::SeqCst);
            TOP_CUR.store((from_t + (to_t - from_t) * e).to_bits(), Ordering::SeqCst);
            if t >= 1.0 {
                layout(&app);
                break;
            }
            layout_visible(&app);
            std::thread::sleep(Duration::from_millis(12));
        }
    });
    Ok(())
}

#[tauri::command]
async fn set_panel(app: AppHandle, open: bool) -> Result<(), String> {
    PANEL_OPEN.store(open, Ordering::SeqCst);
    if !open {
        hide_all_panels(&app);
    }
    layout_visible(&app);
    Ok(())
}

#[tauri::command]
async fn show_web_panel(app: AppHandle, key: String, url: String) -> Result<(), String> {
    let window = app.get_window("main").ok_or("fenêtre introuvable")?;
    let label = format!("panel-{key}");
    let (_, h) = window_size(&app).ok_or("taille introuvable")?;

    hide_all_panels(&app);
    PANEL_OPEN.store(true, Ordering::SeqCst);

    if let Ok(mut p) = ACTIVE_PANEL.lock() {
        *p = Some(label.clone());
    }

    if let Some(wv) = app.get_webview(&label) {
        wv.show().map_err(|e| e.to_string())?;
    } else {
        let r = panel_rect(h);
        window
            .add_child(
                {
                    let target = normalize(&url);
                    if is_app_url(&target) {
                        return Err("adresse interdite pour un panneau".into());
                    }
                    let mut b = WebviewBuilder::new(label.clone(), WebviewUrl::External(target))
                        .browser_extensions_enabled(true)
                        .on_navigation(|u| !is_app_url(u));
                    if let Some(dir) = profile_dir(&app) {
                        b = b.data_directory(dir);
                    }
                    b
                },
                LogicalPosition::new(r.0, r.1),
                LogicalSize::new(r.2, r.3),
            )
            .map_err(|e| e.to_string())?;
        if let Some(wv) = app.get_webview(&label) {
            extensions::apply(&wv);
        }
    }
    layout_visible(&app);
    Ok(())
}

#[tauri::command]
async fn hide_web_panels(app: AppHandle) -> Result<(), String> {
    hide_all_panels(&app);
    Ok(())
}

#[tauri::command]
async fn close_web_panel(app: AppHandle, key: String) -> Result<(), String> {
    let label = format!("panel-{key}");
    if let Ok(mut p) = ACTIVE_PANEL.lock() {
        if p.as_deref() == Some(label.as_str()) {
            *p = None;
        }
    }
    if let Some(wv) = app.get_webview(&label) {
        wv.close().map_err(|e| e.to_string())?;
    }
    Ok(())
}

struct VaultState(Mutex<vault::Vault>);

fn with_vault<R>(
    state: &State<'_, VaultState>,
    f: impl FnOnce(&mut vault::Vault) -> Result<R, String>,
) -> Result<R, String> {
    let mut v = state.0.lock().map_err(|_| "coffre indisponible".to_string())?;
    f(&mut v)
}

#[tauri::command]
async fn vault_status(state: State<'_, VaultState>) -> Result<vault::Status, String> {
    with_vault(&state, |v| Ok(v.status()))
}

#[tauri::command]
async fn vault_create(state: State<'_, VaultState>, master: String) -> Result<(), String> {
    with_vault(&state, |v| v.create(&master))
}

#[tauri::command]
async fn vault_unlock(state: State<'_, VaultState>, master: String) -> Result<(), String> {
    with_vault(&state, |v| v.unlock(&master))
}

#[tauri::command]
async fn vault_lock(state: State<'_, VaultState>) -> Result<(), String> {
    with_vault(&state, |v| {
        v.lock();
        Ok(())
    })
}

#[tauri::command]
async fn vault_list(state: State<'_, VaultState>) -> Result<Vec<vault::PublicEntry>, String> {
    with_vault(&state, |v| v.list())
}

#[tauri::command]
async fn vault_reveal(state: State<'_, VaultState>, id: String) -> Result<String, String> {
    with_vault(&state, |v| v.reveal(&id))
}

#[tauri::command]
async fn vault_delete(state: State<'_, VaultState>, id: String) -> Result<(), String> {
    with_vault(&state, |v| v.delete(&id))
}

#[tauri::command]
async fn vault_import_preview(state: State<'_, VaultState>, csv: String) -> Result<vault::Preview, String> {
    with_vault(&state, |v| v.import_preview(&csv))
}

#[tauri::command]
async fn vault_import_commit(state: State<'_, VaultState>, replace_conflicts: bool) -> Result<vault::ImportResult, String> {
    with_vault(&state, |v| v.import_commit(replace_conflicts))
}

#[tauri::command]
async fn vault_save(
    state: State<'_, VaultState>,
    id: Option<String>,
    name: String,
    url: String,
    username: String,
    password: String,
    note: Option<String>,
) -> Result<String, String> {
    with_vault(&state, |v| v.save_entry(id, &name, &url, &username, &password, note))
}

#[tauri::command]
async fn vault_change_master(state: State<'_, VaultState>, old: String, new: String) -> Result<(), String> {
    with_vault(&state, |v| v.change_master(&old, &new))
}

#[tauri::command]
async fn vault_audit(state: State<'_, VaultState>) -> Result<Vec<vault::AuditItem>, String> {
    with_vault(&state, |v| v.audit())
}

#[tauri::command]
async fn vault_matches(state: State<'_, VaultState>, host: String) -> Result<Vec<vault::PublicEntry>, String> {
    with_vault(&state, |v| v.matches_host(&host))
}

const AUTOFILL_JS: &str = r#"(function (u, p) {
  var vis = function (e) { var r = e.getBoundingClientRect(); return r.width > 0 && r.height > 0 && getComputedStyle(e).visibility !== 'hidden'; };
  var set = function (el, v) {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value').set.call(el, v);
    el.dispatchEvent(new Event('input', { bubbles: true }));
    el.dispatchEvent(new Event('change', { bubbles: true }));
  };
  var all = Array.prototype.slice.call(document.querySelectorAll('input')).filter(function (e) { return vis(e) && !e.disabled && !e.readOnly; });
  var pw = all.filter(function (e) { return e.type === 'password'; })[0];
  var texts = all.filter(function (e) { return ['text', 'email', 'tel', ''].indexOf((e.getAttribute('type') || '').toLowerCase()) >= 0; });
  var user = null;
  if (pw) {
    var before = texts.filter(function (e) { return pw.compareDocumentPosition(e) & Node.DOCUMENT_POSITION_PRECEDING; });
    user = before[before.length - 1] || null;
  } else { user = texts[0] || null; }
  if (user && u) set(user, u);
  if (pw) set(pw, p);
})"#;

#[tauri::command]
async fn vault_autofill(app: AppHandle, state: State<'_, VaultState>, tab_id: u32, entry_id: String) -> Result<(), String> {
    let wv = tab(&app, tab_id)?;
    let page = wv.url().map_err(|e| e.to_string())?;
    let secure = page.scheme() == "https" || page.host_str() == Some("localhost");
    if !secure {
        return Err("page non sécurisée (HTTP) : remplissage refusé".into());
    }
    let (url, user, pass) = with_vault(&state, |v| v.credentials(&entry_id))?;
    if vault::site_key(&url) != vault::site_key(page.as_str()) {
        return Err("cet identifiant n'appartient pas à ce site".into());
    }
    let script = format!(
        "{}({},{});",
        AUTOFILL_JS,
        serde_json::to_string(&user).map_err(|e| e.to_string())?,
        serde_json::to_string(&pass).map_err(|e| e.to_string())?
    );
    wv.eval(&script).map_err(|e| e.to_string())
}

#[tauri::command]
async fn vault_import_cancel(state: State<'_, VaultState>) -> Result<(), String> {
    with_vault(&state, |v| {
        v.import_cancel();
        Ok(())
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            #[cfg(desktop)]
            {
                if app.config().plugins.0.contains_key("updater") {
                    app.handle().plugin(tauri_plugin_updater::Builder::new().build())?;
                }
            }

            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            #[cfg(target_os = "windows")]
            {
                if dir.join("no_hw_accel").exists() {
                    let extra = "--disable-gpu --disable-gpu-compositing";
                    let args = match std::env::var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS") {
                        Ok(cur) if !cur.trim().is_empty() => format!("{cur} {extra}"),
                        _ => extra.to_string(),
                    };
                    std::env::set_var("WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS", args);
                }
            }
            if dir.join("clear_on_exit").exists() {
                CLEAR_ON_EXIT.store(true, Ordering::SeqCst);
                if let Some(root) = browsing_root(app.handle()) {
                    let _ = std::fs::remove_dir_all(root);
                }
            }
            app.manage(VaultState(Mutex::new(vault::Vault::new(dir.join("vault.bin")))));

            let mut builder = WindowBuilder::new(app, "main")
                .title("Tweax")
                .inner_size(1280.0, 820.0)
                .min_inner_size(760.0, 420.0)
                .decorations(false)
                .shadow(true)
                .transparent(cfg!(target_os = "windows"));
            if let Some(icon) = app.default_window_icon() {
                builder = builder.icon(icon.clone())?;
            }
            let window = builder.build()?;

            let size = window
                .inner_size()?
                .to_logical::<f64>(window.scale_factor()?);

            window.add_child(
                WebviewBuilder::new("ui", WebviewUrl::App("index.html".into()))
                    .browser_extensions_enabled(true)
                    .transparent(cfg!(target_os = "windows")),
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(size.width, size.height),
            )?;

            watch_zen_edges(app.handle().clone());
            Ok(())
        })
        .on_window_event(|window, event| {
            match event {
                WindowEvent::Resized(_) if window.label() == "main" => layout_visible(window.app_handle()),
                WindowEvent::CloseRequested { .. } if window.label() == "main" => {
                    if CLEAR_ON_EXIT.load(Ordering::SeqCst) {
                        let _ = clear_data(window.app_handle());
                    }
                    if let Some(m) = window.app_handle().get_webview_window("mini") {
                        let _ = m.destroy();
                    }
                }
                WindowEvent::Destroyed if window.label() == "mini" => {
                    let _ = window.app_handle().emit("mini-state", false);
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            new_tab,
            switch_tab,
            hide_all_tabs_cmd,
            hide_tabs_quiet,
            set_adblock,
            set_profile,
            delete_profile_data,
            set_downloads,
            pick_folder,
            save_text_file,
            clear_browsing_data,
            set_clear_on_exit,
            set_hw_accel,
            get_hw_accel,
            reader_mode,
            set_shortcuts,
            find_in_page,
            reveal_path,
            open_path,
            close_tab,
            navigate,
            go_back,
            go_forward,
            reload,
            go_home,
            win_minimize,
            win_toggle_max,
            win_close,
            win_drag,
            mini_open,
            mini_close,
            mini_toggle,
            mini_resize,
            mini_drag,
            mini_show_main,
            set_tint,
            set_panel,
            set_zen,
            hide_tabs,
            show_web_panel,
            hide_web_panels,
            close_web_panel,
            vault_status,
            vault_create,
            vault_unlock,
            vault_lock,
            vault_list,
            vault_reveal,
            vault_delete,
            vault_import_preview,
            vault_import_commit,
            vault_import_cancel,
            vault_save,
            vault_change_master,
            vault_audit,
            vault_matches,
            vault_autofill,
            set_muted,
            capture_tab
        ])
        .run(tauri::generate_context!())
        .expect("erreur au lancement de l'application");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_local_hosts_use_http() {
        assert_eq!(normalize("localhost:3000").as_str(), "http://localhost:3000/");
        assert_eq!(normalize("localhost").as_str(), "http://localhost/");
        assert_eq!(normalize("192.168.1.1").as_str(), "http://192.168.1.1/");
        assert_eq!(normalize("10.0.0.2:8080/admin").as_str(), "http://10.0.0.2:8080/admin");
        assert_eq!(normalize("[::1]:5173").as_str(), "http://[::1]:5173/");
        assert_eq!(normalize("app.localhost").as_str(), "http://app.localhost/");
    }

    #[test]
    fn normalize_sites_and_search() {
        assert_eq!(normalize("example.com").as_str(), "https://example.com/");
        assert_eq!(normalize("http://example.com").as_str(), "http://example.com/");
        assert!(normalize("chat gpt").as_str().starts_with("https://www.google.com/search?q=chat+gpt"));
        assert!(normalize("localhostfoo").as_str().starts_with("https://www.google.com/search"));
    }

    #[test]
    fn tabs_cannot_load_internal_pages() {
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(allowed_in_tab(&u("https://example.com/index.html")));
        assert!(allowed_in_tab(&u("http://tauri.localhost/home.html")));
        assert!(allowed_in_tab(&u("http://tauri.localhost/home.html?p=1")));
        assert!(allowed_in_tab(&u("tauri://localhost/home.html")));
        assert!(!allowed_in_tab(&u("http://tauri.localhost/index.html")));
        assert!(!allowed_in_tab(&u("https://tauri.localhost/music.html")));
        assert!(!allowed_in_tab(&u("tauri://localhost/")));
        assert!(allowed_in_tab(&u("http://localhost:3000/index.html")));
    }
}
