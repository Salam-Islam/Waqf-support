// Page du parcours du bot (P5-T15c, ADR 0027, BOT §17) : les questions au visiteur. Aucune règle de parcours ici : Rust a écrit
// tous les écrans et tous les liens ; le script vérifie une saisie, la recopie dans les textes qui la citent, et tient la suite
// des sorties prises. Les réponses restent en mémoire : ni adresse, ni stockage. Elles partent avec la demande,
// ou vers une liste quand la personne appuie sur « Envoyer » (P5-T16b) : `waqf-formulaire.js` fait tous les envois.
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
  // Le chemin suivi : ses sorties, ce que son dernier lien vers le formulaire dit du bot, et `before`, l'écran d'où l'on vient.
  let path = { steps: [], from: undefined };
  // Un chemin par entrée de l'historique, qui n'en garde que le nom : le bouton Retour rend le bon.
  const paths = new Map();
  let moving = false;
  // L'entrée de l'historique où l'on est ; son nom finit par un rang qui croît.
  let here;
  const rank = (name) => Number(String(name).split(".").pop());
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

  // Ce qui partira, chaque réponse avec de quoi la retirer. `after` : où va le curseur quand il ne reste rien à retirer.
  const list = (box, after) => {
    for (const { title } of answered()) fill(title);
    const make = (kind, properties, ...children) => {
      const node = Object.assign(document.createElement(kind), properties);
      node.append(...children);
      return node;
    };
    const rows = answered().map(({ question, title }) => {
      const remove = make("button", { type: "button", className: "second", textContent: box.dataset.retirer });
      remove.setAttribute("aria-label", `${box.dataset.retirer} : ${title.textContent}`);
      remove.addEventListener("click", () => {
        if (sending()) return;
        kept.delete(question);
        for (const field of fields) if (field.dataset.question === question) field.value = "";
        list(box, after);
        (rows.length > 1 ? box.querySelector("button") : after).focus();
      });
      return make("li", {}, make("p", {}, ...title.cloneNode(true).childNodes), make("p", { className: "texte", dir: "auto", textContent: kept.get(question) }), remove);
    });
    box.querySelector("ul").replaceChildren(...rows);
    // Dans un écran « liste », la zone reste et dit qu'il n'y a rien à envoyer.
    if (box === joint) box.hidden = !rows.length;
    else [box.firstElementChild.hidden, box.lastElementChild.hidden] = [rows.length > 0, !rows.length];
  };

  // Ce que le chemin suivi envoie : d'où il part, ses sorties, ses réponses.
  const request = (from) => {
    const answers = answered().map(({ question }) => ({ question: Number(question), value: kept.get(question) }));
    return {
      from,
      path: path.steps.map(({ tap }) => tap).join(".") || undefined,
      answers: answers.length ? answers : undefined,
    };
  };
  // Ce qui est tapé dans la page, gardé ou non.
  const written = () => JSON.stringify([...kept.values(), ...fields.map((field) => field.value)]);
  // Envois déjà rangés dans une liste. `safe` : ce qui était tapé au dernier, s'il a tout pris ; quitter ne fait alors rien perdre.
  const delivered = new Set();
  let safe;
  // Un écran « liste » : à relire et à envoyer, ou déjà envoyé.
  const collect = (screen, box) => {
    const done = delivered.has(JSON.stringify(request(screen.querySelector("[data-tap=w]").dataset.from)));
    screen.querySelector("h2").textContent = done ? box.dataset.fait : box.dataset.titre;
    box.hidden = done;
    box.nextElementSibling.hidden = !done;
    if (done) {
      // Reculer et corriger enverrait une seconde fois.
      turn.remove();
      fill(screen);
    } else list(box, screen);
  };
  for (const box of document.querySelectorAll("[data-liste]")) {
    const [send, state, screen] = [box.querySelector(".gestes button"), box.querySelector("[role=status]"), box.closest(".ecran")];
    send.addEventListener("click", async () => {
      if (sending()) return;
      clear();
      const detail = { request: request(screen.querySelector("[data-tap=w]").dataset.from) };
      form.dispatchEvent(new CustomEvent("waqf-ranger", { detail }));
      send.setAttribute("aria-disabled", "true");
      state.textContent = form.dataset.sending;
      // Sans réponse du tout : le script du formulaire n'est pas chargé.
      const got = await detail.got ?? { error: "unavailable", message: form.dataset.unavailable };
      send.setAttribute("aria-disabled", "false");
      state.textContent = "";
      if (got.error) {
        send.parentNode.before(refusal);
        refusal.hidden = false;
        refusal.textContent = got.message;
        return;
      }
      delivered.add(JSON.stringify(detail.request));
      leave(screen.dataset.bloc, "listed");
      const left = new Set((detail.request.answers ?? []).map(({ question }) => String(question)));
      const gone = (field) => !field.value || (left.has(field.dataset.question) && read(field) === kept.get(field.dataset.question));
      if ([...kept.keys()].every((question) => left.has(question)) && fields.every(gone)) safe = written();
      collect(screen, box);
      box.nextElementSibling.focus();
    });
  }

  // Chiffres anonymes (P5-T8a, BOT §11) : les écrans vus, et comment chacun a été quitté, dits quand la page se cache ou se ferme ;
  // `waqf-formulaire.js` les envoie.
  // Ni réponse, ni identifiant. Dans une visite, un bloc est vu une fois, et sa dernière sortie seule compte.
  const [seen, left, told] = [new Set(), new Map(), new Set()];
  let current;
  // La sortie d'un bloc. Une idée rangée le reste, où que l'on aille ensuite.
  const leave = (which, how) => left.get(which) === "listed" || left.set(which, how);
  // `returned` : revenu en arrière, l'écran quitté reste sans sortie, comme pour qui s'en va.
  const arrive = (screen, returned) => {
    const { bloc, regle } = current?.dataset ?? {};
    const how = screen.id === "ecrire" ? "team" : screen.dataset.regle ? "solved" : "next";
    if (screen !== current && bloc && !returned) leave(bloc, how);
    if (regle && how === "team") leave(regle, how);
    // Revenu du formulaire : c'est de nouveau réglé.
    if (screen.dataset.regle) leave(screen.dataset.regle, "solved");
    current = screen;
    const shown = screen.dataset.bloc;
    if (!shown) return;
    seen.add(shown);
    if (left.get(shown) !== "listed") left.delete(shown);
  };
  const tell = () => {
    if (!text.version || !form) return;
    const events = [];
    const add = (which, event, once) => {
      if (told.has(once)) return;
      told.add(once);
      events.push(`${which}.${event}`);
    };
    for (const which of seen) add(which, "shown", which);
    for (const [which, how] of left) add(which, how, `${which}.`);
    const { version, canal: channel } = text;
    while (events.length) {
      const detail = { version, lang: document.documentElement.lang, channel, events: events.splice(0, 20) };
      form.dispatchEvent(new CustomEvent("waqf-compter", { detail }));
    }
  };
  addEventListener("pagehide", tell);
  document.addEventListener("visibilitychange", () => document.visibilityState === "hidden" && tell());

  // « Écran précédent », pour qui n'a pas le bouton Retour du navigateur : dans un site, dans une application, dans l'aperçu.
  const back = Object.assign(document.createElement("a"), { className: "fixe", textContent: text.retour });
  const turn = document.createElement("li");
  turn.append(back);
  // La demande est partie : reculer en commencerait une autre. Le reçu prend le curseur en s'affichant.
  byId("fini")?.addEventListener("focus", () => turn.remove());

  // L'écran où l'on arrive, avant qu'il se montre : réponses citées, champ déjà rempli, liste au-dessus du formulaire.
  const prepare = (screen, returned) => {
    arrive(screen, returned);
    clear();
    turn.remove();
    if (path.before) {
      back.href = `#${path.before.id}`;
      const start = screen.querySelector(".choix .fixe[href='#e0']");
      screen.querySelector(".choix").insertBefore(turn, start?.parentNode ?? null);
    }
    fill(screen);
    const field = screen.querySelector("[data-question]");
    if (field && kept.has(field.dataset.question)) field.value = kept.get(field.dataset.question);
    if (screen.id === "ecrire" && joint) list(joint, form.elements.email);
    const box = screen.querySelector("[data-liste]");
    if (box) collect(screen, box);
  };

  const remember = () => {
    // Une autre visite de la page a pu laisser ses noms dans l'historique : l'heure de celle-ci les distingue.
    const name = `${performance.timeOrigin}.${paths.size}`;
    paths.set(name, path);
    here = name;
    history.replaceState(name, "");
  };
  const go = (id, next, follow, returned) => {
    path = next;
    prepare(byId(id), returned);
    moving = true;
    follow(`#${id}`);
    moving = false;
    remember();
  };
  const restart = () => go("e0", { steps: [], from: undefined }, (hash) => location.replace(hash));

  // L'aperçu de l'équipe va droit à un écran (`waqf-apercu.js`), sans chemin derrière lui.
  document.addEventListener("waqf-ecran", ({ detail }) => go(detail, { steps: [], from: undefined }, (hash) => location.replace(hash)));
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
    // En reculant, un premier texte reste dans son champ ; seul celui qui remplace une réponse gardée se perdrait.
    const lost = link !== back || kept.has(field?.dataset.question);
    if (tap !== "r" && lost && field?.value.trim() && field.value !== kept.get(field.dataset.question) && warned !== link) {
      refuse(field, text.oubli);
      warned = link;
      return;
    }
    if (link === back) return go(path.before.id, path.before.path, (hash) => { location.hash = hash; }, true);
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
    // Au début, on repart de rien.
    const before = id === "e0" ? undefined : { id: screen.id, path };
    go(id, { steps, from: from ?? path.from, before }, (hash) => { location.hash = hash; });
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
    if (sending()) return void (history.state === here || setTimeout(() => history.go(rank(history.state) > rank(here) ? -1 : 1)));
    const known = paths.get(history.state);
    // Après l'événement : le navigateur n'a pas fini d'aller à l'écran de cette adresse, que `:target` ne désigne pas encore.
    if (!known) return void setTimeout(restart);
    path = known;
    const returned = rank(history.state) < rank(here);
    here = history.state;
    prepare(byId(location.hash.slice(1)) ?? first, returned);
  });

  form?.addEventListener("waqf-joindre", ({ detail }) => {
    detail.typed = (kept.size > 0 || fields.some((field) => field.value)) && written() !== safe;
    detail.request = request(path.from);
  });

  for (const part of document.querySelectorAll(".saisie")) part.hidden = false;
  for (const part of document.querySelectorAll(".sans-script")) part.hidden = true;
  if (location.hash) restart();
  else {
    // Quand la langue se choisit d'abord, le premier écran n'est pas encore montré.
    if (!byId("langue")) arrive(first);
    remember();
  }
})();
