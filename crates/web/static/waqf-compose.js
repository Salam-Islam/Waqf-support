// Boutons de mise en forme du champ de réponse (P1-T19c). Ils écrivent dans le texte la syntaxe lue par
// `domain::richtext` : `**gras**`, `- liste`, `[libellé](https://adresse)`. La réponse envoyée reste du texte ; sans
// script, les boutons restent cachés et la syntaxe se tape à la main. Le dialogue « Aperçu de l'email » est ouvert ici.
"use strict";
(() => {
  const field = () => document.getElementById("reply-body");
  // Remplace [start, end[ par `text`, puis sélectionne [from, to[. `insertText` garde l'annulation (Ctrl Z).
  const put = (area, start, end, text, from, to) => {
    area.focus();
    area.setSelectionRange(start, end);
    if (!document.execCommand("insertText", false, text)) area.setRangeText(text, start, end, "end");
    area.setSelectionRange(from, to);
    // `setRangeText` ne lance pas d'événement `input` : la présence est remise à jour ici (P1-T11c).
    syncPresence();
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
  // Collision à l'envoi (P1-T11d) : la demande a changé pendant la saisie. « Recharger en gardant ma réponse » garde le
  // texte pour cet onglet seulement (sessionStorage), recharge la page à jour, puis le remet dans le champ une seule
  // fois. Si le stockage est refusé, la page n'est pas rechargée : le texte reste dans le champ.
  const draftKey = () => `waqf.draft:${location.pathname}`;
  document.addEventListener("click", (event) => {
    const button = event.target instanceof Element ? event.target.closest("#reply-status [data-keep-draft]") : null;
    const area = field();
    if (!button || !area) return;
    try {
      window.sessionStorage.setItem(draftKey(), area.value);
    } catch {
      return;
    }
    location.reload();
  });
  // Le texte n'est effacé qu'une fois remis : si la page rechargée n'a pas de champ (session finie, demande fermée),
  // il attend la prochaine page de cette demande qui en a un, dans cet onglet.
  const restoreDraft = () => {
    const area = field();
    if (!area) return;
    try {
      const kept = window.sessionStorage.getItem(draftKey());
      if (kept === null) return;
      area.value = kept;
      window.sessionStorage.removeItem(draftKey());
    } catch {
      return;
    }
    const status = document.getElementById("reply-status");
    if (status) status.textContent = area.form?.dataset.restored ?? "";
    area.focus();
  };
  // Présence (P1-T11c) : le battement dit « composing » tant que le champ de réponse contient du texte. Un changement
  // part tout de suite (événement `presencechange`), sans attendre le battement suivant.
  const syncPresence = () => {
    const form = document.getElementById("presence");
    const kind = form?.elements.namedItem("kind");
    const area = field();
    if (!(kind instanceof HTMLInputElement) || !area) return;
    const now = area.value.trim() ? "composing" : "viewing";
    if (kind.value === now) return;
    kind.value = now;
    form.dispatchEvent(new Event("presencechange"));
  };
  document.addEventListener("input", (event) => {
    if (event.target === field()) syncPresence();
  });
  document.addEventListener("DOMContentLoaded", () => {
    restoreDraft();
    syncPresence();
    for (const tools of document.querySelectorAll(".reply-tools, .reply-preview")) tools.hidden = false;
    const dialog = document.getElementById("email-preview");
    dialog?.addEventListener("close", () => document.getElementById("email-preview-body")?.replaceChildren());
  });
})();
