// Plusieurs blocs du bot à la fois (P5-T7d3) : Maj ou Ctrl et un clic, un cadre tracé avec Maj, ou au clavier. Ce script tient le choix, le
// marque (`data-groupe`) et montre sa fiche ; déplacer est à `waqf-canevas.js`, copier et retirer à `waqf-blocs.js`.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const main = byId("main");
  // Gardés quand un geste remplace la page ; `last` : le bloc où le clavier revient.
  // `name` : celui que l'on tapait pour un sous-parcours.
  let [ids, last, net, open, name] = [new Set(), null, null, false, ""];
  const idOf = (block) => block.id.slice("bloc-".length);
  const blocks = () => [...main.querySelectorAll(".bloc")];

  const show = () => {
    const [many, panel, sheet] = [ids.size > 1, byId("reglage"), byId("fiche-groupe")];
    for (const block of blocks()) {
      const mine = many && ids.has(idOf(block));
      block.toggleAttribute("data-groupe", mine);
      if (many) block.setAttribute("aria-selected", mine);
    }
    sheet.hidden = !many;
    const said = many ? sheet.querySelector("h2").firstChild.textContent + ids.size : "";
    if (byId("groupe-dit").textContent !== said) byId("groupe-dit").textContent = said;
    if (!many) return;
    for (const other of panel.querySelectorAll("section")) other.hidden = other !== sheet;
    byId("langue-textes").hidden = true;
    if (byId("cote-bloc")) byId("cote-bloc").hidden = false;
    delete panel.dataset.genre;
    byId("groupe-nombre").textContent = ids.size;
    for (const push of sheet.querySelectorAll("[data-pousse]")) [push.dataset.de] = ids;
  };
  // Un autre choix : la raison d'un refus ne vaut que pour les blocs d'avant.
  const forget = () => {
    for (const said of byId("fiche-groupe").querySelectorAll(".champ-refus")) said.remove();
    for (const at of ["aria-invalid", "aria-describedby"]) byId("groupe-sous-nom")?.removeAttribute(at);
    document.dispatchEvent(new CustomEvent("waqf:etat"));
  };
  const drop = () => {
    if (ids.size) forget();
    ids.clear();
    show();
  };
  const leave = () => {
    drop();
    byId("reglage").hidden = true;
    // Plus rien n'est choisi : « Bloc » ne montrerait rien.
    if (byId("cote-bloc")) byId("cote-bloc").hidden = true;
    for (const block of blocks()) block.setAttribute("aria-selected", "false");
  };
  // Un seul bloc n'est pas un groupe : c'est le bloc choisi, comme par un clic.
  const settle = () => {
    if (ids.size > 1) {
      forget();
      show();
      byId("reglage").hidden = false;
      return;
    }
    const [only] = ids;
    drop();
    (byId(`bloc-${only}`) ?? byId("reglage-ferme")).click();
  };
  const begin = () => {
    const chosen = !ids.size && !byId("reglage").hidden && blocks().find((block) => block.getAttribute("aria-selected") === "true");
    if (chosen) ids.add(idOf(chosen));
  };
  const toggle = (block) => {
    begin();
    last = idOf(block);
    if (!ids.delete(last)) ids.add(last);
    settle();
  };

  main.addEventListener("click", (event) => {
    const { target } = event;
    const block = (event.shiftKey || event.ctrlKey || event.metaKey) && !target.closest("[data-ajoute]") && target.closest(".bloc");
    const closes = ids.size && target.closest("#reglage-ferme");
    if (closes || block) event.stopPropagation();
    if (closes) {
      leave();
      byId(`bloc-${last}`)?.focus();
    } else if (block) toggle(block);
    else if (ids.size && target.closest('[data-vue]:not([data-vue="dessin"])')) leave();
  }, true);
  main.addEventListener("keydown", (event) => {
    const { target, key } = event;
    if (event.isComposing || event.altKey) return;
    if (key === "Escape" && net) {
      cancel();
      return;
    }
    const [block, command] = [target.matches(".bloc"), event.ctrlKey || event.metaKey];
    const all = block && command && !event.shiftKey && (/^[a-z]$/i.test(key) ? key.toLowerCase() === "a" : event.code === "KeyA");
    const one = block && !command && event.shiftKey && key === " ";
    // Échap, pendant que l'on déplace un bloc, est à `waqf-canevas.js`.
    const quit = key === "Escape" && ids.size && !("tire" in byId("toile").dataset);
    if (!all && !one && !quit) return;
    event.preventDefault();
    event.stopPropagation();
    if (quit) {
      leave();
      byId(`bloc-${last}`)?.focus();
    } else if (one) toggle(target);
    else {
      last = idOf(target);
      ids = new Set(blocks().map(idOf));
      settle();
    }
  }, true);

  // Un cadre tracé dans le vide, avec Maj : les blocs qu'il touche rejoignent le choix.
  const cancel = () => {
    net?.box.remove();
    net = null;
  };
  const frame = ({ clientX, clientY }) => {
    const [left, top] = [Math.min(net.x, clientX), Math.min(net.y, clientY)];
    return { left, top, right: Math.max(net.x, clientX), bottom: Math.max(net.y, clientY) };
  };
  main.addEventListener("pointerdown", (event) => {
    const { target, shiftKey, button, pointerType } = event;
    const stage = target.closest("#toile");
    if (!shiftKey || button !== 0 || pointerType !== "mouse" || !stage || target.closest(".bloc")) return;
    // Sur la barre de défilement, on défile.
    if (target === stage && (event.offsetX > stage.clientWidth || event.offsetY > stage.clientHeight)) return;
    cancel();
    event.stopPropagation();
    event.preventDefault();
    net = { x: event.clientX, y: event.clientY, box: document.createElement("div") };
    net.box.className = "lasso";
    document.body.append(net.box);
  }, true);
  document.addEventListener("pointermove", (event) => {
    // Relâché là où la page ne le voit pas : abandonné.
    if (event.buttons === 0) cancel();
    if (!net) return;
    const { left, top, right, bottom } = frame(event);
    Object.assign(net.box.style, { left: `${left}px`, top: `${top}px`, width: `${right - left}px`, height: `${bottom - top}px` });
  });
  for (const end of ["pointerup", "pointercancel"]) {
    document.addEventListener(end, (event) => {
      if (!net) return;
      const { left, top, right, bottom } = frame(event);
      cancel();
      const touched = end === "pointerup" ? blocks().filter((block) => {
        const at = block.getBoundingClientRect();
        return at.left < right && at.right > left && at.top < bottom && at.bottom > top;
      }).map(idOf) : [];
      if (!touched.length) return;
      begin();
      for (const id of touched) ids.add(id);
      last = touched[0];
      settle();
    });
  }

  // Un bloc choisi autrement : il est seul. Des copies viennent d'arriver : ce sont elles, prêtes à déplacer.
  document.addEventListener("waqf:choisi", drop);
  document.addEventListener("waqf:groupe", ({ detail }) => {
    [last] = detail;
    // La liste ne montre pas plusieurs blocs choisis : le premier seul.
    if (!byId("toile").getClientRects().length) {
      document.dispatchEvent(new CustomEvent("waqf:ouvre", { detail: last }));
      return;
    }
    ids = new Set(detail);
    settle();
    byId(`bloc-${last}`)?.focus();
  });
  document.addEventListener("waqf:avant", () => {
    open = !byId("reglage").hidden;
    name = byId("groupe-sous-nom")?.value ?? "";
  });
  document.addEventListener("waqf:dessin", () => {
    if (!ids.size) return;
    ids = new Set([...ids].filter((id) => byId(`bloc-${id}`)));
    if (ids.size < 2) ids.clear();
    else if (byId("groupe-sous-nom")) byId("groupe-sous-nom").value = name;
    show();
    // Retirés : rien d'autre ne s'ouvre à leur place.
    byId("reglage").hidden = !ids.size || !open;
  });
}
