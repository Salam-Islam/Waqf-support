// Boutons de mise en forme de la réponse (P1-T19c) et de la note interne (P1-T31). Ils écrivent dans le texte la syntaxe lue par
// `domain::richtext` : `**gras**`, `- liste`, `[libellé](https://adresse)`. La réponse envoyée reste du texte ; sans
// script, les boutons restent cachés et la syntaxe se tape à la main. Le dialogue « Aperçu de l'email » est ouvert ici.
"use strict";
(() => {
  const field = () => document.getElementById("reply-body");
  // Remplace [start, end[ par `text`, puis sélectionne [from, to[. `insertText` garde l'annulation (Ctrl Z).
  // Un texte qui dépasserait la limite du champ n'est pas écrit (le navigateur en couperait la fin), et la page le dit.
  const put = (area, start, end, text, from, to) => {
    const status = document.getElementById(area.id === "note-body" ? "note-status" : "reply-status");
    const full = area.form?.querySelector(".reply-tools")?.dataset.full ?? "";
    if (status && status.textContent === full) status.textContent = "";
    if (area.maxLength >= 0 && text.length > end - start && area.value.length - (end - start) + text.length > area.maxLength) {
      if (status) status.textContent = full;
      return area.focus();
    }
    area.focus();
    area.setSelectionRange(start, end);
    if (!document.execCommand("insertText", false, text)) {
      area.setRangeText(text, start, end, "end");
      area.dispatchEvent(new Event("input", { bubbles: true }));
    }
    area.setSelectionRange(from, to);
  };
  // Au téléphone, la page défile en entier : ce bouton reste en bas de l'écran tant que le champ n'y est pas (P1-T29).
  document.addEventListener("DOMContentLoaded", () => {
    const go = document.getElementById("aller-repondre");
    const area = document.querySelector(".saisie");
    if (!go || !area) return;
    new IntersectionObserver(([seen]) => (go.hidden = seen.isIntersecting), { rootMargin: "0px 0px -64px" }).observe(area);
    go.addEventListener("click", () => {
      document.getElementById("onglet-reponse")?.click();
      field()?.focus({ preventScroll: true });
      area.scrollIntoView({ block: "end" });
    });
  });
  const actions = {
    // Chaque ligne choisie est encadrée d'étoiles (le gras ne passe pas d'une ligne à l'autre), après sa marque de
    // liste ; une ligne déjà en gras, ou un texte choisi entre ses étoiles, les perd.
    bold(area) {
      const { value, selectionStart: start, selectionEnd: end } = area;
      if (start === end) return put(area, start, end, "****", start + 2, start + 2);
      const chosen = value.slice(start, end);
      if (!/[*\n]/.test(chosen) && value.slice(start - 2, start) === "**" && value.slice(end, end + 2) === "**") {
        return put(area, start - 2, end + 2, chosen, start - 2, end - 2);
      }
      const wrap = (all, before, body, after) => {
        if (!body) return all;
        const inner = /^\*\*([^*]+)\*\*$/.exec(body);
        return before + (inner ? inner[1] : `**${body}**`) + after;
      };
      const line = /^(\s*(?:[-*•] |\d+[.)] )?)(.*?)(\s*)$/;
      const text = chosen.split("\n").map((part) => part.replace(line, wrap)).join("\n");
      return put(area, start, end, text, start, start + text.length);
    },
    // Les lignes touchées par la sélection reçoivent un tiret ; si toutes en ont déjà un, il est retiré.
    list(area) {
      const { value, selectionStart, selectionEnd } = area;
      const start = value.lastIndexOf("\n", selectionStart - 1) + 1;
      const next = value.indexOf("\n", selectionEnd);
      const end = next === -1 ? value.length : next;
      const lines = value.slice(start, end).split("\n");
      const filled = lines.filter((line) => line.trim());
      const all = filled.length > 0 && filled.every((line) => line.startsWith("- "));
      const mark = (line) => {
        if (all) return line.startsWith("- ") ? line.slice(2) : line;
        return line.startsWith("- ") || (filled.length > 0 && !line.trim()) ? line : `- ${line}`;
      };
      const text = lines.map(mark).join("\n");
      return put(area, start, end, text, start + text.length, start + text.length);
    },
    // Le texte choisi devient le libellé (sans ses blancs de bord) ; le curseur va là où il reste à écrire : le
    // libellé, sinon l'adresse. Une sélection sur plusieurs lignes ou avec un crochet ne peut pas être un libellé.
    link(area) {
      const raw = area.value.slice(area.selectionStart, area.selectionEnd);
      const chosen = /[\n[\]]/.test(raw) ? "" : raw.trim();
      const start = chosen ? area.selectionStart + raw.indexOf(chosen) : area.selectionEnd;
      const end = start + chosen.length;
      if (/^https?:\/\/\S+$/.test(chosen)) return put(area, start, end, `[](${chosen})`, start + 1, start + 1);
      const text = `[${chosen}](https://)`;
      if (!chosen) return put(area, start, end, text, start + 1, start + 1);
      const address = start + chosen.length + 3;
      return put(area, start, end, text, address, address + "https://".length);
    },
  };
  document.addEventListener("click", (event) => {
    const button = event.target instanceof Element ? event.target.closest(".reply-tools [data-format]") : null;
    const area = button?.closest("form")?.querySelector("textarea");
    if (area && Object.hasOwn(actions, button.dataset.format)) actions[button.dataset.format](area);
  });
  // Ctrl Entrée (Cmd Entrée sur Mac) dans le champ : même chemin qu'un clic sur « Envoyer » ou « Ajouter la note » (annulation,
  // fichier en route, collègue qui écrit). Une touche tenue n'envoie qu'une fois (P1-T26).
  document.addEventListener("keydown", (event) => {
    const area = event.target;
    if (event.key !== "Enter" || !(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.isComposing) return;
    if (event.defaultPrevented || !(area instanceof HTMLTextAreaElement) || !area.matches("#reply-body, #note-body")) return;
    event.preventDefault();
    if (!event.repeat) area.form?.requestSubmit();
  });
  // Ctrl B (Cmd B sur Mac) dans le champ : gras. La touche est lue aussi par sa position (clavier arabe).
  document.addEventListener("keydown", (event) => {
    const key = (event.key || "").toLowerCase();
    const isB = key === "b" || (!/^[a-z]$/.test(key) && event.code === "KeyB");
    if (!isB || !(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.isComposing) return;
    if (!(event.target instanceof HTMLTextAreaElement) || !event.target.matches("#reply-body, #note-body")) return;
    event.preventDefault();
    actions.bold(event.target);
  });
  // « Aperçu de l'email » (P1-T19c2) : htmx place l'iframe de l'aperçu dans le dialogue, qui s'ouvre alors. Un refus
  // (texte vide) va dans le message d'état du formulaire et n'ouvre rien. À la fermeture, l'aperçu est retiré : le
  // dialogue ne montre jamais celui d'un texte plus ancien.
  // Toute autre réponse (page périmée, session finie, panne) ne laisse rien dans le dialogue et le dit.
  document.addEventListener("htmx:after:swap", (event) => {
    const button = event.detail?.ctx?.sourceElement;
    const dialog = document.getElementById("email-preview");
    const body = document.getElementById("email-preview-body");
    const status = document.getElementById("reply-status");
    if (!(button instanceof Element) || !button.matches(".reply-preview")) return;
    if (!(dialog instanceof HTMLDialogElement) || !body || !status) return;
    if (body.querySelector(":scope > iframe:only-child")) {
      status.textContent = "";
      if (!dialog.open) dialog.showModal();
    } else {
      body.replaceChildren();
      if (!event.detail.ctx.hx?.retarget) status.textContent = button.dataset.failed ?? "";
    }
  });
  // Brouillon de l'onglet (P1-T11d, P1-T20) : le texte du champ est gardé dans le `sessionStorage` de l'onglet, par
  // agent et par demande, à chaque saisie. Il survit donc à toute action qui recharge la page (priorité, assignation,
  // langue, « Recharger en gardant ma réponse », F5) et il revient dans le champ au chargement. Il est effacé quand
  // l'envoi est accepté ; le texte envoyé est alors rattaché à son bouton « Annuler l'envoi » (par l'identifiant du
  // message) tant que ce bouton est sur la page, pour qu'une annulation remette ce texte-là dans le champ. Les clés d'un
  // autre agent sont effacées au chargement de tout écran qui porte la liste. Si le stockage est refusé, rien n'est gardé (comportement d'avant).
  const signedIn = () => document.querySelector(".rail")?.dataset.agent ?? "";
  const owner = () => field()?.form?.dataset.owner ?? signedIn();
  const keyOf = (kind, extra = "") => `waqf.${kind}:${owner()}:${location.pathname}${extra}`;
  // Vrai après « Se déconnecter », ici ou dans un autre onglet : plus rien ne s'écrit.
  let closed = false;
  const store = {
    get: (key) => {
      try {
        return window.sessionStorage.getItem(key);
      } catch {
        return null;
      }
    },
    set: (key, value) => {
      if (closed) return false;
      try {
        if (value) window.sessionStorage.setItem(key, value);
        else window.sessionStorage.removeItem(key);
        return true;
      } catch {
        return false;
      }
    },
    keys: () => {
      try {
        return Object.keys(window.sessionStorage).filter((key) => key.startsWith("waqf."));
      } catch {
        return [];
      }
    },
  };
  // Poste partagé (audit du 22 déc. 2026) : « Se déconnecter » efface les textes de cet onglet ; une session qui expire
  // les garde, pour la reconnexion du même agent. Les autres onglets cachent alors toute la page, sans rien en laisser
  // de lisible, et gardent leurs textes pour lui seul : la page d'un autre compte, où qu'elle s'ouvre, les efface.
  const tabs = typeof BroadcastChannel === "function" ? new BroadcastChannel("waqf") : null;
  const forget = (agent) => {
    for (const key of store.keys()) if (!agent || !key.includes(`:${agent}:`)) window.sessionStorage.removeItem(key);
  };
  const cover = () => {
    const out = document.getElementById("signed-out");
    // Connexion et invitation : pages publiques, rien à cacher.
    if (!(out instanceof HTMLTemplateElement) || /^\/(login|invitation)(\/|$)/.test(location.pathname)) return;
    store.set(keyOf("note"), document.getElementById("note-body")?.value ?? "");
    closed = true;
    stop?.abort("cancelled");
    document.dispatchEvent(new Event("waqf:covered"));
    // Les raccourcis de la page n'ont plus rien à montrer.
    window.addEventListener("keydown", (event) => event.stopImmediatePropagation(), true);
    document.title = out.dataset.title ?? "";
    const main = document.createElement("main");
    const heading = Object.assign(document.createElement("h1"), { textContent: out.dataset.said ?? "" });
    main.append(heading, out.content.cloneNode(true));
    document.body.replaceChildren(main);
    const link = main.querySelector("a");
    // La même page : sans session, le serveur mène à la connexion, qui y ramène.
    link?.setAttribute("href", `${location.pathname}${location.search}`);
    link?.focus();
  };
  tabs?.addEventListener("message", (event) => {
    const agent = event.data?.agent;
    if (event.data === "logout" || (agent && signedIn() && signedIn() !== agent)) cover();
    if (agent) forget(agent);
  });
  // Page quittée ou rechargée : la note en cours est gardée et reprise, comme la réponse, sauf si elle vient d'être ajoutée.
  let noted = "";
  window.addEventListener("pagehide", () => {
    const note = document.getElementById("note-body")?.value;
    if (note && note !== noted) store.set(keyOf("note"), note);
  });
  document.addEventListener("htmx:after:request", (event) => {
    const ctx = event.detail?.ctx;
    const form = ctx?.sourceElement instanceof Element ? ctx.sourceElement.closest('form[hx-post="/logout"]') : null;
    if (!form || !ctx.response || ctx.response.status >= 300) return;
    forget();
    closed = true;
    document.documentElement.dataset.closed = ""; // `waqf-palette.js` n'écrit plus non plus
    tabs?.postMessage("logout");
  });
  // Ce que l'onglet sait du brouillon du serveur (audit du 22 déc. 2026) : `at`, l'instant du dernier enregistrement
  // connu ; `version`, celle de la demande quand le texte a été écrit ; `sents`, les textes partis depuis la dernière
  // réponse du serveur, et `saved` si le dernier a été accepté. Gardé avec le texte de l'onglet : un vieil onglet se sait
  // dépassé, un brouillon repris sait que la demande a changé.
  let base = {};
  const setBase = (change) => {
    base = { ...base, ...change };
    store.set(keyOf("base"), JSON.stringify(base));
  };
  const formVersion = () => field()?.form?.querySelector('input[name="version"]')?.value ?? "";
  const same = (one, two) => (one ?? "").trim() === (two ?? "").trim();
  // Un texte parti sans réponse lue (page rechargée, réseau coupé) a pu être enregistré : le reconnaître évite de le dire
  // « écrit ailleurs ». Dès que `at` avance, les textes d'avant ne comptent plus : le serveur les refuserait. Au-delà de
  // `SENT_MAX`, on garde le premier, le plus sûr d'être arrivé, et les derniers.
  const SENT_MAX = 5;
  const ours = (text) => (base.sents ?? []).some((sent) => same(sent, text));
  const noteSent = (text) => {
    const list = [...(base.saved ? [] : (base.sents ?? [])).filter((sent) => sent !== text), text];
    setBase({ sents: list.length > SENT_MAX ? [list[0], ...list.slice(1 - SENT_MAX)] : list, saved: false });
  };
  // Les autres textes de l'agent, que le bouton met dans le champ tour à tour : celui du serveur (avec `at`) et ceux de
  // cet onglet, qui n'existent nulle part ailleurs. Ces derniers sont gardés avec le brouillon, jusqu'à l'envoi, dans la
  // limite de `OTHERS_MAX` (les plus anciens partent) ; celui du serveur reste toujours.
  const OTHERS_MAX = 5;
  let others = [];
  const setOthers = (list) => {
    const unique = list.filter((item, i) => item.text.trim() && list.findIndex((o) => same(o.text, item.text)) === i);
    let extra = unique.filter((item) => item.at === undefined).length - OTHERS_MAX;
    others = unique.filter((item) => item.at !== undefined || extra-- <= 0);
    const local = others.filter((item) => item.at === undefined).map((item) => item.text);
    store.set(keyOf("others"), local.length > 0 ? JSON.stringify(local) : "");
  };
  // Un message pour la réponse pendant qu'on écrit une note : l'onglet « Répondre » porte une marque, et le message est
  // annoncé (sa propre zone est cachée).
  const signal = () => {
    const status = document.getElementById("reply-status");
    if (!status?.textContent.trim() || !status.closest("[hidden]")) return;
    document.getElementById("onglet-reponse")?.setAttribute("data-attention", "");
    const news = document.getElementById("delivery-news");
    if (news) news.textContent = status.textContent;
  };
  // Message d'état du champ, suivi du bouton « Afficher l'autre texte » s'il y en a un.
  const tell = (text) => {
    const status = document.getElementById("reply-status");
    if (!status) return;
    status.textContent = text ?? "";
    signal();
    if (others.length === 0) return;
    const button = document.createElement("button");
    Object.assign(button, { type: "button", className: "button-link", textContent: field()?.form?.dataset.draftSwap ?? "" });
    button.dataset.swapDraft = "";
    status.append(" ", button);
  };
  document.addEventListener("click", (event) => {
    const button = event.target instanceof Element ? event.target.closest("#reply-status [data-swap-draft]") : null;
    const area = field();
    if (!button || !area || others.length === 0) return;
    const [{ text, at }, ...rest] = others;
    // L'agent a vu les deux textes : celui qu'il laisse dans le champ s'enregistre désormais.
    if (at !== undefined) setBase({ at });
    setOthers([...rest, { text: area.value }]);
    area.value = text;
    refused = null;
    conflict = false;
    const waited = held !== null;
    area.dispatchEvent(new Event("input", { bubbles: true }));
    const resumed = waited ? document.getElementById("reply-attach")?.dataset.resumed : "";
    tell(`${area.form?.dataset.draftSwapped ?? ""} ${resumed ?? ""}`.trim());
    (document.querySelector("#reply-status [data-swap-draft]") ?? area).focus();
  });
  document.addEventListener("input", (event) => {
    if (event.target !== field()) return;
    store.set(keyOf("draft"), event.target.value);
    setBase({ version: formVersion() });
  });
  // Collision à l'envoi : le texte est déjà gardé ; s'il ne peut pas l'être, la page n'est pas rechargée.
  document.addEventListener("click", (event) => {
    const button = event.target instanceof Element ? event.target.closest("#reply-status [data-keep-draft]") : null;
    const area = field();
    if (!button || !area) return;
    if (store.set(keyOf("draft"), area.value) && store.set(keyOf("stale"), "1")) location.reload();
  });
  // Actions de macro sous le champ (audit du 22 déc. 2026, E9) : gardées avec le texte, sous la forme que
  // `waqf-palette.js` sait remettre (`queue`), et rattachées comme lui au bouton « Annuler l'envoi ».
  const keepActions = (list) => {
    const chips = Array.from(list.querySelectorAll("input"), (input) => ({
      name: input.name,
      value: input.value,
      label: input.closest("li")?.querySelector("bdi")?.textContent ?? "",
    }));
    store.set(keyOf("actions"), chips.length > 0 ? JSON.stringify(chips) : "");
  };
  const showActions = (json) => {
    if (!json) return;
    try {
      document.getElementById("reply-actions")?.dispatchEvent(new CustomEvent("restore", { detail: JSON.parse(json) }));
    } catch {
      // Valeur illisible : rien à remettre.
    }
  };
  // Réponse du serveur : `HX-Location` (page relue sans rechargement, P1-T20) veut dire « accepté » (réponse mise en
  // file, ou envoi annulé). Le texte gardé pour l'annulation est celui de la requête, pas celui du champ.
  const accepted = (ctx) => Boolean(ctx?.response && ctx.response.status < 300 && ctx.response.headers?.get("HX-Location"));
  // Relecture attendue après un envoi ou une annulation acceptés : seule celle-là refait le travail du chargement.
  let refreshing = "";
  document.addEventListener("htmx:after:request", (event) => {
    const ctx = event.detail?.ctx;
    const source = ctx?.sourceElement;
    if (!(source instanceof Element) || !accepted(ctx)) return;
    if (source.closest(".note-form")) noted = ctx.request?.body?.get?.("body") ?? "";
    const area = field();
    const cancel = source.closest("form[data-hide-after-ms]");
    if (source.closest("form.reply") && area) {
      const body = ctx.request?.body;
      const sent = typeof body?.get === "function" ? body.get("body") : null;
      store.set(keyOf("sent"), typeof sent === "string" ? sent : area.value);
      // Écrit à la suite pendant l'envoi (Ctrl Entrée laisse le curseur dans le champ) : gardé, c'est le texte suivant.
      const next = typeof sent === "string" && area.value.startsWith(sent) ? area.value.slice(sent.length).trimStart() : "";
      store.set(keyOf("draft"), next);
      base = {};
      store.set(keyOf("base"), "");
      setOthers([]);
      tellFiles([]);
      area.value = next;
      refreshing = "sent";
      // Les actions de macro sont parties avec la réponse : la file sous le champ est vidée.
      store.set(keyOf("sent-actions"), store.get(keyOf("actions")) ?? "");
      const actions = document.getElementById("reply-actions");
      actions?.querySelector("ul")?.replaceChildren();
      if (actions) actions.hidden = true;
    } else if (cancel) {
      const id = cancel.querySelector('input[name="message"]')?.value ?? "";
      const sent = store.get(keyOf("sent", `:${id}`)) ?? "";
      const draft = store.get(keyOf("draft")) ?? "";
      store.set(keyOf("draft"), draft && sent ? `${sent}\n\n${draft}` : sent || draft);
      store.set(keyOf("sent", `:${id}`), "");
      if (sent) store.set(keyOf("focus"), "1");
      // Le texte annulé, suivi du brouillon en cours, revient tout de suite (une frappe pendant la relecture le suit).
      if (sent && area) area.value = store.get(keyOf("draft")) ?? "";
      showActions(store.get(keyOf("sent-actions", `:${id}`)));
      store.set(keyOf("sent-actions", `:${id}`), "");
      refreshing = "cancelled";
    }
  });
  // Envoi refusé (409) : la liste des fichiers joints se relit, l'agent voit ce qui partirait (P1-T7d2).
  document.addEventListener("htmx:after:request", (event) => {
    const ctx = event.detail?.ctx;
    const source = ctx?.sourceElement;
    if (!(source instanceof Element) || !source.closest("form.reply") || ctx?.response?.status !== 409) return;
    const list = document.getElementById("reply-files");
    if (list) htmx.trigger(list, "filesChanged");
  });
  // Au chargement : le dernier texte envoyé est rattaché au dernier bouton « Annuler l'envoi » ; un texte rattaché à un
  // bouton disparu est oublié. Le brouillon revient dans le champ s'il est vide. Ici, le focus ne va dans le champ qu'après
  // une collision (avec le message « Relisez… ») ou une annulation (après un envoi : waqf-htmx.js).
  const restoreDraft = () => {
    const area = field();
    if (!area) return;
    const cancels = Array.from(document.querySelectorAll('form[data-hide-after-ms] input[name="message"]'), (i) => i.value);
    const pending = store.get(keyOf("sent"));
    const last = cancels.at(-1);
    if (pending && last && !store.get(keyOf("sent", `:${last}`))) {
      store.set(keyOf("sent", `:${last}`), pending);
      store.set(keyOf("sent-actions", `:${last}`), store.get(keyOf("sent-actions")) ?? "");
    }
    store.set(keyOf("sent"), "");
    store.set(keyOf("sent-actions"), "");
    const prefixes = [keyOf("sent", ":"), keyOf("sent-actions", ":")];
    for (const key of store.keys()) {
      if (prefixes.some((prefix) => key.startsWith(prefix) && !cancels.includes(key.slice(prefix.length)))) store.set(key, "");
    }
    const stale = store.get(keyOf("stale"));
    const focus = store.get(keyOf("focus"));
    store.set(keyOf("stale"), "");
    store.set(keyOf("focus"), "");
    try {
      base = JSON.parse(store.get(keyOf("base")) || "{}");
      setOthers(JSON.parse(store.get(keyOf("others")) || "[]").map((text) => ({ text: String(text) })));
    } catch {
      base = {};
    }
    // Le texte de l'onglet passe avant celui du serveur s'il en est la suite ; sinon un autre onglet ou un autre poste a
    // écrit depuis : le plus récent va dans le champ, et l'autre reste proposé s'il n'avait pas été enregistré.
    const tab = area.value || store.get(keyOf("draft")) || "";
    const { saved = "", savedAt = "", savedVersion = "" } = area.dataset;
    const words = area.form?.dataset ?? {};
    // Champ vidé puis page quittée avant que le serveur l'accepte : son texte est le nôtre d'avant, il ne revient pas.
    const cleared = tab === "" && !base.saved && base.sents?.at(-1) === "" && ours(saved);
    const mine = cleared || (tab !== "" && (!saved || same(tab, saved) || base.at === savedAt || ours(saved)));
    const lost = tab !== "" && !mine && !(base.saved && ours(tab));
    const written = mine && !same(tab, saved) ? base.version : savedVersion;
    const text = mine ? tab : saved;
    if (area.value !== text) area.value = text;
    // Les actions suivent leur texte : sans lui, elles s'appliqueraient à une autre réponse.
    if (mine) showActions(store.get(keyOf("actions")));
    else store.set(keyOf("actions"), "");
    lastSaved = same(text, saved) ? text : saved;
    lastVersion = formVersion();
    if (base.at !== savedAt) base.sents = [];
    unsure = !base.saved && (base.sents ?? []).length > 0;
    base.at = savedAt;
    setOthers([...others, ...(lost ? [{ text: tab }] : [])].filter((item) => !same(item.text, text)));
    const said = [];
    if (stale) said.push(words.restored);
    if (lost) said.push(words.draftNewer);
    // Brouillon venu du serveur (autre onglet ou autre poste) : annoncé, sans prendre le focus.
    else if (saved && !mine && !stale) said.push(words.draftRestored);
    if (text && !stale && written && written !== lastVersion) said.push(words.draftChanged);
    if (others.length > 0 && !lost) said.push(words.draftKept);
    if (said.length > 0) tell(said.join(" "));
    if (stale || focus) {
      area.focus();
      area.setSelectionRange(area.value.length, area.value.length);
    }
    // `waqf-palette.js` y remet la mention d'un texte de l'IA pas encore relu.
    document.dispatchEvent(new Event("waqf:restored"));
  };
  // Brouillon enregistré sur le serveur (P1-T12f2, F-COLLAB-5) : toutes les 5 s, le texte du champ part s'il a changé
  // depuis le dernier enregistrement accepté, jamais pendant l'envoi de la réponse ; aussi quand l'onglet est quitté.
  // Le serveur ignore un enregistrement arrivé après l'envoi : rien à faire ici en cas de course.
  const SAVE_EVERY_MS = 5000;
  // Un envoi `keepalive` (onglet quitté) est limité à 64 Kio par le navigateur : au-delà, envoi ordinaire.
  const KEEPALIVE_MAX_BYTES = 60000;
  let lastSaved = "";
  let lastVersion = "";
  // Réponse à un enregistrement jamais lue (page rechargée, réseau coupé) : le serveur a peut-être un texte que cette page
  // ne sait pas. Le champ part alors même vide, sinon un texte effacé ou écarté revient à la page suivante (P1-T22zb).
  let unsure = false;
  let refused = null;
  // Conflit déjà annoncé : les refus suivants ne répètent pas l'annonce, jusqu'à un enregistrement ou un échange.
  let conflict = false;
  let sending = false;
  let saving = false;
  let again = false;
  let stopped = false;
  const saveDraft = (leaving = false) => {
    const area = field();
    const url = area?.form?.dataset.draft;
    const version = formVersion();
    if (!area || !url || !version || sending || stopped) return;
    const value = area.value;
    // Même texte sur une version plus récente (geste de l'agent lui-même) : la version part aussi.
    if ((value === lastSaved && !unsure && (!value || version === lastVersion)) || value === refused) return;
    // Un enregistrement est en route : celui-ci partira juste après, pour ne pas perdre les dernières frappes.
    if (saving) {
      again = again || leaving;
      return;
    }
    const body = new URLSearchParams({ version, body: value, seen: base.at ?? "" });
    noteSent(value);
    const token = document.querySelector('meta[name="csrf-token"]')?.content ?? "";
    saving = true;
    fetch(url, {
      method: "POST",
      headers: { "HX-CSRF": token, "Content-Type": "application/x-www-form-urlencoded;charset=UTF-8" },
      body,
      credentials: "same-origin",
      redirect: "error",
      keepalive: leaving && body.toString().length <= KEEPALIVE_MAX_BYTES,
    })
      .then(async (res) => {
        const at = res.headers.get("X-Waqf-Draft-At") ?? "";
        if (res.status === 204) {
          lastSaved = value;
          lastVersion = version;
          unsure = false;
          conflict = false;
          setBase({ at, sents: [value], saved: true });
          // Comme une page relue : ce brouillon est sur le serveur (lu par `losesText` de waqf-htmx.js).
          const area = field();
          if (area) Object.assign(area.dataset, { saved: value, savedAt: at, savedVersion: version });
        }
        // Un autre onglet ou un autre poste a enregistré depuis : rien n'est écrasé, l'agent choisit. Sauf si c'est notre
        // enregistrement précédent, dont la réponse s'était perdue : le suivant repart de lui.
        else if (res.status === 409) {
          const newer = await res.text();
          if (ours(newer)) {
            setBase({ at, sents: [] });
            again = true;
          } else {
            refused = value;
            setOthers([{ text: newer, at }, ...others.filter((item) => item.at === undefined)]);
            if (!conflict || !document.querySelector("#reply-status [data-swap-draft]")) tell(field()?.form?.dataset.draftElsewhere);
            conflict = true;
          }
        }
        // Texte refusé (trop long) : pas de nouvel essai tant qu'il ne change pas. Session ou jeton refusés : arrêt.
        else if (res.status === 422) refused = value;
        else if (res.status === 401 || res.status === 403) stopped = true;
        else unsure = true;
      })
      .catch(() => {
        unsure = true;
      })
      .finally(() => {
        saving = false;
        if (again) {
          again = false;
          saveDraft(true);
        }
      });
  };
  document.addEventListener("htmx:before:request", (event) => {
    if (event.detail?.ctx?.sourceElement?.closest?.("form.reply")) sending = true;
  });
  document.addEventListener("htmx:finally:request", (event) => {
    const source = event.detail?.ctx?.sourceElement;
    if (!source?.closest?.("form.reply")) return;
    sending = false;
    // Réponse acceptée : le champ est vide et le serveur a effacé le brouillon.
    if (accepted(event.detail.ctx)) lastSaved = field()?.value ?? "";
  });
  window.setInterval(() => saveDraft(), SAVE_EVERY_MS);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "hidden") saveDraft(true);
  });
  // Présence (P1-T11c) : le battement dit « composing » tant que le champ de réponse contient du texte et que l'onglet
  // est visible (un brouillon oublié dans un onglet caché ne fait pas confirmer les collègues). Un changement part tout
  // de suite (événement `presencechange`), sans attendre le battement suivant. Les insertions par script (mise en
  // forme, réponse type) lancent elles aussi un événement `input`.
  // Un onglet caché n'annonce personne (audit du 22 déc. 2026, E13) : il dit une fois qu'on n'y écrit plus, puis se tait
  // jusqu'au retour, qui l'annonce tout de suite.
  let lastBeat = "";
  document.addEventListener("htmx:before:request", (event) => {
    const source = event.detail?.ctx?.sourceElement;
    if (source?.id !== "presence") return;
    if (document.visibilityState !== "visible" && lastBeat !== "composing") return event.preventDefault();
    lastBeat = source.elements.namedItem("kind")?.value ?? "";
  });
  const syncPresence = (back = false) => {
    const form = document.getElementById("presence");
    const kind = form?.elements.namedItem("kind");
    const area = field();
    if (!(kind instanceof HTMLInputElement)) return;
    const writes = area?.value.trim() && !area.form?.hidden && document.visibilityState === "visible";
    const now = writes ? "composing" : "viewing";
    if (kind.value === now && !back) return;
    kind.value = now;
    form.dispatchEvent(new Event("presencechange"));
  };
  document.addEventListener("input", (event) => {
    if (event.target === field()) syncPresence();
  });
  document.addEventListener("visibilitychange", () => syncPresence(document.visibilityState === "visible"));
  // Battement refusé (session finie) ou perdu : le bandeau est vidé plutôt que de montrer une présence périmée.
  document.addEventListener("htmx:finally:request", (event) => {
    const ctx = event.detail?.ctx;
    if (ctx?.sourceElement?.id !== "presence") return;
    if (!ctx.response || ctx.response.status >= 400) document.getElementById("presence-list")?.replaceChildren();
  });
  // Page relue sans rechargement (P1-T20c, réponse envoyée ou annulée) : même travail qu'au chargement, sur la page
  // fusionnée (texte envoyé rattaché au nouveau bouton « Annuler l'envoi », texte annulé remis dans le champ).
  // Une autre relecture (panneau, note) ne touche pas au champ. Une annulation est annoncée dans `#reply-status`.
  document.addEventListener("htmx:after:swap", (event) => {
    if (event.detail?.ctx?.target?.id === "reply-status") return signal();
    if (event.detail?.ctx?.target?.id === "main") syncPresence();
    if (event.detail?.ctx?.target?.id !== "main" || !refreshing || event.detail.ctx.live) return;
    const done = refreshing;
    refreshing = "";
    // Le texte annulé revient sous les yeux, même si l'on était dans l'onglet de la note.
    if (done === "cancelled" && field()?.closest("[hidden]")) document.getElementById("onglet-reponse")?.click();
    restoreDraft();
    syncPresence();
    const status = document.getElementById("reply-status");
    if (done === "cancelled" && status?.dataset.cancelled) status.textContent = status.dataset.cancelled;
  });
  // Fichiers joints à la réponse (P1-T7d1) : « Joindre un fichier » ouvre le choix de fichiers ; un fichier déposé sur
  // le champ est joint aussi. Chaque fichier part seul, en corps brut (nom en base64 dans `X-Waqf-File-Name`), puis la
  // liste sous le champ se relit (`filesChanged`). Le serveur vérifie tout ; ici, un fichier trop lourd ne part pas.
  const toBase64 = (text) => btoa(Array.from(new TextEncoder().encode(text), (b) => String.fromCharCode(b)).join(""));
  const NAME_MAX_CHARS = 150;
  // Les messages restent visibles : le fichier en route, puis chaque refus avec le nom de son fichier. Des fichiers
  // ajoutés pendant un envoi attendent leur tour, dans la même limite.
  let attaching = false;
  let queue = [];
  let refusals = [];
  // Texte validé par « Envoyer » pendant un envoi de fichier ; `null` : aucune réponse retenue.
  let held = null;
  // Arrête l'envoi en cours ; la raison est la clé du message.
  let stop = null;
  // `cancel` : libellé du bouton « Annuler », sur la ligne du fichier en route.
  const tellFiles = (lines, cancel) => {
    const zone = document.getElementById("reply-attach-status");
    if (!zone) return;
    const focused = zone.contains(document.activeElement);
    const line = ([name, text], i) => {
      const p = document.createElement("p");
      if (name) p.append(Object.assign(document.createElement("bdi"), { textContent: name }), " · ");
      p.append(text ?? "");
      if (cancel && i === 0) {
        const button = Object.assign(document.createElement("button"), { type: "button", className: "button-link", textContent: cancel });
        button.setAttribute("aria-label", `${cancel} ${name}`);
        p.append(" ", button);
      }
      return p;
    };
    zone.replaceChildren(...lines.map(line));
    if (focused) (zone.querySelector("button") ?? field())?.focus();
  };
  document.addEventListener("click", (event) => {
    if (event.target instanceof Element && event.target.closest("#reply-attach-status button")) stop?.abort("cancelled");
  });
  const REFUSALS = { 409: "tooMany", 413: "tooBig", 415: "refused" };
  // `said` : `done`, ou la clé du message de refus ; `last` : inutile d'essayer les fichiers suivants.
  // Une connexion figée côté navigateur est coupée après le même délai que sur le serveur (`maxMs`).
  // `file.joins` (capture d'une réponse type, P1-T21f6) : le serveur a déjà l'image, il la joint et rend l'identifiant du fichier,
  // gardé dans `file.id` ; rien s'il y était déjà. `file.leaves` : ce fichier-là est retiré.
  const upload = async (file, { upload: url, maxBytes, maxMs }) => {
    const order = file.joins ?? (file.leaves && `${url.replace(/new$/, "")}${encodeURIComponent(file.leaves.id ?? "")}/remove`);
    if (file.leaves && !file.leaves.id) return { said: "left" };
    if (file.size > Number(maxBytes)) return { said: "tooBig" };
    const control = new AbortController();
    const late = window.setTimeout(() => control.abort("failed"), Number(maxMs));
    stop = control;
    try {
      const headers = { "HX-CSRF": document.querySelector('meta[name="csrf-token"]')?.content ?? "" };
      if (!order) {
        headers["Content-Type"] = "application/octet-stream";
        headers["X-Waqf-File-Name"] = toBase64(Array.from(file.name).slice(0, NAME_MAX_CHARS).join(""));
      }
      const res = await fetch(order ?? url, {
        method: "POST",
        headers,
        body: order ? undefined : file,
        credentials: "same-origin",
        redirect: "error",
        signal: control.signal,
      });
      if (file.leaves && (res.ok || res.status === 404)) return { said: "left" };
      if (file.joins && res.status === 201) file.id = await res.text();
      if (res.status === 204 || file.id) return { said: "done" };
      return { said: REFUSALS[res.status] ?? "failed", last: [401, 403, 409].includes(res.status) };
    } catch {
      return { said: control.signal.aborted ? control.signal.reason : "failed" };
    } finally {
      window.clearTimeout(late);
      stop = null;
    }
  };
  // Relit la liste sous le champ : la réponse retenue part avec les fichiers que l'agent y voit.
  const relist = () =>
    new Promise((resolve) => {
      const list = document.getElementById("reply-files");
      if (!list) return resolve();
      const ended = (event) => {
        // Par son identifiant : la liste est remplacée par sa version relue.
        const ctx = event.detail?.ctx;
        if (ctx?.sourceElement?.id !== list.id) return;
        // Coupée par une relecture plus récente (`hx-sync`) : c'est la fin de celle-là qui compte.
        const signal = ctx.request?.signal;
        if (signal?.aborted && signal.reason !== "timeout") return;
        document.removeEventListener("htmx:finally:request", ended);
        resolve();
      };
      document.addEventListener("htmx:finally:request", ended);
      htmx.trigger(list, "filesChanged");
    });
  // La page relue (temps réel, ou geste accepté) porte aussi cette liste. Demandée avant la dernière mise à jour de la
  // liste, elle la montrerait comme avant : fichier joint disparu de l'écran, ou fichier retiré revenu. La liste en place
  // est alors gardée, puis relue seule : l'ordre d'arrivée ne dit pas laquelle des deux le serveur a lue en dernier. Un
  // envoi de fichier en cours la relit déjà. Une page demandée après la remplace, comme toujours.
  let listings = 0;
  const askedAt = new WeakMap();
  const isPage = (ctx) => ctx?.target?.id === "main";
  document.addEventListener("htmx:before:request", (event) => {
    const ctx = event.detail?.ctx;
    if (isPage(ctx)) askedAt.set(ctx, listings);
  });
  document.addEventListener("htmx:before:swap", (event) => {
    const ctx = event.detail?.ctx;
    if (ctx?.target?.id === "reply-files") listings += 1;
    if (isPage(ctx) && (askedAt.get(ctx) ?? listings) !== listings) document.getElementById("reply-files")?.setAttribute("hx-morph-skip", "");
  });
  document.addEventListener("htmx:finally:swap", (event) => {
    const list = document.getElementById("reply-files");
    if (!isPage(event.detail?.ctx) || !list?.hasAttribute("hx-morph-skip")) return;
    list.removeAttribute("hx-morph-skip");
    if (!attaching) htmx.trigger(list, "filesChanged");
  });
  const attach = async (chosen) => {
    const words = document.getElementById("reply-attach")?.dataset;
    if (!words?.upload || chosen.length === 0) return;
    if (!attaching) refusals = [];
    // Un retrait ne prend pas de place. Une capture refusée est nommée : l'agent ne l'a pas choisie lui-même.
    const coming = queue.filter((file) => !file.leaves).length;
    const room = chosen[0].leaves ? chosen.length : Math.max((Number(words.maxFiles) || 0) - coming, 0);
    queue.push(...chosen.slice(0, room));
    const over = chosen.slice(room);
    if (over.some((file) => file.joins)) refusals.push(...over.map((file) => [file.name, words.tooMany]));
    else if (over.length > 0) refusals.push(["", words.tooMany]);
    if (attaching) return;
    attaching = true;
    let joined = false;
    let ended = false;
    try {
      while (queue.length > 0) {
        const file = queue.shift();
        if (!file.leaves) tellFiles([[file.name, words.sending], ...refusals], words.cancel);
        const { said, last } = await upload(file, words);
        if (said === "done") joined = true;
        else if (said !== "left") refusals.push([file.name, file.leaves ? words.stuck : words[said]]);
        // Les retraits, eux, restent à faire : une capture écartée ne doit pas partir.
        if (last && !file.leaves) {
          refusals.push(...queue.filter((left) => !left.leaves).map((left) => [left.name, words[said]]));
          queue = queue.filter((left) => left.leaves);
        }
        if (queue.length > 0) continue;
        // Envoi fini : plus rien à annuler pendant que la liste se relit.
        tellFiles(said === "done" ? [[file.name, words.sending], ...refusals] : refusals);
        await relist();
      }
      ended = true;
    } finally {
      attaching = false;
      // Panne du script : rien ne reste annoncé comme en cours, la décision revient à l'agent.
      if (!ended) {
        queue = [];
        tellFiles(refusals);
        if (held !== null) tell(words.notSent);
        held = null;
      }
    }
    tellFiles(refusals.length === 0 && joined ? [["", words.done]] : refusals);
    if (held === null) return;
    const text = held;
    held = null;
    if (refusals.length > 0) tell(words.notSent);
    // Texte remplacé sans frappe (« Annuler l'envoi » de la réponse précédente) : l'agent ne l'a pas validé.
    else if (field()?.value !== text) tell(words.resumed);
    else field()?.form?.requestSubmit();
  };
  // Captures d'une réponse type insérée ou écartée (`waqf-palette.js`) : à la suite des fichiers en route.
  document.addEventListener("waqf:captures", (event) => attach(event.detail));
  // « Envoyer » pendant l'envoi d'un fichier (audit du 22 déc. 2026) : la réponse attend et part seule une fois tous les
  // fichiers joints. Un fichier refusé, ou un texte repris entre-temps, rend la décision à l'agent.
  const hold = (event) => {
    if (!attaching || !(event.target instanceof Element) || !event.target.matches("form.reply")) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    held = field()?.value ?? "";
    tell(document.getElementById("reply-attach")?.dataset.waiting);
  };
  document.addEventListener("submit", hold, true);
  document.addEventListener("input", (event) => {
    if (held === null || event.target !== field()) return;
    held = null;
    tell(document.getElementById("reply-attach")?.dataset.resumed);
  });
  // Page quittée avec un fichier en route : le navigateur demande confirmation, rien n'est perdu en silence.
  window.addEventListener("beforeunload", (event) => {
    if (attaching && !closed) event.preventDefault();
  });
  document.addEventListener("click", (event) => {
    if (!(event.target instanceof Element) || !event.target.closest("#reply-attach")) return;
    document.getElementById("reply-attach-input")?.click();
  });
  document.addEventListener("change", (event) => {
    const input = event.target;
    if (!(input instanceof HTMLInputElement) || input.id !== "reply-attach-input" || !input.files) return;
    const chosen = Array.from(input.files);
    input.value = "";
    attach(chosen);
  });
  const carriesFiles = (event) => event.target === field() && Array.from(event.dataTransfer?.types ?? []).includes("Files");
  document.addEventListener("dragover", (event) => {
    if (carriesFiles(event) && document.getElementById("reply-attach")) event.preventDefault();
  });
  document.addEventListener("drop", (event) => {
    if (!carriesFiles(event) || !document.getElementById("reply-attach")) return;
    event.preventDefault();
    attach(Array.from(event.dataTransfer.files));
  });
  document.addEventListener("DOMContentLoaded", () => {
    const actions = document.querySelector("#reply-actions ul");
    if (actions) new MutationObserver(() => keepActions(actions)).observe(actions, { childList: true });
    // Textes d'un autre compte : effacés dès la première page qui dit qui est là, la liste comprise.
    const agent = signedIn();
    if (agent) forget(agent);
    if (agent) tabs?.postMessage({ agent });
    const note = document.getElementById("note-body");
    if (note && !note.value) note.value = store.get(keyOf("note")) ?? "";
    store.set(keyOf("note"), "");
    restoreDraft();
    syncPresence();
    for (const tools of document.querySelectorAll(".reply-tools, .reply-preview, .reply-attach, #reply-responses")) tools.hidden = false;
    const dialog = document.getElementById("email-preview");
    dialog?.addEventListener("close", () => document.getElementById("email-preview-body")?.replaceChildren());
  });
})();

