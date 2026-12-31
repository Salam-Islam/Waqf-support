// Modifier le bot à plusieurs (P5-T12b) : dit au serveur quel bloc cette page a ouvert, montre qui d'autre est là et sur quel bloc, et
// fait relire la page (`waqf-gestes.js`) quand le bot a changé ailleurs. Une annonce du serveur (`/events`) ne dit que « changé » ; sans
// elle, le battement suffit, en quelques secondes. Un onglet caché se tait : la personne n'y est plus au bout de trente secondes.
"use strict";
{
  const byId = (id) => document.getElementById(id);
  const main = byId("main");
  const bench = () => main.querySelector(".etabli");
  const EVERY = Number(byId("collegues").dataset.bat) * 1000;
  // Plusieurs annonces, ou plusieurs blocs parcourus, de suite : une seule demande.
  const SOON = 600;
  let [present, sent, told, timer, hurried, asking, again, over, source] = [[], "", "", 0, false, false, false, false, null];

  // Le bloc ouvert dans le panneau, et s'il est en train d'être modifié.
  const where = () => {
    const block = main.querySelector("#reglage:not([hidden]) > section:not([hidden])")?.id.match(/^fiche-(\d+)$/)?.[1] ?? "";
    const fields = block ? [...byId(`fiche-${block}`).querySelectorAll("[data-champ]")] : [];
    const writes = fields.some((field) => field === document.activeElement || field.value !== field.dataset.was);
    return new URLSearchParams({ flow: bench().dataset.flow, block, kind: writes ? "composing" : "viewing" });
  };

  // Le nom du bloc, qui y mène ; dans un autre parcours, le nom du parcours.
  const place = ({ flow, bloc }) => {
    const name = document.createElement("bdi");
    if (flow === bench().dataset.flow) {
      const title = bloc && byId(`fiche-${bloc}-nom`);
      if (!title) return null;
      const go = document.createElement("button");
      [go.type, go.className, go.dataset.va, name.textContent] = ["button", "button-link", bloc, title.textContent];
      go.append(name);
      return go;
    }
    const link = [...document.querySelectorAll(".bot-parcours a")].find(({ href }) => new URL(href).searchParams.get("flow") === flow);
    if (!link) return null;
    const go = document.createElement("a");
    [go.href, name.textContent] = [bloc ? `${link.href}#ouvrir-${bloc}` : link.href, link.textContent];
    go.append(name);
    return go;
  };
  const copy = (one) => document.importNode(one, true);
  // Rien n'est refait si rien n'a changé : le clavier est peut-être sur un de ces boutons, et un lecteur d'écran les relirait.
  const put = (zone, nodes) => {
    const next = document.createElement("div");
    next.append(...nodes);
    if (next.innerHTML === zone.innerHTML) return;
    const stops = () => [...zone.querySelectorAll("button, a")];
    const rank = stops().indexOf(document.activeElement);
    zone.replaceChildren(...next.childNodes);
    if (rank >= 0) (stops()[rank] ?? zone.closest("header")?.querySelector("a[href]"))?.focus({ preventScroll: true });
  };
  const draw = () => {
    if (!bench()) return;
    const at = where();
    const [flow, block] = [at.get("flow"), at.get("block")];
    put(byId("collegues"), present.map((one) => {
      const [said, go] = [copy(one), place(one.dataset)];
      if (go) said.append(" · ", go);
      return said;
    }));
    const here = present.filter(({ dataset }) => block && dataset.flow === flow && dataset.bloc === block);
    byId("collegues-ici").hidden = !here.length;
    put(byId("collegues-ici").querySelector("span"), here.map(copy));
    for (const old of main.querySelectorAll(".bloc-qui")) old.remove();
    for (const one of present) {
      if (one.dataset.flow !== flow || !one.dataset.bloc) continue;
      for (const on of main.querySelectorAll(`#bloc-${one.dataset.bloc} .bloc-tete, #plan [data-montre][data-bloc="${one.dataset.bloc}"]`)) {
        const who = document.createElement("b");
        who.className = "bloc-qui";
        who.append(copy(one.querySelector("bdi")));
        on.append(who);
      }
    }
  };

  const listen = () => {
    if (source && source.readyState !== EventSource.CLOSED) return;
    source = new EventSource("/events");
    for (const told of ["bot", "resync"]) source.addEventListener(told, soon);
  };
  const beat = () => {
    clearTimeout(timer);
    hurried = false;
    if (over || document.hidden || !bench()) return;
    timer = setTimeout(beat, EVERY);
    if (asking) {
      again = true;
      return;
    }
    listen();
    asking = true;
    const req = new XMLHttpRequest();
    req.open("POST", "/bot/presence");
    [req.responseType, req.timeout] = ["document", 10_000];
    req.setRequestHeader("HX-CSRF", document.querySelector('meta[name="csrf-token"]').content);
    const at = where();
    sent = at.toString();
    // Seule une page qui a bougé prévient les autres : deux fenêtres de la même personne ne se répondent pas sans fin.
    at.set("moved", sent === told ? "0" : "1");
    // Refus ou panne : on ne sait plus qui est là, donc personne n'est nommé.
    req.onloadend = () => {
      asking = false;
      const read = req.status === 200 ? req.response?.getElementById("collegues-lus") : null;
      present = [...read?.children ?? []];
      told = read ? sent : "";
      draw();
      // Droit retiré (403) : la page relue ne se modifie plus.
      const late = read ? read.dataset.etat : { 401: "session", 403: "refus" }[req.status];
      if (late && bench() && late !== bench().dataset.empreinte) document.dispatchEvent(new CustomEvent("waqf:ailleurs", { detail: late }));
      if (again) soon();
      again = false;
    };
    req.send(at);
  };
  function soon() {
    if (hurried || over || document.hidden) return;
    hurried = true;
    clearTimeout(timer);
    timer = setTimeout(beat, SOON);
  }

  for (const act of ["click", "focusin", "focusout", "input", "keyup"]) {
    main.addEventListener(act, () => setTimeout(() => {
      if (!bench() || where().toString() === sent) return;
      draw();
      soon();
    }));
  }
  main.addEventListener("click", ({ target }) => {
    const go = target.closest("[data-va]");
    if (go) document.dispatchEvent(new CustomEvent("waqf:ouvre", { detail: go.dataset.va }));
  });
  document.addEventListener("waqf:dessin", () => {
    draw();
    soon();
  });
  document.addEventListener("visibilitychange", () => {
    if (!document.hidden) beat();
    else {
      source?.close();
      clearTimeout(timer);
      hurried = false;
    }
  });
  // Page cachée après une déconnexion (`waqf-compose.js`).
  document.addEventListener("waqf:covered", () => {
    over = true;
    source?.close();
  });
  beat();
}
