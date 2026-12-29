// Bouton d'aide, à poser sur un site par une seule ligne : <script src="https://<outil>/w/v1/button.js" defer></script>
// (P3-T2b, ADR 0024). Il ouvre l'accueil (P3-T5), qui mène au formulaire, dans un cadre. Rien d'autre n'est demandé à l'outil avant le clic, et rien
// n'est gardé dans le navigateur. Avec un bot, l'adresse dit le chemin de la page (jamais ce qui suit « ? » ou « # »). Langue : attribut `data-lang` de la balise, sinon celle de la page, sinon celle du navigateur ; seulement parmi celles que l'outil propose.
(() => {
  const tag = document.currentScript;
  const name = "waqf-aide";
  // Mis à vrai par l'outil quand un bot choisit son parcours selon la page.
  const saysPage = false;
  // Les langues proposées, celle par défaut en premier : l'outil y met celles des réglages.
  const offered = ["fr", "ar", "en"];
  if (!tag?.src) return;
  const { origin } = new URL(tag.src);
  // Titre de l'accueil, « Fermer », « Ouvrir dans un nouvel onglet ».
  const texts = {
    fr: ["Aide", "Fermer", "Ouvrir dans un nouvel onglet"],
    ar: ["المساعدة", "إغلاق", "فتح في علامة تبويب جديدة"],
    en: ["Help", "Close", "Open in a new tab"],
  };
  const css = `
    :host { all: initial !important; }
    * { box-sizing: border-box; }
    button, a { font: 600 16px/1.5 system-ui, "Segoe UI", sans-serif; min-block-size: 44px; border-radius: 6px; cursor: pointer; }
    :focus-visible { outline: 3px solid #2743B8; outline-offset: 2px; box-shadow: 0 0 0 2px #FFFFFF; }
    .ouvrir { position: fixed; inset-block-end: 16px; inset-inline-end: 16px; z-index: 2147483647; padding: 8px 16px; border: 1px solid #FFFFFF; background: #2743B8; color: #FFFFFF; }
    .ouvrir:hover { background: #1B308C; }
    dialog { position: fixed; inset: auto; inset-block-end: 16px; inset-inline-end: 16px; margin: 0; padding: 0; inline-size: 420px; block-size: min(680px, calc(100% - 32px)); max-inline-size: none; max-block-size: none; border: 1px solid #858272; border-radius: 6px; overflow: hidden; background: #FFFFFF; color: #1A1D27; }
    dialog:not([open]) { display: none; }
    dialog[open] { display: flex; flex-direction: column; }
    dialog::backdrop { background: rgba(20, 24, 40, .4); }
    .barre { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 0 8px; padding: 4px 8px; border-block-end: 1px solid #E3DED1; }
    .barre a { display: inline-flex; align-items: center; padding-inline: 8px; font-weight: 400; color: #2743B8; }
    .barre button { padding: 8px 16px; border: 1px solid #858272; background: transparent; color: inherit; }
    iframe { flex: 1; inline-size: 100%; min-block-size: 0; border: 0; }
    @media (max-width: 480px), (max-height: 480px) {
      dialog { inset: 0; inline-size: 100%; block-size: 100%; border: 0; border-radius: 0; }
    }
    @media (prefers-color-scheme: dark) {
      dialog { background: #1C2130; color: #ECEAE3; border-color: #7E869C; }
      .barre { border-color: #333A4D; }
      .barre a { color: #A9B8FF; }
      dialog :focus-visible { outline-color: #A9B8FF; box-shadow: none; }
    }
    @media print { :host { display: none !important; } }`;

  const make = (kind, properties, ...children) => {
    const node = Object.assign(document.createElement(kind), properties);
    node.append(...children);
    return node;
  };

  const start = () => {
    if (document.querySelector(name)) return;
    const wanted = [tag.dataset.lang, document.documentElement.lang, ...(navigator.languages ?? [])];
    const lang = wanted.map((code) => code?.toLowerCase().split("-")[0]).find((code) => offered.includes(code)) ?? offered[0];
    const [title, close, apart] = texts[lang];
    // Relue à chaque ouverture : un site peut changer de page sans se recharger.
    const address = () => `${origin}/w/v1/home?lang=${lang}${saysPage ? `&page=${encodeURIComponent(location.pathname)}` : ""}`;

    const open = make("button", { type: "button", className: "ouvrir", textContent: title });
    const shut = make("button", { type: "button", textContent: close });
    // Repli si le site interdit les cadres, ou n'est pas admis par l'outil : la même page, seule.
    const alone = make("a", { href: address(), target: "_blank", rel: "noopener", textContent: apart });
    const panel = make("dialog", {}, make("div", { className: "barre" }, alone, shut));
    panel.setAttribute("aria-label", title);
    const host = make(name, { lang, dir: lang === "ar" ? "rtl" : "ltr" });
    const root = host.attachShadow({ mode: "open" });
    try {
      // Admis même par un site dont la CSP refuse les styles en ligne.
      const sheet = new CSSStyleSheet();
      sheet.replaceSync(css);
      root.adoptedStyleSheets = [sheet];
    } catch {
      root.append(make("style", { textContent: css }));
    }
    root.append(open, panel);
    document.body.append(host);

    // Créé au premier clic, puis caché et non détruit : un message commencé reste là. Repart à neuf l'accueil, une demande
    // envoyée, ou une page qui ne s'est jamais affichée (coupure).
    let frame = null;
    let keep = false;
    const drop = () => {
      if (keep || panel.open) return;
      frame?.remove();
      frame = null;
    };
    open.addEventListener("click", () => {
      alone.href = address();
      if (!panel.showModal) return void window.open(alone.href, "_blank", "noopener");
      if (!frame) {
        frame = make("iframe", { src: alone.href, title });
        frame.addEventListener("load", () => {
          if (panel.open && !panel.querySelector(".barre :focus")) frame.focus();
        });
        panel.append(frame);
      }
      panel.showModal();
      frame.focus();
    });
    shut.addEventListener("click", () => panel.close());
    panel.addEventListener("click", (event) => event.target === panel && panel.close());
    panel.addEventListener("close", () => {
      drop();
      open.focus();
    });
    // Les pages du cadre ne disent que quatre mots, sans aucune donnée : accueil ou formulaire affiché, demande envoyée, Échap tapé.
    addEventListener("message", (event) => {
      if (!frame || event.source !== frame.contentWindow || event.origin !== origin) return;
      if (event.data === "waqf-fermer") panel.close();
      if (event.data === "waqf-prete") keep = true;
      if (event.data === "waqf-envoyee" || event.data === "waqf-accueil") {
        keep = false;
        // Mot arrivé juste après la fermeture.
        drop();
      }
    });
  };
  if (document.body) start();
  else addEventListener("DOMContentLoaded", start, { once: true });
})();
