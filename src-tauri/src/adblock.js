(() => {
  if (window.top !== window || window.__tweaxAdLoaded) return;
  window.__tweaxAdLoaded = true;
  const cfg = window.__TWEAX_CFG || {};
  const allowed = () => {
    const list = window.__tweaxAllow || cfg.allow || [];
    const h = location.hostname;
    return list.some((d) => h === d || h.endsWith("." + d));
  };
  const CSS_TEXT = [
    "ins.adsbygoogle,.adsbygoogle,[id^='google_ads'],[id^='div-gpt-ad'],[id^='aswift_'],[id^='google_ads_iframe']",
    "[id^='ad-slot'],[id^='ad_container'],[class~='advertisement'],[class*=' ad-container'],[class^='ad-container']",
    "[class*='advert-banner'],[class*='advertisement'],[data-ad],[data-ad-slot],[data-ad-unit],[data-ad-client],[data-google-query-id]",
    "[aria-label='advertisement' i],[aria-label='sponsored' i],amp-ad,amp-embed[type='taboola']",
    "iframe[src*='doubleclick'],iframe[src*='googlesyndication'],iframe[src*='adsystem'],iframe[id*='google_ads']",
    ".ad-banner,.ad-container,.ad-wrapper,.ad_unit,.ad-unit,.adunit,.ad-slot,.pb-ad,.ads-container,.sponsored-content",
    "#taboola-below-article,#taboola-right-rail,.taboola-placeholder,.OUTBRAIN,.ob-smartfeed,.mgbox,.revcontent",
    "ytd-ad-slot-renderer,ytd-display-ad-renderer,ytd-promoted-sparkles-web-renderer,ytd-promoted-video-renderer",
    "ytd-in-feed-ad-layout-renderer,ytd-banner-promo-renderer,ytd-companion-slot-renderer,ytd-action-companion-ad-renderer",
    "#player-ads,#masthead-ad,.video-ads,.ytp-ad-module,.ytp-ad-overlay-container,.ytp-ad-player-overlay",
    ".ytp-ad-image-overlay,.ytp-ad-text-overlay,.ytp-ad-overlay-slot",
  ].join(",") + "{display:none!important}";

  let sheet = null;
  let fallback = null;
  const attach = () => {
    if (sheet === null && fallback === null) {
      try {
        sheet = new CSSStyleSheet();
        sheet.replaceSync(CSS_TEXT);
      } catch (_) {
        sheet = false;
      }
    }
    if (sheet) {
      if (!document.adoptedStyleSheets.includes(sheet)) document.adoptedStyleSheets = [...document.adoptedStyleSheets, sheet];
      return;
    }
    if (!fallback) {
      fallback = document.createElement("style");
      fallback.textContent = CSS_TEXT;
    }
    const parent = document.head || document.documentElement;
    if (parent && !fallback.isConnected) parent.appendChild(fallback);
  };
  const detach = () => {
    if (sheet) document.adoptedStyleSheets = document.adoptedStyleSheets.filter((s) => s !== sheet);
    if (fallback) fallback.remove();
  };
  const sync = () => { if (allowed()) detach(); else attach(); };
  window.__tweaxAdSync = sync;
  sync();
  document.addEventListener("DOMContentLoaded", sync);

  if (/(^|\.)youtube(-nocookie)?\.com$/i.test(location.hostname)) {
    const AD_KEYS = ["adPlacements", "playerAds", "adSlots", "adBreakHeartbeatParams"];
    // Avertissement « bloqueurs de publicité non autorisés » (enforcementMessageViewModel) :
    // on le retire des réponses pour que la fenêtre ne s'ouvre jamais. YouTube ne
    // l'envoie pas toujours au même endroit (auxiliaryUi.messageRenderers, actions
    // « openPopupAction », réponses /next…) : on cherche la clé partout. Un objet
    // vidé par la suppression est retiré aussi, pour ne pas laisser de fenêtre vide.
    const WARN_KEY = /^enforcementMessage/i;
    const dropWarnDeep = (o, depth) => {
      if (!o || typeof o !== "object" || depth > 60) return false;
      let hit = false;
      if (Array.isArray(o)) {
        for (let i = o.length - 1; i >= 0; i--) {
          const v = o[i];
          if (v && typeof v === "object" && dropWarnDeep(v, depth + 1)) {
            hit = true;
            if (!Array.isArray(v) && Object.keys(v).length === 0) o.splice(i, 1);
          }
        }
        return hit;
      }
      for (const k of Object.keys(o)) {
        if (WARN_KEY.test(k)) { try { delete o[k]; } catch (_) {} hit = true; continue; }
        const v = o[k];
        if (v && typeof v === "object" && dropWarnDeep(v, depth + 1)) {
          hit = true;
          if (!Array.isArray(v) && Object.keys(v).length === 0) { try { delete o[k]; } catch (_) {} }
        }
      }
      return hit;
    };
    const prune = (o, text) => {
      if (!o || typeof o !== "object") return o;
      for (const k of AD_KEYS) if (k in o) { try { delete o[k]; } catch (_) {} }
      const pr = o.playerResponse;
      if (pr && typeof pr === "object") {
        for (const k of AD_KEYS) if (k in pr) { try { delete pr[k]; } catch (_) {} }
      }
      // Parcours complet seulement si l'avertissement est présent : la plupart des
      // réponses ne le contiennent pas et sont volumineuses.
      if (typeof text !== "string" || /enforcementMessage/i.test(text)) dropWarnDeep(o, 0);
      return o;
    };

    try {
      const parse = JSON.parse;
      JSON.parse = function (text) {
        const r = parse.apply(this, arguments);
        try { if (!allowed()) prune(r, typeof text === "string" ? text : undefined); } catch (_) {}
        return r;
      };
    } catch (_) {}

    try {
      // Response.json() n'appelle pas JSON.parse : on passe par le texte pour que
      // chaque réponse de l'API interne de YouTube soit nettoyée de la même façon.
      const rjson = Response.prototype.json;
      Response.prototype.json = function () {
        const url = this.url || "";
        if (!/\/youtubei\//.test(url)) return rjson.call(this);
        return this.text().then((t) => JSON.parse(t));
      };
    } catch (_) {}

    try {
      let initial;
      Object.defineProperty(window, "ytInitialPlayerResponse", {
        configurable: true,
        get() { return initial; },
        set(v) { try { if (!allowed()) prune(v); } catch (_) {} initial = v; },
      });
    } catch (_) {}

    try {
      let initialData;
      Object.defineProperty(window, "ytInitialData", {
        configurable: true,
        get() { return initialData; },
        set(v) { try { if (!allowed()) dropWarnDeep(v, 0); } catch (_) {} initialData = v; },
      });
    } catch (_) {}

    const SKIP = ".ytp-ad-skip-button,.ytp-ad-skip-button-modern,button.ytp-skip-ad-button,.ytp-ad-skip-button-container button";
    const EXTRA_CSS = "ytd-rich-item-renderer:has(ytd-ad-slot-renderer),ytd-enforcement-message-view-model,tp-yt-paper-dialog:has(ytd-enforcement-message-view-model),tp-yt-iron-overlay-backdrop.opened{display:none!important}";
    try {
      const extra = new CSSStyleSheet();
      extra.replaceSync(EXTRA_CSS);
      const addExtra = () => {
        if (allowed()) document.adoptedStyleSheets = document.adoptedStyleSheets.filter((x) => x !== extra);
        else if (!document.adoptedStyleSheets.includes(extra)) document.adoptedStyleSheets = [...document.adoptedStyleSheets, extra];
      };
      const prevSync = window.__tweaxAdSync;
      window.__tweaxAdSync = () => { prevSync(); addExtra(); };
      addExtra();
    } catch (_) {}

    let saved = null;
    const run = () => {
      queued = false;
      if (allowed()) return;
      const player = document.querySelector(".html5-video-player");
      const video = document.querySelector("video.html5-main-video") || (player && player.querySelector("video"));
      const ad = !!(player && player.classList.contains("ad-showing"));
      if (ad && video) {
        if (!saved) saved = { rate: video.playbackRate, muted: video.muted };
        try {
          video.muted = true;
          video.playbackRate = 16;
          if (isFinite(video.duration) && video.duration > 0 && video.currentTime < video.duration - 0.1) video.currentTime = video.duration;
        } catch (_) {}
      } else if (saved && video) {
        try { video.playbackRate = saved.rate || 1; video.muted = saved.muted; } catch (_) {}
        saved = null;
      }
      const b = document.querySelector(SKIP);
      if (b && b.getClientRects().length) { try { b.click(); } catch (_) {} }
      const warn = document.querySelector("ytd-enforcement-message-view-model");
      if (warn) {
        warned = true;
        // La fenêtre « bloqueur de pub » de YouTube verrouille le défilement de toute la
        // page tant qu'elle est ouverte : la masquer ne suffit pas, il faut la fermer.
        const dlg = warn.closest("tp-yt-paper-dialog") || warn.closest("ytd-popup-container > *");
        const y = window.scrollY;
        if (dlg) {
          // Ouverte, elle ramène la page à sa position d'ouverture à chaque défilement.
          try { dlg.scrollAction = "none"; } catch (_) {}
          try { dlg.restoreFocusOnClose = false; } catch (_) {}
          try { if (typeof dlg.close === "function") dlg.close(); dlg.opened = false; } catch (_) {}
          dlg.style.display = "none";
          // Si YouTube la garde ouverte malgré tout, on la retire de la page.
          setTimeout(() => { try { if (dlg.opened || dlg.hasAttribute("opened")) dlg.remove(); } catch (_) {} }, 300);
        }
        warn.remove();
        if (window.scrollY !== y) window.scrollTo(0, y);
        document.querySelectorAll("tp-yt-iron-overlay-backdrop").forEach((e) => e.remove());
        try { document.body.style.overflow = ""; document.documentElement.style.overflow = ""; } catch (_) {}
        if (video && video.paused) { try { video.play(); } catch (_) {} }
      }
    };

    // Même fermée, la fenêtre peut laisser derrière elle le verrou de défilement de
    // YouTube : la molette est annulée partout sauf dans la fenêtre, et la colonne de
    // vidéos à côté du lecteur ne défile plus. Une fois l'avertissement vu, si une
    // molette a été annulée alors qu'aucune fenêtre ni menu YouTube n'est ouvert, on
    // fait le défilement nous-mêmes.
    let warned = false;
    const shown = (el) => {
      if (!el || !el.isConnected) return false;
      const st = getComputedStyle(el);
      return st.display !== "none" && st.visibility !== "hidden" && el.getClientRects().length > 0;
    };
    const popupOpen = () => {
      const c = document.querySelector("ytd-popup-container");
      if (c) for (const el of c.children) if (shown(el)) return true;
      for (const el of document.querySelectorAll("tp-yt-iron-dropdown,tp-yt-paper-dialog")) if (shown(el)) return true;
      return false;
    };
    const canScroll = (el, dx, dy) => {
      const st = getComputedStyle(el);
      if (dy && /(auto|scroll|overlay)/.test(st.overflowY) && el.scrollHeight > el.clientHeight + 1) {
        if (dy < 0 ? el.scrollTop > 0 : el.scrollTop + el.clientHeight < el.scrollHeight - 1) return true;
      }
      if (dx && /(auto|scroll|overlay)/.test(st.overflowX) && el.scrollWidth > el.clientWidth + 1) {
        if (dx < 0 ? el.scrollLeft > 0 : el.scrollLeft + el.clientWidth < el.scrollWidth - 1) return true;
      }
      return false;
    };
    const unlockWheel = (e) => {
      if (!warned || !e.defaultPrevented || e.ctrlKey || allowed()) return;
      // Les Shorts changent de vidéo à la molette : ce n'est pas le verrou.
      if (location.pathname.startsWith("/shorts")) return;
      if (popupOpen()) return;
      const unit = e.deltaMode === 1 ? 40 : e.deltaMode === 2 ? window.innerHeight : 1;
      let dx = e.deltaX * unit, dy = e.deltaY * unit;
      if (e.shiftKey && !dx) { dx = dy; dy = 0; }
      if (!dx && !dy) return;
      let el = e.target instanceof Element ? e.target : null;
      while (el && el !== document.body && el !== document.documentElement) {
        if (canScroll(el, dx, dy)) { el.scrollBy(dx, dy); return; }
        el = el.parentElement || (el.getRootNode() && el.getRootNode().host) || null;
      }
      (document.scrollingElement || document.documentElement).scrollBy(dx, dy);
    };
    window.addEventListener("wheel", unlockWheel, { passive: true });

    let queued = false;
    const queue = () => {
      if (queued) return;
      queued = true;
      requestAnimationFrame(run);
    };
    new MutationObserver(queue).observe(document, { childList: true, subtree: true, attributes: true, attributeFilter: ["class"] });
    document.addEventListener("yt-navigate-finish", queue, true);
    setInterval(queue, 500);
    queue();
  }
})();
