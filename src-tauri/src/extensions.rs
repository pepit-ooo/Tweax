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
    use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Profile7, ICoreWebView2_13};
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
    fn finds_ublock_by_name() {
        assert!(is_ublock("uBlock Origin Lite"));
        assert!(!is_ublock("Dark Reader"));
    }
}
