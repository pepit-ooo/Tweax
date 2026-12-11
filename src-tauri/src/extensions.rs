//! Extensions du navigateur (WebView2) : uBlock Origin Lite, livré avec Tweax.
//!
//! WebView2 installe une extension par profil (dossier de données). On l'ajoute
//! au premier onglet ouvert dans un profil, puis on l'active ou la désactive selon
//! le réglage, sans la retirer : ses propres réglages sont ainsi conservés.
//! Tous les webviews d'un même dossier de données doivent être créés avec les
//! mêmes options : c'est pourquoi `browser_extensions_enabled(true)` est mis sur
//! chacun d'eux (interface, onglets, panneaux, mini-lecteur).
#![cfg_attr(not(windows), allow(dead_code, unused_variables))]

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// Réglage « filtres uBlock Origin Lite » (vrai seulement si le bloqueur est aussi actif).
pub static UBLOCK: AtomicBool = AtomicBool::new(false);

static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Dossier de l'extension livrée avec l'application, s'il est présent.
pub fn ublock_dir<R: tauri::Runtime>(app: &tauri::AppHandle<R>) -> Option<PathBuf> {
    use tauri::Manager;
    DIR.get_or_init(|| {
        let dir = app.path().resource_dir().ok()?.join("extensions").join("ubol");
        let dir = dunce_path(dir);
        dir.join("manifest.json").is_file().then_some(dir)
    })
    .clone()
}

/// Retire le préfixe `\\?\` que Windows ajoute parfois : WebView2 le refuse.
fn dunce_path(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    match s.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC\\") => PathBuf::from(rest.to_string()),
        _ => p,
    }
}

/// Nom affiché d'uBlock Origin Lite, pour le retrouver parmi les extensions du profil.
fn is_ublock(name: &str) -> bool {
    name.to_ascii_lowercase().contains("ublock")
}

