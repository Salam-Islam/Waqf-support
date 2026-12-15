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
  // Brouillon de l'onglet (P1-T11d, P1-T20) : le texte du champ est gardé dans le `sessionStorage` de l'onglet, par
  // demande, à chaque saisie. Il survit donc à toute action qui recharge la page (priorité, assignation, langue,
  // « Recharger en gardant ma réponse », F5) et il est remis dans le champ au chargement. Il est effacé quand l'envoi
  // est accepté ; le texte envoyé est alors gardé à part jusqu'à l'échéance de l'annulation, pour qu'« Annuler l'envoi »
  // le remette dans le champ. Si le stockage est refusé, rien n'est gardé (comportement d'avant).
  const draftKey = () => `waqf.draft:${location.pathname}`;
  const sentKey = () => `waqf.sent:${location.pathname}`;
  const staleKey = () => `waqf.stale:${location.pathname}`;
  const store = {
    get: (key) => {
      try {
        return window.sessionStorage.getItem(key);
      } catch {
        return null;
      }
    },
    set: (key, value) => {
      try {
        if (value) window.sessionStorage.setItem(key, value);
        else window.sessionStorage.removeItem(key);
        return true;
      } catch {
        return false;
      }
    },
  };
  document.addEventListener("input", (event) => {
    if (event.target === field()) store.set(draftKey(), event.target.value);
  });
  // Collision à l'envoi : le texte est déjà gardé ; s'il ne peut pas l'être, la page n'est pas rechargée.
  document.addEventListener("click", (event) => {
    const button = event.target instanceof Element ? event.target.closest("#reply-status [data-keep-draft]") : null;
    const area = field();
    if (!button || !area) return;
    if (store.set(draftKey(), area.value) && store.set(staleKey(), "1")) location.reload();
  });
  // Réponse du serveur : `HX-Redirect` veut dire « accepté » (réponse mise en file, ou envoi annulé).
  document.addEventListener("htmx:after:request", (event) => {
    const ctx = event.detail?.ctx;
    const source = ctx?.sourceElement;
    if (!(source instanceof Element) || !ctx.response || ctx.response.status >= 400) return;
    if (!ctx.response.headers?.get("HX-Redirect")) return;
    const area = field();
    if (source.closest("form.reply") && area) {
      store.set(sentKey(), area.value);
      store.set(draftKey(), "");
      area.value = "";
    } else if (source.closest("form[data-hide-after-ms]")) {
      const sent = store.get(sentKey()) ?? "";
      const draft = store.get(draftKey()) ?? "";
      store.set(draftKey(), draft && sent ? `${sent}\n\n${draft}` : sent || draft);
      store.set(sentKey(), "");
    }
  });
  // Au chargement : le texte gardé revient dans le champ (s'il est vide), sans message, sauf après une collision où il
  // faut relire les nouveaux messages. Sans bouton « Annuler l'envoi » sur la page, le texte envoyé est oublié.
  const restoreDraft = () => {
    if (!document.querySelector("form[data-hide-after-ms]")) store.set(sentKey(), "");
    const area = field();
    const kept = store.get(draftKey());
    if (!area || !kept || area.value) return;
    area.value = kept;
    const status = document.getElementById("reply-status");
    if (status && store.get(staleKey())) status.textContent = area.form?.dataset.restored ?? "";
    store.set(staleKey(), "");
    area.focus();
    area.setSelectionRange(kept.length, kept.length);
  };
  document.addEventListener("DOMContentLoaded", () => {
    restoreDraft();
    for (const tools of document.querySelectorAll(".reply-tools, .reply-preview")) tools.hidden = false;
    const dialog = document.getElementById("email-preview");
    dialog?.addEventListener("close", () => document.getElementById("email-preview-body")?.replaceChildren());
  });
})();
