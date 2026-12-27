// Modifier le bot (P5-T7) : chaque champ quitté part seul, un geste à la fois et dans l'ordre, avec un numéro qui empêche un renvoi
// de compter deux fois. Le serveur décide et rend la page entière ; le contenu de `main` est remplacé, sans perdre ni ce qui
// est en train d'être tapé, ni le clavier, ni l'endroit regardé (`waqf-canevas.js` et `waqf-editeur.js` s'y remettent d'eux-mêmes).
// « Enregistré » ne s'écrit qu'après la réponse. Rien n'est injecté en HTML (Trusted Types) : le navigateur lit la page reçue comme un
// document à part, sans exécuter de script, puis ses éléments sont repris.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const main = byId("main");
  const fields = (root = main) => [...root.querySelectorAll("[data-champ]")];
  const token = () => document.querySelector('meta[name="csrf-token"]');
  // Essais seuls après une coupure, de plus en plus espacés ; ensuite, le bouton « Réessayer ».
  const TRIES = 10;
  // Une page reçue attend au plus trente secondes la fin d'un clic, d'un mot ou d'un choix dans une liste, par pas de 30 ms.
  const WAITS = 1000;
  const queue = [];
  let [busy, tries, timer, leaving, lastText, spoken, swapping] = [false, 0, 0, null, null, null, false];

  // `was` : ce que le serveur gardait, à notre connaissance ; il refuse d'écraser autre chose.
  const start = (root) => {
    for (const field of fields(root)) field.dataset.was = field.value;
  };
  const typed = (field) => field.value !== field.dataset.was;
  const pending = () => queue.length > 0 || fields().some(typed);

  const wrong = () => main.querySelector("[aria-invalid=true]");
  const say = (what) => {
    byId("etat").textContent = byId("etat").dataset[what];
    byId("etat").toggleAttribute("data-attention", !["saving", "saved"].includes(what));
    byId("etat-encore").hidden = !["offline", "session"].includes(what);
    byId("etat-voir").hidden = what !== "refused" || !wrong();
  };
  const settled = () => {
    if (wrong() || !byId("perdus").hidden) say("refused");
    else if (fields().some(typed)) byId("etat").textContent = "";
    else say("saved");
  };

  const accept = (field) => {
    for (const name of ["aria-invalid", "aria-describedby", "data-refuse", "data-conflit"]) field.removeAttribute(name);
    byId(`${field.id}-refus`)?.remove();
  };
  const show = (field, said) => {
    field.after(said);
    field.setAttribute("aria-invalid", "true");
    field.setAttribute("aria-describedby", said.id);
  };
  const button = (text, click) => {
    const made = document.createElement("button");
    [made.type, made.className, made.textContent] = ["button", "button-neutral", text];
    made.addEventListener("click", click);
    return made;
  };
  // `other` : ce qu'une autre personne vient d'écrire là ; l'écraser ou le garder se décide d'un bouton, jamais en quittant le champ.
  const refuse = (field, why, other) => {
    accept(field);
    const [said, text] = [document.createElement("div"), document.createElement("p")];
    [said.id, said.className] = [`${field.id}-refus`, "champ-refus"];
    text.setAttribute("role", "alert");
    text.textContent = why;
    said.append(text);
    field.dataset.refuse = field.value;
    if (other !== undefined) {
      const now = document.createElement("bdi");
      now.lang = field.lang;
      now.textContent = (field.matches("select") ? [...field.options].find(({ value }) => value === other)?.label : other) || byId("perdus").dataset.empty;
      text.append(" ", now);
      field.dataset.conflit = "";
      const choices = document.createElement("div");
      choices.className = "reglage-citer";
      choices.append(button(byId("perdus").dataset.replace, () => {
        const here = byId(field.id);
        save(here, true);
        here.focus();
      }), button(byId("perdus").dataset.other, () => {
        const here = byId(field.id);
        here.value = here.dataset.was;
        accept(here);
        here.focus();
        if (!queue.length) settled();
      }));
      said.append(choices);
    }
    show(field, said);
  };
  // Le bloc ou le réglage a disparu : ce qui y était tapé reste lisible en tête de page, à copier.
  const lose = (field) => {
    const text = document.createElement("p");
    text.dir = "auto";
    text.textContent = field.matches("select") ? field.selectedOptions[0].label : field.value;
    byId("perdus-textes").append(text);
    byId("perdus").hidden = false;
  };

  // Un clic commencé finit sur ce qu'il visait, et un mot en cours de composition (téléphone, chinois) s'achève : la page attend.
  let [held, composing] = [false, false];
  document.addEventListener("compositionstart", () => { composing = true; });
  document.addEventListener("compositionend", () => setTimeout(() => { composing = false; }));
  document.addEventListener("pointerdown", ({ button }) => { held = button === 0; }, true);
  // Un relâchement peut se perdre (menu du clic droit, cadre de l'aperçu, autre fenêtre) : toute autre action en tient lieu.
  for (const end of ["pointerup", "pointercancel", "contextmenu", "keydown"]) document.addEventListener(end, () => setTimeout(() => { held = false; }), true);
  window.addEventListener("blur", () => { [held, composing] = [false, false]; });
  // Remplacer une liste déroulante ouverte la refermerait sous la souris.
  const unfolded = () => window.CSS.supports("selector(select:open)") && main.querySelector("select:open");
  const released = async () => {
    for (let waits = 0; waits < WAITS && (held || composing || unfolded()); waits += 1) await new Promise((done) => setTimeout(done, 30));
  };

  // Où est le clavier : l'élément lui-même, sinon son rang dans ce qui l'entoure.
  const STOPS = "a[href], button, input, select, textarea, summary, [tabindex]";
  const spot = () => {
    const active = document.activeElement;
    if (!main.contains(active) || active === main) return () => null;
    const [around, selection] = [active.closest("[id]").id, "selectionStart" in active ? [active.selectionStart, active.selectionEnd] : null];
    const rank = [...byId(around).querySelectorAll(STOPS)].indexOf(active);
    return () => {
      const near = byId(around);
      const back = rank < 0 ? near : near?.querySelectorAll(STOPS)[rank];
      const to = back?.getClientRects().length ? back : main.querySelector("#reglage:not([hidden]) > section:not([hidden])");
      if (!to || to === document.activeElement) return;
      to.focus({ preventScroll: true });
      if (to === back && selection?.[0] != null) back.setSelectionRange(...selection);
    };
  };

  // Une question renommée : les textes en attente la citent par son nouveau nom, comme ceux du serveur.
  const renamed = (from, to) => {
    const cited = (text) => text.replaceAll(`{{${from}}}`, `{{${to}}}`);
    for (const { body } of queue) [body.was, body.value] = [cited(body.was), cited(body.value)];
    for (const field of main.querySelectorAll("textarea[data-champ]")) {
      const [value, was] = [cited(field.value), cited(field.dataset.was)];
      if (value !== field.value) {
        const caret = [field.selectionStart, field.selectionEnd].map((at) => cited(field.value.slice(0, at)).length);
        field.value = value;
        if (field === document.activeElement) field.setSelectionRange(...caret);
      }
      field.dataset.was = was;
    }
  };

  // `done` : le geste que cette page vient de confirmer ; pour son champ, le serveur fait foi (espaces retirés, adresse complétée).
  const swap = async (page, done) => {
    const next = page?.getElementById("main");
    if (!next?.querySelector("#etat")) throw new Error("page inattendue");
    for (const script of next.querySelectorAll("script")) script.remove();
    start(next);
    await released();
    if (done?.body.field === "name") renamed(done.body.was, page.getElementById(done.id)?.value ?? done.body.value);
    for (const old of fields()) {
      const field = page.getElementById(old.id);
      const waiting = queue.find((item) => item.id === old.id);
      if (waiting && field && done?.id === old.id) waiting.body.was = field.value;
      if (!typed(old) && !waiting) continue;
      if (!field) {
        lose(old);
        queue.splice(0, queue.length, ...queue.filter((item) => item.id !== old.id));
        continue;
      }
      if (waiting || done?.id !== old.id) field.dataset.was = old.dataset.was;
      field.value = old.value;
      const said = byId(`${old.id}-refus`);
      if (!said) continue;
      Object.assign(field.dataset, { refuse: old.dataset.refuse }, "conflit" in old.dataset && { conflit: "" });
      // Déjà lue à voix haute : la remettre ne la redit pas.
      said.querySelector("[role]")?.removeAttribute("role");
      show(field, said);
    }
    const opened = [...main.querySelectorAll("details[id][open]")].map((details) => details.id);
    for (const id of opened) page.getElementById(id)?.setAttribute("open", "");
    // L'état et les textes perdus restent les mêmes éléments : un lecteur d'écran suit ceux qu'il connaît.
    for (const id of ["etat", "etat-voir", "etat-encore", "perdus"]) page.getElementById(id).replaceWith(byId(id));
    const frame = next.querySelector("iframe");
    if (frame && spoken) frame.src = frame.src.replace(/\blang=[^&]*/, `lang=${spoken}`);
    const back = spot();
    document.dispatchEvent(new CustomEvent("waqf:avant"));
    // Retirer un champ actif le fait « quitter » : ce n'est pas la personne qui l'a quitté.
    swapping = true;
    main.replaceChildren(...next.childNodes);
    swapping = false;
    token().content = page.querySelector('meta[name="csrf-token"]').content;
    document.dispatchEvent(new CustomEvent("waqf:dessin"));
    back();
  };

  // `fetch` ne rend que du texte ; ici, une page arrive déjà lue (`page`) et une phrase de refus reste du texte (`text`).
  const ask = (method, url, body) => new Promise((done, lost) => {
    const req = new XMLHttpRequest();
    req.open(method, url);
    req.timeout = 20_000;
    if (body) req.setRequestHeader("HX-CSRF", token().content);
    req.onreadystatechange = () => {
      if (req.readyState === 2 && req.getResponseHeader("Content-Type")?.startsWith("text/html")) req.responseType = "document";
    };
    req.onload = () => {
      const page = req.responseType === "document" ? req.response : null;
      done({ status: req.status, page, text: page ? "" : req.responseText, why: req.getResponseHeader("X-Waqf-Refused") });
    };
    req.onerror = req.ontimeout = req.onabort = () => lost(new Error("sans réponse"));
    req.send(body);
  });
  const load = async () => {
    const { status, page } = await ask("GET", window.location.href);
    if (status !== 200 || !page) throw new Error(`page : ${status}`);
    // Droit retiré, ou plus rien en préparation : réessayer n'y changerait rien.
    if (!page.getElementById("etat")) throw new Error("closed");
    return page;
  };

  // Un refus : rien n'est écrit, la saisie reste, et la phrase est sous le champ.
  const refused = async (item, { status, text }) => {
    if (status === 409) {
      // Changé entre-temps : la page à jour, puis le choix entre les deux textes.
      const page = await load();
      const kept = page.getElementById(item.id)?.value;
      await swap(page);
      queue.splice(0, queue.length, ...queue.filter(({ id }) => id !== item.id));
      const field = byId(item.id);
      if (!field) return;
      field.dataset.was = kept;
      if (typed(field)) refuse(field, text, kept);
      return;
    }
    queue.shift();
    const later = queue.find(({ id }) => id === item.id);
    if (later) {
      later.body.was = item.body.was;
      return;
    }
    const field = byId(item.id);
    if (!field) return;
    field.dataset.was = item.body.was;
    // Déjà corrigé pendant l'envoi : le refus ne parle plus de ce texte-ci, qui partira en quittant le champ.
    if (field.value !== item.body.value) return;
    // La limite de taille et une page trop vieille arrêtent la demande avant qu'une phrase ne soit écrite.
    refuse(field, { 400: byId("perdus").dataset.old, 413: byId("perdus").dataset.large }[status] ?? text);
  };

  const failed = (what) => {
    say(what);
    leaving = null;
    tries += 1;
    if (tries <= TRIES) timer = setTimeout(send, Math.min(30, 2 ** tries) * 1000);
  };
  const send = async () => {
    clearTimeout(timer);
    if (busy) return;
    busy = true;
    try {
      while (queue.length) {
        const [item] = queue;
        say("saving");
        const answer = await ask("POST", "/bot", new URLSearchParams(item.body));
        if (answer.status === 401 || answer.why) {
          failed("session");
          return;
        }
        if (answer.status === 403) throw new Error("closed");
        if (answer.status === 200) {
          queue.shift();
          // C'est gardé. Si la page reçue ne se lit pas, on la redemande en entier plutôt que de montrer un dessin périmé.
          await swap(answer.page, item).catch(() => window.location.reload());
        } else if ([400, 409, 413, 422].includes(answer.status)) {
          leaving = null;
          await refused(item, answer);
        } else {
          failed("offline");
          return;
        }
        tries = 0;
      }
      settled();
      if (leaving && !pending()) window.location.assign(leaving);
      leaving = null;
    } catch (error) {
      if (error.message === "closed") {
        say("closed");
        leaving = null;
      } else failed("offline");
    } finally {
      busy = false;
    }
  };

  // En quittant un champ (`asked` faux), un texte déjà refusé ou un conflit attend que la personne y touche ou tranche.
  const save = (field, asked) => {
    if (!typed(field)) {
      if (field.getAttribute("aria-invalid")) {
        accept(field);
        if (!queue.length) settled();
      }
      return;
    }
    if (!asked && ("conflit" in field.dataset || field.dataset.refuse === field.value)) return;
    accept(field);
    const { flow, layer } = document.querySelector(".etabli").dataset;
    const body = { op: crypto.randomUUID(), gesture: "set", flow, layer, block: field.dataset.de, field: field.dataset.champ, was: field.dataset.was, value: field.value };
    queue.push({ id: field.id, body });
    field.dataset.was = field.value;
    tries = 0;
    send();
  };

  start(main);
  // « change » ne suffit pas : il ne vient pas pour un texte inséré par un bouton, ni pour un champ remis en place par `swap`.
  for (const left of ["change", "focusout"]) {
    main.addEventListener(left, ({ target }) => {
      if (!swapping && target.matches("[data-champ]")) save(target, left === "change" && target.matches("select"));
    });
  }
  main.addEventListener("input", ({ target }) => {
    if (target.matches("[data-champ]") && !queue.length && !byId("etat").hasAttribute("data-attention")) byId("etat").textContent = "";
  });
  main.addEventListener("keydown", (event) => {
    const field = event.target.closest("[data-champ]");
    if (!field || event.isComposing) return;
    const [enter, ctrl] = [event.key === "Enter", event.ctrlKey || event.metaKey];
    if (!(ctrl && (enter || event.key.toLowerCase() === "s")) && !(enter && field.matches("input"))) return;
    event.preventDefault();
    save(field, true);
  });
  main.addEventListener("focusin", ({ target }) => {
    if (target.matches("textarea[data-champ]")) lastText = target.id;
  });
  // Insérer une réponse ne fait pas quitter le texte.
  main.addEventListener("mousedown", (event) => {
    if (event.target.closest("[data-cite]")) event.preventDefault();
  });
  main.addEventListener("click", ({ target }) => {
    // La langue choisie dans l'aperçu y reste après un enregistrement.
    spoken = target.closest("a[target=apercu]")?.lang ?? spoken;
    if (target.closest("#perdus-ferme")) {
      byId("perdus-textes").replaceChildren();
      byId("perdus").hidden = true;
      if (!queue.length) settled();
      return;
    }
    if (target.closest("#etat-voir")) {
      document.dispatchEvent(new CustomEvent("waqf:ouvre", { detail: wrong().dataset.de }));
      wrong().focus();
      return;
    }
    if (target.closest("#etat-encore")) {
      // Reconnectée dans un autre onglet : le jeton de cette page a pu changer.
      load().then((page) => {
        token().content = page.querySelector('meta[name="csrf-token"]').content;
      }).catch(() => {}).finally(send);
      return;
    }
    // Citer la réponse du visiteur là où l'on écrivait, sinon à la fin du premier texte.
    const cite = target.closest("[data-cite]");
    if (!cite) return;
    const texts = [...cite.parentElement.parentElement.querySelectorAll("textarea[data-champ]")];
    const text = texts.find((field) => field.id === lastText) ?? texts[0];
    const [from, to] = text.id === lastText ? [text.selectionStart, text.selectionEnd] : [text.value.length, text.value.length];
    text.setRangeText(cite.dataset.cite, from, to, "end");
    text.dispatchEvent(new Event("input", { bubbles: true }));
    text.focus();
  });
  window.addEventListener("online", () => {
    if (queue.length) send();
  });

  // Partir avec un geste en route : attendre qu'il soit gardé, puis suivre le lien.
  document.addEventListener("click", (event) => {
    const link = event.target.closest("a[href]");
    if (!link || link.target || event.ctrlKey || event.metaKey || event.shiftKey || !queue.length) return;
    event.preventDefault();
    leaving = link.href;
  }, true);
  window.addEventListener("beforeunload", (event) => {
    if (pending()) event.preventDefault();
  });
}