// Onglets « Répondre » et « Note interne » (P1-T22b) : un seul panneau à la fois, les deux textes restent dans la page.
// Un clic, une flèche, Début ou Fin ouvre l'onglet ; un clic met le focus dans son champ.
(() => {
  const open = (tab) => {
    for (const other of tab.closest('[role="tablist"]')?.querySelectorAll('[role="tab"]') ?? []) {
      const chosen = other === tab;
      other.setAttribute("aria-selected", String(chosen));
      other.tabIndex = chosen ? 0 : -1;
      const panel = document.getElementById(other.getAttribute("aria-controls"));
      if (panel) panel.hidden = !chosen;
    }
    tab.removeAttribute("data-attention");
  };
  const tabOf = (event) => (event.target instanceof Element ? event.target.closest('[role="tab"]') : null);
  document.addEventListener("click", (event) => {
    const tab = tabOf(event);
    if (!tab) return;
    open(tab);
    document.getElementById(tab.getAttribute("aria-controls"))?.querySelector("textarea")?.focus();
  });
  document.addEventListener("keydown", (event) => {
    const tab = tabOf(event);
    const tabs = Array.from(tab?.closest('[role="tablist"]')?.querySelectorAll('[role="tab"]') ?? []);
    const step = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
    const turned = step && document.dir === "rtl" ? -step : step;
    const at = { Home: 0, End: tabs.length - 1 }[event.key] ?? (step ? (tabs.indexOf(tab) + turned + tabs.length) % tabs.length : -1);
    if (!tab || !tabs[at]) return;
    event.preventDefault();
    open(tabs[at]);
    tabs[at].focus();
  });
})();

