// Boutons de mise en forme du champ de réponse (P1-T19c). Ils écrivent dans le texte la syntaxe lue par
// `domain::richtext` : `**gras**`, `- liste`, `[libellé](https://adresse)`. La réponse envoyée reste du texte ; sans
// script, les boutons restent cachés et la syntaxe se tape à la main.
"use strict";
(() => {
  const field = () => document.getElementById("reply-body");
  // Remplace [start, end[ par `text`, puis sélectionne [from, to[. `insertText` garde l'annulation (Ctrl Z).
  const put = (area, start, end, text, from, to) => {
    area.focus();
    area.setSelectionRange(start, end);
    if (!document.execCommand("insertText", false, text)) area.setRangeText(text, start, end, "end");
    area.setSelectionRange(from, to);
  };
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
    const area = field();
    if (button && area && Object.hasOwn(actions, button.dataset.format)) actions[button.dataset.format](area);
  });
  // Ctrl B (Cmd B sur Mac) dans le champ : gras. La touche est lue aussi par sa position (clavier arabe).
  document.addEventListener("keydown", (event) => {
    const key = (event.key || "").toLowerCase();
    const isB = key === "b" || (!/^[a-z]$/.test(key) && event.code === "KeyB");
    if (!isB || !(event.ctrlKey || event.metaKey) || event.altKey || event.shiftKey || event.isComposing) return;
    if (event.target !== field()) return;
    event.preventDefault();
    actions.bold(event.target);
  });
  document.addEventListener("DOMContentLoaded", () => {
    for (const tools of document.querySelectorAll(".reply-tools")) tools.hidden = false;
  });
})();
