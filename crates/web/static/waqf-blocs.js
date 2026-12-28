// Changer la forme du bot (P5-T7b) : relier une sortie, ajouter un bloc sur une sortie, retirer un bloc. Ce script montre les choix
// et demande ; `waqf-gestes.js` envoie, un geste à la fois, et remplace la page. Le serveur décide de tout.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const main = byId("main");
  // La palette vit hors de `main` : une page qui arrive pendant qu'elle est ouverte ne la ferme pas.
  const palette = byId("ajouter");
  document.body.append(palette);
  const address = byId("ajouter-adresse");
  // Quel bloc changer (`other`), ou bien où ajouter et avec quelle suite, telle qu'on la voyait ; la sorte demandée ; le rang de cette ouverture de la palette, et si elle attend sa réponse.
  let [place, other, wanted, visit, sending] = [null, null, null, 0, false];

  const ask = (id, body, calls) => document.dispatchEvent(new CustomEvent("waqf:geste", { detail: { id, body, ...calls } }));
  const open = (id) => document.dispatchEvent(new CustomEvent("waqf:ouvre", { detail: id }));
  const wayOf = ({ de, rang }) => byId(`suite-${de}-${rang}`);

  // Les blocs où une sortie peut mener, dans l'ordre de la vue Plan. Ceux d'où l'on vient feraient tourner en rond : montrés, pas offerts.
  const fill = (select) => {
    if (select.options.length > 1) return;
    const next = new Map([...document.querySelectorAll(".bloc")].map((block) => [block.id.slice("bloc-".length), block.dataset.next.split(" ")]));
    const before = new Set([select.dataset.de]);
    for (let size = 0; size !== before.size;) {
      size = before.size;
      for (const [id, targets] of next) if (targets.some((to) => before.has(to))) before.add(id);
    }
    const now = select.value;
    const rows = [...new Set([...document.querySelectorAll("#plan [data-montre]")].map((row) => row.dataset.bloc))];
    const options = rows.filter((id) => id !== select.dataset.de && !("debut" in byId(`fiche-${id}`).dataset)).map((id) => {
      const loops = before.has(id);
      const option = new Option(byId(`fiche-${id}-nom`).textContent.trim() + (loops ? ` (${palette.dataset.boucle})` : ""), id);
      option.disabled = loops;
      return option;
    });
    select.replaceChildren(new Option(palette.dataset.libre, ""), ...options);
    select.value = now;
  };
  for (const near of ["pointerdown", "focusin"]) {
    main.addEventListener(near, ({ target }) => {
      if (target.matches?.("[data-suite]")) fill(target);
    });
  }
  const relink = (select) => {
    const { de, rang, nom, etait } = select.dataset;
    if (select.value === etait) return;
    select.dataset.etait = select.value;
    ask(select.id, { gesture: "link", block: de, exit: rang, name: nom ?? "", was: etait, to: select.value });
  };
  // Du « + » d'une sortie, glissé dans le dessin : d'abord où elle peut mener, puis le bloc choisi. C'est la liste « Mène à », remplie à la souris.
  document.addEventListener("waqf:relier", ({ detail }) => {
    const select = wayOf(detail);
    fill(select);
    detail.offer?.([...select.options].filter((option) => option.value && !option.disabled).map(({ value }) => value));
    if (!detail.vers) return;
    select.value = detail.vers;
    relink(select);
  });
  // Aux flèches, une liste fermée change à chaque touche : le choix part à Entrée, ou en la quittant.
  let [key, swapping] = [null, false];
  for (const near of ["pointerdown", "focusin"]) main.addEventListener(near, () => { key = null; });
  main.addEventListener("keydown", (event) => {
    key = event.key;
    if (key !== "Enter" || !event.target.matches("[data-suite]") || event.target.value === event.target.dataset.etait) return;
    event.preventDefault();
    relink(event.target);
  });
  main.addEventListener("change", ({ target }) => {
    if (target.matches("[data-suite]") && (key === null || key === "Enter" || key === " ")) relink(target);
  });
  main.addEventListener("focusout", ({ target }) => {
    if (!swapping && target.matches("[data-suite]")) relink(target);
  });
  document.addEventListener("waqf:avant", () => { swapping = true; });
  document.addEventListener("waqf:dessin", () => { swapping = false; });

  const [options, search, empty] = ["ajouter-options", "ajouter-cherche", "ajouter-vide"].map(byId);
  const shut = () => palette.close();

  // Une réponse, un article, une liste, un classement : ce que le serveur offre à cet instant. Seule la dernière demande compte.
  let [choices, asking] = [[], null];
  const fold = (text) => text.normalize("NFD").replace(/[\p{M}\u0640]/gu, "").toLowerCase();
  const sift = () => {
    const words = fold(search.value).split(/\s+/).filter(Boolean);
    const found = choices.filter(({ label }) => words.every((word) => fold(label).includes(word)));
    options.replaceChildren(...found);
    options.hidden = !found.length;
    if (found.length && options.selectedIndex < 0) options.selectedIndex = 0;
    const { trouve, introuvable, vide } = empty.dataset;
    empty.textContent = found.length ? `${trouve} : ${found.length}` : choices.length ? introuvable : vide;
  };
  const offer = (kind, now) => {
    asking?.abort();
    choices = [];
    search.value = "";
    options.hidden = true;
    empty.textContent = empty.dataset.charge;
    const req = new XMLHttpRequest();
    asking = req;
    req.open("GET", `/bot/choices?kind=${kind}&flow=${main.querySelector(".etabli").dataset.flow}`);
    req.responseType = "document";
    req.timeout = 20_000;
    req.onerror = req.ontimeout = () => { empty.textContent = empty.dataset.echec; };
    req.onload = () => {
      if (req.status !== 200) {
        empty.textContent = req.status === 401 ? empty.dataset.session : empty.dataset.echec;
        return;
      }
      choices = [...req.response.querySelectorAll("option")].map(({ value, textContent }) => new Option(textContent, value));
      sift();
      // Celui d'aujourd'hui (une sortie : `rang:nom`, le bloc n'en dit que le rang), s'il peut encore servir et que la recherche ne l'écarte pas.
      const current = [...options.options].find(({ value }) => value === now || value.startsWith(`${now}:`));
      if (current) current.selected = true;
    };
    req.send();
  };
  search.addEventListener("input", sift);
  search.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowDown" || options.hidden) return;
    event.preventDefault();
    options.focus();
  });
  options.addEventListener("dblclick", () => byId("ajouter-parmi").requestSubmit());
  options.addEventListener("keydown", (event) => {
    if (event.key !== "Enter") return;
    event.preventDefault();
    byId("ajouter-parmi").requestSubmit();
  });
  const show = (what, form) => {
    wanted = what;
    for (const id of ["ajouter-choix", "ajouter-lien", "ajouter-parmi", "ajouter-image"]) byId(id).hidden = id !== form;
    byId("ajouter-titre").textContent = palette.dataset[other ? "autreTitre" : "titre"];
  };
  // Une image part d'abord seule, puis le serveur en prépare la copie : le bloc n'est demandé qu'ensuite. Fenêtre fermée ou autre fichier
  // choisi entre-temps : l'envoi s'arrête, et une image que rien ne montre s'efface d'elle-même. Copie très lente : le bloc arrive, la
  // vérification le dit.
  const [file, told] = ["ajouter-fichier", "ajouter-image-etat"].map(byId);
  const REFUSED = { 401: "session", 403: "session", 404: "droit", 409: "plein", 413: "lourd", 415: "format", 429: "occupe" };
  const [PAUSE_MS, LOOK_MS, READY_MS] = [1500, 8000, 30_000];
  // L'envoi en cours, à arrêter ; `run` : son rang.
  let [flying, run] = [null, 0];
  const call = (method, url, { body, wait, type }) => new Promise((done) => {
    const req = new XMLHttpRequest();
    flying = req;
    req.open(method, url);
    req.responseType = type ?? "";
    req.timeout = wait;
    if (body) {
      req.setRequestHeader("HX-CSRF", document.querySelector('meta[name="csrf-token"]').content);
      req.setRequestHeader("Content-Type", "application/octet-stream");
    }
    req.onloadend = () => done({ status: req.status, said: req.response });
    req.send(body);
  });
  const halt = () => {
    run += 1;
    flying?.abort();
    flying = null;
  };
  const picture = async (then) => {
    halt();
    const [chosen, mine] = [file.files[0], run];
    const over = () => mine !== run;
    const tell = (key) => { told.textContent = told.dataset[key]; };
    const wrong = (key) => {
      [flying, sending] = [null, false];
      tell(key);
      file.focus();
    };
    if (!chosen) return wrong("aucun");
    if (chosen.size > Number(file.form.dataset.maxOctets)) return wrong("lourd");
    sending = true;
    tell("envoi");
    const send = () => call("POST", "/kb/images", { body: chosen, wait: Number(file.form.dataset.maxMs) });
    let sent = await send();
    if (!over() && sent.status === 403) {
      // Reconnectée dans un autre onglet : le jeton de cette page est celui de la session d'avant.
      const page = await call("GET", window.location.href, { wait: LOOK_MS, type: "document" });
      const token = page.said?.querySelector?.('meta[name="csrf-token"]');
      if (over()) return undefined;
      if (token) document.querySelector('meta[name="csrf-token"]').content = token.content;
      sent = await send();
    }
    if (over()) return undefined;
    if (sent.status !== 201) return wrong(REFUSED[sent.status] ?? "echec");
    const id = sent.said.slice("/media/".length);
    tell("prepare");
    for (const end = performance.now() + READY_MS; performance.now() < end;) {
      const { status, said } = await call("GET", `/kb/images/${id}`, { wait: LOOK_MS });
      if (over()) return undefined;
      if (said === "ready") break;
      if (said === "too_heavy" || said === "unreadable") return wrong("illisible");
      if (status === 401 || status === 404) return wrong(REFUSED[status]);
      await new Promise((done) => { window.setTimeout(done, PAUSE_MS); });
      if (over()) return undefined;
    }
    flying = null;
    told.textContent = "";
    return then(id);
  };
  // Le champ sans refus, avec son aide.
  const clean = () => {
    told.textContent = "";
    byId(`${file.id}-refus`)?.remove();
    file.removeAttribute("aria-invalid");
    file.setAttribute("aria-describedby", "ajouter-image-aide");
  };

  // L'adresse ou le choix part (`from`) ; la fenêtre attend la réponse. Un refus s'y écrit, `again` remettant à jour ce qu'elle savait ;
  // fermée ou servant à autre chose, il s'écrit à l'endroit d'où l'on venait (`back`).
  const request = (from, back, body, again, then) => {
    const mine = visit;
    const here = () => palette.open && visit === mine;
    const leave = () => {
      if (here()) shut();
    };
    sending = true;
    ask(from.id, body, {
      wait: leave,
      refused: () => {
        if (!here()) return back;
        sending = false;
        if (again()) return from.id;
        shut();
        return back;
      },
      then: (calm) => {
        // Restée devant la fenêtre, la personne attend la suite, même si elle a appuyé deux fois.
        const waited = here();
        leave();
        then(calm || waited);
      },
    });
  };
  const add = (kind, image) => {
    const way = wayOf(place);
    if ((sending && image === undefined) || !way) {
      if (!way) shut();
      return;
    }
    const { de, rang, nom, etait } = place;
    const from = [address, options, file].find((field) => !field.closest("form").hidden);
    const body = { gesture: "add", block: de, exit: rang, name: nom ?? "", was: etait, kind, address: image ?? from?.value ?? "" };
    // Le nouveau bloc est là où mène la sortie : on l'ouvre, prêt à écrire.
    const then = (calm) => {
      const id = byId(way.id)?.value;
      if (!id || !calm) return;
      open(id);
      byId(`fiche-${id}`)?.querySelector(".champ:not([data-tue]) > [data-champ]")?.focus();
    };
    if (!from) {
      shut();
      ask(way.id, body, { then });
      return;
    }
    request(from, way.id, body, () => {
      const { etait: now, nom: called } = wayOf(place)?.dataset ?? {};
      // Ce rang est celui d'une autre sortie, ou la liste des fins est d'avant : la fenêtre se ferme, on recommence sur la page à jour.
      if (called !== nom || kind === "end") return false;
      place.etait = now;
      return now !== undefined;
    }, then);
  };

  // Un bouton du bloc : ajouté, on l'écrit ; déplacé, le clavier le suit ; retiré, on reste dans le bloc.
  const rework = ({ id, dataset: { change }, parentElement: { dataset: { de, rang } } }) => {
    ask(id, { gesture: "buttons", block: de, change, rank: rang ?? "", was: byId(id).closest("[data-boutons]").dataset.boutons }, { then: (calm) => {
      const sheet = byId(`fiche-${de}`);
      if (!calm || !sheet) return;
      const labels = [...sheet.querySelectorAll('[data-change="up"]')];
      const to = {
        add: () => labels.at(-1)?.closest("li").querySelector(".champ:not([data-tue]) > [data-champ]"),
        up: () => labels[rang - 1],
        down: () => sheet.querySelectorAll('[data-change="down"]')[Number(rang) + 1],
        remove: () => sheet,
      }[change]();
      // Arrivé en haut ou en bas, son bouton ne sert plus : l'autre sens.
      if (to) (to.disabled ? [...to.parentElement.children].find((other) => !other.disabled) : to).focus();
    } });
  };

  const ready = (kind) => {
    show(kind, "ajouter-image");
    file.value = "";
    clean();
    file.focus();
  };
  // Autre chose pour le même bloc.
  const choose = (from, value) => {
    const { id, de, etait } = other;
    request(from, id, { gesture: "choose", block: de, was: etait, value }, () => {
      other.etait = byId(id)?.dataset.etait;
      return other.etait !== undefined && other.autre !== "end";
    }, (calm) => {
      if (calm) byId(id)?.focus();
    });
  };

  document.addEventListener("click", ({ target }) => {
    const plus = target.closest("[data-ajoute]");
    if (plus) {
      const { etait, nom } = wayOf(plus.dataset).dataset;
      place = { ...plus.dataset, etait, nom };
      // Un bloc qui finit le parcours ne se pose pas entre deux blocs.
      const linked = Boolean(etait);
      for (const choice of palette.querySelectorAll("[data-finit]")) choice.hidden = linked;
      address.value = "";
      other = null;
      show(null, "ajouter-choix");
      [visit, sending] = [visit + 1, false];
      palette.showModal();
      return;
    }
    const kind = target.closest("[data-sorte]");
    if (kind) {
      if ("envoie" in kind.dataset) {
        ready(kind.dataset.sorte);
        return;
      }
      if ("choisit" in kind.dataset) {
        show(kind.dataset.sorte, "ajouter-parmi");
        byId("ajouter-parmi-nom").textContent = kind.querySelector("b").textContent;
        offer(kind.dataset.sorte);
        search.focus();
        return;
      }
      if (!("demande" in kind.dataset)) {
        add(kind.dataset.sorte);
        return;
      }
      show(kind.dataset.sorte, "ajouter-lien");
      byId("ajouter-aide").textContent = kind.dataset.demande;
      address.focus();
      return;
    }
    const swap = target.closest("[data-autre]");
    if (swap) {
      other = { ...swap.dataset, id: swap.id };
      [visit, sending] = [visit + 1, false];
      palette.showModal();
      if (other.autre === "image") {
        ready(other.autre);
        return;
      }
      show(other.autre, "ajouter-parmi");
      byId("ajouter-parmi-nom").textContent = palette.dataset.autreTitre;
      offer(other.autre, other.etait);
      search.focus();
      return;
    }
    const change = target.closest("[data-change]");
    if (change) {
      rework(change);
      return;
    }
    const drop = target.closest("[data-retire]");
    if (!drop) return;
    const from = byId(`fiche-${drop.dataset.de}`).querySelector("[data-origine]")?.dataset.vers;
    ask(drop.id, { gesture: "remove", block: drop.dataset.de, was: drop.dataset.etait }, {
      then: (calm) => {
        if (!calm) return;
        if (from && byId(`bloc-${from}`)) open(from);
        else document.querySelector(".bloc").focus();
      },
    });
  });
  byId("ajouter-lien").addEventListener("submit", (event) => {
    event.preventDefault();
    add(wanted);
  });
  byId("ajouter-parmi").addEventListener("submit", (event) => {
    event.preventDefault();
    if (sending || options.hidden || !options.value) return;
    if (!other) {
      add(wanted);
      return;
    }
    choose(options, options.value);
  });
  file.form.addEventListener("submit", (event) => {
    event.preventDefault();
    if (!sending) picture((image) => (other ? choose(file, image) : add(wanted, image)));
  });
  // Un autre fichier pendant l'envoi : c'est lui que l'on veut.
  file.addEventListener("change", () => {
    if (flying) {
      halt();
      sending = false;
    }
    if (!sending) clean();
  });
  byId("ajouter-ferme").addEventListener("click", shut);
  let fresh = null;
  const renew = () => {
    if (fresh) byId("ajouter-choix").replaceWith(fresh);
    fresh = null;
  };
  palette.addEventListener("close", () => {
    renew();
    asking?.abort();
    halt();
    for (const refusal of palette.querySelectorAll(".champ-refus")) refusal.remove();
    for (const at of palette.querySelectorAll("[aria-invalid]")) for (const name of ["aria-invalid", "aria-describedby"]) at.removeAttribute(name);
    document.dispatchEvent(new CustomEvent("waqf:etat"));
    // La page a pu être remplacée derrière : le bouton d'où l'on venait n'est plus le même élément.
    if (document.activeElement === document.body || palette.contains(document.activeElement)) byId(other?.id ?? `ajoute-${place.de}-${place.rang}`)?.focus();
  });
  // Ce qui peut s'ajouter dépend du parcours, que « Annuler » peut changer ; une palette ouverte garde ce qu'elle montre jusqu'à sa fermeture.
  document.addEventListener("waqf:dessin", () => {
    const next = main.querySelector("#ajouter");
    fresh = next?.querySelector("#ajouter-choix") ?? fresh;
    next?.remove();
    if (!palette.open) renew();
  });
}