#[cfg(windows)]
mod imp {
    use super::is_ublock;
    use std::collections::{HashMap, HashSet};
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;
    use tauri::Webview;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2BrowserExtension, ICoreWebView2Profile7, ICoreWebView2_13,
    };
    use webview2_com::{
        BrowserExtensionEnableCompletedHandler, BrowserExtensionRemoveCompletedHandler,
        ProfileAddBrowserExtensionCompletedHandler, ProfileGetBrowserExtensionsCompletedHandler,
    };
    use windows::core::{Interface, BOOL, HSTRING, PWSTR};

    /// Profils pour lesquels une installation a déjà été lancée pendant cette session.
    static ADDING: Mutex<Option<HashSet<String>>> = Mutex::new(None);

    /// Dossier d'où l'extension a été installée, par profil. Une extension
    /// « décompressée » reste liée à son dossier : si Tweax est réinstallé
    /// ailleurs, il faut la réinstaller depuis le nouveau dossier.
    fn recorded(state: &Path) -> HashMap<String, String> {
        std::fs::read_to_string(state).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
    }

    fn record(state: &Path, key: &str, dir: &Path) {
        let mut map = recorded(state);
        map.insert(key.to_string(), dir.to_string_lossy().into_owned());
        if let Ok(json) = serde_json::to_string_pretty(&map) {
            let _ = std::fs::write(state, json);
        }
    }

    fn first_time(key: &str) -> bool {
        ADDING.lock().map(|mut s| s.get_or_insert_with(HashSet::new).insert(key.to_string())).unwrap_or(true)
    }

    unsafe fn add(profile: &ICoreWebView2Profile7, dir: PathBuf, state: Option<PathBuf>, key: String) -> windows::core::Result<()> {
        let path = HSTRING::from(dir.as_path());
        let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |r, _| {
            match r {
                Ok(()) => { if let Some(state) = &state { record(state, &key, &dir); } }
                Err(e) => eprintln!("uBlock Origin Lite non installé : {e}"),
            }
            Ok(())
        }));
        unsafe { profile.AddBrowserExtension(&path, &done) }
    }

    /// Ouvre la page de réglages d'uBlock dans ce webview (installe et active
    /// l'extension si besoin) : le script qu'on y exécute a accès à son API.
    pub fn open_dashboard<R: tauri::Runtime>(webview: &Webview<R>, dir: PathBuf, state: Option<PathBuf>) {
        let _ = webview.with_webview(move |pw| unsafe {
            let Ok(core) = pw.controller().CoreWebView2() else { return };
            let Ok(core13) = core.cast::<ICoreWebView2_13>() else { return };
            let Ok(profile) = core13.Profile() else { return };
            let mut path = PWSTR::null();
            let key = if profile.ProfilePath(&mut path).is_ok() { webview2_com::take_pwstr(path) } else { String::new() };
            let Ok(profile) = profile.cast::<ICoreWebView2Profile7>() else { return };
            let for_add = profile.clone();
            let go = move |ext: &ICoreWebView2BrowserExtension| -> windows::core::Result<()> {
                let mut id = PWSTR::null();
                ext.Id(&mut id)?;
                let url = format!("chrome-extension://{}/dashboard.html", webview2_com::take_pwstr(id));
                core.Navigate(&HSTRING::from(url))
            };
            let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_, list| {
                let mut found = None;
                if let Some(list) = list {
                    let mut count = 0u32;
                    list.Count(&mut count)?;
                    for i in 0..count {
                        let ext = list.GetValueAtIndex(i)?;
                        let mut name = PWSTR::null();
                        ext.Name(&mut name)?;
                        if is_ublock(&webview2_com::take_pwstr(name)) {
                            found = Some(ext);
                            break;
                        }
                    }
                }
                match found {
                    Some(ext) => {
                        let mut on = BOOL(0);
                        ext.IsEnabled(&mut on)?;
                        if on.as_bool() {
                            go(&ext)?;
                        } else {
                            let again = ext.clone();
                            let done = BrowserExtensionEnableCompletedHandler::create(Box::new(move |_| go(&again)));
                            ext.Enable(true, &done)?;
                        }
                    }
                    None => {
                        let path = HSTRING::from(dir.as_path());
                        let done = ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |r, ext| {
                            if r.is_ok() {
                                if let Some(state) = &state { record(state, &key, &dir); }
                                if let Some(ext) = ext { go(&ext)?; }
                            }
                            Ok(())
                        }));
                        for_add.AddBrowserExtension(&path, &done)?;
                    }
                }
                Ok(())
            }));
            let _ = profile.GetBrowserExtensions(&handler);
        });
    }

    pub fn apply<R: tauri::Runtime>(webview: &Webview<R>, dir: Option<PathBuf>, state: Option<PathBuf>, enabled: bool) {
        let _ = webview.with_webview(move |pw| unsafe {
            let Ok(core) = pw.controller().CoreWebView2() else { return };
            let Ok(core13) = core.cast::<ICoreWebView2_13>() else { return };
            let Ok(profile) = core13.Profile() else { return };
            let mut path = PWSTR::null();
            let key = if profile.ProfilePath(&mut path).is_ok() { webview2_com::take_pwstr(path) } else { String::new() };
            let Ok(profile) = profile.cast::<ICoreWebView2Profile7>() else { return };
            let for_add = profile.clone();
            let handler = ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |_, list| {
                let mut found = None;
                if let Some(list) = list {
                    let mut count = 0u32;
                    list.Count(&mut count)?;
                    for i in 0..count {
                        let ext = list.GetValueAtIndex(i)?;
                        let mut name = PWSTR::null();
                        ext.Name(&mut name)?;
                        if is_ublock(&webview2_com::take_pwstr(name)) {
                            found = Some(ext);
                            break;
                        }
                    }
                }
                let Some(dir) = dir else { return Ok(()) };
                let moved = match &state {
                    Some(st) => recorded(st).get(&key).map(String::as_str) != Some(&*dir.to_string_lossy()),
                    None => false,
                };
                match found {
                    // Installée depuis un autre dossier : on la remplace (une seule fois par session).
                    Some(ext) if enabled && moved && first_time(&key) => {
                        let done = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |_| {
                            add(&for_add, dir, state, key)
                        }));
                        ext.Remove(&done)?;
                    }
                    Some(ext) => {
                        let mut on = BOOL(0);
                        ext.IsEnabled(&mut on)?;
                        if on.as_bool() != enabled {
                            let done = BrowserExtensionEnableCompletedHandler::create(Box::new(|_| Ok(())));
                            ext.Enable(enabled, &done)?;
                        }
                    }
                    // Plusieurs onglets du même profil s'ouvrent souvent ensemble
                    // (restauration de session) : une seule installation par profil.
                    None if enabled && first_time(&key) => add(&for_add, dir, state, key)?,
                    None => {}
                }
                Ok(())
            }));
            let _ = profile.GetBrowserExtensions(&handler);
        });
    }
}

/// Installe uBlock Origin Lite dans le profil de ce webview s'il manque, et
/// l'active ou le désactive selon le réglage.
pub fn apply<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    #[cfg(windows)]
    use tauri::Manager;
    #[cfg(windows)]
    {
        let app = webview.app_handle();
        let state = app.path().app_local_data_dir().ok().map(|d| d.join("extensions.json"));
        imp::apply(webview, ublock_dir(&app), state, UBLOCK.load(Ordering::SeqCst));
    }
}

/// Titre que prend la page d'uBlock quand la synchronisation est terminée.
const SYNC_DONE: &str = "tweax-ubol-done";

