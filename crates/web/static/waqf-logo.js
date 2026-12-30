// Logo de l'organisation (P2-T35b) : le fichier choisi part seul, puis la page demande où en est sa copie, faite à part par le
// serveur ; prête, le serveur la montre, et rien n'est enregistré avant le bouton. Un autre fichier choisi arrête l'envoi en cours.
document.addEventListener("DOMContentLoaded", () => {
  const [SEND_MS, LOOK_MS, READY_MS, PAUSE_MS] = [120_000, 8000, 60_000, 1500];
  const REFUSED = { 401: "session", 403: "perime", 409: "plein", 413: "lourd", 415: "format", 429: "occupe" };
  let flying = new AbortController();
  const call = async (mine, url, wait, options) => {
    const signal = AbortSignal.any([mine.signal, AbortSignal.timeout(wait)]);
    const res = await fetch(url, { ...options, signal });
    return { status: res.status, said: res.status === 200 ? "" : await res.text() };
  };
  // `mine` : l'arrêt de cet envoi-ci, jamais celui d'un fichier choisi ensuite.
  const send = async (mine, form, picked) => {
    if (picked.size > Number(form.dataset.max)) return "lourd";
    const sent = await call(mine, "/admin/organisation/logo/new", SEND_MS, {
      method: "POST",
      headers: { "Content-Type": "application/octet-stream", "HX-CSRF": document.querySelector('meta[name="csrf-token"]').content },
      body: picked,
    });
    if (sent.status !== 201) return REFUSED[sent.status] ?? "echec";
    for (const end = performance.now() + READY_MS; performance.now() < end;) {
      const { status, said } = await call(mine, `/admin/organisation/logo/${sent.said}`, LOOK_MS);
      if (status === 200) {
        form.elements.logo.value = sent.said;
        form.requestSubmit();
        return null;
      }
      if (status === 422) return said === "too_heavy" ? "lourd" : "illisible";
      if (status !== 202) return REFUSED[status] ?? "echec";
      await new Promise((done) => { window.setTimeout(done, PAUSE_MS); });
      mine.signal.throwIfAborted();
    }
    return "lent";
  };
  // « Utiliser » ou « Retirer » remplace la section où l'envoi parle : il s'arrête là.
  document.addEventListener("submit", (event) => {
    if (event.target.matches("#logo form:not(#logo-envoi)")) flying.abort();
  });
  // La section est remplacée à chaque réponse : on écoute la page.
  document.addEventListener("change", async (event) => {
    if (event.target.id !== "logo-fichier") return;
    flying.abort();
    flying = new AbortController();
    const mine = flying;
    const { form, files: [picked] } = event.target;
    const told = document.getElementById("logo-etat");
    told.textContent = picked ? told.dataset.envoi : "";
    if (!picked) return;
    const why = await send(mine, form, picked).catch(() => "echec");
    // Un autre fichier choisi entre-temps parle à sa place.
    if (mine !== flying || !why) return;
    told.textContent = told.dataset[why];
    // Le même fichier, corrigé, peut être choisi de nouveau.
    event.target.value = "";
  });
});
