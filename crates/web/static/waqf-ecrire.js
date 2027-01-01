// Écrire sur le bloc lui-même (P5-T18b) : un double clic, ou F2, ouvre le texte là où on le lit. Ce n'est qu'une seconde porte vers le champ
// du panneau (`data-ecrit` donne son numéro) : chaque lettre y va aussitôt, et `waqf-gestes.js` enregistre, refuse ou protège comme d'habitude.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const main = byId("main");
  const [box, area, lang] = ["div", "textarea", "p"].map((name) => document.createElement(name));
  [box.className, box.hidden, area.rows, lang.id] = ["ecrire", true, 1, "ecrire-langue"];
  area.setAttribute("aria-describedby", lang.id);
  // Une petite fenêtre, sans rien bloquer : un lecteur d'écran sait où il est.
  box.setAttribute("role", "dialog");
  box.append(area, lang);
  // Hors de `main` : une page qui arrive pendant que l'on écrit ne prend pas le clavier.
  document.body.append(box);
  // `id` : le champ du panneau ; `before` : ce qu'il contenait ; `wrote` : une lettre y est allée ; `pressed` : le texte visé par le premier clic, le panneau qui s'ouvre
  // pouvant déplacer le dessin avant le second.
  let [at, pressed] = [null, null];

  const spots = (block) => [...block.querySelectorAll("[data-ecrit]")].filter(({ dataset }) => byId(dataset.ecrit));
  const spotOf = ({ id, block }) => spots(byId(block) ?? main).find(({ dataset }) => dataset.ecrit === id);
  const lay = () => {
    const spot = at && spotOf(at);
    const seen = spot?.getBoundingClientRect();
    if (!seen?.width) return false;
    const stage = byId("toile").getBoundingClientRect();
    if (seen.bottom < stage.top || seen.top > stage.bottom || seen.right < stage.left || seen.left > stage.right) return false;
    const wide = Math.max(seen.width, Math.min(220, window.innerWidth - 16));
    const left = document.documentElement.dir === "rtl" ? seen.right - wide : seen.left;
    Object.assign(box.style, { top: `${seen.top}px`, left: `${Math.max(8, Math.min(left, window.innerWidth - wide - 8))}px`, width: `${wide}px` });
    area.style.minHeight = `${seen.height}px`;
    return true;
  };
  const close = (keep) => {
    if (!at) return;
    const [field, { before, wrote }] = [byId(at.id), at];
    at = null;
    box.hidden = true;
    // Rien de tapé, rien à garder ni à remettre.
    if (!field || !wrote) return;
    if (!keep) field.value = before;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  };
  const back = (block) => byId(block)?.focus({ preventScroll: true });
  const panel = (field) => {
    document.dispatchEvent(new CustomEvent("waqf:ouvre", { detail: field.dataset.de }));
    document.dispatchEvent(new CustomEvent("waqf:parle", { detail: field.closest("[data-langue]").dataset.langue }));
    field.focus();
  };
  const open = (spot) => {
    close(true);
    const [field, block] = [byId(spot.dataset.ecrit), spot.closest(".bloc")];
    document.dispatchEvent(new CustomEvent("waqf:lisible", { detail: block }));
    // Un texte refusé, ou écrit aussi par une autre personne, se règle dans le panneau : la raison et le choix y sont.
    if (field.hasAttribute("aria-invalid")) {
      panel(field);
      return;
    }
    at = { id: field.id, block: block.id, before: field.value, wrote: false };
    [area.value, area.lang, area.dir, area.placeholder] = [field.value, field.lang, field.dir, field.placeholder];
    if (field.maxLength > 0) area.maxLength = field.maxLength;
    else area.removeAttribute("maxlength");
    for (const named of [box, area]) named.setAttribute("aria-label", field.labels[0].textContent.trim());
    // Un texte n'a qu'une langue à la fois sous les yeux : dire laquelle.
    lang.textContent = field.closest("[data-langue]").dataset.nomLangue;
    box.hidden = false;
    // Dessin caché par le panneau (fenêtre étroite) : le même texte s'écrit dans le panneau.
    if (!lay()) {
      close(true);
      panel(field);
      return;
    }
    area.focus({ preventScroll: true });
    area.setSelectionRange(area.value.length, area.value.length);
  };

  const single = () => byId(at.id)?.matches("input");
  area.addEventListener("input", () => {
    const field = at && byId(at.id);
    if (!field) return;
    if (field.matches("input") && area.value.includes("\n")) area.value = area.value.replace(/\s*\n\s*/g, " ");
    at.wrote = true;
    field.value = area.value;
    field.dispatchEvent(new Event("input", { bubbles: true }));
    // Une page qui arrive ne se pose pas au milieu d'un texte (`waqf-gestes.js`).
    area.dataset.touche = "";
  });
  area.addEventListener("keydown", (event) => {
    if (!at || event.isComposing) return;
    const { block } = at;
    const [enter, ctrl] = [event.key === "Enter", event.ctrlKey || event.metaKey];
    if (event.key === "Escape") {
      close(false);
      back(block);
    } else if (enter && (ctrl || single())) {
      close(true);
      back(block);
    } else if (event.key === "Tab") {
      // D'un texte du bloc au suivant, puis retour au bloc : le clavier n'est jamais retenu ici.
      const all = spots(byId(block));
      const next = all[all.findIndex(({ dataset }) => dataset.ecrit === at.id) + (event.shiftKey ? -1 : 1)];
      if (next) open(next);
      else {
        close(true);
        back(block);
      }
    } else return;
    event.preventDefault();
    event.stopPropagation();
  });
  area.addEventListener("focusout", () => {
    // Passer à une autre fenêtre n'est pas quitter le texte.
    if (document.hasFocus()) close(true);
  });

  document.addEventListener("click", ({ target, detail }) => {
    if (detail !== 1) return;
    const block = target.closest(".bloc");
    pressed = block && !target.closest("[data-ajoute]") ? { block: block.id, id: target.closest("[data-ecrit]")?.dataset.ecrit } : null;
  }, true);
  document.addEventListener("dblclick", (event) => {
    const block = pressed && byId(pressed.block);
    if (!block || box.contains(event.target) || event.shiftKey || event.ctrlKey || event.metaKey) return;
    const all = spots(block);
    const spot = all.find(({ dataset }) => dataset.ecrit === pressed.id) ?? all[0];
    if (spot) open(spot);
  });
  document.addEventListener("waqf:ecrit", ({ detail }) => {
    const [spot] = spots(byId(`bloc-${detail}`));
    if (spot) open(spot);
  });
  main.addEventListener("keydown", (event) => {
    if (event.key !== "F2" || !event.target.matches(".bloc")) return;
    const [spot] = spots(event.target);
    // Rien à écrire sur ce bloc : F2 ouvre son panneau (`waqf-editeur.js`).
    if (!spot) return;
    event.preventDefault();
    event.stopPropagation();
    open(spot);
  }, true);
  // Le dessin bouge, ou la page vient d'être remplacée : le texte reste sur son bloc, ou se referme en gardant ce qui est écrit.
  let settling = false;
  const follow = () => {
    if (at && !settling && !lay()) close(true);
  };
  document.addEventListener("scroll", follow, true);
  window.addEventListener("resize", follow);
  // Le nouveau dessin ne retrouve son zoom et sa place qu'une fois mesuré (`waqf-canevas.js`).
  document.addEventListener("waqf:dessin", () => {
    settling = true;
    // Le texte a changé ailleurs avant la première lettre : celui d'avant n'écrase pas le nouveau.
    const field = at && !at.wrote && byId(at.id);
    if (field && field.value !== at.before) area.value = at.before = field.value;
    requestAnimationFrame(() => requestAnimationFrame(() => {
      settling = false;
      follow();
    }));
  });
}
