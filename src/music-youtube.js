// Connecteur YouTube pour la page Musique.
//
//  • Lecture  : lecteur YouTube intégré (IFrame Player API), branché sur le moteur de music-core.js via MX.provider("yt", …).
//               Les liens youtube.com / youtu.be fonctionnent : seul l'identifiant de la vidéo compte.
//  • Recherche / import de playlists publiques : via le backend TweaxHub (/api/music/*). La clé API YouTube reste sur le serveur :
//               l'utilisateur n'a plus rien à saisir.
//  • Compte Google (optionnel, flux « appareil » officiel) : le client OAuth est lui aussi côté serveur ; le jeton obtenu reste sur cet ordinateur
//               et sert à lire ses playlists et titres likés directement auprès de l'API YouTube.
//    Tout passe par les API officielles de Google ; aucun contournement, aucune extraction de flux audio.
(() => {
  const MX = window.MX;
  const ID = /^[\w-]{11}$/;
  const LIST = /^[\w-]{10,64}$/;

  // Adresse du backend TweaxHub. Surchargeable avant le chargement du script : window.MX_API = "https://…".
  const BASE = String(window.MX_API || "https://musique.paradyserp.fr").replace(/\/+$/, "") + "/api/music";

  const cfg = () => { try { return JSON.parse(localStorage.getItem("mx.yt") || "{}") || {}; } catch { return {}; } };
  const saveCfg = (c) => { try { localStorage.setItem("mx.yt", JSON.stringify(c)); } catch {} };

  // Nettoyage des anciennes versions, qui stockaient ici la clé API et l'ID/secret OAuth saisis par l'utilisateur.
  // Un jeton obtenu avec SON propre client OAuth ne serait plus renouvelable avec celui du serveur : on le retire aussi.
  (() => {
    const c = cfg();
    if (!("key" in c) && !("cid" in c) && !("secret" in c)) return;
    if (c.cid) delete c.tok;
    delete c.key; delete c.cid; delete c.secret;
    saveCfg(c);
  })();

  // État du service côté serveur (renseigné par init()) : ok = recherche dispo, account = connexion Google activée.
  const status = { ok: null, account: false };
  const access = () => status.ok !== false;

  const json = { "Content-Type": "application/json" };
  async function srv(path, opts) {
    let r;
    try { r = await fetch(BASE + path, opts); }
    catch { status.ok = false; throw new Error("Serveur musique injoignable, vérifie ta connexion."); }
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error(j.error || "Erreur du serveur musique (" + r.status + ").");
    if (path !== "/config") status.ok = true;
    return j;
  }
  async function init() {
    try { const j = await srv("/config"); status.ok = !!j.search; status.account = !!j.account; }
    catch { status.ok = false; }
    return status;
  }

  // ───────── Liens ─────────
  function parse(input) {
    const s = String(input || "").trim();
    if (!s) return null;
    if (ID.test(s)) return { video: s, list: null };
    let u;
    try { u = new URL(/^https?:\/\//i.test(s) ? s : "https://" + s); } catch { return null; }
    const host = u.hostname.replace(/^(www|m)\./, "");
    if (host !== "youtube.com" && host !== "youtu.be") return null;
    let video = null;
    if (host === "youtu.be") video = u.pathname.slice(1, 12);
    else {
      video = u.searchParams.get("v");
      const m = u.pathname.match(/^\/(?:shorts|embed|live)\/([\w-]{11})/);
      if (m) video = m[1];
    }
    let list = u.searchParams.get("list");
    if (video && !ID.test(video)) video = null;
    if (list && !LIST.test(list)) list = null;
    return video || list ? { video, list } : null;
  }

  // ───────── Métadonnées ─────────
  const decode = (s) => { const d = document.createElement("textarea"); d.innerHTML = String(s || ""); return d.value; };
  const thumb = (id) => "https://i.ytimg.com/vi/" + id + "/mqdefault.jpg";
  const secs = (iso) => { const m = /^PT(?:(\d+)H)?(?:(\d+)M)?(?:(\d+)S)?$/.exec(iso || ""); return m ? (+m[1] || 0) * 3600 + (+m[2] || 0) * 60 + (+m[3] || 0) : 0; };

  // « Artiste - Topic » → Artiste ; « Artiste - Titre » → séparé
  function tidy(title, channel) {
    title = decode(title); channel = decode(channel);
    let a = channel.replace(/\s*-\s*Topic$/i, "").replace(/VEVO$/i, "").trim();
    let t = title;
    const m = /^(.{1,60}?)\s+[-–—]\s+(.+)$/.exec(title);
    if (m && !/ - Topic$/i.test(channel)) { a = m[1].trim(); t = m[2].trim(); }
    return { t, a: a || "Artiste inconnu" };
  }

  // ───────── Compte Google (jeton obtenu via le backend) ─────────
  const hasTok = () => !!(cfg().tok && (cfg().tok.refresh || cfg().tok.access));
  async function token() {
    const c = cfg(), t = c.tok;
    if (!t) return "";
    if (t.access && Date.now() < t.exp - 60000) return t.access;
    if (!t.refresh) return "";
    const j = await srv("/oauth/refresh", { method: "POST", headers: json, body: JSON.stringify({ refresh_token: t.refresh }) });
    if (j.error) {
      if (["invalid_grant", "invalid_client", "unauthorized_client"].includes(j.error)) { delete c.tok; saveCfg(c); }
      throw new Error("Session Google expirée, reconnecte-toi (page Sources).");
    }
    c.tok = { access: j.access_token, refresh: t.refresh, exp: Date.now() + (j.expires_in || 3600) * 1000 };
    saveCfg(c);
    return c.tok.access;
  }

  // Appel direct à l'API YouTube avec le jeton du compte (playlists privées, titres likés…).
  async function api(path, params) {
    const bearer = await token();
    if (!bearer) throw new Error("Connecte ton compte Google pour accéder à tes playlists (page Sources).");
    const r = await fetch("https://www.googleapis.com/youtube/v3/" + path + "?" + new URLSearchParams(params), { headers: { Authorization: "Bearer " + bearer } });
    const j = await r.json().catch(() => ({}));
    if (!r.ok) throw new Error((j.error && j.error.message) || "Erreur YouTube " + r.status);
    return j;
  }

  const fromVideo = (v, album) => {
    const x = tidy(v.snippet.title, v.snippet.channelTitle);
    return { src: "yt", yt: v.id, t: x.t, a: x.a, al: album || "YouTube", d: secs(v.contentDetails && v.contentDetails.duration), img: thumb(v.id) };
  };

  async function videosDirect(ids, album) {
    const out = [];
    for (let i = 0; i < ids.length; i += 50) {
      const j = await api("videos", { part: "snippet,contentDetails", id: ids.slice(i, i + 50).join(","), maxResults: 50 });
      (j.items || []).forEach((v) => out.push(fromVideo(v, album)));
    }
    // garde l'ordre demandé
    return ids.map((id) => out.find((t) => t.yt === id)).filter(Boolean);
  }

  async function oembed(id) {
    const r = await fetch("https://www.youtube.com/oembed?format=json&url=" + encodeURIComponent("https://www.youtube.com/watch?v=" + id));
    if (!r.ok) throw new Error("oembed " + r.status);
    const j = await r.json();
    const x = tidy(j.title, j.author_name);
    return { src: "yt", yt: id, t: x.t, a: x.a, al: "YouTube", d: 0, img: thumb(id) };
  }

  // Une vidéo : backend, sinon oEmbed, sinon fiche minimale (le titre ne se corrigera pas, mais ça joue).
  async function video(id) {
    try { const j = await srv("/video/" + id); if (j.track) return j.track; } catch {}
    try { return await oembed(id); } catch {}
    return { src: "yt", yt: id, t: "Vidéo YouTube " + id, a: "YouTube", al: "YouTube", d: 0, img: thumb(id) };
  }

  // Accueil : les titres du moment (sections { id, title, tracks }), calculés et mis en cache par le serveur.
  async function home() {
    const j = await srv("/home");
    return j.sections || [];
  }

  async function search(q) {
    const j = await srv("/search?q=" + encodeURIComponent(q));
    return j.tracks || [];
  }

  async function playlistDirect(listId) {
    let title = "Titres likés";
    if (listId !== "LL") {
      const meta = await api("playlists", { part: "snippet", id: listId });
      if (!meta.items || !meta.items.length) throw new Error("Playlist introuvable ou privée.");
      title = decode(meta.items[0].snippet.title);
    }
    const ids = [];
    let page = "";
    for (let n = 0; n < 10; n++) {
      const j = await api("playlistItems", { part: "contentDetails", playlistId: listId, maxResults: 50, ...(page ? { pageToken: page } : {}) });
      (j.items || []).forEach((i) => { const v = i.contentDetails && i.contentDetails.videoId; if (ID.test(v || "")) ids.push(v); });
      page = j.nextPageToken;
      if (!page) break;
    }
    return { title, tracks: await videosDirect([...new Set(ids)], title) };
  }

  // Playlist publique : backend. Titres likés (« LL ») ou playlist privée : compte Google connecté.
  async function playlist(listId) {
    if (listId === "LL") return playlistDirect(listId);
    try { return await srv("/playlist/" + encodeURIComponent(listId)); }
    catch (e) { if (hasTok()) return playlistDirect(listId); throw e; }
  }

  // Point d'entrée unique : lien vidéo, lien playlist, ou texte à chercher.
  async function resolve(input) {
    const p = parse(input);
    if (p && p.list) {
      try { return { kind: "list", ...(await playlist(p.list)) }; }
      catch (e) { if (!p.video) throw e; } // lien « watch?v=…&list=… » dont la playlist n'est pas lisible (mix, privée) : on garde la vidéo
    }
    if (p && p.video) return { kind: "tracks", tracks: [await video(p.video)] };
    return { kind: "tracks", tracks: await search(String(input).trim()) };
  }

  // ───────── Lecteur intégré ─────────
  let mountEl = null, player = null, ready = false, starting = null, want = null, cued = null, poll = null, vol = 70;
  let cur = null;            // titre de la bibliothèque en cours (celui que voit l'utilisateur)
  const tried = new Set();   // titres pour lesquels on a déjà cherché une autre version (évite toute boucle)

  // Titre bloqué à l'intégration → identifiant d'une autre version lisible, mémorisé pour ne pas relancer de recherche.
  const altMap = () => { try { return JSON.parse(localStorage.getItem("mx.yt.alt") || "{}") || {}; } catch { return {}; } };
  const saveAlt = (from, to) => {
    try { const m = altMap(); m[from] = to; const k = Object.keys(m); if (k.length > 300) delete m[k[0]]; localStorage.setItem("mx.yt.alt", JSON.stringify(m)); } catch {}
  };
  const BLOCKED = [101, 150, 153];

  // Nettoie un titre : retire (Official Video), [Lyrics], « ft. … », etc., pour une recherche plus large.
  const NOISE = /\b(official|officiel|video|vidéo|clip|music|musique|audio|lyrics?|paroles|hd|4k|m\/v|mv|visuali[sz]er|live|ft\.?|feat\.?)\b/gi;
  const clean = (x) => String(x || "").replace(/[\(\[][^\)\]]*[\)\]]/g, " ").replace(NOISE, " ").replace(/[|\-–—]/g, " ").replace(/\s+/g, " ").trim();
  const norm = (x) => clean(x).toLowerCase().normalize("NFD").replace(/[\u0300-\u036f]/g, "").replace(/[^a-z0-9 ]/g, " ").split(/\s+/).filter(Boolean);

  // Cherche, via le backend (qui ne renvoie que des vidéos intégrables), une autre version du même titre.
  let lastWhy = "";
  async function findAlt(t) {
    lastWhy = "";
    const artist = t.a && t.a !== "Artiste inconnu" ? t.a : "";
    const words = norm(t.t);
    const queries = [(clean(t.t) + " " + artist).trim(), (clean(t.t) + " " + artist + " audio").trim()];
    const near = (d) => !t.d || !d || Math.abs(d - t.d) <= Math.max(30, t.d * 0.3);
    // le titre d'origine doit se retrouver dans le candidat (titre ou artiste) : évite de lancer un autre morceau
    const same = (x) => { const hay = norm(x.t + " " + x.a).join(" "); return !words.length || words.every((w) => hay.includes(w)); };
    for (const q of queries) {
      if (!q) continue;
      let list;
      try { list = await search(q); }
      catch (e) { lastWhy = e.message; return null; }
      const hit = list.find((x) => ID.test(x.yt || "") && x.yt !== t.yt && x.yt !== (want && want.id) && same(x) && near(x.d));
      if (hit) return hit;
    }
    return null;
  }

  async function recover(code) {
    const t = cur;
    if (!t || !want || tried.has(t.yt)) return false;
    tried.add(t.yt);
    try {
      const alt = await findAlt(t);
      if (!alt || !cur || cur.yt !== t.yt) return false; // rien de trouvé, ou l'utilisateur a changé de titre entre-temps
      saveAlt(t.yt, alt.yt);
      want = { id: alt.yt, play: want.play, pos: 0 };
      cued = null;
      applyWant();
      return true;
    } catch { return false; }
  }

  const loadApi = () => new Promise((res, rej) => {
    if (window.YT && window.YT.Player) return res();
    const prev = window.onYouTubeIframeAPIReady;
    window.onYouTubeIframeAPIReady = () => { if (prev) prev(); res(); };
    const s = document.createElement("script");
    s.src = "https://www.youtube.com/iframe_api";
    s.onerror = () => rej(new Error("Impossible de joindre YouTube (connexion ?)."));
    document.head.appendChild(s);
  });

  const ERR = {
    2: "Lien vidéo invalide.",
    5: "Erreur du lecteur YouTube.",
    100: "Vidéo introuvable ou privée.",
    101: "Lecture intégrée interdite par l’éditeur de cette vidéo.",
    150: "Lecture intégrée interdite par l’éditeur de cette vidéo.",
    153: "YouTube a refusé la lecture intégrée (référent manquant).",
  };

  function ensure() {
    if (player && ready) return Promise.resolve();
    if (starting) return starting;
    starting = loadApi().then(() => new Promise((res) => {
      const host = document.createElement("div");
      (mountEl || document.body).appendChild(host);
      player = new window.YT.Player(host, {
        width: "100%", height: "100%",
        playerVars: { controls: 0, disablekb: 1, playsinline: 1, rel: 0, modestbranding: 1, iv_load_policy: 3, fs: 0, cc_load_policy: 0 }, // mêmes réglages que le canal musique de TweaxHub
        events: {
          onReady: () => { ready = true; res(); },
          onStateChange: (e) => {
            const s = e.data;
            if (s === 1) { MX.report({ playing: true, dur: player.getDuration() }); startPoll(); }
            else if (s === 2) MX.report({ playing: false });
            else if (s === 0) MX.report({ ended: true });
          },
          onError: (e) => {
            const msg = ERR[e.data] || "Lecture impossible (code " + e.data + ").";
            if (BLOCKED.includes(e.data)) recover(e.data).then((done) => { if (!done) MX.report({ error: msg + (lastWhy ? " " + lastWhy : " Aucune autre version lisible trouvée, titre suivant.") }); });
            else MX.report({ error: msg });
          },
        },
      });
    })).catch((e) => { starting = null; MX.report({ error: e.message }); throw e; });
    return starting;
  }

  function startPoll() {
    if (poll) return;
    poll = setInterval(() => {
      if (!player || !ready) return;
      try { MX.report({ pos: player.getCurrentTime(), dur: player.getDuration() }); } catch {}
    }, 500);
  }
  const stopPoll = () => { clearInterval(poll); poll = null; };

  function applyWant() {
    if (!ready || !want) return;
    player.setVolume(vol);
    if (cued !== want.id) {
      cued = want.id;
      const o = { videoId: want.id, startSeconds: want.pos || 0 };
      if (want.play) player.loadVideoById(o); else player.cueVideoById(o);
    } else if (want.play) player.playVideo();
    else player.pauseVideo();
  }

  MX.provider("yt", {
    real: true,
    load(t, play, pos) { cur = t; want = { id: altMap()[t.yt] || t.yt, play, pos }; cued = null; ensure().then(applyWant).catch(() => {}); },
    stop() { want = null; cued = null; cur = null; stopPoll(); if (player && ready) { try { player.stopVideo(); } catch {} } },
    setPlaying(b) { if (!want) return; want.play = b; if (ready && cued === want.id) { if (b) player.playVideo(); else player.pauseVideo(); } },
    setVol(v) { vol = v; if (ready) player.setVolume(v); },
    seek(s) { if (ready) player.seekTo(s, true); },
    time() { return ready ? player.getCurrentTime() || 0 : 0; },
  });

  window.MX.yt = {
    parse, resolve, search, playlist, video, home, init,
    mount: (el) => { mountEl = el; },
    hasAccess: access,
    accountAvailable: () => status.account || hasTok(),
    account: {
      connected: hasTok,
      // Étape 1 : obtient le code à saisir sur google.com/device. Étape 2 : attend la validation (renvoie une promesse).
      async start() {
        if (!status.account) await init();
        if (!status.account) throw new Error("La connexion Google n’est pas activée sur le serveur.");
        const j = await srv("/oauth/device", { method: "POST" });
        let stop = false;
        const done = (async () => {
          let wait = (j.interval || 5) * 1000;
          const end = Date.now() + (j.expires_in || 900) * 1000;
          while (!stop && Date.now() < end) {
            await new Promise((r) => setTimeout(r, wait));
            if (stop) break;
            const t = await srv("/oauth/token", { method: "POST", headers: json, body: JSON.stringify({ device_code: j.device_code }) });
            if (t.access_token) { const n = cfg(); n.tok = { access: t.access_token, refresh: t.refresh_token, exp: Date.now() + (t.expires_in || 3600) * 1000 }; saveCfg(n); return true; }
            if (t.error === "slow_down") wait += 5000;
            else if (t.error !== "authorization_pending") throw new Error(t.error_description || t.error || "Connexion échouée.");
          }
          if (stop) return false;
          throw new Error("Code expiré, recommence.");
        })();
        return { url: j.verification_url || "https://www.google.com/device", code: j.user_code, done, cancel: () => { stop = true; } };
      },
      disconnect: () => {
        const c = cfg(); const t = c.tok; delete c.tok; saveCfg(c);
        if (t && (t.refresh || t.access)) fetch(BASE + "/oauth/revoke", { method: "POST", headers: json, body: JSON.stringify({ token: t.refresh || t.access }) }).catch(() => {});
      },
      // Mes playlists YouTube (+ titres likés)
      async playlists() {
        const out = [{ id: "LL", title: "Titres likés", count: null }];
        let page = "";
        for (let n = 0; n < 5; n++) {
          const j = await api("playlists", { part: "snippet,contentDetails", mine: "true", maxResults: 50, ...(page ? { pageToken: page } : {}) });
          (j.items || []).forEach((p) => out.push({ id: p.id, title: decode(p.snippet.title), count: p.contentDetails && p.contentDetails.itemCount }));
          page = j.nextPageToken;
          if (!page) break;
        }
        return out;
      },
    },
  };
})();
