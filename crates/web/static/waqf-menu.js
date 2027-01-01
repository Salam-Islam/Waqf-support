// Le clic droit sur un bloc du bot (P5-T18b), ou un clic sur une flèche (T18c) : ce que l'on peut en faire, avec la touche. La touche « menu » et Maj F10 l'ouvrent aussi. Chaque action
// est celle du clavier ou du panneau : `waqf-blocs.js` et `waqf-ecrire.js` la font.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const main = byId("main");
  const menu = byId("bloc-menu");
  // Hors de `main` : une page qui arrive ne le ferme pas.
  document.body.append(menu);
  // `at` : la flèche visée, sa sortie ; `null` : un bloc.
  let [id, at] = [null, null];
  const rows = () => [...menu.querySelectorAll("button")].filter((row) => !row.hidden);
  const shut = (back) => {
    if (menu.hidden) return;
    menu.hidden = true;
    for (const grip of main.querySelectorAll("[data-prise-de][data-ouvert]")) delete grip.dataset.ouvert;
    if (back) byId(`bloc-${id}`)?.focus({ preventScroll: true });
  };
  main.addEventListener("contextmenu", (event) => {
    const block = event.target.closest(".bloc");
    if (!block) return;
    event.preventDefault();
    // Un bloc hors du groupe choisi est seul concerné ; dans le groupe, l'action vaut pour tous.
    const many = "groupe" in block.dataset;
    if (!many) block.click();
    id = block.id.slice("bloc-".length);
    const has = {
      ecrit: !many && [...block.querySelectorAll("[data-ecrit]")].some(({ dataset }) => byId(dataset.ecrit)),
      ouvre: !many,
      ajoute: !many && Boolean(byId(`fiche-${id}`).querySelector("[data-suite]")),
      colle: !many && Boolean(byId(`fiche-${id}`).querySelector("[data-suite]")),
      double: many || Boolean(byId(`double-${id}`)),
      copie: many || Boolean(byId(`copie-${id}`)),
      retire: !many && Boolean(byId(`retire-${id}`)),
      "retire-tous": many,
    };
    at = null;
    // Au clavier, sous le bloc ; à la souris, sous elle.
    const place = block.getBoundingClientRect();
    show(has, event.clientX || event.clientY ? [event.clientX, event.clientY] : [place.left + 12, place.top + 32]);
  });
  // Toujours en entier dans la page.
  const show = (has, [x, y]) => {
    for (const row of menu.querySelectorAll("button")) row.hidden = !has[row.dataset.fais];
    menu.hidden = false;
    const rtl = document.documentElement.dir === "rtl";
    const left = rtl ? x - menu.offsetWidth : x;
    menu.style.left = `${Math.max(8, Math.min(left, window.innerWidth - menu.offsetWidth - 8))}px`;
    menu.style.top = `${Math.max(8, Math.min(y, window.innerHeight - menu.offsetHeight - 8))}px`;
    rows()[0]?.focus();
  };
  for (const near of ["click", "contextmenu"]) {
    main.addEventListener(near, (event) => {
      const grip = event.target.closest("[data-prise-de]");
      if (!grip) return;
      event.preventDefault();
      const { priseDe: de, priseRang: rang } = grip.dataset;
      [id, at] = [de, { de, rang }];
      grip.dataset.ouvert = "";
      show({ insere: true, delie: true }, [event.clientX, event.clientY]);
    });
  }
  menu.addEventListener("contextmenu", (event) => event.preventDefault());
  menu.addEventListener("click", ({ target }) => {
    const what = target.closest("[data-fais]")?.dataset.fais;
    if (!what) return;
    shut(true);
    if (what === "ouvre") document.dispatchEvent(new CustomEvent("waqf:ouvre", { detail: id }));
    else if (what === "ecrit") document.dispatchEvent(new CustomEvent("waqf:ecrit", { detail: id }));
    else document.dispatchEvent(new CustomEvent("waqf:fais", { detail: { id, what, at } }));
  });
  menu.addEventListener("keydown", (event) => {
    const [all, { key }] = [rows(), event];
    const now = all.indexOf(document.activeElement);
    const to = { ArrowDown: all[(now + 1) % all.length], ArrowUp: all.at(now - 1), Home: all[0], End: all.at(-1) }[key];
    if (key === "Escape" || key === "Tab") shut(true);
    else if (to) to.focus();
    else return;
    event.preventDefault();
    event.stopPropagation();
  });
  document.addEventListener("pointerdown", ({ target }) => {
    if (!menu.contains(target)) shut(false);
  }, true);
  menu.addEventListener("focusout", ({ relatedTarget }) => {
    if (relatedTarget && !menu.contains(relatedTarget)) shut(false);
  });
  document.addEventListener("waqf:dessin", () => {
    main.querySelector("#bloc-menu")?.remove();
    // Une flèche se désigne par le rang de sa sortie, qui a pu changer.
    if (at || !byId(`bloc-${id}`)) shut(Boolean(at));
  });
}