/// Script exécuté dans la page de réglages d'uBlock : met les sites en exception
/// de Tweax en mode « aucun filtrage » et rend leur mode par défaut à ceux qui
/// ne le sont plus. La liste précédente est gardée dans le stockage de la page,
/// propre à chaque profil.
fn sync_script(allow: &[String]) -> String {
    let want = serde_json::to_string(allow).unwrap_or_else(|_| "[]".into());
    format!(
        r#"(async () => {{
  try {{
    const want = {want};
    const send = (m) => chrome.runtime.sendMessage(m);
    let prev = [];
    try {{ prev = JSON.parse(localStorage.getItem("tweaxAllow") || "[]"); }} catch (_) {{}}
    let def;
    for (let i = 0; i < 20 && typeof def !== "number"; i++) {{
      try {{ def = await send({{ what: "getDefaultFilteringMode" }}); }} catch (_) {{}}
      if (typeof def !== "number") await new Promise((r) => setTimeout(r, 250));
    }}
    if (typeof def === "number") {{
      for (const h of prev) if (!want.includes(h)) await send({{ what: "setFilteringMode", hostname: h, level: def }});
      for (const h of want) await send({{ what: "setFilteringMode", hostname: h, level: 0 }});
      localStorage.setItem("tweaxAllow", JSON.stringify(want));
    }}
  }} catch (_) {{}}
  document.title = "{SYNC_DONE}";
}})();"#
    )
}

static SYNC_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// Transmet les exceptions de Tweax à uBlock Origin Lite pour le profil dont le
/// dossier de données est `data_dir`. Un webview invisible ouvre la page de
/// réglages de l'extension, y exécute le script, puis se ferme.
pub fn sync_allow(app: &tauri::AppHandle, data_dir: Option<PathBuf>, allow: Vec<String>) {
    #[cfg(windows)]
    {
        use std::sync::Arc;
        use tauri::webview::{PageLoadEvent, WebviewBuilder};
        use tauri::{LogicalPosition, LogicalSize, Manager, WebviewUrl};

        let Some(dir) = ublock_dir(app) else { return };
        let Some(window) = app.get_window("main") else { return };
        for (label, wv) in app.webviews() {
            if label.starts_with("ubol-sync-") {
                let _ = wv.close();
            }
        }
        let label = format!("ubol-sync-{}", SYNC_SEQ.fetch_add(1, Ordering::SeqCst) + 1);
        let state = app.path().app_local_data_dir().ok().map(|d| d.join("extensions.json"));
        let script = sync_script(&allow);
        let started = Arc::new(AtomicBool::new(false));
        let Ok(blank) = "about:blank".parse() else { return };
        let closer = app.clone();
        let close_label = label.clone();
        let mut builder = WebviewBuilder::new(label.clone(), WebviewUrl::External(blank))
            .browser_extensions_enabled(true)
            .on_page_load(move |wv, payload| {
                if payload.event() != PageLoadEvent::Finished {
                    return;
                }
                if payload.url().scheme() == "chrome-extension" && !started.swap(true, Ordering::SeqCst) {
                    let _ = wv.eval(&script);
                }
            })
            .on_document_title_changed(move |_wv, title| {
                if title == SYNC_DONE {
                    // Pas de fermeture depuis l'événement du webview lui-même.
                    let h = closer.clone();
                    let l = close_label.clone();
                    std::thread::spawn(move || {
                        if let Some(w) = h.get_webview(&l) {
                            let _ = w.close();
                        }
                    });
                }
            });
        if let Some(d) = data_dir {
            builder = builder.data_directory(d);
        }
        let created = window.add_child(builder, LogicalPosition::new(0.0, 0.0), LogicalSize::new(1.0, 1.0));
        if let Ok(wv) = created {
            let _ = wv.hide();
            imp::open_dashboard(&wv, dir, state);
            // Filet de sécurité : la page ne reste jamais ouverte.
            let h = app.clone();
            std::thread::spawn(move || {
                std::thread::sleep(std::time::Duration::from_secs(30));
                if let Some(w) = h.get_webview(&label) {
                    let _ = w.close();
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_verbatim_prefix() {
        assert_eq!(dunce_path(PathBuf::from(r"\\?\C:\Tweax\extensions\ubol")), PathBuf::from(r"C:\Tweax\extensions\ubol"));
        assert_eq!(dunce_path(PathBuf::from(r"C:\a")), PathBuf::from(r"C:\a"));
        assert_eq!(dunce_path(PathBuf::from(r"\\?\UNC\srv\share")), PathBuf::from(r"\\?\UNC\srv\share"));
    }

    #[test]
    fn sync_script_embeds_list_as_json() {
        let s = sync_script(&["example.com".to_string(), "a-b.org".to_string()]);
        assert!(s.contains(r#"const want = ["example.com","a-b.org"];"#));
        assert!(s.contains(SYNC_DONE));
        assert!(sync_script(&[]).contains("const want = [];"));
    }

    #[test]
    fn finds_ublock_by_name() {
        assert!(is_ublock("uBlock Origin Lite"));
        assert!(!is_ublock("Dark Reader"));
    }
}
