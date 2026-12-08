//! Accès direct au moteur WebView2 (Windows) pour ce que Tauri n'expose pas :
//! suivi des changements d'adresse sans rechargement (YouTube, sites « SPA »),
//! plein écran des vidéos, son des onglets, mémoire des onglets masqués et
//! lecture de l'état d'une page avant sa mise en veille.
#![cfg_attr(not(windows), allow(dead_code, unused_variables))]

#[cfg(not(windows))]
use tauri::Webview;

/// Événements remontés par le moteur pour un onglet.
pub enum TabEvent {
    /// Nouvelle adresse, y compris après `history.pushState` (aucun rechargement).
    Url(String),
    /// La page entre (true) ou sort (false) du plein écran.
    FullScreen(bool),
    /// La page joue (true) ou ne joue plus (false) du son.
    Audio(bool),
}

#[cfg(windows)]
mod imp {
    use super::TabEvent;
    use std::sync::mpsc;
    use std::time::Duration;
    use tauri::Webview;
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2_19, ICoreWebView2_8, COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW,
        COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL,
    };
    use webview2_com::{
        ContainsFullScreenElementChangedEventHandler, ExecuteScriptCompletedHandler,
        IsDocumentPlayingAudioChangedEventHandler, SourceChangedEventHandler,
    };
    use windows::core::{Interface, BOOL, HSTRING, PWSTR};
    use windows::Win32::System::Com::CoTaskMemFree;

    unsafe fn take(p: PWSTR) -> String {
        if p.0.is_null() {
            return String::new();
        }
        let s = p.to_string().unwrap_or_default();
        CoTaskMemFree(Some(p.0 as *const _));
        s
    }

    pub fn install(wv: &Webview, on_event: impl Fn(TabEvent) + Send + Sync + Clone + 'static) {
        let _ = wv.with_webview(move |pw| unsafe {
            let Ok(core) = pw.controller().CoreWebView2() else { return };
            let mut token = 0i64;

            let cb = on_event.clone();
            let h = SourceChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(s) = sender {
                    let mut raw = PWSTR::null();
                    if s.Source(&mut raw).is_ok() {
                        let url = take(raw);
                        if !url.is_empty() {
                            cb(TabEvent::Url(url));
                        }
                    }
                }
                Ok(())
            }));
            let _ = core.add_SourceChanged(&h, &mut token);

            let cb = on_event.clone();
            let h = ContainsFullScreenElementChangedEventHandler::create(Box::new(move |sender, _| {
                if let Some(s) = sender {
                    let mut on = BOOL(0);
                    if s.ContainsFullScreenElement(&mut on).is_ok() {
                        cb(TabEvent::FullScreen(on.as_bool()));
                    }
                }
                Ok(())
            }));
            let _ = core.add_ContainsFullScreenElementChanged(&h, &mut token);

            if let Ok(c8) = core.cast::<ICoreWebView2_8>() {
                let cb = on_event.clone();
                let h = IsDocumentPlayingAudioChangedEventHandler::create(Box::new(move |sender, _| {
                    if let Some(s) = sender.and_then(|s| s.cast::<ICoreWebView2_8>().ok()) {
                        let mut on = BOOL(0);
                        if s.IsDocumentPlayingAudio(&mut on).is_ok() {
                            cb(TabEvent::Audio(on.as_bool()));
                        }
                    }
                    Ok(())
                }));
                let _ = c8.add_IsDocumentPlayingAudioChanged(&h, &mut token);
            }
        });
    }

    pub fn set_muted(wv: &Webview, muted: bool) -> Result<(), String> {
        wv.with_webview(move |pw| unsafe {
            if let Ok(c8) = pw.controller().CoreWebView2().and_then(|c| c.cast::<ICoreWebView2_8>()) {
                let _ = c8.SetIsMuted(muted);
            }
        })
        .map_err(|e| e.to_string())
    }

    /// Un onglet masqué demande moins de mémoire au moteur (caches allégés).
    pub fn set_low_memory(wv: &Webview, low: bool) {
        let _ = wv.with_webview(move |pw| unsafe {
            if let Ok(c) = pw.controller().CoreWebView2().and_then(|c| c.cast::<ICoreWebView2_19>()) {
                let _ = c.SetMemoryUsageTargetLevel(if low {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_LOW
                } else {
                    COREWEBVIEW2_MEMORY_USAGE_TARGET_LEVEL_NORMAL
                });
            }
        });
    }

    /// Exécute `js` dans la page et renvoie son résultat (JSON). À n'appeler
    /// que hors du fil principal : on attend la réponse du moteur.
    pub fn eval_result(wv: &Webview, js: &str, timeout: Duration) -> Option<String> {
        let (tx, rx) = mpsc::channel::<String>();
        let js = HSTRING::from(js);
        wv.with_webview(move |pw| unsafe {
            let Ok(core) = pw.controller().CoreWebView2() else { return };
            let h = ExecuteScriptCompletedHandler::create(Box::new(move |res, json| {
                if res.is_ok() {
                    let _ = tx.send(json);
                }
                Ok(())
            }));
            let _ = core.ExecuteScript(&js, &h);
        })
        .ok()?;
        rx.recv_timeout(timeout).ok()
    }
}

#[cfg(windows)]
pub use imp::{eval_result, install, set_low_memory, set_muted};

#[cfg(not(windows))]
pub fn install(_wv: &Webview, _on_event: impl Fn(TabEvent) + Send + Sync + Clone + 'static) {}

#[cfg(not(windows))]
pub fn set_muted(_wv: &Webview, _muted: bool) -> Result<(), String> {
    Err("non pris en charge sur ce système".into())
}

#[cfg(not(windows))]
pub fn set_low_memory(_wv: &Webview, _low: bool) {}

#[cfg(not(windows))]
pub fn eval_result(_wv: &Webview, _js: &str, _timeout: std::time::Duration) -> Option<String> {
    None
}