// Mentions dans une note interne (P1-T10b) : après « @ », les collègues dont le nom commence par ce qui suit sont
// proposés sous le champ ; ↓ ↑ choisissent, Entrée ou Tab écrivent « @Nom », Échap ferme. Les noms viennent de la liste
// `#note-members` de la page ; le serveur ne garde que ceux qu'il reconnaît. Sans script, on tape le nom en entier.
(() => {
  const MAX_SHOWN = 8;
  const MAX_QUERY = 40;
  document.addEventListener("DOMContentLoaded", () => {
    const area = document.getElementById("note-body");
    const list = document.getElementById("note-mention-list");
    const status = document.getElementById("note-mention-status");
    const names = Array.from(document.querySelectorAll("#note-members option"), (o) => o.value).filter(Boolean);
    if (!(area instanceof HTMLTextAreaElement) || !list || names.length === 0) return;
    let shown = [];
    let chosen = -1;
    let start = -1;
    const close = () => {
      shown = [];
      chosen = -1;
      list.replaceChildren();
      list.hidden = true;
      area.removeAttribute("aria-activedescendant");
      if (status) status.textContent = "";
    };
    const mark = () => {
      list.querySelectorAll("[role=option]").forEach((option, at) => option.setAttribute("aria-selected", String(at === chosen)));
      if (chosen >= 0) area.setAttribute("aria-activedescendant", `note-mention-${chosen}`);
    };
    // Le mot en cours avant le curseur : « @ » en début de texte ou après autre chose qu'une lettre, un chiffre, une
    // barre oblique ou un souligné (même règle que `domain::mention`). Casse : la règle de base, comme le serveur.
    const query = () => {
      const before = area.value.slice(0, area.selectionStart);
      const found = /(^|[^\p{L}\p{N}\p{M}\/_])@([^@\n]*)$/u.exec(before);
      if (!found || found[2].length > MAX_QUERY || area.selectionStart !== area.selectionEnd) return null;
      start = before.length - found[2].length - 1;
      return found[2].toLowerCase();
    };
    const choose = (at) => {
      const name = shown[at];
      // Le curseur a pu bouger depuis la dernière frappe : le mot en cours est relu, sinon rien n'est écrit.
      if (name === undefined || query() === null) return close();
      const end = area.selectionStart;
      area.setRangeText(`@${name} `, start, end, "end");
      close();
      area.focus();
    };
    area.addEventListener("input", () => {
      const typed = query();
      shown = typed === null ? [] : names.filter((n) => n.toLowerCase().startsWith(typed)).slice(0, MAX_SHOWN);
      if (shown.length === 0) return close();
      chosen = 0;
      list.replaceChildren(
        ...shown.map((name, at) => {
          const option = document.createElement("li");
          option.id = `note-mention-${at}`;
          option.setAttribute("role", "option");
          option.dir = "auto";
          option.textContent = `@${name}`;
          option.addEventListener("mousedown", (event) => {
            event.preventDefault();
            choose(at);
          });
          return option;
        }),
      );
      list.hidden = false;
      // Annoncé aux lecteurs d'écran : un `textarea` ne peut pas porter le rôle de liste déroulante (combobox).
      if (status) status.textContent = `${status.dataset.label ?? ""} : ${shown.length}`;
      mark();
    });
    area.addEventListener("keydown", (event) => {
      if (list.hidden || event.isComposing) return;
      if (event.key === "ArrowDown" || event.key === "ArrowUp") {
        chosen = (chosen + (event.key === "ArrowDown" ? 1 : shown.length - 1)) % shown.length;
        mark();
      } else if ((event.key === "Enter" || event.key === "Tab") && !(event.shiftKey || event.ctrlKey || event.metaKey || event.altKey)) {
        choose(chosen);
      } else if (event.key === "Enter" && (event.ctrlKey || event.metaKey)) {
        // Ctrl Entrée range la note : la liste ouverte finit d'abord le nom, sinon le collègue ne serait pas prévenu (P1-T26).
        return choose(chosen);
      } else if (event.key === "Escape") {
        close();
        event.stopPropagation();
      } else {
        // Une autre touche qui déplace le curseur (ou Maj Tab) ferme la liste : elle ne vaut que pour le mot tapé.
        if (!event.key.startsWith("Arrow") && !["Home", "End", "PageUp", "PageDown", "Tab"].includes(event.key)) return;
        close();
        return;
      }
      event.preventDefault();
    });
    area.addEventListener("blur", close);
    area.addEventListener("click", close);
  });
})();
(() => {
  "use strict";
  // Réponses types (P1-T22d) : une langue à la fois, donc un texte commencé quitte l'écran quand on change de langue, de
  // réponse, ou qu'on enregistre le passage d'à côté. Il est gardé dans l'onglet, par agent, adresse et champ, et revient
  // jusqu'à son enregistrement ; la déconnexion l'efface comme les autres (`waqf.`). `expected` : la révision lue en
  // l'écrivant ; elle revient avec lui, le serveur refuse alors d'écraser ce qu'un collègue a enregistré entre-temps.
  const writer = () => document.querySelector(".corps[data-writer]")?.dataset.writer ?? "";
  const prefix = "waqf.reponse:";
  const hidden = (form, name) => form.querySelector(`input[type="hidden"][name="${name}"]`);
  const texts = (form) => Array.from(form.querySelectorAll('textarea, input[name="title"]'));
  // Nouvel article (P4-T1f) : la collection, la langue et l'adresse (`data-kept`) reviennent avec le texte.
  const kept = (form) => [...texts(form), ...form.querySelectorAll("[data-kept]")];
  // Traduction d'un article (P4-T1f3a) : la version de l'original lue en écrivant.
  const seen = (form) => form.querySelector('input[type="hidden"][data-seen]');
  const source = (form) => document.getElementById(form.querySelector("button")?.getAttribute("aria-describedby") ?? "")?.textContent ?? "";
  const key = (field) => {
    const form = field.form;
    const place = ["lang", "part", "at"].map((name) => hidden(form, name)?.value ?? "").join(":");
    return `${prefix}${writer()}:${form.getAttribute("hx-post")}:${place}:${field.name}`;
  };
  const guarded = (form) => form instanceof HTMLFormElement && form.matches(".corps[data-writer] form");
  document.addEventListener("input", (event) => {
    const field = event.target;
    if (!guarded(field?.form) || !kept(field.form).includes(field)) return;
    try {
      if (field.value === field.defaultValue) window.sessionStorage.removeItem(key(field));
      else {
        // Après un conflit, la révision gardée reste celle d'avant : rouvrir la page le montrera de nouveau.
        const expected = field.form.dataset.read ?? hidden(field.form, "expected")?.value;
        window.sessionStorage.setItem(key(field), JSON.stringify({ text: field.value, source: source(field.form), expected, original: seen(field.form)?.value }));
      }
    } catch {
      // stockage refusé : rien n'est gardé
    }
  });
  // Nouvel article (P4-T1f) : le titre et le texte prennent la langue choisie et son sens d'écriture.
  const writes = (select) => {
    const chosen = select instanceof HTMLSelectElement && select.matches("[data-writes]") ? select.selectedOptions[0] : null;
    if (!chosen) return;
    for (const field of texts(select.form)) {
      field.lang = chosen.lang;
      field.dir = chosen.dir;
    }
  };
  document.addEventListener("change", (event) => writes(event.target));
  // Refus d'un article (`data-invalid`, P4-T1f) : le champ en cause est marqué et relié au message ; les autres, démarqués.
  document.addEventListener("htmx:after:swap", () => {
    // Un refus par zone : le texte et les gestes (`kb-problem`), les informations (`kb-info-problem`).
    const problems = Array.from(document.querySelectorAll("[data-invalid]"));
    for (const field of document.querySelectorAll(".corps[data-writer] [data-field]")) {
      const wrong = problems.find((problem) => problem.dataset.invalid === field.dataset.field);
      const about = (field.getAttribute("aria-describedby") ?? "").split(" ").filter((id) => id && !/^kb-(info-)?problem$/.test(id));
      if (wrong) about.push(wrong.id);
      field.toggleAttribute("aria-invalid", Boolean(wrong));
      if (wrong) field.setAttribute("aria-invalid", "true");
      if (about.length > 0) field.setAttribute("aria-describedby", about.join(" "));
      else field.removeAttribute("aria-describedby");
    }
  });
  // Informations d'un article enregistrées : le texte gardé, écrit depuis la même révision, passe à la nouvelle. Un texte
  // plus ancien garde la sienne : son conflit doit encore être dit.
  const follow = (used, next) => {
    const form = document.getElementById("kb-expected")?.form;
    if (!form || !used || !next) return;
    if (form.dataset.read === used) form.dataset.read = next;
    try {
      for (const field of kept(form)) {
        const found = JSON.parse(window.sessionStorage.getItem(key(field)) ?? "null");
        if (found?.expected === used) window.sessionStorage.setItem(key(field), JSON.stringify({ ...found, expected: next }));
      }
    } catch {
      // stockage refusé : rien n'était gardé
    }
  };
  document.addEventListener("htmx:after:request", (event) => {
    const ctx = event.detail?.ctx;
    // Le formulaire lui-même : l'aperçu d'un article (`/kb/preview`), demandé par un bouton, n'enregistre rien.
    const form = ctx?.sourceElement;
    if (!guarded(form) || !ctx.response) return;
    const sent = ctx.request?.body;
    if (ctx.response.status === 409) form.dataset.read ??= sent?.get?.("expected") ?? "";
    if (ctx.response.status >= 300) return;
    delete form.dataset.read;
    follow(sent?.get?.("info_expected"), ctx.response.headers?.get("X-Waqf-Revision"));
    try {
      for (const field of kept(form)) {
        // Le champ reste en place : ce qui est enregistré devient sa valeur de départ, et ce qui a été tapé pendant
        // l'envoi reste gardé.
        const saved = String(sent?.get?.(field.name) ?? field.value).replaceAll("\r\n", "\n");
        if (!(field instanceof HTMLSelectElement) && field.defaultValue !== saved) field.defaultValue = saved;
        if (field.value === saved) window.sessionStorage.removeItem(key(field));
      }
    } catch {
      // stockage refusé : rien n'était gardé
    }
  });
  document.addEventListener("DOMContentLoaded", () => {
    try {
      for (const name of Object.keys(window.sessionStorage)) {
        if (writer() && name.startsWith(prefix) && !name.startsWith(`${prefix}${writer()}:`)) window.sessionStorage.removeItem(name);
      }
      for (const form of document.querySelectorAll(".corps[data-writer] form")) {
        for (const field of kept(form)) {
          const found = JSON.parse(window.sessionStorage.getItem(key(field)) ?? "null");
          // Un passage dont l'original a changé n'est plus celui que ce texte traduit.
          if (!found || found.source !== source(form)) continue;
          // Le texte gardé est celui qui est enregistré : plus rien à rendre, ni de révision ancienne.
          if (found.text === field.value) {
            window.sessionStorage.removeItem(key(field));
            continue;
          }
          // Un choix qui n'est plus dans la liste (collection retirée) n'est pas remis.
          if (field instanceof HTMLSelectElement && !Array.from(field.options).some((o) => o.value === found.text)) continue;
          field.value = found.text;
          writes(field);
          const read = hidden(form, "expected");
          if (read && !hidden(form, "part")) read.value = found.expected;
          // L'original publié de nouveau depuis : le serveur le dira, au lieu de croire le texte écrit d'après lui.
          const original = seen(form);
          if (original && Number(found.original) < Number(original.value)) original.value = found.original;
          const fold = field.closest("details");
          if (fold) fold.open = true;
        }
      }
    } catch {
      // stockage refusé ou illisible : les textes du serveur restent
    }
  });
})();
// Images d'un article (P4-T1f3b) : le fichier part seul, en corps brut et sans son nom ; l'image s'écrit ensuite à la place du
// curseur, son texte de remplacement échappé pour Markdown. Rien n'est écrit dans le champ si l'envoi échoue. L'état de la
// copie est relu toutes les `PAUSE_MS`, `LOOKS` fois au plus, puis l'aperçu prend le relais.
(() => {
  "use strict";
  const PAUSE_MS = 5000;
  const LOOKS = 24;
  const REFUSALS = { 401: "session", 403: "denied", 404: "denied", 409: "full", 413: "tooBig", 415: "format", 429: "busy" };
  // Refus d'une relecture : la suivante n'y changera rien.
  const LOST = { 401: "session", 403: "missing", 404: "missing" };
  // Page plus ancienne que la session (`X-Waqf-Refused`) : ce n'est pas un droit qui manque.
  const reason = (res, known) => (res.headers.get("X-Waqf-Refused") === "csrf" ? "stale" : known[res.status]);
  const STATES = { ready: "ready", too_heavy: "tooHeavy", unreadable: "unreadable" };
  const el = (id) => document.getElementById(id);
  // Champs de texte où un curseur a été posé : dans les autres, l'image va à la fin.
  const placed = new WeakSet();
  // L'envoi en route, qui dit où il en est ; `held` : le bouton pressé pendant ce temps, qui coupait l'envoi en changeant la page.
  let sending = null;
  let held = null;
  // Lignes encore suivies : la page rendue de nouveau par un geste les reprend.
  const followed = new Set();
  const show = () => {
    if (el("kb-image")) el("kb-image").hidden = false;
    for (const p of followed) if (!p.isConnected) el("kb-image-status")?.append(p);
  };
  const quoted = (text) => text.replace(/[\\`*_[\]<>&]/g, "\\$&");
  // Une ligne par image, nommée par son texte de remplacement ; elle change sur place.
  const line = () => {
    const p = document.createElement("p");
    el("kb-image-status")?.append(p);
    return p;
  };
  const tell = (p, name, said) => {
    const label = document.createElement("bdi");
    label.textContent = name;
    p.replaceChildren(label, " · ", said);
  };
  const send = async (file, { upload, maxBytes, maxMs }) => {
    if (file.size > Number(maxBytes)) return { said: "tooBig" };
    const control = new AbortController();
    const late = window.setTimeout(() => control.abort(), Number(maxMs));
    try {
      const res = await fetch(upload, {
        method: "POST",
        headers: {
          "HX-CSRF": document.querySelector('meta[name="csrf-token"]')?.content ?? "",
          "Content-Type": "application/octet-stream",
        },
        body: file,
        credentials: "same-origin",
        redirect: "error",
        signal: control.signal,
      });
      const address = res.status === 201 ? await res.text() : "";
      if (/^\/media\/[0-9a-f-]{36}$/.test(address)) return { address };
      if (res.status === 409 && (await res.text()) === "person") return { said: "person" };
      return { said: reason(res, REFUSALS) ?? "failed" };
    } catch {
      return { said: "failed" };
    } finally {
      window.clearTimeout(late);
    }
  };
  const follow = async (address, p, name, words) => {
    for (let look = 0; look < LOOKS; look++) {
      await new Promise((resolve) => window.setTimeout(resolve, PAUSE_MS));
      try {
        const res = await fetch(address.replace("/media/", "/kb/images/"), { credentials: "same-origin", redirect: "error" });
        const said = res.ok ? STATES[await res.text()] : reason(res, LOST);
        if (said) return tell(p, name, words[said]);
      } catch {
        // connexion perdue : relu au tour suivant
      }
    }
    tell(p, name, words.later);
  };
  // Un champ à remplir : dit, marqué, et le focus y va.
  const missing = (input, said) => {
    input.setAttribute("aria-invalid", "true");
    input.focus();
    tell(el("kb-image-problem") ?? Object.assign(line(), { id: "kb-image-problem" }), input.labels[0]?.firstChild?.textContent.trim() ?? "", said);
  };
  const add = async () => {
    const [box, input, alt] = [el("kb-image"), el("kb-image-file"), el("kb-image-text")];
    if (!box || sending) return;
    const words = { ...box.dataset };
    const file = input.files?.[0];
    const name = alt.value.trim();
    for (const field of [input, alt]) field.removeAttribute("aria-invalid");
    if (!file) return missing(input, words.noFile);
    if (!/[\p{L}\p{N}]/u.test(name)) return missing(alt, words.noText);
    el("kb-image-problem")?.remove();
    const p = line();
    followed.add(p);
    tell(p, name, words.sending);
    sending = () => tell(p, name, words.waiting);
    const { address, said } = await send(file, words);
    sending = null;
    const button = held;
    held = null;
    // La page a pu être rendue de nouveau par une demande partie avant l'envoi : le champ est relu.
    const area = document.querySelector('.corps[data-writer] textarea[name="body"]');
    if (!address || !area) {
      followed.delete(p);
      p.id = "kb-image-problem";
      return tell(p, name, [words[said ?? "failed"], button && words.notDone].filter(Boolean).join(" "));
    }
    const at = placed.has(area) ? area.selectionEnd : area.value.length;
    area.setRangeText(`![${quoted(name)}](${address})`, at, at, "end");
    placed.add(area);
    // Comme une frappe : le texte commencé reste gardé dans l'onglet.
    area.dispatchEvent(new Event("input", { bubbles: true }));
    // Vidés seulement s'ils n'ont pas changé pendant l'envoi.
    if (input.files?.[0] === file) input.value = "";
    if (alt.value.trim() === name) alt.value = "";
    if (box.contains(document.activeElement)) area.focus();
    tell(p, name, words.pending);
    if (button?.isConnected) button.click();
    await follow(address, p, name, words);
    followed.delete(p);
  };
  // « Enregistrer » ou un geste pendant l'envoi : retenu, puis refait avec l'image dans le texte. L'aperçu ne coupe rien.
  const hold = (event, button) => {
    if (!sending || !button) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    held = button;
    sending();
  };
  document.addEventListener("submit", (event) => {
    if (event.target.matches(".corps[data-writer] form[hx-post]")) hold(event, event.submitter);
  }, true);
  document.addEventListener("click", (event) => {
    if (!(event.target instanceof Element)) return;
    hold(event, event.target.closest('.corps[data-writer] button[hx-post]:not([hx-post="/kb/preview"])'));
  }, true);
  // Page quittée avec une image en route : le navigateur demande confirmation.
  window.addEventListener("beforeunload", (event) => {
    if (sending) event.preventDefault();
  });
  document.addEventListener("focusin", (event) => {
    if (event.target instanceof HTMLTextAreaElement) placed.add(event.target);
  });
  document.addEventListener("click", (event) => {
    if (event.target instanceof Element && event.target.closest("#kb-image-send")) add();
  });
  // Entrée dans le texte de remplacement ajoute l'image, au lieu d'enregistrer l'article.
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.isComposing || event.target?.id !== "kb-image-text") return;
    event.preventDefault();
    add();
  });
  document.addEventListener("DOMContentLoaded", show);
  document.addEventListener("htmx:after:swap", show);
})();
