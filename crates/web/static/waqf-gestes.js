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
  const KNOWN = 100;
  const queue = [];
  let [busy, tries, timer, leaving, lastText, spoken, swapping, last] = [false, 0, 0, null, null, null, false, null];

  // `was` : ce que le serveur gardait, à notre connaissance ; il refuse d'écraser autre chose.
  const start = (root) => {
    for (const field of fields(root)) field.dataset.was = field.value;
  };
  const typed = (field) => field.value !== field.dataset.was;
  const isNote = ({ field }) => field === "note";
  const ways = () => [...main.querySelectorAll("[data-suite]")];
  const chosen = (way) => way.value !== way.dataset.etait;
  const reverses = ({ gesture }) => gesture === "undo" || gesture === "redo";
  // Ce qui n'est pas dans le bot a son propre « Annuler », tant que la page reste ouverte : les places d'avant de chaque bloc déplacé, et les
  // notes d'avant, depuis le dernier changement du bot ; rendues d'abord, la dernière en premier.
  const places = [];
  // Ce que chaque champ a contenu par cette page même : « Annuler » peut le remettre sans que ce soit le texte d'une autre personne.
  const known = new Map();
  const pending = () => queue.length > 0 || fields().some(typed) || ways().some(chosen);

  // Chaque refus est juste après ce qu'il concerne ; ceux d'une fenêtre fermée ne comptent plus.
  const refusals = () => [...document.querySelectorAll(".champ-refus")].filter((said) => !said.closest("dialog:not([open])"));
  const wrong = () => refusals().map((said) => said.previousElementSibling).find((at) => byId("reglage").contains(at));
  const say = (what) => {
    byId("etat").textContent = byId("etat").dataset[what];
    byId("etat").toggleAttribute("data-attention", !["saving", "saved", "undo", "redo"].includes(what));
    byId("etat-encore").hidden = !["offline", "session"].includes(what);
    byId("etat-voir").hidden = what !== "refused" || !wrong();
  };
  const settled = () => {
    // Un « Annuler » refusé n'a rien laissé à enregistrer : sa raison est sous le bouton.
    if (refusals().some((said) => !said.closest(".reculer")) || !byId("perdus").hidden) say("refused");
    else if (refusals().length) byId("etat").textContent = "";
    else if (fields().some(typed)) byId("etat").textContent = "";
    else say(last === "undo" || last === "redo" ? last : "saved");
  };

  // Un geste de plus : ce qu'a fait la copie d'avant ne se dit plus. Demandé pendant que la page se remplace, il ne la trouve pas.
  const hush = () => byId("copie")?.replaceChildren();
  const accept = (field) => {
    for (const name of ["aria-invalid", "aria-describedby", "data-refuse", "data-conflit"]) field.removeAttribute(name);
    byId(`${field.id}-refus`)?.remove();
    document.dispatchEvent(new CustomEvent("waqf:refus"));
  };
  const show = (field, said) => {
    field.after(said);
    if (!field.matches("button")) field.setAttribute("aria-invalid", "true");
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
    // Le champ peut avoir changé d'élément, ou de rang, depuis le refus.
    const here = () => said.previousElementSibling;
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
        const at = here();
        save(at, true);
        at.focus();
      }), button(byId("perdus").dataset.other, () => {
        const at = here();
        at.value = at.dataset.was;
        accept(at);
        at.focus();
        if (!queue.length) settled();
      }));
      said.append(choices);
    }
    show(field, said);
    document.dispatchEvent(new CustomEvent("waqf:refus"));
    return said;
  };
  // Le bloc ou le réglage a disparu : ce qui y était tapé reste lisible en tête de page, à copier.
  const lose = (field) => {
    const text = document.createElement("p");
    text.dir = "auto";
    text.textContent = field.matches("select") ? field.selectedOptions[0].label : field.value;
    byId("perdus-textes").append(text);
    byId("perdus").hidden = false;
  };

  // Ce que la personne a fait depuis un geste : la réponse ne lui prend le clavier que si elle n'a touché à rien.
  let acts = 0;
  for (const act of ["pointerdown", "keydown", "input"]) document.addEventListener(act, () => { acts += 1; }, true);
  const calm = (item) => item.acts === acts;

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
    for (const { body } of queue) if (body.gesture === "set" && !isNote(body)) [body.was, body.value] = [cited(body.was), cited(body.value)];
    for (const field of main.querySelectorAll('textarea[data-champ]:not([data-champ="note"])')) {
      const [value, was] = [cited(field.value), cited(field.dataset.was)];
      if (value !== field.value) {
        const caret = [field.selectionStart, field.selectionEnd].map((at) => cited(field.value.slice(0, at)).length);
        field.value = value;
        if (field === document.activeElement) field.setSelectionRange(...caret);
      }
      field.dataset.was = was;
    }
  };

  // Un geste en attente part avec le bloc tel qu'on l'a vu. Si seul un autre geste de cette page l'a changé, il part avec le nouveau.
  const seen = (at) => at?.dataset.etait ?? at?.closest("[data-boutons]")?.dataset.boutons;
  const refresh = (page, done) => {
    const aside = new Set([done.id, ...queue.map(({ id }) => id)]);
    const rest = (root) => JSON.stringify([...root.querySelectorAll("[data-champ], [data-suite]")]
      .filter(({ id, dataset }) => dataset.de === done.body.block && !aside.has(id)).map(({ id, dataset }) => [id, dataset.was ?? dataset.etait]));
    if (rest(main) !== rest(page)) return;
    const { block } = done.body;
    for (const item of queue.filter(({ body }) => body.gesture === "buttons" && body.block === block)) {
      item.body.was = seen(page.getElementById(item.id)) ?? item.body.was;
    }
    // Retirés ou copiés ensemble : chacun a son état, séparé par une virgule.
    const renew = (ids, states, now) => states.split(",").map((state, at) => (ids.split(",")[at] === block ? now ?? state : state)).join(",");
    for (const { body } of queue) if (["remove", "into"].includes(body.gesture)) body.was = renew(body.block, body.was, page.getElementById(`retire-${block}`)?.dataset.etait);
    // Une copie demandée juste après l'avoir changé : celle du bloc tel qu'il est maintenant.
    for (const { body } of queue) if ("copied" in body) body.copied = renew(body.source ?? body.block, body.copied, page.getElementById(`fiche-${block}`)?.dataset.sceau);
  };

  // Un bouton du bloc retiré ou déplacé : les champs des autres changent de rang, et ce qui y est tapé les suit.
  const moved = (body) => (id) => {
    const [, block, rank, lang] = id.match(/^champ-(\d+)-button-(\d+)-(.+)$/) ?? [];
    if (body?.gesture !== "buttons" || block !== body.block || body.change === "add") return id;
    const [now, at] = [Number(rank), Number(body.rank)];
    const other = { up: at - 1, down: at + 1 }[body.change];
    const to = body.change === "remove" ? (now === at ? null : now - (now > at)) : now === at ? other : now === other ? at : now;
    return to === null ? "" : `champ-${block}-button-${to}-${lang}`;
  };

  // `done` : le geste que cette page vient de confirmer ; pour son champ, le serveur fait foi (espaces retirés, adresse complétée).
  const swap = async (page, done, alone) => {
    const next = page?.getElementById("main");
    if (!next?.querySelector("#etat")) throw new Error("page inattendue");
    for (const script of next.querySelectorAll("script")) script.remove();
    start(next);
    await released();
    if (done?.body.field === "name") renamed(done.body.was, page.getElementById(done.id)?.value ?? done.body.value);
    const place = moved(done?.body);
    const elsewhere = next.querySelector(".etabli").dataset.flow !== main.querySelector(".etabli").dataset.flow;
    // Annuler un déplacement remet les boutons dans leur ordre : ce qui était tapé là ne va pas sur un autre bouton.
    const boards = (root, { dataset: { de } }) => root.querySelector(`[data-boutons][data-de="${de}"]`)?.dataset.boutons;
    // Un collègue a pu les changer aussi.
    const shuffled = (old) => (!done || reverses(done.body)) && old.dataset.champ.startsWith("button-") && boards(main, old) !== boards(page, old);
    const { gesture, was: before } = done?.body ?? {};
    if (gesture === "set") known.set(done.id, [...(known.get(done.id) ?? []), before, page.getElementById(done.id)?.value].slice(-KNOWN));
    // Les boutons ont changé de rang : leurs textes connus aussi.
    if (gesture === "buttons") known.clear();
    // La note qu'« Annuler » vient de remettre.
    const undone = done?.unplaces && isNote(done.body) && `champ-${done.body.block}-note`;
    for (const old of fields()) {
      const id = place(old.id);
      const field = shuffled(old) ? null : page.getElementById(id);
      // Tapé depuis « Annuler » : ce texte part de ce qu'il a remis, sans conflit avec moi-même. Le texte d'une autre personne, lui, en reste un.
      const own = field && (undone === id || reverses(done?.body ?? {})) && known.get(id)?.includes(field.value);
      const mine = queue.filter((item) => item.id === old.id);
      const [waiting] = mine;
      if (waiting && field && (own || done?.id === old.id)) waiting.body.was = field.value;
      if (!typed(old) && !waiting) continue;
      if (!field) {
        // Son bloc est dans l'autre parcours : ce texte part quand même.
        if (waiting && elsewhere) continue;
        lose(old);
        queue.splice(0, queue.length, ...queue.filter((item) => !mine.includes(item)));
        continue;
      }
      for (const item of mine) item.at = id;
      if (waiting || (!own && done?.id !== old.id)) field.dataset.was = old.dataset.was;
      field.value = old.value;
      const said = byId(`${old.id}-refus`);
      if (!said) continue;
      said.id = `${id}-refus`;
      Object.assign(field.dataset, { refuse: old.dataset.refuse }, "conflit" in old.dataset && { conflit: "" });
      // Déjà lue à voix haute : la remettre ne la redit pas.
      said.querySelector("[role]")?.removeAttribute("role");
      show(field, said);
    }
    for (const item of queue.filter(({ at }) => at)) {
      [item.id, item.body.field] = [item.at, page.getElementById(item.at).dataset.champ];
      delete item.at;
    }
    if (done) refresh(page, done);
    const opened = [...main.querySelectorAll("details[id][open]")].map((details) => details.id);
    for (const id of opened) page.getElementById(id)?.setAttribute("open", "");
    // L'état et les textes perdus restent les mêmes éléments : un lecteur d'écran suit ceux qu'il connaît.
    for (const id of ["etat", "etat-voir", "etat-encore", "perdus", "copie", "groupe-dit", "collegues", "collegues-ici"]) page.getElementById(id).replaceWith(byId(id));
    const frame = next.querySelector("iframe");
    // Sans `ask` : la personne qui modifie ne choisit pas la langue à chaque enregistrement.
    if (frame) {
      frame.src = (spoken ? frame.src.replace(/\blang=[^&]*/, `lang=${spoken}`) : frame.src).replace("&ask=1", "");
      // Demandé par la page seule : le cadre non plus ne prolonge pas la session (`web::bot_preview`).
      if (alone) frame.src += "&alone=1";
      // L'écran que l'on regardait, retrouvé par son bloc.
      const seen = main.querySelector("iframe")?.dataset.bloc;
      if (seen) {
        frame.src += `&block=${seen}`;
        // Gardé tout de suite : un autre geste peut suivre avant que le cadre l'ait dit.
        frame.dataset.bloc = seen;
      }
    }
    const back = spot();
    document.dispatchEvent(new CustomEvent("waqf:avant"));
    // Retirer un champ actif le fait « quitter » : ce n'est pas la personne qui l'a quitté.
    swapping = true;
    // Une suite pas encore confirmée reste telle que la personne l'a choisie.
    for (const old of ways()) if (chosen(old) || queue.some(({ id, body }) => id === old.id && body.gesture === "link")) page.getElementById(old.id)?.replaceWith(old);
    // La raison d'un refus reste lisible le temps des gestes déjà demandés.
    for (const said of main.querySelectorAll(".champ-refus[data-reste]")) {
      const at = page.getElementById(said.id.replace(/-refus$/, ""));
      if (!at || said.dataset.reste === "0") continue;
      said.dataset.reste -= 1;
      said.querySelector("[role]")?.removeAttribute("role");
      show(at, said);
    }
    main.replaceChildren(...next.childNodes);
    if (places.length) byId("annuler").disabled = false;
    swapping = false;
    token().content = page.querySelector('meta[name="csrf-token"]').content;
    done?.kept?.();
    document.dispatchEvent(new CustomEvent("waqf:dessin"));
    back();
  };

  // `fetch` ne rend que du texte ; ici, une page arrive déjà lue (`page`) et une phrase de refus reste du texte (`text`).
  // `alone` : demandé par la page seule, ce qui ne prolonge pas la session.
  const ask = (method, url, body, alone) => new Promise((done, lost) => {
    const req = new XMLHttpRequest();
    req.open(method, url);
    req.timeout = 20_000;
    if (body) req.setRequestHeader("HX-CSRF", token().content);
    if (alone) req.setRequestHeader("X-Waqf-Background", "1");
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
  const load = async (alone) => {
    const { status, page } = await ask("GET", window.location.href, null, alone);
    if (status !== 200 || !page) throw new Error(`page : ${status}`);
    // Droit retiré, ou plus rien en préparation : réessayer n'y changerait rien.
    if (!page.getElementById("etat")) throw new Error("closed");
    return page;
  };

  // La limite de taille et une page trop vieille arrêtent la demande avant qu'une phrase ne soit écrite.
  const why = ({ status, text }) => ({ 400: byId("perdus").dataset.old, 413: byId("perdus").dataset.large })[status] ?? text;

  // Une forme refusée : rien n'est changé, la page à jour si elle ne l'était plus, et la raison là où l'on a demandé. Les autres
  // gestes demandés partent quand même : chacun a sa réponse.
  const shapeRefused = async (item, answer) => {
    const page = answer.status === 409 ? await load() : null;
    // Chaque déplacement parle d'autres blocs, ou d'une autre place : un refus ne vaut que pour lui.
    const same = ({ id, body }) => id === item.id && body.gesture === item.body.gesture && body.gesture !== "place" && !item.unplaces;
    item.kept?.();
    queue.shift();
    if (page) {
      queue.splice(0, queue.length, ...queue.filter((other) => !same(other)));
      await swap(page);
    } else {
      const later = queue.find(same);
      if (later) {
        later.body.was = item.body.was;
        return;
      }
    }
    const place = byId(item.refused?.() ?? item.id);
    // Pour une copie, la phrase du serveur dit quoi refaire.
    const said = page && !("copied" in item.body) ? byId("perdus").dataset.moved : why(answer);
    if (!place || place.closest("#fiche-groupe[hidden]")) {
      // Retiré par une autre personne : l'annonce le dit, sinon la page paraîtrait avoir fait ce que l'on demandait.
      byId("copie").textContent = said;
      byId("copie").dataset.attention = "";
      return;
    }
    if (!page && item.body.gesture === "link") {
      place.dataset.etait = item.body.was;
      if (place.value === item.body.to) place.value = item.body.was;
    }
    refuse(place, said).dataset.reste = queue.length;
    if (calm(item)) place.focus();
  };

  // Un refus : rien n'est écrit, la saisie reste, et la phrase est sous le champ.
  const refused = async (item, answer) => {
    if (item.body.gesture !== "set" || item.unplaces) {
      await shapeRefused(item, answer);
      return;
    }
    if (answer.status === 409) {
      // Changé entre-temps : la page à jour, puis le choix entre les deux textes.
      const page = await load();
      const kept = page.getElementById(item.id)?.value;
      await swap(page);
      const dropped = queue.filter(({ id }) => id === item.id);
      const vain = dropped.map(({ undone }) => undone);
      queue.splice(0, queue.length, ...queue.filter((other) => !dropped.includes(other) && !vain.includes(other) && !reverses(other.body)));
      const field = byId(item.id);
      if (!field) return;
      field.dataset.was = kept;
      if (typed(field)) refuse(field, answer.text, kept);
      return;
    }
    queue.shift();
    // « Annuler » demandé pour ce texte-là : il n'est pas écrit, et le geste d'avant n'a rien demandé.
    queue.splice(0, queue.length, ...queue.filter((other) => other !== item.undone && !reverses(other.body)));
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
    refuse(field, why(answer));
  };

  const failed = (what) => {
    say(what);
    for (const item of queue) item.wait?.();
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
        // Annuler porte sur le dernier geste au moment de l'envoyer : un texte tapé juste avant vient peut-être d'être gardé.
        if (reverses(item.body)) {
          item.body.was = byId(item.id).dataset.was;
          if (!item.body.was || byId(item.id).disabled) {
            queue.shift();
            continue;
          }
        }
        say("saving");
        const answer = await ask("POST", "/bot", new URLSearchParams(item.body));
        if (answer.status === 401 || answer.why) {
          failed("session");
          return;
        }
        if (answer.status === 403) throw new Error("closed");
        if (answer.status === 200) {
          queue.shift();
          last = item.unplaces ? "undo" : item.body.gesture;
          // Un texte quitté qui n'a rien changé n'est pas un geste : « Annuler », demandé pour lui, ne défait pas celui d'avant.
          const [aside, note] = [item.body.gesture === "place" || isNote(item.body), last === "set" && isNote(item.body)];
          if (note) {
            // Ce que le serveur en a gardé, sans les blancs autour, si personne ne l'a changée depuis ; rien de changé, rien à annuler.
            const [mine, shown] = [item.body.value.trim(), answer.page?.getElementById(item.id)?.value];
            const now = shown?.trim() === mine ? shown : mine;
            item.back = { ...item.back, was: now, value: item.body.was };
            if (item.undone) Object.assign(item.undone.body, item.back);
            else if (now === item.body.was) delete item.back;
          }
          const idle = last === "set" && !note && answer.page?.getElementById("annuler")?.dataset.was === byId("annuler").dataset.was;
          if (idle) queue.splice(0, queue.length, ...queue.filter(({ body }) => !reverses(body)));
          if (item.back && !item.undone) places.push(item.back);
          if (!idle && !aside) places.length = 0;
          // C'est gardé. Si la page reçue ne se lit pas, on la redemande en entier plutôt que de montrer un dessin périmé.
          await swap(answer.page, item).then(() => item.then?.(calm(item))).catch(() => window.location.reload());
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

  // Changé par une autre personne, ou dans un autre onglet (`waqf-collegues.js`) : la page se met à jour, sauf au milieu d'un texte, d'une
  // fenêtre ou de l'aperçu. Un geste en route rend déjà la page ; tant qu'elle n'est pas à jour, le battement suivant redemande.
  const immersed = () => {
    const at = document.activeElement;
    return document.querySelector("dialog[open]") || at.matches("iframe") || (at.matches("input:not(#bot-cherche), textarea") && "touche" in at.dataset);
  };
  // Dit une fois par changement : chaque lettre tapée efface la phrase, que chaque battement redirait.
  let postponed = "";
  document.addEventListener("waqf:ailleurs", async ({ detail }) => {
    if (busy || queue.length) return;
    const tell = (what) => {
      if (!byId("etat").hasAttribute("data-attention")) byId("etat").textContent = byId("etat").dataset[what];
    };
    const later = () => {
      if (postponed !== detail) tell({ refus: "barred", session: "ended" }[detail] ?? "later");
      postponed = detail;
    };
    // Session finie : la relire mènerait à la connexion. Le dire suffit, avant que la personne n'écrive pour rien.
    if (detail === "session") {
      later();
      return;
    }
    if (immersed()) {
      later();
      return;
    }
    busy = true;
    try {
      const page = await load(true);
      await released();
      // Elle a pu se mettre à écrire, ou agir, pendant ce temps.
      if (queue.length) return;
      if (immersed()) {
        later();
        return;
      }
      await swap(page, null, true);
      if (byId("perdus").hidden) tell("elsewhere");
      else say("refused");
    } catch (error) {
      // Droit retiré, ou plus aucun parcours : la page ouverte à neuf le montre. Un texte pas encore gardé reste d'abord lisible.
      if (error.message !== "closed") return;
      if (!fields().some(typed)) window.location.reload();
      else if (postponed !== "closed") say("closed");
      postponed = "closed";
    } finally {
      busy = false;
      if (queue.length) send();
    }
  });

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
    // Une note n'est pas dans le bot : « Annuler » la remet comme elle était.
    const back = isNote(body) && { gesture: "set", block: body.block, field: "note", was: body.value, value: body.was };
    queue.push({ id: field.id, body, ...(back && { back }) });
    field.dataset.was = field.value;
    tries = 0;
    send();
  };

  // Relier, ajouter, retirer (`waqf-blocs.js`) : `then` une fois la page à jour, `refused` dit où écrire un refus, `wait` est
  // appelé si le serveur ne répond pas. Un double clic ne demande qu'une fois.
  document.addEventListener("waqf:geste", ({ detail: { id, body, ...calls } }) => {
    const twice = ({ body: other }) => ["gesture", "block", "exit"].every((name) => other[name] === body[name]);
    if (body.gesture !== "link" && body.gesture !== "place" && queue.some(twice)) return;
    const { flow, layer } = document.querySelector(".etabli").dataset;
    accept(byId(id));
    hush();
    queue.push({ id, acts, ...calls, body: { op: crypto.randomUUID(), flow, layer, ...body } });
    tries = 0;
    send();
  });
  // Un refus vient de disparaître avec sa fenêtre.
  document.addEventListener("waqf:etat", () => {
    if (!queue.length && byId("etat").textContent === byId("etat").dataset.refused) settled();
  });

  // Annuler, rétablir : le bloc touché s'ouvre, dans son parcours ; le clavier reste sur le bouton s'il peut encore servir.
  const step = (id) => {
    document.dispatchEvent(new CustomEvent("waqf:recule"));
    const { flow, layer } = document.querySelector(".etabli").dataset;
    const pressed = document.activeElement?.id === id;
    accept(byId(id));
    hush();
    // Un bloc vient d'être déplacé, ou sa note écrite : c'est cela que l'on annule, sans toucher au bot.
    const before = queue.findLast(({ unplaces, undone }) => !unplaces && !undone);
    const back = id === "annuler" && (before ? before.back : places.pop());
    if (back) {
      const again = (calm) => {
        if (calm && pressed && !byId(id).disabled) byId(id).focus();
      };
      const item = { id, acts, then: again, unplaces: true, body: { op: crypto.randomUUID(), flow, layer, ...back } };
      if (before) before.undone = item;
      if (back.places) document.dispatchEvent(new CustomEvent("waqf:places", { detail: item }));
      queue.push(item);
      tries = 0;
      send();
      return;
    }
    const then = (calm) => {
      const { ouvre, flow: now } = document.querySelector(".etabli").dataset;
      const url = new URL(window.location.href);
      if ((url.searchParams.get("flow") ?? flow) !== now) {
        url.searchParams.set("flow", now);
        window.history.replaceState(null, "", url);
      }
      if (!calm) return;
      if (ouvre && byId(`bloc-${ouvre}`)) document.dispatchEvent(new CustomEvent("waqf:ouvre", { detail: ouvre }));
      if (pressed && !byId(id).disabled) byId(id).focus();
    };
    queue.push({ id, acts, then, body: { op: crypto.randomUUID(), gesture: byId(id).dataset.recule, flow, layer } });
    tries = 0;
    send();
  };
  // Dans un texte en cours, Ctrl Z reste celui du navigateur ; ailleurs, il annule le dernier changement du bot.
  document.addEventListener("keydown", (event) => {
    if (!(event.ctrlKey || event.metaKey) || event.altKey || event.isComposing || document.querySelector("dialog[open]")) return;
    const key = /^[a-z]$/i.test(event.key) ? event.key.toLowerCase() : { KeyZ: "z", KeyY: "y" }[event.code];
    const id = key === "y" || (key === "z" && event.shiftKey) ? "retablir" : key === "z" ? "annuler" : null;
    if (!id) return;
    const { target } = event;
    // Un texte retouché, même revenu à son point de départ, garde l'annulation du navigateur.
    if (target.matches("input, textarea") && !(target.matches("[data-champ]") && !typed(target) && !("touche" in target.dataset))) return;
    event.preventDefault();
    if (event.repeat) return;
    document.dispatchEvent(new CustomEvent("waqf:recule"));
    if (byId(id).disabled && !queue.length) return;
    step(id);
  });

  start(main);
  // « change » ne suffit pas : il ne vient pas pour un texte inséré par un bouton, ni pour un champ remis en place par `swap`.
  for (const left of ["change", "focusout"]) {
    main.addEventListener(left, ({ target }) => {
      if (!swapping && target.matches("[data-champ]")) save(target, left === "change" && target.matches("select"));
    });
  }
  main.addEventListener("input", ({ target }) => {
    target.dataset.touche = "";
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
    const recule = target.closest("[data-recule]");
    if (recule) {
      step(recule.id);
      return;
    }
    if (target.closest("#perdus-ferme")) {
      byId("perdus-textes").replaceChildren();
      byId("perdus").hidden = true;
      if (!queue.length) settled();
      return;
    }
    if (target.closest("#etat-voir")) {
      const sheet = wrong().closest("section");
      // La fiche de plusieurs blocs ne porte une raison que tant qu'ils sont choisis : elle est là, au plus cachée par l'aperçu.
      if (sheet.id === "fiche-groupe") byId("reglage").hidden = false;
      else document.dispatchEvent(new CustomEvent("waqf:ouvre", { detail: sheet.id.slice("fiche-".length) }));
      const at = wrong();
      document.dispatchEvent(new CustomEvent("waqf:parle", { detail: at.closest("[data-langue]")?.dataset.langue }));
      at.focus();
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
    const texts = [...cite.parentElement.parentElement.querySelectorAll(".champ:not([data-tue]) > textarea[data-champ]")];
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
