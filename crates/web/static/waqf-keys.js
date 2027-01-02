// Raccourcis clavier de l'inbox et d'une conversation (SPEC F-INBOX-4). Actifs seulement sur les pages qui portent le
// dialogue d'aide `#shortcuts-help`. WCAG 2.1.4 : des raccourcis à un seul caractère doivent pouvoir être désactivés ;
// l'aide (ouverte par un bouton visible) contient la case qui le fait. Le choix est gardé dans localStorage (`off`).
"use strict";
(() => {
  // Touche d'un raccourci : la lettre écrite, ou, avec un clavier qui n'écrit pas en lettres latines (arabe), celle de la même place
  // sur un clavier latin (« ت » est sur J, « ظ » sur « / »). Même règle dans waqf-search.js.
  const keyOf = (event) => {
    if (/^[\x00-\x7f]/.test(event.key)) return event.key;
    if (event.key === "؟") return "?";
    if (event.shiftKey) return "";
    return event.code === "Slash" ? "/" : (/^Key([A-Z])$/.exec(event.code)?.[1].toLowerCase() ?? "");
  };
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
  // Liste (P1-T22c, DIRECTION §2) : toujours ouverte quand elle est seule. À côté d'une demande ou d'une réponse type : ouverte dès 62rem, repliée
  // en dessous (la navigation reste) ; le dernier choix de la personne est gardé (`waqf.volet`), sauf au téléphone, où elle
  // est repliée d'office. Renvoie la bascule.
  function setupVolet() {
    const screen = document.querySelector(".screen");
    const fold = document.getElementById("volet-fold");
    if (!screen || !fold) return null;
    screen.classList.add("volet-js");
    if (!screen.matches(".demande, .ouverte")) return null;
    const wide = window.matchMedia("(min-width: 62rem)");
    const narrow = window.matchMedia("(max-width: 47.9375rem)");
    let chosen = null;
    try {
      chosen = window.localStorage.getItem("waqf.volet");
    } catch {
      // stockage refusé : l'état par défaut de la largeur
    }
    const apply = (folded) => {
      screen.classList.toggle("plie", folded);
      fold.setAttribute("aria-expanded", String(!folded));
    };
    const initial = () => {
      if (narrow.matches) return true;
      if (chosen === "plie" || chosen === "ouvert") return chosen === "plie";
      return !wide.matches;
    };
    apply(initial());
    wide.addEventListener("change", () => apply(initial()));
    narrow.addEventListener("change", () => apply(initial()));
    const toggle = () => {
      const folded = !screen.classList.contains("plie");
      apply(folded);
      // Un menu resté ouvert dans la liste cachée prendrait le prochain Échap.
      for (const menu of document.querySelectorAll("#liste details[data-menu][open]")) menu.open = false;
      if (narrow.matches) return;
      chosen = folded ? "plie" : "ouvert";
      try {
        window.localStorage.setItem("waqf.volet", chosen);
      } catch {
        // stockage refusé : le choix vaut pour cette page
      }
    };
    fold.addEventListener("click", toggle);
    return () => {
      toggle();
      fold.focus();
    };
  }
  // Menu du téléphone (P2-T12b) : le navigateur l'ouvre et le ferme seul (`popover`). Il se ferme aussi quand la fenêtre
  // s'élargit, et avant la palette ou l'aide, pour que le focus revienne à son bouton quand elles se ferment.
  function setupRailMenu() {
    const menu = document.getElementById("rail-plus");
    if (!menu?.hidePopover) return;
    const close = () => {
      if (menu.matches(":popover-open")) menu.hidePopover();
    };
    window.matchMedia("(max-width: 47.9375rem)").addEventListener("change", close);
    const dialogs = (event) => {
      if (event.target instanceof Element && event.target.closest("#palette-open, #shortcuts-open")) close();
    };
    menu.addEventListener("click", dialogs, true);
    document.addEventListener("keydown", (event) => {
      if (event.key === "?" || ((event.ctrlKey || event.metaKey) && event.key.toLowerCase() === "k")) close();
    }, true);
    // Le profil resté ouvert dans le menu fermé prendrait le prochain Échap.
    menu.addEventListener("toggle", (event) => {
      const profile = menu.querySelector("details[open]");
      if (event.target === menu && event.newState === "closed" && profile) profile.open = false;
    });
  }
  // Panneau d'une demande (P1-T22b) : ouvert d'office dès 85rem, où le dernier choix est gardé (`waqf.fiche`) ; en dessous
  // il passe par-dessus la page : fermé d'office, Échap le referme.
  function setupFiche() {
    const fiche = document.getElementById("fiche");
    const button = fiche?.querySelector("summary");
    if (!(fiche instanceof HTMLDetailsElement) || !button) return;
    const wide = window.matchMedia("(min-width: 85rem)");
    let folded = false;
    try {
      folded = window.localStorage.getItem("waqf.fiche") === "plie";
    } catch {
      // stockage refusé : l'état par défaut de la largeur
    }
    const initial = () => (fiche.open = wide.matches && !folded);
    initial();
    wide.addEventListener("change", initial);
    button.addEventListener("click", () => {
      if (!wide.matches) return;
      folded = fiche.open;
      try {
        window.localStorage.setItem("waqf.fiche", folded ? "plie" : "ouvert");
      } catch {
        // stockage refusé : le choix vaut pour cette page
      }
    });
    document.addEventListener("keydown", (event) => {
      if (event.key !== "Escape" || event.defaultPrevented || wide.matches || !fiche.open) return;
      if (document.querySelector("dialog[open], details[data-menu][open], :popover-open")) return;
      fiche.open = false;
      button.focus();
    });
  }
  document.addEventListener("DOMContentLoaded", () => {
    setupFiche();
    setupRailMenu();
    let toggleVolet = null;
    try {
      toggleVolet = setupVolet();
    } catch {
      // navigateur trop ancien : le volet reste ouvert, les autres raccourcis marchent
    }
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

    // Menus (`data-menu` : « Passer à », « Mettre en pause », profil…) : Échap les ferme et rend le focus à son bouton ; un clic ailleurs le ferme aussi.
    document.addEventListener("keydown", (event) => {
      const menu = event.key === "Escape" ? document.querySelector("details[data-menu][open]") : null;
      // Une fenêtre ouverte par-dessus (palette, aide) se ferme d'abord.
      if (!menu || document.querySelector("dialog[open]")) return;
      menu.open = false;
      grip(menu)?.focus();
      event.preventDefault();
    });
    document.addEventListener("click", (event) => {
      // Un choix cliqué dans la palette peut ouvrir un menu : ce clic-là n'est pas « ailleurs ».
      if (event.target instanceof Element && event.target.closest("#palette")) return;
      for (const menu of document.querySelectorAll("details[data-menu][open]")) {
        if (event.target instanceof Node && !menu.contains(event.target)) menu.open = false;
      }
    });
    // Le bouton qui ouvre un menu ; au téléphone, « Passer à » et « Mettre en pause » s'ouvrent depuis « … » (P1-T29).
    const grip = (menu) => {
      const own = menu.querySelector("summary");
      return own.checkVisibility() ? own : document.querySelector("#menu-autres > summary");
    };
    document.addEventListener("click", ({ target }) => {
      const wanted = target instanceof Element && document.getElementById(target.closest("[data-menu-ouvre]")?.dataset.menuOuvre ?? "");
      if (!wanted) return;
      // L'autre se ferme d'abord : son ouverture, encore en file, refermerait celui-ci.
      target.closest("details").open = false;
      wanted.open = true;
    });
    // Un outil du clavier, rangé sous le profil, s'ouvre par-dessus la page : le menu se ferme, et garde le clavier pour le retour.
    document.addEventListener("click", ({ target }) => {
      const menu = target instanceof Element && target.closest(".profile-clavier button")?.closest("details");
      if (!menu) return;
      menu.querySelector("summary").focus();
      menu.open = false;
    }, true);
    // Un seul menu ouvert à la fois, quelle que soit la façon de l'ouvrir (clic, touche, palette).
    const onToggle = (event) => {
      const opened = event.target instanceof HTMLDetailsElement && event.target.open ? event.target : null;
      if (!opened?.matches("[data-menu]")) return;
      for (const menu of document.querySelectorAll("details[data-menu][open]")) if (menu !== opened) menu.open = false;
      // Son propre bouton est caché (téléphone) : le clavier va au premier choix, ou à la phrase qui dit qu'il n'y en a pas.
      if (!opened.matches(".range") || opened.querySelector("summary").checkVisibility()) return;
      const choices = opened.querySelector(".menu-choix");
      choices.tabIndex = -1;
      (choices.querySelector("button") ?? choices).focus();
    };
    document.addEventListener("toggle", onToggle, true);
    // Après un choix refusé (version périmée), le menu ne reste pas ouvert par-dessus le message.
    document.addEventListener("htmx:after:request", (event) => {
      const menu = event.target instanceof Element ? event.target.closest("details[data-menu]") : null;
      if (!menu) return;
      if (menu.contains(document.activeElement)) grip(menu)?.focus();
      menu.open = false;
    });

    // Déplace le focus d'un lien de conversation à l'autre (sans boucler), ou sur le premier (j) / dernier (k).
    function move(step) {
      const links = Array.from(document.querySelectorAll(".conversation a")).filter((a) => a.getClientRects().length > 0);
      if (links.length === 0) return false;
      const at = links.indexOf(document.activeElement);
      const next = at < 0 ? (step > 0 ? 0 : links.length - 1) : Math.min(Math.max(at + step, 0), links.length - 1);
      const target = links[next];
      target.focus();
      target.scrollIntoView({ block: "nearest" });
      return true;
    }
    // « Continuer ici » (P1-T22f) : le bandeau d'après un geste s'en va, le champ revient avec son texte. L'adresse aussi
    // l'oublie, sinon la relecture suivante de la page le remettrait.
    const stayHere = () => {
      const banner = document.getElementById("fait");
      const stay = document.getElementById("fait-rester");
      if (!banner || !(stay instanceof HTMLAnchorElement)) return false;
      history.replaceState(history.state, "", stay.href);
      banner.remove();
      const composer = document.querySelector(".composer");
      if (composer instanceof HTMLElement) composer.hidden = false;
      return true;
    };
    document.addEventListener("click", (event) => {
      const stay = event.target instanceof Element ? event.target.closest("#fait-rester") : null;
      if (!stay || event.ctrlKey || event.metaKey || event.shiftKey || event.button !== 0) return;
      event.preventDefault();
      stayHere();
      const field = [...document.querySelectorAll(".composer textarea")].find((area) => area.checkVisibility());
      (field ?? document.querySelector('.composer [role="tab"][aria-selected="true"]'))?.focus();
    });
    const focusById = (id) => {
      const element = document.getElementById(id);
      if (element?.closest(".composer[hidden]")) stayHere();
      // Un champ sous l'autre onglet : l'onglet s'ouvre d'abord.
      const panel = element?.closest('[role="tabpanel"][hidden]');
      if (panel) document.getElementById(panel.getAttribute("aria-labelledby"))?.click();
      // Un champ d'un panneau ou d'un menu replié ne prend pas le focus : il s'ouvre d'abord.
      const folded = element?.closest("details");
      if (folded) folded.open = true;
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

    // Touche du volet : « [ » quelle que soit la façon de la taper (AltGr+5 en AZERTY, Option+Maj+5 sur Mac), ou la touche
    // physique à droite de P sans modificateur (« ج » en arabe), comme la palette lit `event.code`.
    const isVoletKey = (event) =>
      !event.metaKey && (event.key === "[" || (event.code === "BracketLeft" && !event.ctrlKey && !event.altKey));
    document.addEventListener("keydown", (event) => {
      if (!on || !toggleVolet || event.defaultPrevented || event.isComposing || !isVoletKey(event)) return;
      if (document.querySelector("dialog[open]")) return;
      const target = event.target;
      if (target instanceof Element && (target.closest("input, textarea, select") || target.isContentEditable)) return;
      event.preventDefault();
      if (!event.repeat) toggleVolet();
    });
    document.addEventListener("keydown", (event) => {
      if (!on || event.defaultPrevented || event.ctrlKey || event.metaKey || event.altKey || event.isComposing) return;
      if (document.querySelector("dialog[open]")) return;
      const target = event.target;
      if (target instanceof Element && (target.closest("input, textarea, select") || target.isContentEditable)) return;
      let acted = false;
      switch (keyOf(event)) {
        case "j":
          acted = move(1);
          break;
        case "k":
          acted = move(-1);
          break;
        case "r":
          acted = focusById("reply-body");
          break;
        case "n":
          acted = focusById("note-body");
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
        case "/":
          // Hors des demandes, la palette sait où est la recherche ; sur la page de recherche, waqf-search.js mène au champ.
          acted = !document.getElementById("search-q") && document.querySelector("#go-search, #palette-view-search") !== null;
          if (acted && document.getElementById("go-search")) document.getElementById("go-search").click();
          else if (acted) window.location.assign(document.getElementById("palette-view-search").dataset.href);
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
