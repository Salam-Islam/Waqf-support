// Extension htmx de Waqf Support : compatibilité avec la CSP stricte (SECURITY §5, PLAN P0-T7).
// - Trusted Types : politique « htmx ». Le HTML vient du serveur (askama échappe tout) ; un script reçu n'est jamais exécuté.
// - Aucune évaluation de code (hx-on, valeurs « js: ») : équivalent de `allowEval=false`, réglage absent de htmx 4.
// - Le jeton CSRF de la page part avec chaque requête htmx (en-tête HX-CSRF).
// Puis les comportements de page : refus et pannes dits à l'agent, ouverture d'une conversation, éléments à échéance…
"use strict";
(() => {
  function refuse() {
    throw new Error("waqf-htmx : évaluation de code désactivée");
  }
  // Seule adresse de script admise : celle du service worker (P2-T12c), quoi qu'on demande.
  const rules = { createHTML: (html) => html, createScript: () => "", createScriptURL: () => "/sw.js" };
  const policy = window.trustedTypes ? window.trustedTypes.createPolicy("htmx", rules) : rules;
  // Page « pas de connexion » et fichiers gardés (P2-T12c). Un refus (navigation privée, réglage) ne change rien à l'outil.
  if ("serviceWorker" in navigator) {
    addEventListener("load", () => navigator.serviceWorker.register(policy.createScriptURL("/sw.js")).catch(() => {}));
  }
  htmx.registerExtension("waqf-htmx", {
    init: (api) => api.initSecurity(policy, refuse, refuse),
    htmx_config_request: (_elt, detail) => {
      const token = document.querySelector('meta[name="csrf-token"]')?.content;
      if (token) detail.ctx.request.headers["HX-CSRF"] = token;
    },
    // Page relue sans rechargement (P1-T20c) : l'état ouvert d'un `<details>` (choix de l'agent) et les attributs nommés
    // dans `data-morph-keep` (par exemple `hidden` d'un outil montré par script) ne sont jamais changés par le morph.
    htmx_before_morph_attr: (element, detail) => {
      const name = detail?.attrName;
      if (!(element instanceof HTMLElement) || !name) return undefined;
      const kept = (element.dataset.morphKeep ?? "").split(/\s+/);
      return (name === "open" && element instanceof HTMLDetailsElement) || kept.includes(name) ? false : undefined;
    },
  });
  // Pastille d'envoi relue seule (P1-T20h) : on ne remplace la pastille que par elle-même, lue dans une réponse 2xx de la
  // page de la demande, sans redirection (session expirée : page de connexion). Sinon, la pastille garde son dernier
  // état et la relecture s'arrête (aucun nouvel élément ne se déclenche). L'état final est annoncé dans `#delivery-news`.
  const isBadge = (element) => element instanceof Element && element.id.startsWith("delivery-");
  document.addEventListener("htmx:before:swap", (event) => {
    const source = event.detail?.ctx?.sourceElement;
    if (!isBadge(source)) return;
    const ctx = event.detail.ctx;
    const status = ctx.response?.status ?? 0;
    const fine = status >= 200 && status < 300 && !ctx.response?.raw?.redirected;
    if (!fine || !String(ctx.text ?? "").includes(`id="${source.id}"`)) event.preventDefault();
  });
  // La pastille d'un échec dont la raison reste à annoncer, une fois la demande relue.
  let failed = "";
  document.addEventListener("htmx:after:swap", (event) => {
    const badge = event.target;
    if (!isBadge(badge) || badge.hasAttribute("hx-get")) return;
    const news = document.getElementById("delivery-news");
    if (news) news.textContent = badge.textContent;
    dropQueued();
    // La raison d'un échec est à côté de la pastille : la demande est relue pour la montrer.
    if (!badge.classList.contains("badge-danger")) return;
    failed = badge.id;
    liveChanged(null);
  });
  // « Réponse mise en file d'envoi. » n'est plus vrai une fois l'issue connue (P1-T22r). En marche parallèle, rien n'est
  // en file : le message reste. Qui ne peut pas répondre n'a pas cette zone.
  const dropQueued = () => {
    const status = document.getElementById("reply-status");
    if (!status?.dataset.saved || status.querySelector(".enregistre")?.textContent !== status.dataset.saved) return;
    if (!document.querySelector("[data-in-queue], .reply-parallel")) status.replaceChildren();
  };
  // L'échec a pu arriver par la pastille ou par la relecture de la demande : dans les deux cas, sa raison est annoncée.
  const sayWhy = (waiting) => {
    const badge = [failed, ...waiting].map((id) => id && document.getElementById(id)).find((found) => found && found.matches(".badge-danger"));
    const [news, why] = [document.getElementById("delivery-news"), badge && document.getElementById(badge.id.replace("delivery-", "why-"))];
    if (news && why) news.textContent = `${badge.textContent}. ${why.textContent}`;
    failed = "";
  };
  // Refus et pannes (P2-T21) : toute requête htmx refusée ou perdue se dit dans `#request-error` (annoncé tout de suite, dans
  // chaque page), et ne remplace rien. Un refus qui porte son texte va dans la zone de son formulaire, comme avant, et
  // l'aperçu d'email garde son propre message. Ce que la page demande seule (présence, pastille, temps réel) ne parle
  // que d'une session finie ou d'une page périmée. Session finie : htmx change la page entière (`HX-Redirect`), sauf si
  // un texte tapé n'est enregistré nulle part : l'onglet ne le garde que pour le même agent, et jamais hors de la réponse.
  const alone = (ctx) =>
    ctx.sourceElement?.id === "presence" || isBadge(ctx.sourceElement) || !!ctx.request?.headers?.["X-Waqf-Background"];
  const tell = (key) => {
    const text = document.querySelector("#request-error p");
    // Un même message n'est pas répété (la présence bat toutes les 15 s).
    if (text && text.textContent !== (text.dataset[key] ?? "")) text.textContent = text.dataset[key] ?? "";
  };
  const losesText = () => {
    let others = false;
    try {
      // Les autres textes de cette demande-ci (`keyOf` de waqf-compose.js) ; ceux d'une autre page ne la retiennent pas.
      const mine = (key) => key.startsWith("waqf.others:") && key.endsWith(`:${window.location.pathname}`);
      others = Object.keys(window.sessionStorage).some(mine);
    } catch {
      // Stockage refusé : rien n'est gardé.
    }
    // Une recherche se retape : elle ne retient pas la page. Un brouillon déjà sur le serveur (`data-saved`) non plus.
    const typed = '#main textarea, #main input:not([type="search"], [role="combobox"])';
    const unsaved = (field) => (field.value !== field.defaultValue || field.matches("[data-garde]")) && field.value !== field.dataset.saved;
    return others || Array.from(document.querySelectorAll(typed)).some(unsaved);
  };
  const reading = (ctx) => (ctx.request?.method ?? "GET").toUpperCase() === "GET";
  const reasonOf = (ctx) => {
    const { status, headers } = ctx.response;
    if (headers?.get("X-Waqf-Refused") === "csrf") return "stale";
    const known = { 401: "session", 403: "denied", 404: "missing", 413: "tooLarge" }[status];
    return known ?? (reading(ctx) ? "read" : status >= 500 ? "failed" : "refused");
  };
  // Le texte reçu a-t-il sa place dans la page ? Pour `#main` ou une partie nommée, il faut la page qui la porte ; ailleurs, un
  // message ou un morceau.
  const fits = (ctx) => {
    const text = String(ctx.text ?? "");
    const part = /^#[\w-]+$/.test(ctx.select ?? "") ? ctx.select.slice(1) : ctx.target?.id === "main" && "main";
    if (part) return text.includes(`id="${part}"`);
    return text.trim() !== "" && !/<html/i.test(text);
  };
  const unfit = new WeakSet();
  document.addEventListener("htmx:before:request", (event) => {
    if (event.detail?.ctx && !alone(event.detail.ctx)) tell("none");
  });
  document.addEventListener("htmx:after:request", (event) => {
    const ctx = event.detail?.ctx;
    if (!ctx?.response || ctx.response.status < 400) return;
    const reason = reasonOf(ctx);
    const about = reason === "session" || reason === "stale";
    if (ctx.hx?.redirect) {
      if (!losesText()) return;
      ctx.hx.redirect = "";
    }
    if (!about && ctx.sourceElement?.matches?.(".reply-preview")) return;
    if (about || !fits(ctx)) {
      if (!ctx.sourceElement?.matches?.(".reply-preview")) unfit.add(ctx);
      if (about || !alone(ctx)) tell(reason);
    }
  });
  document.addEventListener("htmx:before:swap", (event) => {
    if (event.detail?.ctx && unfit.has(event.detail.ctx)) event.preventDefault();
  });
  // Texte tapé et pas enregistré (`data-garde`, comparé à `data-saved`) : quitter la page, même par un autre geste ou après un refus,
  // demande confirmation. Celui que cette requête vient d'enregistrer n'en demande plus, sauf ce qui a été tapé depuis.
  document.addEventListener("htmx:after:request", (event) => {
    const { sourceElement, response, request } = event.detail?.ctx ?? {};
    const kept = response?.status < 400 && sourceElement?.querySelector?.("textarea[data-garde]");
    if (kept) kept.dataset.saved = request?.body?.get?.(kept.name) ?? kept.dataset.saved;
  });
  window.addEventListener("beforeunload", (event) => {
    const guarded = Array.from(document.querySelectorAll("textarea[data-garde]"));
    if (guarded.some((field) => field.value !== field.dataset.saved)) event.preventDefault();
  });
  // Aucune réponse lisible : réseau coupé, serveur arrêté, délai dépassé (une requête remplacée n'arrive pas ici).
  document.addEventListener("htmx:error", (event) => {
    const ctx = event.detail?.ctx;
    if (ctx && typeof ctx.text !== "string" && !alone(ctx)) tell(reading(ctx) ? "read" : "network");
  });
  document.addEventListener("click", (event) => {
    if (event.target instanceof Element && event.target.closest("#request-error button")) tell("none");
  });
  // Ouverture d'une conversation : le fil défile jusqu'au dernier message (sans animation) et la ligne courante de la
  // liste est amenée dans la zone visible. Les polices et les images arrivent après DOMContentLoaded et allongent le
  // fil : il est ramené en bas une fois les polices prêtes et la page chargée, sauf si l'agent a déjà fait défiler.
  // C'est la conversation seule (`#fil`) qui défile ; l'en-tête et le champ restent en place (P1-T22b).
  document.addEventListener("DOMContentLoaded", () => {
    const thread = document.getElementById("fil");
    document.querySelector('.conversation[aria-current="true"]')?.scrollIntoView({ block: "nearest" });
    if (!thread) return;
    let moved = false;
    const bottom = () => {
      if (!moved) thread.scrollTop = thread.scrollHeight;
    };
    bottom();
    for (const name of ["wheel", "touchstart", "keydown", "pointerdown"]) thread.addEventListener(name, () => (moved = true), { once: true });
    document.fonts?.ready.then(bottom);
    window.addEventListener("load", bottom, { once: true });
  });
  // Email d'origine ou texte brut ouvert sous « ••• » (P1-T23e) : amené dans l'écran, sans bouger s'il y est déjà. Plus haut que
  // l'écran, il montre son début.
  document.addEventListener("toggle", (event) => {
    const fold = event.target;
    if (!(fold instanceof HTMLDetailsElement) || !fold.open || !fold.matches(".more, .more details")) return;
    (fold.querySelector(":scope > iframe") ?? fold).scrollIntoView({ block: "nearest" });
  }, true);
  // Échange précédent chargé au-dessus (P1-T23b) : le fil garde sa place, remonté d'une demi-hauteur pour montrer la fin de
  // ce qui arrive. Le focus va au titre de cet échange, car le bouton n'est plus là. Sur un petit écran, c'est la page qui
  // défile.
  const scroller = () => {
    const thread = document.getElementById("fil");
    return thread && getComputedStyle(thread).overflowY !== "visible" ? thread : document.scrollingElement;
  };
  document.addEventListener("htmx:before:swap", (event) => {
    const ctx = event.detail?.ctx;
    if (!ctx?.target?.matches?.(".avant-plus")) return;
    const box = scroller();
    ctx.fromEnd = box.scrollHeight - box.scrollTop;
  });
  document.addEventListener("htmx:after:swap", (event) => {
    const fromEnd = event.detail?.ctx?.fromEnd;
    if (fromEnd === undefined) return;
    const box = scroller();
    box.scrollTop = box.scrollHeight - fromEnd - box.clientHeight / 2;
    document.querySelector(".avant-demande h2")?.focus({ preventScroll: true });
  });
  // Listes « Assignée à » et « Priorité » : rien ne part au changement (WCAG 3.2.2, les flèches du clavier changent la
  // valeur). Le bouton « Enregistrer » n'apparaît que si la valeur diffère de celle d'origine, et se remasque si on y
  // revient. L'origine est l'option marquée par le serveur (`defaultSelected`), relue à chaque fois : un navigateur
  // peut remettre une valeur non enregistrée avant ce script (rechargement, retour arrière), et la page relue sans
  // rechargement (P1-T20c) déplace la marque.
  const syncSave = (form) => {
    const select = form.querySelector("select");
    const save = form.querySelector("button[data-save]");
    if (!select || !save) return;
    const original = Array.from(select.options).find((option) => option.defaultSelected)?.value ?? "";
    save.hidden = select.value === original;
  };
  const syncAll = () => document.querySelectorAll("form[data-save-when-changed]").forEach(syncSave);
  for (const name of ["change", "input"]) {
    document.addEventListener(name, (event) => {
      const form = event.target instanceof Element ? event.target.closest("form[data-save-when-changed]") : null;
      if (form) syncSave(form);
    });
  }
  document.addEventListener("DOMContentLoaded", syncAll);
  // Enregistrement sans rechargement (P1-T20c) : un changement accepté renvoie `HX-Location` ; htmx relit la page et la
  // fusionne dans `#main` (morph). L'extension ci-dessus (`htmx_before_morph_attr`) garde ce que l'agent ou les scripts
  // ont réglé ; les zones `hx-morph-skip` (remplies par script) ne sont pas touchées.

  // Après la fusion : boutons « Enregistrer » remis à jour, « Enregistré » (ou « Note ajoutée ») annoncé dans la zone
  // d'état du formulaire ; le champ de note est vidé et le fil ramené en bas. Le focus, s'il était sur un élément
  // masqué ou retiré (« Enregistrer », « Retirer » une étiquette, « Résoudre »), va à la liste du formulaire, sinon,
  // dans le panneau Détails, à la liste des étiquettes ou à son titre, et hors du panneau au premier geste de la demande.
  let accepted = null;
  // Un double clic n'écrit qu'une fois (audit du 22 déc. 2026) : `hx-sync="this:drop"` écarte un second envoi pendant le
  // premier ; ici, le second clic d'un double clic, et tout envoi tant que la page d'un envoi accepté n'est pas relue.
  const drop = (event) => {
    event.preventDefault();
    event.stopImmediatePropagation();
  };
  // Formulaires htmx ou envoyés par nos scripts (sans `method`) ; ni recherche et filtres (`get`), ni dialogues.
  const writes = (button) =>
    button.hasAttribute("hx-post") ||
    (button.type === "submit" && !!button.form && !["get", "dialog"].includes(button.form.getAttribute("method") ?? ""));
  // Le même bouton, avec le même libellé : la fusion peut le réemployer pour l'élément suivant (étiquettes, fichiers).
  let clicked = [];
  const dropSecondClick = (event) => {
    const button = event.target instanceof Element ? event.target.closest("button") : null;
    const again = event.detail > 1 && clicked[0] === button && clicked[1] === button?.textContent;
    clicked = [button, button?.textContent];
    if (again && button && writes(button)) drop(event);
  };
  document.addEventListener("click", dropSecondClick, true);
  document.addEventListener("submit", (event) => accepted?.form === event.target && drop(event), true);
  // Changement accepté mais page impossible à relire (réseau coupé, panne) : la page reste en place et le dit.
  const rereads = (ctx) => accepted?.reread && ctx?.target?.id === "main" && !ctx.live && !ctx.sourceElement?.closest?.("form");
  document.addEventListener("htmx:before:swap", (event) => {
    const ctx = event.detail?.ctx;
    if (rereads(ctx) && !((ctx.response?.status ?? 0) < 300 && String(ctx.text ?? "").includes('id="main"'))) event.preventDefault();
  });
  document.addEventListener("htmx:finally:request", (event) => {
    if (!rereads(event.detail?.ctx)) return;
    const zone = accepted.form.getAttribute("hx-target");
    const status = zone?.startsWith("#") ? document.querySelector(zone) : null;
    if (status && status.id !== "main") status.textContent = document.getElementById("volet")?.dataset.notReread ?? "";
    accepted = null;
  });
  // Autre page demandée (`HX-Redirect`, `HX-Refresh`) : le formulaire est levé au retour sur la page, ou après un délai si
  // l'agent refuse de la quitter.
  const LEAVING_MS = 10000;
  const HEAD_ACTIONS = ".conv-actions form:not(.hors-fait) > button, .conv-actions summary, #fiche > summary";
  window.addEventListener("pageshow", () => (accepted = null));
  document.addEventListener("htmx:after:request", (event) => {
    const ctx = event.detail?.ctx;
    const source = ctx?.sourceElement;
    if (!(source instanceof Element) || !ctx.response || ctx.response.status >= 300) return;
    const form = source.closest("form");
    const says = (name) => ctx.response.headers?.get(name);
    const reread = Boolean(says("HX-Location"));
    if (!form || !(reread || says("HX-Redirect") || says("HX-Refresh"))) return;
    const mine = { form, reread, inFiche: form.closest("#fiche") !== null, sent: ctx.request?.body?.get?.("body") };
    accepted = mine;
    if (!reread) window.setTimeout(() => accepted === mine && (accepted = null), LEAVING_MS);
  });
  document.addEventListener("htmx:after:swap", (event) => {
    // La relecture part de `body` (htmx.ajax) : c'est sa cible, `#main`, qui dit qu'il s'agit d'elle.
    const target = event.detail?.ctx?.target;
    if (!(target instanceof Element) || target.id !== "main" || !accepted || event.detail.ctx.live) return;
    const { form, inFiche, sent } = accepted;
    accepted = null;
    syncAll();
    const zone = form.getAttribute("hx-target");
    const status = zone ? document.querySelector(zone) : null;
    if (status instanceof HTMLElement && status.dataset.saved) {
      // Dans son propre élément : une réussite n'a pas la couleur d'un refus (P1-T22j).
      const saved = document.createElement("span");
      saved.className = "enregistre";
      saved.textContent = status.dataset.saved;
      status.replaceChildren(saved);
    }
    // Note ajoutée ou réponse envoyée (P1-T20) : le fil est ramené en bas, où elle paraît (avec « Annuler l'envoi »).
    if (form.isConnected && form.matches(".note-form, form.reply")) {
      const area = form.querySelector("textarea");
      if (area && form.matches(".note-form")) area.value = typeof sent === "string" && area.value.startsWith(sent) ? area.value.slice(sent.length).trimStart() : "";
      const thread = document.getElementById("fil");
      if (thread) thread.scrollTop = thread.scrollHeight;
    }
    // Focus au tour suivant, une fois la fusion finie.
    window.setTimeout(() => {
      const focused = document.activeElement;
      // Bandeau d'après un geste (P1-T22f) : Entrée mène à la demande suivante.
      const onward = document.getElementById("fait-suivante") ?? document.getElementById("fait-rester");
      if (onward && !inFiche) {
        onward.focus();
        return;
      }
      const lost = !(focused instanceof HTMLElement) || focused === document.body || !focused.isConnected || !focused.checkVisibility();
      // Réponse envoyée : le focus revient dans son champ, prêt pour la suite, sauf si l'agent est allé ailleurs.
      const reply = form.isConnected && form.matches("form.reply") ? form.querySelector("textarea") : null;
      if (reply && (lost || form.contains(focused))) {
        reply.focus();
        return;
      }
      if (!lost) return;
      const elsewhere = inFiche ? "#fiche[open] #triage-tag, #fiche > summary" : HEAD_ACTIONS;
      const next = (form.isConnected && form.querySelector("select")) || document.querySelector(elsewhere);
      if (next instanceof HTMLElement) next.focus();
    });
  });
  // Éléments à retirer à l'échéance (bouton « Annuler l'envoi » : fenêtre de 10 s, EMAIL §4). Le serveur refuse de toute
  // façon une annulation tardive ; ceci évite d'offrir un bouton qui ne marche plus. Délai borné à une minute.
  // Les secondes restantes s'écrivent dans `[data-countdown]` (masqué aux lecteurs d'écran, qui reçoivent une description
  // fixe) ; à l'échéance, `data-expired-text` est annoncé dans la zone `#cancel-expired` (role="status") déjà présente.
  // Un seul minuteur par élément, toujours borné par l'échéance.
  // Relancé après une relecture sans rechargement (P1-T20c) pour un élément que la fusion aurait remis : un seul
  // minuteur par élément (gardé hors du DOM, que la fusion réécrit).
  // Annulation demandée et pas encore répondue : l'échéance attend la réponse. Un refus reste lisible sous le champ ; une
  // annulation acceptée a retiré l'élément, et rien n'annonce plus que la réponse est partie.
  const timed = new WeakSet();
  const asking = new WeakSet();
  // Annulation demandée sans réponse lisible : nul ne sait si la réponse est partie, la page ne l'annonce pas.
  const unanswered = new WeakSet();
  const ASKING_MS = 250;
  document.addEventListener("htmx:before:request", (event) => {
    const form = event.detail?.ctx?.sourceElement;
    if (form instanceof Element && form.matches("[data-hide-after-ms]")) for (const set of [asking, unanswered]) set.add(form);
  });
  document.addEventListener("htmx:after:request", (event) => {
    if ((event.detail?.ctx?.response?.status ?? 500) < 500) unanswered.delete(event.detail.ctx.sourceElement);
  });
  document.addEventListener("htmx:finally:request", (event) => asking.delete(event.detail?.ctx?.sourceElement));
  const timeOut = () => {
    for (const element of document.querySelectorAll("[data-hide-after-ms]")) {
      if (timed.has(element)) continue;
      timed.add(element);
      const delay = Math.min(Math.max(Number(element.dataset.hideAfterMs) || 0, 0), 60000);
      const deadline = Date.now() + delay;
      const counter = element.querySelector("[data-countdown]");
      const tick = () => {
        const left = deadline - Date.now();
        if (!element.isConnected) return;
        if (left <= 0) {
          if (asking.has(element)) return void setTimeout(tick, ASKING_MS);
          const refusal = element.querySelector('[role="status"]')?.textContent.trim();
          const status = document.getElementById("reply-status");
          const announce = refusal && status?.checkVisibility() ? status : document.getElementById("cancel-expired");
          const text = refusal || (unanswered.has(element) ? "" : element.dataset.expiredText);
          if (announce && text) announce.textContent = text;
          const held = element.contains(document.activeElement);
          element.remove();
          if (held) document.querySelector(".composer:not([hidden]) textarea")?.focus();
          return;
        }
        if (counter) counter.textContent = String(Math.ceil(left / 1000));
        setTimeout(tick, Math.min(left, 1000));
      };
      tick();
    }
  };
  document.addEventListener("DOMContentLoaded", timeOut);
  document.addEventListener("htmx:after:swap", (event) => {
    if (event.detail?.ctx?.target?.id === "main") timeOut();
  });
  // Temps réel (P1-T8c) : sur un écran qui porte la file (`#volet`), le flux `/events` dit qu'une demande a changé ; la
  // file est relue sans recharger la page (fusion de `#volet`, au plus une fois par `LIVE_DELAY_MS`), seulement quand
  // l'onglet est visible (sinon, dès qu'il le redevient). Sur la page d'une demande, la file vient de l'adresse
  // que le serveur écrit dans `data-list` : la vue et les filtres montrés (la page de la demande n'est pas relue), puis la ligne de la demande ouverte est
  // remarquée. La relecture porte `X-Waqf-Background` : elle ne repousse pas la fin de session. Une réponse sans la file
  // (session finie, erreur) ne remplace rien ; le titre de l'onglet ne change pas. Elle part de `#volet`, dans sa propre
  // file de requêtes : elle ne retarde ni n'écarte la relecture d'un enregistrement (`#main`). Un délai au hasard étale
  // les relectures des onglets ouverts. Le flux rouvert (échéance du serveur, coupure) relit aussi la file ; un flux
  // refusé (serveur redémarré, 429) est rouvert après 2, 4, 8… s, puis toutes les 64 s : une longue panne n'éteint jamais le temps réel en silence.
  // La demande ouverte (P1-T8c2, `data-conversation`) est relue de même quand le flux la nomme (ou dit de
  // tout relire) : fusion de `#main` comme après un enregistrement. Un brouillon commencé garde la version sur laquelle
  // il a été écrit : l'envoi après un changement reste refusé comme périmé (AC-COLLAB-1). Une relecture partie avant
  // une autre fusion de `#main`, ou depuis une autre adresse, ne remplace rien (elle est refaite). Un nouveau message est
  // annoncé dans `#live-news`, et le fil suit s'il était en bas. De même, un choix du panneau pas encore enregistré garde
  // sa version (« Enregistrer » est refusé s'il écraserait un collègue), la version d'un brouillon est remise après toute
  // autre fusion tant qu'il n'est ni envoyé ni vidé, et les messages d'état affichés restent.
  const LIVE_DELAY_MS = 500;
  const LIVE_SPREAD_MS = 500;
  // Bandeau d'après un geste (P1-T22f) : dès qu'il n'est plus vrai, l'adresse l'oublie aussi. Sinon un même geste fait plus
  // tard par un collègue le remettrait à la place du champ, pendant que l'agent écrit.
  const forgetDone = () => {
    const url = new URL(location.href);
    if (!url.searchParams.has("fait") || document.getElementById("fait")) return;
    for (const name of ["fait", "vers", "suite"]) url.searchParams.delete(name);
    history.replaceState(history.state, "", url);
  };
  document.addEventListener("DOMContentLoaded", forgetDone);
  // Fiche modifiée ou fusionnée (P1-T22r) : dit une fois ; la page rechargée ne le répète pas.
  document.addEventListener("DOMContentLoaded", () => {
    const url = new URL(location.href);
    if (!url.searchParams.has("fiche")) return;
    url.searchParams.delete("fiche");
    history.replaceState(history.state, "", url);
  });
  const LIVE_BACKOFF_MAX = 6;
  // Durée sans flux ouvert (refus du serveur ou réseau coupé) après laquelle la page dit qu'elle n'est plus à jour : une
  // fois par panne, et jamais à la place d'un autre message (nouvel essai toutes les `LIVE_TOLD_AGAIN_MS`).
  const LIVE_TOLD_MS = 30000;
  const LIVE_TOLD_AGAIN_MS = 1000;
  // Minuterie en retard de plus que cela : l'ordinateur était en veille, le flux a droit à un nouveau délai.
  const LIVE_SLEPT_MS = 5000;
  const LIVE_BOTTOM_PX = 80;
  let liveTimer = 0;
  let liveLate = false;
  let liveRequest = false;
  let mainSwaps = 0;
  let draftBase = null;
  // Versions autour des derniers gestes acceptés, dites par le serveur (`X-Waqf-Version`) : trouvée, puis laissée. Un geste
  // qui trouve la version laissée par le précédent prolonge la suite : tout ce qu'elle couvre vient de cet onglet.
  let around = [NaN, NaN];
  const LIVE_KEPT_ZONES = ["reply-status", "triage-status", "note-status", "reply-insert-note", "delivery-news", "cancel-expired"];
  const replyField = () => document.querySelector("form.reply textarea");
  const replyVersion = (root) => root?.querySelector('form.reply input[name="version"]');
  // Un choix du panneau différent de celui que la page a rendu : pas encore enregistré.
  const unsaved = (form) => {
    const select = form.querySelector("select");
    const original = select ? Array.from(select.options).find((option) => option.defaultSelected)?.value ?? "" : "";
    return !!select && select.value !== original;
  };
  const openRequest = () => document.querySelector("section[data-conversation]");
  const readRequest = () => {
    liveRequest = false;
    const live = { swaps: mainSwaps, path: `${location.pathname}${location.search}` };
    const options = { source: "section[data-conversation]", target: "#main", select: "#main", live };
    const headers = { "X-Waqf-Background": "1" };
    htmx.ajax("GET", live.path, { ...options, swap: "outerMorph ignoreTitle:true", headers }).catch(() => {});
  };
  const liveRead = () => {
    liveTimer = 0;
    if (!document.getElementById("volet")) return; // page cachée après une déconnexion
    if (document.visibilityState !== "visible") {
      liveLate = true;
      return;
    }
    const onRequest = location.pathname.startsWith("/c/");
    const path = onRequest ? document.getElementById("volet")?.dataset.list : `${location.pathname}${location.search}`;
    const swap = "outerMorph ignoreTitle:true";
    const headers = { "X-Waqf-Background": "1" };
    htmx.ajax("GET", path, { source: "#volet", target: "#volet", select: "#volet", swap, headers }).catch(() => {});
    if (liveRequest && openRequest()) readRequest();
  };
  const liveSoon = () => {
    if (!liveTimer) liveTimer = window.setTimeout(liveRead, LIVE_DELAY_MS + Math.random() * LIVE_SPREAD_MS);
  };
  // Réponse envoyée (acceptée), ou champ vidé : le brouillon n'a plus de version à garder.
  document.addEventListener("htmx:after:request", (event) => {
    const ctx = event.detail?.ctx;
    const form = ctx?.sourceElement instanceof Element ? ctx.sourceElement.closest("form") : null;
    if (!form || (ctx.response?.status ?? 500) >= 300) return;
    // Sans l'en-tête (battement de présence, autre formulaire) : rien n'est dit de la version.
    const versions = ctx.response.headers?.get("X-Waqf-Version");
    if (versions) {
      const [found, left] = versions.split(" ").map(Number);
      around = [found === around[1] ? around[0] : found, left];
    }
    if (form.matches("form.reply")) draftBase = null;
  });
  document.addEventListener("input", (event) => {
    if (event.target === replyField() && !replyField()?.value.trim()) draftBase = null;
  });
  // Un changement : la file est relue, et la demande ouverte si c'est elle (ou si tout est à relire : `event` absent).
  const liveChanged = (event) => {
    const here = openRequest();
    if (here && (event?.type !== "conv" || event.data === here.dataset.conversation)) liveRequest = true;
    liveSoon();
  };
  // Relecture après un geste de l'agent : le brouillon ne prend la version relue que si ses gestes couvrent tout, de la
  // sienne à celle-là. Sinon, un collègue a changé la demande entre-temps : le brouillon garde sa version, son envoi sera
  // refusé comme périmé (audit du 22 déc. 2026, E17).
  document.addEventListener("htmx:before:swap", (event) => {
    const ctx = event.detail?.ctx;
    if (!ctx || ctx.live || ctx.target?.id !== "main") return;
    // Comptée dès son début : la fusion n'est pas instantanée, et une relecture de fond arrivée avant sa fin remettrait
    // la zone d'état encore vide à la place de « Enregistré ».
    if (!event.defaultPrevented) mainSwaps += 1;
    const [first, last] = around;
    const next = replyVersion(event.detail.tasks?.find((task) => task.type === "main")?.fragment);
    const kept = replyVersion(document);
    if (!replyField()?.value.trim() || !kept || !next) return;
    const [from, to] = [Number(kept.value), Number(next.value)];
    const own = first <= from && from <= to && to <= last;
    draftBase = own || next.value === kept.value ? null : kept.value;
  });
  document.addEventListener("htmx:before:swap", (event) => {
    const ctx = event.detail?.ctx;
    if (!ctx?.live || ctx.target?.id !== "main") return;
    const status = ctx.response?.status ?? 0;
    const fine = status >= 200 && status < 300 && !ctx.response?.raw?.redirected;
    const same = ctx.live.swaps === mainSwaps && ctx.live.path === `${location.pathname}${location.search}`;
    if (!fine || !same || !String(ctx.text ?? "").includes('id="main"')) {
      event.preventDefault();
      if (fine && !same && openRequest()) liveChanged(null);
      return;
    }
    const fresh = event.detail.tasks?.find((task) => task.type === "main")?.fragment;
    const kept = replyVersion(document);
    const next = replyVersion(fresh);
    if (replyField()?.value.trim() && kept && next) {
      next.setAttribute("value", kept.value);
      draftBase = kept.value;
    }
    for (const form of document.querySelectorAll("#main form[data-save-when-changed][hx-post]")) {
      const now = form.querySelector('input[name="version"]');
      const later = fresh?.querySelector(`form[hx-post="${CSS.escape(form.getAttribute("hx-post") ?? "")}"] input[name="version"]`);
      if (unsaved(form) && now && later) later.setAttribute("value", now.value);
    }
    // Une confirmation en attente (résoudre sans réponse, envoi à côté d'un collègue) reste telle quelle, focus compris ;
    // faite sur une version dépassée, elle part : ce qu'elle dit n'est peut-être plus vrai.
    const version = (root) => root?.querySelector('.conv-actions input[name="version"]')?.value;
    const held = document.activeElement?.closest("#fait, #triage-status, form.reply") ?? null;
    ctx.live.focus = held !== null;
    // Les zones d'état gardent ce qu'elles disent, sans copie remise après coup : la fusion n'est pas instantanée, et un
    // message écrit pendant ce temps (« La réponse n'est pas partie ») serait remplacé par le précédent.
    for (const id of LIVE_KEPT_ZONES) {
      const asks = document.getElementById(id)?.querySelector("form");
      if (asks && id === "triage-status" && version(document) !== version(fresh)) continue;
      const skip = asks ? "hx-morph-skip" : "hx-morph-skip-children";
      for (const root of [document, fresh]) root?.querySelector(`#${id}`)?.setAttribute(skip, "");
    }
    ctx.live.waiting = Array.from(document.querySelectorAll("[data-in-queue]"), (badge) => badge.id);
    ctx.live.aside = document.querySelector("form.reply")?.hidden;
    const thread = document.getElementById("fil");
    ctx.live.count = document.querySelectorAll("#main article.message-inbound").length;
    ctx.live.bottom = !!thread && thread.scrollHeight - thread.scrollTop - thread.clientHeight < LIVE_BOTTOM_PX;
  });
  document.addEventListener("htmx:after:swap", (event) => {
    const ctx = event.detail?.ctx;
    if (ctx?.target?.id !== "main") return;
    forgetDone();
    if (ctx.live) dropQueued();
    if (!ctx.live) {
      // Brouillon écrit sur une version plus ancienne : la fusion d'un autre geste ne la remplace pas.
      const version = replyVersion(document);
      if (draftBase !== null && version && replyField()?.value.trim()) version.setAttribute("value", draftBase);
      return;
    }
    for (const id of LIVE_KEPT_ZONES) {
      for (const skip of ["hx-morph-skip", "hx-morph-skip-children"]) document.getElementById(id)?.removeAttribute(skip);
    }
    sayWhy(ctx.live.waiting ?? []);
    syncAll();
    // Le bandeau, la confirmation ou le champ qui avait le focus n'est plus là : il va aux gestes de l'en-tête, qui disent
    // l'état.
    const focused = document.activeElement;
    if (ctx.live.focus && (!focused?.closest("#main") || focused.closest("form.reply[hidden]"))) document.querySelector(HEAD_ACTIONS)?.focus();
    const news = document.getElementById("live-news");
    // Classée en spam par un collègue : le champ mis de côté est dit aussi au lecteur d'écran.
    if (news && ctx.live.aside === false && document.querySelector("form.reply")?.hidden) {
      news.textContent = document.getElementById("reply-closed")?.textContent ?? "";
    }
    if (document.querySelectorAll("#main article.message-inbound").length <= ctx.live.count) return;
    if (news?.dataset.new) news.textContent = news.dataset.new;
    const thread = document.getElementById("fil");
    if (thread && ctx.live.bottom) thread.scrollTop = thread.scrollHeight;
  });
  document.addEventListener("htmx:before:swap", (event) => {
    const ctx = event.detail?.ctx;
    if (ctx?.target?.id !== "volet") return;
    const status = ctx.response?.status ?? 0;
    const fine = status >= 200 && status < 300 && !ctx.response?.raw?.redirected;
    if (!fine || !String(ctx.text ?? "").includes('id="volet"')) event.preventDefault();
  });
  document.addEventListener("htmx:after:swap", (event) => {
    if (event.detail?.ctx?.target?.id !== "volet" || !location.pathname.startsWith("/c/")) return;
    for (const link of document.querySelectorAll("#volet .conversation a.conv-name")) {
      const here = new URL(link.href, location.href).pathname === location.pathname;
      link.closest(".conversation")?.toggleAttribute("aria-current", false);
      if (here) link.closest(".conversation")?.setAttribute("aria-current", "true");
    }
  });
  document.addEventListener("DOMContentLoaded", () => {
    if (!document.getElementById("volet") || typeof EventSource !== "function") return;
    let opened = false;
    let retries = 0;
    let waiting = 0;
    const said = document.querySelector("#request-error p");
    let lost = 0;
    let due = 0;
    let source = null;
    const sayIn = (ms) => {
      due = Date.now() + ms;
      lost = window.setTimeout(say, ms);
    };
    const say = async () => {
      if (Date.now() - due > LIVE_SLEPT_MS) return sayIn(LIVE_TOLD_MS);
      if (said?.textContent) return sayIn(LIVE_TOLD_AGAIN_MS);
      // `EventSource` ne dit pas pourquoi il est refusé : session finie, il ne reprendra pas seul.
      const outage = lost;
      const ended = await fetch("/events", { method: "HEAD" }).then((r) => r.status === 401, () => false);
      if (lost === outage && !said?.textContent) tell(ended ? "session" : "live");
    };
    const listen = () => {
      waiting = 0;
      if (!lost) sayIn(LIVE_TOLD_MS);
      source = new EventSource("/events");
      source.addEventListener("open", () => {
        if (opened) liveChanged(null);
        opened = true;
        retries = 0;
        window.clearTimeout(lost);
        lost = 0;
        if (said && said.textContent === said.dataset.live) tell("none");
      });
      source.addEventListener("conv", liveChanged);
      source.addEventListener("resync", () => liveChanged(null));
      source.addEventListener("error", () => {
        if (!lost) sayIn(LIVE_TOLD_MS);
        // Coupure simple : le navigateur rouvre seul. Refus (statut autre que 200) : le flux est fermé, on le rouvre.
        if (source.readyState !== EventSource.CLOSED) return;
        retries = Math.min(retries + 1, LIVE_BACKOFF_MAX);
        waiting = window.setTimeout(listen, 1000 * 2 ** retries);
      });
    };
    listen();
    // Page cachée après une déconnexion (`waqf-compose.js`) : plus rien n'est écouté.
    document.addEventListener("waqf:covered", () => {
      source?.close();
      window.clearTimeout(waiting);
      window.clearTimeout(lost);
      waiting = 0;
    });
    document.addEventListener("visibilitychange", () => {
      if (document.visibilityState !== "visible") return;
      // De retour devant un flux refusé : nouvel essai tout de suite.
      if (waiting) {
        window.clearTimeout(waiting);
        listen();
      }
      if (!liveLate) return;
      liveLate = false;
      liveSoon();
    });
  });
})();
