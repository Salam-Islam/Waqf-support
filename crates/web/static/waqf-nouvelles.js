// Notifications du navigateur (P2-T12g, F-NOTIF-3) : dit qu'une demande vient d'arriver quand la personne n'est pas sur l'outil. Chacun
// les active dans « Mon compte et sécurité », pour ce navigateur et pour son compte. Un seul onglet écoute, celui qu'on a regardé en
// dernier : une demande n'est annoncée qu'une fois. La notification ne porte que des mots fixes ; les numéros servent à ouvrir la demande.
"use strict";
document.addEventListener("DOMContentLoaded", () => {
  const LOCK = "waqf-nouvelles";
  // Plusieurs changements de suite : une seule lecture. Après une notification, la suivante attend, pour réunir un afflux.
  const SOON_MS = 500;
  const SPREAD_MS = 1000;
  const PAUSE_MS = 30_000;
  const AGAIN_MS = 60_000;
  const SEEN_MAX = 200;
  const me = document.querySelector(".rail")?.dataset.agent;
  // Par compte : sur un poste partagé, chacun garde son choix.
  const CHOICE = `waqf.nouvelles:${me}`;
  const SEEN = `waqf.nouvelles-vues:${me}`;
  const able = typeof Notification === "function" && !!navigator.locks && typeof EventSource === "function";
  let [source, release, queued, taking, over, timer, paused, unread, shown] = [null, null, false, false, false, 0, 0, [], null];

  // Le stockage peut être refusé (navigation privée) : tout reste alors éteint.
  const get = (key) => {
    try {
      return window.localStorage.getItem(key);
    } catch {
      return null;
    }
  };
  const put = (key, value) => {
    try {
      if (value === null) window.localStorage.removeItem(key);
      else window.localStorage.setItem(key, value);
      return true;
    } catch {
      return false;
    }
  };
  const chosen = () => able && !over && !!me && Notification.permission === "granted" && get(CHOICE) === "on";
  const show = (title, body) => {
    const { lang, dir } = document.documentElement;
    return new Notification(title, { body, lang, dir, tag: LOCK, renotify: true, icon: "/static/waqf-app-192.png" });
  };

  // La personne est là, ou ce n'est plus à cet onglet de parler : ce qui était annoncé ne l'attend plus.
  const clear = () => {
    shown?.close();
    [unread, shown] = [[], null];
  };
  const stop = () => {
    clear();
    source?.close();
    window.clearTimeout(timer);
    [source, timer] = [null, 0];
    release?.();
    release = null;
  };
  const open = (path) => {
    // Ailleurs que dans la file, la page porte peut-être une saisie : elle reste, la demande s'ouvre à côté.
    if (location.pathname === "/inbox") location.assign(path);
    else window.open(path, "_blank", "noopener");
  };
  const tell = (said, fresh) => {
    unread.push(...fresh);
    const path = unread.length === 1 ? `/c/${unread[0]}` : "/inbox";
    shown = show(said.title, unread.length === 1 ? said.one : said.many);
    paused = Date.now() + PAUSE_MS;
    shown.addEventListener("click", () => {
      clear();
      window.focus();
      open(path);
    });
  };
  const look = async () => {
    timer = 0;
    const from = source;
    const here = document.hasFocus();
    const got = await fetch("/arrivals").catch(() => null);
    if (!from || from !== source) return;
    // Session finie ou droit retiré : plus rien à annoncer, jusqu'à la prochaine page.
    if (got?.status === 401 || got?.status === 403) {
      over = true;
      stop();
      return;
    }
    const said = got?.ok ? await got.json().catch(() => null) : null;
    if (!said || from !== source) return;
    const known = JSON.parse(get(SEEN) ?? "null");
    const fresh = said.requests.filter((request) => !known?.includes(request));
    if (!known || fresh.length) put(SEEN, JSON.stringify([...fresh, ...known ?? []].slice(0, SEEN_MAX)));
    // Première lecture : ce qui est déjà là n'est pas nouveau. Sur l'outil, la personne le voit arriver.
    if (known && fresh.length && !here && !document.hasFocus()) tell(said, fresh);
  };
  const soon = () => {
    if (!timer) timer = window.setTimeout(look, Math.max(paused - Date.now(), 0) + SOON_MS + Math.random() * SPREAD_MS);
  };
  const now = () => {
    window.clearTimeout(timer);
    [timer, paused] = [window.setTimeout(look), 0];
  };
  const listen = () => {
    const mine = new EventSource("/events");
    source = mine;
    for (const name of ["open", "conv", "resync"]) mine.addEventListener(name, soon);
    mine.addEventListener("error", () => {
      // Coupure simple : le navigateur rouvre seul. Refus : nouvel essai plus tard ; la lecture dit si la session est finie.
      if (mine !== source || mine.readyState !== EventSource.CLOSED) return;
      soon();
      window.setTimeout(() => { if (mine === source) listen(); }, AGAIN_MS);
    });
  };

  // L'onglet qui tient le verrou écoute. Les autres attendent leur tour ; celui qu'on regarde le prend tout de suite.
  const lead = () => {
    taking = false;
    if (!chosen()) return undefined;
    return new Promise((done) => {
      release = done;
      listen();
      if (document.hasFocus()) now();
    });
  };
  const wait = () => {
    if (queued || !chosen()) return;
    queued = true;
    navigator.locks.request(LOCK, () => {
      queued = false;
      return lead();
    }).catch(robbed);
  };
  function robbed() {
    stop();
    wait();
  }
  const start = () => {
    if (!chosen()) return stop();
    if (source || taking) return;
    if (!document.hasFocus()) return wait();
    taking = true;
    navigator.locks.request(LOCK, { steal: true }, lead).catch(robbed);
  };

  const button = document.getElementById("nouvelles");
  const status = document.getElementById("nouvelles-status");
  const draw = (word) => {
    if (!button) return;
    button.textContent = chosen() ? button.dataset.stop : button.dataset.start;
    status.textContent = word ? button.dataset[word] : "";
  };
  button?.addEventListener("click", async () => {
    if (chosen()) {
      put(CHOICE, null);
      put(SEEN, null);
      stop();
      return draw("off");
    }
    if (!able) return draw("absent");
    if (await Notification.requestPermission() !== "granted") return draw("refused");
    try {
      // L'essai dit tout de suite si ce navigateur sait le faire : sur un téléphone, il refuse.
      show(button.dataset.title, button.dataset.trial);
    } catch {
      return draw("absent");
    }
    if (!put(CHOICE, "on")) return draw("absent");
    start();
    return draw("on");
  });
  draw(!able ? "absent" : chosen() ? "kept" : get(CHOICE) === "on" && Notification.permission === "denied" ? "refused" : "");

  // De retour sur l'outil : tout ce qui est arrivé est lu tout de suite et compte comme vu, même si la personne repart aussitôt.
  const back = () => {
    if (!document.hasFocus()) return;
    clear();
    if (source) now();
    else start();
  };
  window.addEventListener("focus", back);
  // Le retour sur un onglet dont un cadre (email) avait le focus ne le rend pas à la page : seul ceci le dit.
  document.addEventListener("visibilitychange", () => window.setTimeout(back));
  // Activées ou éteintes dans un autre onglet.
  window.addEventListener("storage", ({ key }) => {
    if (key !== CHOICE) return;
    start();
    draw(chosen() ? "kept" : "");
  });
  // Page cachée après une déconnexion (`waqf-compose.js`).
  document.addEventListener("waqf:covered", () => {
    over = true;
    stop();
  });
  start();
});
