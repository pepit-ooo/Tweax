(() => {
  // ───────── Stockage ─────────
  const ls = {
    get(k, d) { try { const v = localStorage.getItem("mx." + k); return v == null ? d : JSON.parse(v); } catch { return d; } },
    set(k, v) { try { localStorage.setItem("mx." + k, JSON.stringify(v)); } catch {} },
  };

  // ───────── Catalogue ─────────
  // Uniquement des titres YouTube (champ yt = id de la vidéo) : la bibliothèque de l'utilisateur, rien de factice.
  const PLACE = { id: "-", src: "demo", t: "Aucun titre", a: "Ajoute de la musique", al: "", d: 0, h: 220 };

  const YTID = /^[\w-]{11}$/;
  const okTrack = (t) => t && typeof t.id === "string" && typeof t.t === "string" && t.src === "yt" && YTID.test(t.yt || "");
  const okImg = (u) => typeof u === "string" && /^https:\/\/[^"'()\s\\]+$/.test(u) ? u : "";
  const hueOf = (s) => { let h = 0; for (const c of String(s)) h = (h * 31 + c.charCodeAt(0)) % 360; return h; };

  let added = (ls.get("added", []) || []).filter(okTrack);
  let playlists = (ls.get("playlists", []) || []).filter((p) => p && typeof p.id === "string" && typeof p.name === "string" && Array.isArray(p.ids));
  // Nettoyage des anciennes versions : les titres de démonstration n'existent plus.
  const oldDemo = (id) => typeof id === "string" && id.startsWith("demo-");
  playlists.forEach((p) => { p.ids = p.ids.filter((id) => !oldDemo(id)); });
  let index = new Map();
  const cache = new Map(); // titres reçus d'une autre fenêtre (lecteur flottant) + titres « de passage » (accueil)
  const tmp = new Map();   // titres lus depuis l'accueil sans être ajoutés à la bibliothèque (id « x:<idVidéo> »)

  const lib = () => added;
  const reindex = () => { index = new Map(lib().map((t) => [t.id, t])); };
  reindex();
  const byId = (id) => index.get(id) || cache.get(id);

  const libSubs = new Set();
  const emitLib = () => libSubs.forEach((f) => f());
  const saveAdded = () => ls.set("added", added);
  const savePl = () => ls.set("playlists", playlists);

  // ───────── État de lecture ─────────
  const S = {
    i: 0, q: lib().map((t) => t.id), playing: false, pos: 0,
    vol: ls.get("vol", 70), shuffle: !!ls.get("shuffle", false), repeat: !!ls.get("repeat", false),
    liked: (ls.get("liked", []) || []).filter((x) => typeof x === "string" && !oldDemo(x)),
  };
  const lastId = ls.get("last", null);
  if (lastId && S.q.indexOf(lastId) >= 0) S.i = S.q.indexOf(lastId);

  const subs = new Set();
  let out = null;
  let master = false;
  let lastCur = PLACE;

  const cur = () => {
    if (!S.q.length) return PLACE;
    const t = byId(S.q[S.i]);
    if (t) lastCur = t;
    return lastCur;
  };
  const snap = () => ({ i: S.i, q: S.q.slice(), cur: cur(), playing: S.playing, pos: S.pos, vol: S.vol, shuffle: S.shuffle, repeat: S.repeat, liked: S.liked.slice(), at: Date.now() });
  const emit = () => subs.forEach((f) => f(S));

  let st = null;
  const save = () => {
    if (!master) return;
    clearTimeout(st);
    st = setTimeout(() => {
      ls.set("vol", S.vol); ls.set("shuffle", S.shuffle); ls.set("repeat", S.repeat); ls.set("liked", S.liked);
      const c = cur(); if (c.id !== "-") ls.set("last", c.id);
    }, 300);
  };

  // ───────── Moteur : les fournisseurs (demo, yt, …) pilotent le vrai son ─────────
  // Un fournisseur expose : { real, load(track, play, pos), stop(), setPlaying(b), setVol(v), seek(s), time() }
  // et remonte son état via MX.report({ pos, dur, playing, ended, error }).
  const providers = {};
  let active = null;
  let applied = { id: null, playing: null, vol: null };
  let errRun = 0;

  const drive = (remote) => {
    if (!master) return;
    const t = S.q.length ? cur() : null;
    if (!t) { if (active) active.stop(); active = null; applied = { id: null, playing: null, vol: null }; return; }
    const p = providers[t.src] || null;
    if (p !== active || applied.id !== t.id) {
      if (active && active !== p) active.stop();
      active = p;
      applied = { id: t.id, playing: null, vol: null };
      if (p) p.load(t, S.playing, S.pos);
    } else if (remote && p && p.time && Math.abs(p.time() - S.pos) > 4) p.seek(S.pos);
    if (!p) return;
    if (applied.playing !== S.playing) { applied.playing = S.playing; p.setPlaying(S.playing); }
    if (applied.vol !== S.vol) { applied.vol = S.vol; p.setVol(S.vol); }
  };

  const push = () => { emit(); if (out) out(snap()); drive(); save(); };

  const go = (i, playing) => {
    const n = S.q.length;
    if (!n) { S.playing = false; return push(); }
    S.i = ((i % n) + n) % n;
    S.pos = 0;
    S.playing = playing;
    applied.id = null; // force le rechargement (même si c'est le même titre)
    push();
  };

  const next = (auto) => {
    const n = S.q.length;
    if (!n) return;
    if (auto && S.repeat) return go(S.i, true);
    if (S.shuffle && n > 1) {
      let k = S.i;
      while (k === S.i) k = Math.floor(Math.random() * n);
      return go(k, true);
    }
    go(S.i + 1, auto ? S.playing : true);
  };

  const prev = () => {
    if (S.pos > 3) { S.pos = 0; if (active && active.seek) active.seek(0); return push(); }
    go(S.i - 1, S.playing);
  };

  let beat = 0;
  setInterval(() => {
    if (!S.playing) return;
    if (master && active && active.real) {
      if (++beat % 4 === 0 && out) out(snap());
      return;
    }
    const d = cur().d;
    S.pos += 1;
    if (d && S.pos >= d) {
      if (master) return next(true);
      S.pos = d;
    }
    emit();
    if (master && ++beat % 4 === 0 && out) out(snap());
  }, 1000);

  // ───────── Playlists & bibliothèque ─────────
  const newId = (p) => p + Date.now().toString(36) + Math.random().toString(36).slice(2, 6);
  const plById = (id) => playlists.find((p) => p.id === id);
  const touchPl = () => { savePl(); emitLib(); };

  const fixQueue = () => {
    const was = S.q[S.i];
    S.q = S.q.filter((id) => index.has(id) || tmp.has(id));
    if (!S.q.length) S.q = lib().map((t) => t.id);
    const k = S.q.indexOf(was);
    if (k >= 0) S.i = k;
    else { S.i = Math.min(S.i, Math.max(0, S.q.length - 1)); S.pos = 0; S.playing = false; applied.id = null; }
  };

  const grad = (h) => `radial-gradient(120% 90% at 20% 12%, hsl(${h} 95% 76% / .8), transparent 58%), linear-gradient(145deg, hsl(${h} 78% 52%), hsl(${(h + 55) % 360} 72% 22%))`;
  const cover = (t) => {
    if (!t) return grad(220);
    const g = grad(t.h == null ? 220 : t.h);
    return t.img ? `center / cover no-repeat url("${t.img}"), ${g}` : g;
  };
  const fmt = (s) => {
    s = Math.max(0, Math.floor(s || 0));
    return Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0");
  };

  // Enregistre un titre YouTube « de passage » (résultat de recherche, tendance…) et renvoie son id : celui du titre
  // de la bibliothèque s'il y est déjà, sinon un id temporaire « x:<idVidéo> ».
  const known = (id) => index.has(id) || tmp.has(id);
  const stageId = (tr) => {
    if (!tr || tr.src !== "yt" || !YTID.test(tr.yt || "")) return null;
    const ex = added.find((x) => x.src === "yt" && x.yt === tr.yt);
    if (ex) return ex.id;
    const id = "x:" + tr.yt;
    if (!tmp.has(id)) {
      if (tmp.size > 600) { // borne la mémoire : on oublie les plus anciens qui ne sont pas dans la file
        for (const k of tmp.keys()) { if (!S.q.includes(k)) { tmp.delete(k); cache.delete(k); } if (tmp.size <= 400) break; }
      }
      tmp.set(id, { id, src: "yt", yt: tr.yt, t: String(tr.t || "Sans titre").slice(0, 200), a: String(tr.a || "Artiste inconnu").slice(0, 120), al: String(tr.al || "YouTube").slice(0, 120), d: Math.round(tr.d || 0), h: hueOf(tr.t || tr.yt), img: okImg(tr.img) });
    }
    cache.set(id, tmp.get(id));
    return id;
  };

  // Titre « de passage » → titre de la bibliothèque, sans couper la lecture en cours.
  const keep = (id) => {
    const t = tmp.get(id);
    if (!t) return id;
    const nid = window.MX.addTrack(t);
    if (!nid) return id;
    S.q = S.q.map((x) => (x === id ? nid : x));
    if (applied.id === id) applied.id = nid;
    tmp.delete(id);
    return nid;
  };

  window.MX = {
    S, cur, fmt, cover, hueOf,
    get TRACKS() { return lib(); },
    tracks: lib,
    get: byId,
    sub: (f) => { subs.add(f); f(S); },
    subLib: (f) => { libSubs.add(f); },
    link: (f) => { out = f; },
    setMaster: () => { master = true; drive(); },
    provider: (name, impl) => { providers[name] = impl; drive(); },

    // lecture
    play: (i) => go(i, true),
    playQueue: (ids, start, shuffle) => {
      const q = ids.filter(known);
      if (!q.length) return;
      S.q = q;
      if (shuffle) { S.shuffle = true; start = Math.floor(Math.random() * q.length); }
      go(start || 0, true);
    },
    playId: (id) => MX.playQueue([id], 0),
    // Lit une liste de titres YouTube qui ne sont pas (encore) dans la bibliothèque (accueil, tendances…).
    playTracks: (tracks, start) => {
      const ids = (tracks || []).map(stageId).filter(Boolean);
      if (!ids.length) return;
      const k = ids.indexOf(stageId((tracks || [])[start || 0]));
      S.q = ids;
      go(k >= 0 ? k : 0, true);
    },
    // Prépare des titres YouTube pour les afficher / les lire comme ceux de la bibliothèque (renvoie leurs ids).
    stage: (tracks) => (tracks || []).map(stageId).filter(Boolean),
    // Fait entrer un titre « de passage » dans la bibliothèque (renvoie son nouvel id).
    keep: (id) => keep(id),
    playNext: (id) => {
      if (!S.q.length || !known(id)) return MX.playQueue([id], 0);
      S.q.splice(S.i + 1, 0, id);
      push();
    },
    enqueue: (id) => {
      if (!S.q.length || !known(id)) return MX.playQueue([id], 0);
      S.q.push(id);
      push();
    },
    toggle: () => { S.playing = !S.playing; push(); },
    next: () => next(false),
    prev,
    seek: (p) => { const d = cur().d; if (!d) return; S.pos = Math.round(p * d); if (active && active.seek) active.seek(S.pos); push(); },
    vol: (v) => { S.vol = Math.max(0, Math.min(100, Math.round(v))); push(); },
    shuffle: () => { S.shuffle = !S.shuffle; push(); },
    repeat: () => { S.repeat = !S.repeat; push(); },
    like: (id) => { id = keep(id); const k = S.liked.indexOf(id); if (k >= 0) S.liked.splice(k, 1); else S.liked.push(id); push(); },

    // bibliothèque
    addTrack: (tr) => {
      if (!tr || tr.src !== "yt" || !YTID.test(tr.yt || "")) return null;
      const ex = added.find((x) => x.src === "yt" && x.yt === tr.yt);
      if (ex) return ex.id;
      const t = {
        id: newId("u"), src: "yt", yt: tr.yt,
        t: String(tr.t || "Sans titre").slice(0, 200), a: String(tr.a || "Artiste inconnu").slice(0, 120), al: String(tr.al || "YouTube").slice(0, 120),
        d: Math.round(tr.d || 0), h: tr.h == null ? hueOf(tr.t || tr.yt || "") : tr.h, img: okImg(tr.img),
      };
      added.push(t); saveAdded(); reindex(); emitLib();
      return t.id;
    },
    removeTrack: (id) => {
      if (!added.some((t) => t.id === id)) return;
      added = added.filter((t) => t.id !== id);
      playlists.forEach((p) => { p.ids = p.ids.filter((x) => x !== id); });
      S.liked = S.liked.filter((x) => x !== id);
      const cid = S.q[S.i];
      const before = S.q.slice(0, S.i).filter((x) => x === id).length;
      S.q = S.q.filter((x) => x !== id);
      S.i = Math.max(0, S.i - before);
      if (cid === id) { S.pos = 0; applied.id = null; }
      saveAdded(); savePl(); reindex();
      if (!S.q.length) { S.q = lib().map((t) => t.id); S.i = 0; S.playing = false; }
      S.i = Math.min(S.i, Math.max(0, S.q.length - 1));
      emitLib(); push();
    },

    // playlists
    playlists: () => playlists,
    playlist: plById,
    createPlaylist: (name, ids) => {
      const p = { id: newId("pl"), name: String(name || "Nouvelle playlist").trim().slice(0, 60) || "Nouvelle playlist", ids: (ids || []).map(keep).filter((x) => index.has(x)), at: Date.now() };
      playlists.push(p); touchPl();
      return p;
    },
    renamePlaylist: (id, name) => { const p = plById(id); name = String(name || "").trim().slice(0, 60); if (p && name) { p.name = name; touchPl(); } },
    deletePlaylist: (id) => { playlists = playlists.filter((p) => p.id !== id); touchPl(); },
    addToPlaylist: (id, tid) => {
      tid = keep(tid);
      const p = plById(id); if (!p || !index.has(tid) || p.ids.includes(tid)) return false;
      p.ids.push(tid); touchPl(); return true;
    },
    addManyToPlaylist: (id, tids) => { let n = 0; tids.forEach((t) => { if (MX.addToPlaylist(id, t)) n++; }); return n; },
    removeFromPlaylist: (id, idx) => { const p = plById(id); if (p && idx >= 0 && idx < p.ids.length) { p.ids.splice(idx, 1); touchPl(); } },
    movePlaylistTrack: (id, from, to) => {
      const p = plById(id); if (!p || from === to || from < 0 || from >= p.ids.length) return;
      const [x] = p.ids.splice(from, 1);
      p.ids.splice(Math.max(0, Math.min(p.ids.length, to)), 0, x);
      touchPl();
    },
    total: (ids) => ids.reduce((s, id) => s + ((byId(id) || {}).d || 0), 0),

    // appelé par les fournisseurs (YouTube…)
    onError: null,
    report: (o) => {
      const t = cur();
      if (o.dur && t.id !== "-" && Math.abs((t.d || 0) - o.dur) > 1 && added.includes(t)) { t.d = Math.round(o.dur); saveAdded(); emitLib(); emit(); }
      if (typeof o.pos === "number" && Math.floor(o.pos) !== Math.floor(S.pos)) { S.pos = o.pos; emit(); }
      if (typeof o.playing === "boolean" && o.playing !== S.playing) { S.playing = o.playing; applied.playing = o.playing; if (o.playing) errRun = 0; push(); }
      if (o.ended) { errRun = 0; next(true); }
      if (o.error) {
        if (MX.onError) MX.onError(o.error, t);
        errRun++;
        if (S.q.length > 1 && errRun < S.q.length) next(true);
        else { S.playing = false; push(); }
      }
    },

    apply: (s) => {
      if (!s) return;
      if (s.cur && s.cur.id) cache.set(s.cur.id, s.cur);
      if (Array.isArray(s.q)) S.q = s.q.slice();
      S.i = s.i; S.playing = s.playing; S.vol = s.vol; S.shuffle = s.shuffle; S.repeat = s.repeat; S.liked = (s.liked || []).slice();
      S.pos = s.playing ? s.pos + Math.max(0, (Date.now() - s.at) / 1000) : s.pos;
      emit();
      if (master) { drive(true); if (out) out(snap()); save(); }
    },

    icons: {
      play: '<svg viewBox="0 0 24 24" style="fill:currentColor;stroke:none"><path d="M8 5.5v13a1 1 0 0 0 1.5.9l10.4-6.5a1 1 0 0 0 0-1.8L9.5 4.6A1 1 0 0 0 8 5.5z"/></svg>',
      pause: '<svg viewBox="0 0 24 24" style="fill:currentColor;stroke:none"><rect x="6.5" y="5" width="4" height="14" rx="1.2"/><rect x="13.5" y="5" width="4" height="14" rx="1.2"/></svg>',
      prev: '<svg viewBox="0 0 24 24" style="fill:currentColor;stroke:none"><path d="M18 5.8v12.4a1 1 0 0 1-1.6.8L8.5 13a1.2 1.2 0 0 1 0-2l7.9-6a1 1 0 0 1 1.6.8z"/><rect x="5" y="5" width="2.4" height="14" rx="1.2"/></svg>',
      next: '<svg viewBox="0 0 24 24" style="fill:currentColor;stroke:none"><path d="M6 5.8v12.4a1 1 0 0 0 1.6.8l7.9-6a1.2 1.2 0 0 0 0-2l-7.9-6A1 1 0 0 0 6 5.8z"/><rect x="16.6" y="5" width="2.4" height="14" rx="1.2"/></svg>',
      shuffle: '<svg viewBox="0 0 24 24"><path d="M3 7h3c4 0 5 10 9 10h6M3 17h3c1.5 0 2.5-1.2 3.5-2.7M21 7h-6c-1.5 0-2.5 1-3.5 2.5M18 4l3 3-3 3M18 14l3 3-3 3"/></svg>',
      repeat: '<svg viewBox="0 0 24 24"><path d="M17 3l3 3-3 3M4 11V9a3 3 0 0 1 3-3h13M7 21l-3-3 3-3M20 13v2a3 3 0 0 1-3 3H4"/></svg>',
      heart: '<svg viewBox="0 0 24 24"><path d="M12 20s-7.5-4.6-9-9.5C2 7 4.2 4.5 7 4.5c2 0 3.5 1.1 5 3 1.5-1.9 3-3 5-3 2.8 0 5 2.5 4 6C19.5 15.4 12 20 12 20z"/></svg>',
      vol: '<svg viewBox="0 0 24 24"><path d="M4 9.5v5h3.5L12 18.5v-13L7.5 9.5zM15.5 9a4 4 0 0 1 0 6M18 6.5a8 8 0 0 1 0 11"/></svg>',
      mute: '<svg viewBox="0 0 24 24"><path d="M4 9.5v5h3.5L12 18.5v-13L7.5 9.5zM16 9.5l5 5M21 9.5l-5 5"/></svg>',
      float: '<svg viewBox="0 0 24 24"><rect x="3" y="5" width="18" height="14" rx="3"/><rect x="11.5" y="11.5" width="7" height="5" rx="1.5" style="fill:currentColor"/></svg>',
      search: '<svg viewBox="0 0 24 24"><circle cx="11" cy="11" r="7"/><path d="M20 20l-3.5-3.5"/></svg>',
      close: '<svg viewBox="0 0 24 24"><path d="M6 6l12 12M18 6L6 18"/></svg>',
      expand: '<svg viewBox="0 0 24 24"><path d="M5 9l7 7 7-7"/></svg>',
      shrink: '<svg viewBox="0 0 24 24"><path d="M5 15l7-7 7 7"/></svg>',
      open: '<svg viewBox="0 0 24 24"><path d="M14 4h6v6M20 4l-8 8M18 14v4a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h4"/></svg>',
    },
  };
})();
