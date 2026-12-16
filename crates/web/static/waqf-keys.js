// Raccourcis clavier de l'inbox et d'une conversation (SPEC F-INBOX-4). Actifs seulement sur les pages qui portent le
// dialogue d'aide `#shortcuts-help`. WCAG 2.1.4 : des raccourcis à un seul caractère doivent pouvoir être désactivés ;
// l'aide (ouverte par un bouton visible) contient la case qui le fait. Le choix est gardé dans localStorage (`off`).
"use strict";
(() => {
  const STORAGE_KEY = "waqf.shortcuts";
  function stored() {
    try {
      return window.localStorage.getItem(STORAGE_KEY) !== "off";
    } catch {
      return true; // stockage refusé : raccourcis actifs, choix valable pour cette page seulement
    }
  }
  function remember(on) {
    try {
      if (on) window.localStorage.removeItem(STORAGE_KEY);
      else window.localStorage.setItem(STORAGE_KEY, "off");
    } catch {
      // stockage refusé : le choix reste en mémoire jusqu'au rechargement
    }
  }
  document.addEventListener("DOMContentLoaded", () => {
    const dialog = document.getElementById("shortcuts-help");
    const toggle = document.getElementById("shortcuts-enabled");
    const opener = document.getElementById("shortcuts-open");
    if (!(dialog instanceof HTMLDialogElement) || !(toggle instanceof HTMLInputElement) || !opener) return;
    let on = stored();
    toggle.checked = on;
    toggle.addEventListener("change", () => {
      on = toggle.checked;
      remember(on);
    });
    const openHelp = () => {
      toggle.checked = on;
      dialog.showModal();
    };
    opener.addEventListener("click", openHelp);

    // Menus « Reporter » (P1-T20b) et du profil (P1-T20d) : Échap les ferme et rend le focus à son bouton ; un clic ailleurs le ferme aussi.
    document.addEventListener("keydown", (event) => {
      const menu = event.key === "Escape" ? document.querySelector("details:is(.snooze-menu, .profile-menu)[open]") : null;
      if (!menu) return;
      menu.open = false;
      menu.querySelector("summary")?.focus();
      event.preventDefault();
    });
    document.addEventListener("click", (event) => {
      for (const menu of document.querySelectorAll("details:is(.snooze-menu, .profile-menu)[open]")) {
        if (event.target instanceof Node && !menu.contains(event.target)) menu.open = false;
      }
    });
    // Après un choix refusé (version périmée), le menu ne reste pas ouvert par-dessus le message.
    document.addEventListener("htmx:after:request", (event) => {
      const menu = event.target instanceof Element ? event.target.closest("details.snooze-menu") : null;
      if (menu) menu.open = false;
    });

    // Déplace le focus d'un lien de conversation à l'autre (sans boucler), ou sur le premier (j) / dernier (k).
    function move(step) {
      const links = Array.from(document.querySelectorAll(".conversation a"));
      if (links.length === 0) return false;
      const at = links.indexOf(document.activeElement);
      const next = at < 0 ? (step > 0 ? 0 : links.length - 1) : Math.min(Math.max(at + step, 0), links.length - 1);
      const target = links[next];
      target.focus();
      target.scrollIntoView({ block: "nearest" });
      return true;
    }
    const focusById = (id) => {
      const element = document.getElementById(id);
      element?.focus();
      return element !== null;
    };
    // Clique le bouton de la page qui porte cette touche (e : résoudre, z : reporter ou réveiller), sans répétition.
    function press(event, key) {
      const button = document.querySelector(`button[data-shortcut="${key}"]`);
      if (event.repeat || !button) return false;
      button.click();
      return true;
    }

    document.addEventListener("keydown", (event) => {
      if (!on || event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.isComposing) return;
      if (document.querySelector("dialog[open]")) return;
      const target = event.target;
      if (target instanceof Element && (target.closest("input, textarea, select") || target.isContentEditable)) return;
      let acted = false;
      switch (event.key) {
        case "j":
          acted = move(1);
          break;
        case "k":
          acted = move(-1);
          break;
        case "r":
          acted = focusById("reply-body");
          break;
        case "a":
          acted = focusById("triage-assignee");
          break;
        case "e":
          acted = press(event, "e");
          break;
        case "z":
          acted = press(event, "z");
          break;
        case "p":
          acted = focusById("triage-priority");
          break;
        case "t":
          acted = focusById("triage-tag");
          break;
        case "?":
          openHelp();
          acted = true;
          break;
        default:
          break;
      }
      if (acted) event.preventDefault();
    });
  });
})();
