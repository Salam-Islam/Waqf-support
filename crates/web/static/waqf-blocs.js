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
  // Où ajouter et avec quelle suite, telle qu'on la voyait ; la sorte demandée ; le rang de cette ouverture de la palette, et si elle attend sa réponse.
  let [place, wanted, visit, sending] = [null, null, 0, false];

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
    const { de, rang, etait } = select.dataset;
    if (select.value === etait) return;
    select.dataset.etait = select.value;
    ask(select.id, { gesture: "link", block: de, exit: rang, was: etait, to: select.value });
  };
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

  const shut = () => palette.close();
  const show = (what) => {
    wanted = what;
    byId("ajouter-choix").hidden = what !== null;
    byId("ajouter-lien").hidden = what === null;
  };
  const add = (kind) => {
    const way = wayOf(place);
    if (sending || !way) {
      if (!way) shut();
      return;
    }
    const { de, rang, etait } = place;
    const from = byId("ajouter-lien").hidden ? null : address;
    const mine = visit;
    const here = () => palette.open && visit === mine;
    const leave = () => {
      if (here()) shut();
    };
    // L'adresse part avec le bloc ; la palette attend la réponse, où un refus s'écrit.
    if (from) sending = true;
    else shut();
    ask((from ?? way).id, { gesture: "add", block: de, exit: rang, was: etait, kind, address: from?.value ?? "" }, {
      wait: leave,
      refused: () => {
        if (!here()) return way.id;
        sending = false;
        place.etait = wayOf(place)?.dataset.etait ?? etait;
        return from.id;
      },
      then: (calm) => {
        leave();
        // Le nouveau bloc est là où mène la sortie : on l'ouvre, prêt à écrire.
        const id = byId(way.id)?.value;
        if (!id || !calm) return;
        open(id);
        byId(`fiche-${id}`)?.querySelector("[data-champ]")?.focus();
      },
    });
  };

  // Un bouton du bloc : ajouté, on l'écrit ; déplacé, le clavier le suit ; retiré, on reste dans le bloc.
  const rework = ({ id, dataset: { change }, parentElement: { dataset: { de, rang } } }) => {
    ask(id, { gesture: "buttons", block: de, change, rank: rang ?? "", was: byId(id).closest("[data-boutons]").dataset.boutons }, { then: (calm) => {
      const sheet = byId(`fiche-${de}`);
      if (!calm || !sheet) return;
      const labels = [...sheet.querySelectorAll('[data-change="up"]')];
      const to = {
        add: () => labels.at(-1)?.closest("li").querySelector("[data-champ]"),
        up: () => labels[rang - 1],
        down: () => sheet.querySelectorAll('[data-change="down"]')[Number(rang) + 1],
        remove: () => sheet,
      }[change]();
      // Arrivé en haut ou en bas, son bouton ne sert plus : l'autre sens.
      if (to) (to.disabled ? [...to.parentElement.children].find((other) => !other.disabled) : to).focus();
    } });
  };

  document.addEventListener("click", ({ target }) => {
    const plus = target.closest("[data-ajoute]");
    if (plus) {
      const { etait } = wayOf(plus.dataset).dataset;
      place = { ...plus.dataset, etait };
      // Un bloc qui finit le parcours ne se pose pas entre deux blocs.
      const linked = Boolean(etait);
      for (const choice of palette.querySelectorAll("[data-finit]")) choice.hidden = linked;
      address.value = "";
      show(null);
      [visit, sending] = [visit + 1, false];
      palette.showModal();
      return;
    }
    const kind = target.closest("[data-sorte]");
    if (kind) {
      if (!("demande" in kind.dataset)) {
        add(kind.dataset.sorte);
        return;
      }
      show(kind.dataset.sorte);
      byId("ajouter-aide").textContent = kind.dataset.demande;
      address.focus();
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
  byId("ajouter-ferme").addEventListener("click", shut);
  palette.addEventListener("close", () => {
    for (const refusal of palette.querySelectorAll(".champ-refus")) refusal.remove();
    for (const at of palette.querySelectorAll("[aria-invalid]")) for (const name of ["aria-invalid", "aria-describedby"]) at.removeAttribute(name);
    document.dispatchEvent(new CustomEvent("waqf:etat"));
    // La page a pu être remplacée derrière : le bouton d'où l'on venait n'est plus le même élément.
    if (document.activeElement === document.body || palette.contains(document.activeElement)) byId(`ajoute-${place.de}-${place.rang}`)?.focus();
  });
  document.addEventListener("waqf:dessin", () => main.querySelector("#ajouter")?.remove());
}
