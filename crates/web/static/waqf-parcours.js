// Page du parcours du bot (P5-T15c, ADR 0027, BOT §17) : les questions au visiteur. Aucune règle de parcours ici : Rust a écrit
// tous les écrans et tous les liens ; le script vérifie une saisie, la recopie dans les textes qui la citent, et tient la suite
// des sorties prises. Les réponses restent en mémoire : ni requête, ni adresse, ni stockage. Le formulaire, dernier écran, les
// demande à l'envoi (`waqf-formulaire.js`).
(() => {
  const byId = (id) => document.getElementById(id);
  const first = byId("e0");
  if (!first) return;
  const [form, joint, refusal] = [byId("formulaire"), byId("joint"), byId("refus")];
  const text = document.querySelector("main").dataset;
  const zeros = [...text.chiffres];
  const fields = [...document.querySelectorAll("[data-question]")];

  // Question -> réponse acceptée. Une seule valeur par question, même si plusieurs écrans la posent.
  const kept = new Map();
  // Le chemin suivi : ses sorties, et ce que son dernier lien vers le formulaire dit du bot.
  let path = { steps: [], from: undefined };
  // Un chemin par entrée de l'historique, qui n'en garde que le nom : le bouton Retour rend le bon.
  const paths = new Map();
  let moving = false;
  // L'état du formulaire : pendant l'envoi le parcours ne bouge pas, après il recommence.
  const sending = () => form?.dataset.envoi === "oui";
  const sent = () => form && !byId("fini").hidden;
  // Le lien touché une première fois alors que le champ garde une réponse sans « Continuer ».
  let warned = null;

  // Les mêmes bornes que `AnswerKind::read` (domaine), sur la même saisie nettoyée ; cas communs : `crates/web/tests/fixtures/saisies.json`.
  const length = (text) => [...text].length;
  const digit = (c) => zeros.some((zero) => c.codePointAt(0) >= zero.codePointAt(0) && c.codePointAt(0) < zero.codePointAt(0) + 10);
  const mail = /^(?=.{1,254}$)(?=[^@]{1,64}@)(?!\.)(?!.*\.\.)[a-z0-9._+='-]*[a-z0-9_+='-]@(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+(?!\d+$)[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])$/i;
  const fits = {
    court: (text) => length(text) <= 120 && !/[\n\t]/.test(text),
    long: (text) => length(text) <= 1000,
    chiffres: (text) => length(text) <= 10 && [...text].every(digit),
    // Un jour qui existe : le 31 février deviendrait un autre jour, ou aucun.
    date: (text) => /^\d{4}-\d\d-\d\d$/.test(text) && new Date(`${text}T00:00Z`).toJSON()?.slice(0, 10) === text,
    email: (text) => mail.test(text),
  };
  // La réponse, ou `null` si le serveur la refuserait.
  const read = (field) => {
    const kind = field.dataset.sorte;
    let text = field.value.replace(/[\u2028\u2029]/g, "\n").replace(/(?![\n\t])\p{Cc}|[\p{Cs}\u202A-\u202E\u2066-\u2069]/gu, "").trim();
    if (kind !== "court" && kind !== "long") text = text.replace(/[\u200E\u200F\u061C]/g, "").trim();
    return /[^\s\p{C}\p{DI}\u2800]/u.test(text) && fits[kind](text) ? text : null;
  };

  const clear = () => {
    warned = null;
    refusal.hidden = true;
    refusal.textContent = "";
    for (const field of document.querySelectorAll("[data-question][aria-invalid]")) {
      field.removeAttribute("aria-invalid");
      field.setAttribute("aria-describedby", field.dataset.aide);
    }
  };
  const refuse = (field, why) => {
    clear();
    field.before(refusal);
    refusal.hidden = false;
    refusal.textContent = why;
    field.dataset.aide = field.getAttribute("aria-describedby");
    field.setAttribute("aria-invalid", "true");
    field.setAttribute("aria-describedby", `refus ${field.dataset.aide}`);
    field.focus();
  };

  // Les réponses du chemin suivi : celles d'une branche quittée n'en sont pas.
  const answered = () => path.steps.filter(({ question }) => kept.has(question));

  // Les réponses citées dans un texte, ou leur mot de remplacement.
  const fill = (part) => {
    const known = new Set(answered().map(({ question }) => question));
    for (const place of part.querySelectorAll("[data-reponse]")) {
      place.dataset.mot ??= place.textContent;
      place.textContent = known.has(place.dataset.reponse) ? kept.get(place.dataset.reponse) : place.dataset.mot;
    }
  };

  // Au-dessus du formulaire : ce qui partira avec la demande, chaque réponse avec de quoi la retirer.
  const list = () => {
    if (!joint) return;
    for (const { title } of answered()) fill(title);
    const make = (kind, properties, ...children) => {
      const node = Object.assign(document.createElement(kind), properties);
      node.append(...children);
      return node;
    };
    const rows = answered().map(({ question, title }) => {
      const remove = make("button", { type: "button", className: "second", textContent: joint.dataset.retirer });
      remove.setAttribute("aria-label", `${joint.dataset.retirer} : ${title.textContent}`);
      remove.addEventListener("click", () => {
        if (sending()) return;
        kept.delete(question);
        for (const field of fields) if (field.dataset.question === question) field.value = "";
        list();
        (joint.querySelector("button") ?? form.elements.email).focus();
      });
      return make("li", {}, make("p", {}, ...title.cloneNode(true).childNodes), make("p", { className: "texte", dir: "auto", textContent: kept.get(question) }), remove);
    });
    joint.querySelector("ul").replaceChildren(...rows);
    joint.hidden = !rows.length;
  };

  // L'écran où l'on arrive, avant qu'il se montre : réponses citées, champ déjà rempli, liste au-dessus du formulaire.
  const prepare = (screen) => {
    clear();
    fill(screen);
    const field = screen.querySelector("[data-question]");
    if (field && kept.has(field.dataset.question)) field.value = kept.get(field.dataset.question);
    if (screen.id === "ecrire") list();
  };

  const remember = () => {
    // Une autre visite de la page a pu laisser ses noms dans l'historique : l'heure de celle-ci les distingue.
    const name = `${performance.timeOrigin}.${paths.size}`;
    paths.set(name, path);
    history.replaceState(name, "");
  };
  const go = (id, next, follow) => {
    path = next;
    prepare(byId(id));
    moving = true;
    follow(`#${id}`);
    moving = false;
    remember();
  };
  const restart = () => go("e0", { steps: [], from: undefined }, (hash) => location.replace(hash));

  document.addEventListener("click", (event) => {
    const link = event.target.closest(".choix a[href^='#']");
    if (!link || event.button || event.ctrlKey || event.metaKey || event.shiftKey || event.altKey) return;
    event.preventDefault();
    // Le second clic d'un double clic tomberait sur l'écran suivant.
    if (sending() || event.detail > 1) return;
    // La demande est partie : la suite en serait une autre.
    if (sent()) return void location.assign(byId("fini").querySelector("a").href);
    const { tap, from } = link.dataset;
    const screen = link.closest(".ecran");
    const field = screen.querySelector("[data-question]");
    if (tap !== "r" && field?.value.trim() && field.value !== kept.get(field.dataset.question) && warned !== link) {
      refuse(field, text.oubli);
      warned = link;
      return;
    }
    const id = link.hash.slice(1);
    let steps = id === "e0" ? [] : path.steps;
    if (id !== "e0" && tap) {
      const step = { tap };
      if (tap === "r" && field) {
        const value = read(field);
        if (value === null) return void refuse(field, text.refus);
        step.question = field.dataset.question;
        step.title = screen.querySelector("h2");
        kept.set(step.question, value);
      }
      steps = [...steps, step];
    }
    go(id, { steps, from: from ?? path.from }, (hash) => { location.hash = hash; });
  });
  // Entrée vaut « Continuer », sauf dans un texte de plusieurs lignes.
  document.addEventListener("keydown", (event) => {
    if (event.key !== "Enter" || event.isComposing || !event.target.matches("input[data-question]")) return;
    event.preventDefault();
    event.target.closest(".ecran").querySelector("[data-tap=r]").click();
  });
  document.addEventListener("input", (event) => event.target.matches("[data-question][aria-invalid]") && clear());
  // Retour ou Suivant du navigateur. Une adresse écrite à la main n'a pas de chemin : retour au début.
  addEventListener("popstate", () => {
    if (moving) return;
    // Le reçu ou le refus s'afficherait sur un écran caché.
    if (sending()) return void (location.hash === "#ecrire" || setTimeout(() => history.forward()));
    const known = paths.get(history.state);
    // Après l'événement : le navigateur n'a pas fini d'aller à l'écran de cette adresse, que `:target` ne désigne pas encore.
    if (!known) return void setTimeout(restart);
    path = known;
    prepare(byId(location.hash.slice(1)) ?? first);
  });

  form?.addEventListener("waqf-joindre", ({ detail }) => {
    const answers = answered().map(({ question }) => ({ question: Number(question), value: kept.get(question) }));
    detail.typed = kept.size > 0 || fields.some((field) => field.value);
    detail.request = {
      from: path.from,
      path: path.steps.map(({ tap }) => tap).join(".") || undefined,
      answers: answers.length ? answers : undefined,
    };
  });

  for (const part of document.querySelectorAll(".saisie")) part.hidden = false;
  for (const part of document.querySelectorAll(".sans-script")) part.hidden = true;
  if (location.hash) restart();
  else remember();
})();
