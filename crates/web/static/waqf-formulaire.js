// Formulaire du site (P3-T2a, ADR 0024), seul sur sa page ou dernier écran du parcours du bot (P5-T15c) : calcule la preuve de travail, envoie la demande et ses fichiers, montre la
// réponse du serveur. Rien n'est inséré en HTML, rien n'est gardé dans le navigateur ; limites et textes viennent de la page,
// et le serveur juge tout de nouveau.
(() => {
  const form = document.getElementById("formulaire");
  if (!form) return;
  const byId = (id) => document.getElementById(id);
  const { email, message, files, website } = form.elements;
  const [send, state, trouble, count, remove] = [form.querySelector("[type=submit]"), byId("etat"), byId("souci"), byId("compte"), byId("retirer")];
  const text = form.dataset;
  const lang = document.documentElement.lang;
  const field = {
    email, email_disposable: email, message_empty: message, message_too_long: message,
    files_limit: files, file: files, files_busy: files,
  };
  // Parcours du bot suivi avant d'écrire, dit par le lien qui mène ici ; gardé en changeant de langue.
  const from = new URLSearchParams(location.search).get("from") ?? undefined;
  if (from) for (const link of document.querySelectorAll(".langues a")) link.search += `&from=${encodeURIComponent(from)}`;
  const BATCH = 256;

  // 128 bits d'aléa par demande : la renvoyer après une coupure n'en crée pas une seconde.
  const newKey = () => Array.from(crypto.getRandomValues(new Uint8Array(16)), (b) => b.toString(16).padStart(2, "0")).join("");
  let key = newKey();
  let proof = null;
  // La dernière preuve n'a pas abouti (défi refusé, réseau coupé) : l'envoi en demandera une autre.
  let failed = false;
  let busy = false;
  let done = false;

  // Dans un cadre, trois mots sans aucune donnée pour le bouton du site (`waqf-bouton.js`) : prête, envoyée, fermer.
  const tell = (word) => parent !== window && parent.postMessage(word, "*");

  // Ce que le parcours du bot joint à la demande (`waqf-parcours.js`), demandé au moment même : il n'en garde pas de copie.
  const journey = () => {
    const detail = {};
    form.dispatchEvent(new CustomEvent("waqf-joindre", { detail }));
    return detail;
  };

  // Rend le JSON du serveur, ou { error, message } : jamais d'exception.
  const call = async (path, wait, options) => {
    const headers = { "Accept-Language": lang, ...options.headers };
    let res;
    try {
      res = await fetch(path, { ...options, headers, credentials: "omit", signal: AbortSignal.timeout?.(Number(wait)) });
    } catch {
      return { error: "network", message: text.network };
    }
    const body = await res.json().catch(() => null);
    if (res.ok && body) return body;
    return { error: body?.error ?? "unavailable", message: body?.message ?? text.unavailable };
  };

  // Un nombre tel que SHA-256("<défi>.<nombre>") commence par `bits` bits nuls. Borné : au-delà de 32 fois l'effort moyen,
  // une chance sur 10^13, on abandonne.
  const solve = async (challenge, bits) => {
    const bytes = new TextEncoder();
    for (let from = 0; from < 2 ** (bits + 5); from += BATCH) {
      const tries = Array.from({ length: BATCH }, (_, i) => crypto.subtle.digest("SHA-256", bytes.encode(`${challenge}.${from + i}`)));
      const found = (await Promise.all(tries)).findIndex((hash) => Math.clz32(new DataView(hash).getUint32(0)) >= bits);
      if (found >= 0) return String(from + found);
    }
    return null;
  };
  const prove = async () => {
    failed = false;
    const given = await call("/w/v1/challenge", text.challengeTimeout, {});
    const solution = given.error ? null : await solve(given.challenge, given.bits).catch(() => null);
    if (solution) return { challenge: given.challenge, solution };
    failed = true;
    return given.error ? given : { error: "unavailable", message: text.unavailable };
  };

  const attempt = async (path, key, request, chosen) => {
    if (!proof || failed) proof = prove();
    const solved = await proof;
    if (solved.error) return solved;
    const parts = [JSON.stringify({ ...request, ...solved })];
    if (chosen.length) parts.push("\n", ...chosen);
    const headers = { "Content-Type": "application/json", "Idempotency-Key": key };
    const got = await call(path, text.timeout, { method: "POST", headers, body: new Blob(parts) });
    if (got.error === "challenge") proof = null;
    // Un fichier déplacé ou retiré depuis son choix coupe l'envoi, comme le réseau.
    if (got.error === "network" && chosen.length) got.message = text.networkFiles;
    return got;
  };
  // Défi périmé pendant la frappe : un neuf, une fois.
  const deliver = async (...all) => {
    const got = await attempt(...all);
    return got.error === "challenge" ? attempt(...all) : got;
  };

  // Chiffres du parcours (P5-T8a), au moment où la page se ferme : sans réponse attendue, une perte n'est pas dite.
  form.addEventListener("waqf-compter", ({ detail }) => navigator.sendBeacon("/w/v1/bot/events", JSON.stringify(detail)));

  // Vers une liste sans demande (P5-T16b), pour l'écran du parcours qui le demande : même preuve, sans adresse email ni fichier.
  // Renvoyé tel quel après une coupure, le même contenu garde sa clé : il n'est rangé qu'une fois.
  let entry = {};
  form.addEventListener("waqf-ranger", ({ detail }) => {
    const request = { ...detail.request, locale: lang, website: website.value };
    const content = JSON.stringify(request);
    if (entry.content !== content) entry = { content, key: newKey() };
    form.dataset.envoi = "oui";
    detail.got = deliver("/w/v1/entries", entry.key, request, []).then((got) => {
      form.dataset.envoi = "non";
      // Une preuve ne sert qu'une fois.
      if (!got.error) proof = null;
      return got;
    });
  });

  // Comme le serveur : en caractères (points de code), sans les blancs autour.
  const length = () => [...message.value.trim()].length;
  const wrong = (chosen) => {
    // Deux champs vides : dits en une fois, pas l'un après l'autre.
    if (!email.value.trim() && !length()) return { error: "email", message: `${text.email} ${text.messageEmpty}`, also: message };
    if (!email.value.trim()) return { error: "email", message: text.email };
    if (!length()) return { error: "message_empty", message: text.messageEmpty };
    if (length() > Number(text.maxChars)) return { error: "message_too_long", message: text.messageTooLong };
    const weight = chosen.reduce((sum, file) => sum + file.size, 0);
    const over = chosen.length > Number(text.maxFiles) || weight > Number(text.maxBytes);
    return over ? { error: "files_limit", message: text.filesLimit } : null;
  };

  // Le refus s'affiche dans le champ en cause, sinon au-dessus du bouton ; rien de ce qui est tapé n'est perdu.
  const described = new Map([email, message, files].map((input) => [input, input.getAttribute("aria-describedby")]));
  const clear = () => {
    trouble.hidden = true;
    trouble.textContent = "";
    for (const [input, by] of described) {
      input.removeAttribute("aria-invalid");
      input.setAttribute("aria-describedby", by);
    }
  };
  const refuse = ({ error, message: why, also }) => {
    const at = field[error];
    if (at) at.before(trouble);
    else send.parentNode.before(trouble);
    trouble.hidden = false;
    trouble.textContent = why;
    if (at) {
      at.setAttribute("aria-invalid", "true");
      at.setAttribute("aria-describedby", `souci ${described.get(at)}`);
      if (also) {
        also.setAttribute("aria-invalid", "true");
        also.setAttribute("aria-describedby", `souci ${described.get(also)}`);
      }
      at.focus();
    }
    trouble.scrollIntoView({ block: "nearest" });
    // La demande d'origine est peut-être arrivée : la nouvelle version partira comme une autre demande.
    if (error === "key_reused") key = newKey();
  };
  const working = (on) => {
    busy = on;
    form.dataset.envoi = on ? "oui" : "non";
    email.readOnly = message.readOnly = on;
    send.setAttribute("aria-disabled", String(on));
    state.textContent = on ? text.sending : "";
  };

  const show = () => {
    // Compteur montré seulement près de la limite : la plupart des messages n'en ont pas besoin.
    count.textContent = length() > 0.8 * Number(text.maxChars) ? `${length()} / ${text.maxChars}` : "";
    remove.hidden = !files.files.length;
  };
  form.addEventListener("input", (event) => {
    if (event.target.hasAttribute("aria-invalid")) clear();
    show();
    // Commencée dès la première frappe, la preuve est prête quand la personne a fini d'écrire.
    proof = proof || prove();
  });
  remove.addEventListener("click", () => {
    if (busy) return;
    files.value = "";
    clear();
    show();
    files.focus();
  });
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    if (busy) return;
    clear();
    const chosen = [...files.files];
    const no = wrong(chosen);
    if (no) return refuse(no);
    working(true);
    const request = {
      email: email.value.trim(), message: message.value, locale: lang, website: website.value,
      // Absent tant que le catalogue est vide ; « je ne sais pas » ne s'envoie pas.
      product: form.elements.product?.value || undefined,
      from,
      files: chosen.map(({ name, size }) => ({ name, size })),
      ...journey().request,
    };
    const got = await deliver("/w/v1/conversations", key, request, chosen);
    working(false);
    if (got.error) return refuse(got);
    done = true;
    tell("waqf-envoyee");
    form.hidden = true;
    byId("recu").textContent = got.message;
    byId("fini").hidden = false;
    byId("fini").focus();
  });
  // Changer de langue ou revenir à l'accueil effacerait le message et les réponses au bot : la page prévient, un second appui
  // confirme. Fermer l'onglet : le navigateur demande, sauf sur certains téléphones.
  let warned = false;
  const typed = () => length() > 0 || journey().typed;
  const leave = (event) => {
    if (done || !typed() || !event.target.closest("a:not([href^='#'])")) return;
    if (warned) {
      done = true;
      return;
    }
    event.preventDefault();
    clear();
    warned = true;
    event.currentTarget.after(trouble);
    trouble.hidden = false;
    trouble.textContent = text.leaving;
  };
  for (const links of document.querySelectorAll(".langues, .retour, #langue .choix")) links.addEventListener("click", leave);
  // Reprendre la page annule le premier appui.
  const back = (event) => {
    if (!warned || event.target.closest(".langues a, .retour a, #langue a[href^='?']")) return;
    warned = false;
    clear();
  };
  for (const kind of ["input", "click"]) document.addEventListener(kind, back);
  addEventListener("beforeunload", (event) => {
    if (done || !typed()) return;
    event.preventDefault();
    event.returnValue = true;
  });
  addEventListener("keydown", (event) => event.key === "Escape" && !event.isComposing && tell("waqf-fermer"));
  byId("sans-script").hidden = true;
  form.hidden = false;
  // Dans le parcours, la page ne vaut d'être gardée qu'à la première frappe, réponse à une question comprise. Dit une seule fois :
  // le site ne doit pas pouvoir compter les frappes.
  const asking = form.closest(".ecran");
  tell(asking ? "waqf-accueil" : "waqf-prete");
  if (asking) document.addEventListener("input", () => tell("waqf-prete"), { once: true });
  show();
})();
