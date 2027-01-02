// Logo de l'organisation (P2-T35b) et capture d'une réponse type (P1-T21f6) : le fichier choisi part seul, puis la page demande où en est sa copie, faite à part par le
// serveur ; prête, le formulaire part avec son identifiant (`data-copie`) et, s'il le demande, le nom du fichier
// (`data-nom`). Un autre fichier choisi arrête l'envoi en cours.
document.addEventListener("DOMContentLoaded", () => {
  const [SEND_MS, LOOK_MS, READY_MS, PAUSE_MS] = [120_000, 8000, 60_000, 1500];
  const REFUSED = { 401: "session", 403: "perime", 409: "plein", 413: "lourd", 415: "format", 429: "occupe" };
  let flying = new AbortController();
  // Le message de la capture en route, tant qu'elle l'est.
  let waiting = null;
  const call = async (mine, url, wait, options) => {
    const signal = AbortSignal.any([mine.signal, AbortSignal.timeout(wait)]);
    const res = await fetch(url, { ...options, signal });
    return { status: res.status, said: res.status === 200 ? "" : await res.text() };
  };
  // `mine` : l'arrêt de cet envoi-ci, jamais celui d'un fichier choisi ensuite.
  const send = async (mine, form, picked) => {
    if (picked.size > Number(form.dataset.max)) return "lourd";
    const sent = await call(mine, `${form.dataset.vers}/new`, SEND_MS, {
      method: "POST",
      headers: { "Content-Type": "application/octet-stream", "HX-CSRF": document.querySelector('meta[name="csrf-token"]').content },
      body: picked,
    });
    // Un refus peut nommer sa raison (`many`, `archived`, `person`).
    if (sent.status !== 201) return form.querySelector("[role=status]").dataset[sent.said] ? sent.said : (REFUSED[sent.status] ?? "echec");
    for (const end = performance.now() + READY_MS; performance.now() < end;) {
      const { status, said } = await call(mine, `${form.dataset.vers}/${sent.said}`, LOOK_MS);
      if (status === 200) {
        form.querySelector("[data-copie]").value = sent.said;
        const name = form.querySelector("[data-nom]");
        if (name) name.value = picked.name;
        waiting = null;
        form.requestSubmit();
        return null;
      }
      if (status === 422 && said === "too_heavy") return form.querySelector("[role=status]").dataset.converti ? "converti" : "lourd";
      if (status === 422) return "illisible";
      if (status !== 202) return REFUSED[status] ?? "echec";
      await new Promise((done) => { window.setTimeout(done, PAUSE_MS); });
      mine.signal.throwIfAborted();
    }
    return "lent";
  };
  // Enregistrer autre chose rechargerait la page et perdrait la capture en route sans le dire : on fait attendre.
  document.addEventListener("submit", (event) => {
    if (!waiting?.isConnected || !event.target.closest("#main")) return;
    event.preventDefault();
    event.stopImmediatePropagation();
    waiting.textContent = waiting.dataset.attente;
    waiting.scrollIntoView({ block: "nearest" });
  }, true);
  // Logo : un autre formulaire de la même section la remplace, et l'envoi n'aurait plus où parler : il s'arrête là.
  document.addEventListener("submit", (event) => {
    if (!event.target.matches("[data-vers]") && event.target.closest("section")?.querySelector("form[data-vers]")) flying.abort();
  });
  // La section est remplacée à chaque réponse : on écoute la page.
  document.addEventListener("change", async (event) => {
    if (!event.target.matches("[data-vers] [data-image]")) return;
    flying.abort();
    flying = new AbortController();
    const mine = flying;
    const { form, files: [picked] } = event.target;
    const told = form.querySelector("[role=status]");
    told.textContent = picked ? told.dataset.envoi : "";
    waiting = picked && told.dataset.attente ? told : null;
    if (!picked) return;
    const why = await send(mine, form, picked).catch(() => "echec");
    // Un autre fichier choisi entre-temps parle à sa place.
    if (mine !== flying || !why) return;
    waiting = null;
    told.textContent = told.dataset[why];
    // Le même fichier, corrigé, peut être choisi de nouveau.
    event.target.value = "";
  });
});
