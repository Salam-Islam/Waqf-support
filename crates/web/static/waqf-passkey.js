// Enrôlement d'une passkey depuis la page d'invitation (P0-T8a), puis codes de récupération (P0-T8b3b) ; ajout d'une
// passkey à son compte (page `/passkeys/new`, même formulaire `#enrol`, sans nom), précédé si besoin d'une
// ré-authentification (formulaire `#reauth`, P0-T8b4c) ; nouveaux codes de récupération (formulaire `#codes`) ;
// retrait d'une passkey depuis `/passkeys` (liste `#passkeys`) ; gestes de l'écran Équipe (`#team-member`) ; arrêt, relance et mise en ligne du bot (`#bot-gesture`), import d'un bot (`#bot-import`), export (`#bot-export`), export des listes (`#export-lists`). Rien n'est injecté en HTML : `textContent` seulement.
// Chargé dans <head> : on attend que la page soit lue, sinon `#enrol` n'existe pas encore.
document.addEventListener("DOMContentLoaded", () => {
  const form = document.getElementById("enrol");
  const reauth = document.getElementById("reauth");
  const renew = document.getElementById("codes");
  // Codes et lien d'invitation, montrés une seule fois à côté de la navigation : quitter la page demande confirmation, tant
  // qu'ils n'ont pas été copiés.
  let copied = false;
  document.addEventListener("copy", () => (copied = true));
  window.addEventListener("beforeunload", (event) => {
    if (!copied && document.querySelector(".seule :is(#recovery, #invite-done):not([hidden])")) event.preventDefault();
  });
  const owned = document.getElementById("passkeys");
  const member = document.getElementById("team-member");
  const invite = document.getElementById("team-invite");
  const take = document.getElementById("export-person");
  const erase = document.getElementById("erase-person");
  const invited = document.getElementById("team-invitations");
  const bot = document.getElementById("bot-gesture");
  const load = document.getElementById("bot-import");
  const out = document.getElementById("bot-export");
  if (!bot && !load && !form && !reauth && !renew && !owned && !member && !invite && !invited) return;
  const status = document.getElementById("enrol-status");
  let csrf = document.querySelector('meta[name="csrf-token"]').content;
  // Jeton de ré-authentification : remis à cette page seulement, gardé en mémoire, jamais stocké (H1).
  let reauthToken = null;
  const decode = (text) => {
    const b64 = text.replace(/-/g, "+").replace(/_/g, "/");
    return Uint8Array.from(atob(b64.padEnd(Math.ceil(b64.length / 4) * 4, "=")), (c) => c.charCodeAt(0)).buffer;
  };
  const encode = (buffer) =>
    btoa(String.fromCharCode(...new Uint8Array(buffer))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  const post = async (path, body) => {
    const res = await fetch(path, {
      method: "POST",
      headers: {
        "Content-Type": body instanceof Uint8Array ? "application/octet-stream" : "application/json",
        "HX-CSRF": csrf,
        ...(reauthToken ? { "X-Waqf-Reauth": reauthToken } : {}),
      },
      body: body instanceof Uint8Array ? body : JSON.stringify(body),
    }).catch(() => {
      throw new Error("network");
    });
    if (!res.ok) throw new Error(res.headers.get("X-Waqf-Refused") ?? String(res.status));
    return res;
  };
  // Pourquoi un geste n'est pas fait (P2-T21b) : session finie, page périmée, panne et droit refusé ont leur texte, commun
  // à toutes les pages (`#request-error`) ; le reste garde le message du geste (`own`). Une confirmation expirée ou
  // déjà utilisée montre de nouveau son bouton, sans recharger ni perdre ce qui est rempli.
  const explain = (error, own) => {
    const why = String(error?.message);
    if (why === "401" && reauth) {
      reauthToken = null;
      reauth.hidden = false;
      for (const gated of document.querySelectorAll("[data-after-reauth], #enrol, #codes")) gated.hidden = true;
      status.textContent = reauth.dataset.expired;
      return;
    }
    const shared = document.querySelector("#request-error p")?.dataset ?? {};
    const known = { session: "session", csrf: "stale", 403: "denied", 404: "missing", network: "network" }[why];
    const key = known ?? (/^5\d\d$/.test(why) ? "failed" : null);
    status.textContent = (why === "409" && own.conflict) || shared[key] || own.error;
  };
  // Import d'un bot (P5-T3f) : le fichier choisi est lu une fois ; la clé d'accès signe son empreinte, et ce sont ces octets-là
  // qui partent. Un autre choix demande une autre signature ; un renvoi après une coupure garde le même identifiant.
  let file = null;
  const chosen = document.getElementById("bot-file");
  const key = document.getElementById("bot-import-key");
  const forget = () => {
    file = null;
    reauthToken = null;
    load.hidden = key.hidden = true;
    status.textContent = "";
  };
  // Un fichier corrigé puis rechoisi sous le même nom doit être relu : sans cela, le navigateur n'annonce aucun changement.
  chosen?.addEventListener("click", () => {
    chosen.value = "";
    forget();
  });
  chosen?.addEventListener("change", async () => {
    const [picked] = chosen.files;
    forget();
    if (!picked) return;
    if (picked.size > Number(chosen.dataset.max)) {
      status.textContent = load.dataset.large;
      return;
    }
    try {
      const bytes = new Uint8Array(await picked.arrayBuffer());
      const digest = new Uint8Array(await crypto.subtle.digest("SHA-256", bytes));
      // Un autre fichier choisi pendant la lecture : c'est lui qui compte.
      if (chosen.files[0] !== picked) return;
      file = { bytes, digest: Array.from(digest, (b) => b.toString(16).padStart(2, "0")).join(""), op: crypto.randomUUID() };
      key.hidden = reauth.hidden = false;
      status.textContent = load.dataset.ready;
    } catch {
      status.textContent = load.dataset.error;
    }
  });
  load?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const go = load.querySelector("button");
    if (go.disabled || !file) return;
    go.disabled = chosen.disabled = true;
    const { bytes, op } = file;
    try {
      const { gaps } = await (await post(`/bot/import?op=${op}&expected=${load.dataset.expected}`, bytes)).json();
      load.hidden = chosen.form.hidden = key.hidden = true;
      const list = document.getElementById("bot-gaps");
      for (const [title, gap] of gaps) {
        const name = document.createElement("bdi");
        name.textContent = title;
        list.appendChild(document.createElement("li")).append(name, ` (${gap})`);
      }
      document.getElementById("bot-gaps-title").hidden = gaps.length === 0;
      const done = document.getElementById("bot-imported");
      done.hidden = false;
      done.focus();
      status.textContent = "";
    } catch (error) {
      const own = { 413: load.dataset.large }[error.message] ?? load.dataset[error.message];
      if (own) status.textContent = own;
      else explain(error, load.dataset);
      go.disabled = chosen.disabled = false;
    }
  });
  reauth?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const signing = file;
    const compared = source?.files[0];
    try {
      const { publicKey } = await (await post("/reauth/options", { purpose: reauth.dataset.purpose, contact: (take ?? erase)?.dataset.contact, content: file?.digest ?? bot?.elements.content?.value, mark: bot?.elements.mark?.value, revision: bot?.elements.revision?.value, version: (out ?? bot)?.elements.version?.value })).json();
      publicKey.challenge = decode(publicKey.challenge);
      for (const c of publicKey.allowCredentials ?? []) c.id = decode(c.id);
      const cred = await navigator.credentials.get({ publicKey });
      const r = cred.response;
      const done = await (await post("/reauth", {
        id: cred.id,
        rawId: encode(cred.rawId),
        type: cred.type,
        extensions: cred.getClientExtensionResults(),
        response: {
          authenticatorData: encode(r.authenticatorData),
          clientDataJSON: encode(r.clientDataJSON),
          signature: encode(r.signature),
          userHandle: r.userHandle ? encode(r.userHandle) : null,
        },
      })).json();
      // Nouvelle session (nouveau cookie) : le jeton CSRF de la page change avec elle.
      csrf = done.csrf_token;
      // Les gestes htmx de la page (autres sessions, langue, déconnexion) lisent le leur ici.
      document.querySelector('meta[name="csrf-token"]').content = csrf;
      // Un autre fichier choisi pendant la signature : elle ne vaut pas pour lui.
      if (file !== signing || source?.files[0] !== compared) return;
      reauthToken = done.reauth_token;
      reauth.hidden = true;
      if (form ?? renew) (form ?? renew).hidden = false;
      for (const button of document.querySelectorAll("[data-after-reauth]")) button.hidden = false;
      status.textContent = "";
      if (file) load.querySelector("button").focus();
      // Le bouton de confirmation vient de disparaître : le clavier va à celui qui le remplace (bot, IA, journal).
      document.querySelector("#bot-gesture [data-after-reauth] button, #bot-export button, #settings-bot button, #settings-ai button, #settings-ai-service :is(input[type=password], button), #settings-sessions button, #settings-links button, #settings-mailbox button, #settings-roles button, #settings-updates button, #settings-profile button, #settings-file button, #export-audit :is(input:checked, button), #export-lists button")?.focus();
    } catch (error) {
      // Ici, un 401 est la passkey refusée : son propre message.
      explain(error?.message === "401" ? null : error, reauth.dataset);
    }
  });
  // Codes de récupération : montrés cette fois seulement, jamais gardés par la page.
  const show = (codes) => {
    const list = document.getElementById("recovery-codes");
    for (const code of codes ?? []) list.appendChild(document.createElement("li")).textContent = code;
    if (codes) document.getElementById("recovery").hidden = false;
  };
  renew?.addEventListener("submit", async (event) => {
    event.preventDefault();
    try {
      show((await (await post("/recovery-codes", {})).json()).recovery_codes);
      renew.hidden = true;
    } catch (error) {
      explain(error, renew.dataset);
    }
  });
  // Mes passkeys (M3) : retrait d'une passkey après la ré-authentification ; la page est relue ensuite.
  for (const button of document.querySelectorAll("[data-remove]")) {
    button.addEventListener("click", async () => {
      try {
        await post("/passkeys/remove", { credential_id: button.dataset.remove });
        location.reload();
      } catch (error) {
        explain(error, owned.dataset);
      }
    });
  }
  // Écran Équipe (P5-T14d2b) : un geste par ré-authentification, puis la page est relue (le jeton ne sert qu'une fois).
  const gesture = (id, path, body) =>
    document.getElementById(id)?.addEventListener("submit", async (event) => {
      event.preventDefault();
      try {
        await post(`/admin/team/${member.dataset.id}/${path}`, body(event.target));
        location.reload();
      } catch (error) {
        explain(error, member.dataset);
      }
    });
  gesture("team-role", "role", (f) => ({ role: f.elements.role.value }));
  gesture("team-sessions", "sessions", () => ({}));
  gesture("team-access", "access", (f) => ({ disabled: f.dataset.disabled === "true" }));
  // Droits en plus : on envoie ce qui change (cochés en plus, décochés) ; les raccourcis cochent deux cases.
  for (const button of document.querySelectorAll("#team-extras [data-shortcut]")) {
    button.addEventListener("click", () => {
      for (const value of button.dataset.shortcut.split(" ")) {
        const box = button.form.querySelector(`input[name="extra"][value="${value}"]`);
        if (box && !box.disabled) box.checked = true;
      }
    });
  }
  // « Mettre en ligne » exige « modifier » (SPEC, D11 et D14) : la case qui manque se coche, ou se décoche, avec l'autre.
  document.querySelector("#team-extras")?.addEventListener("change", ({ target }) => {
    const boxes = [...target.form.querySelectorAll('input[name="extra"]')];
    const linked = boxes.filter((box) => (target.checked ? box.value === target.dataset.needs : box.dataset.needs === target.value));
    for (const box of linked) if (!box.disabled) box.checked = target.checked;
  });
  gesture("team-extras", "extras", (f) => {
    const boxes = [...f.querySelectorAll('input[name="extra"]')];
    return {
      give: boxes
        .filter((box) => box.checked && !("held" in box.dataset))
        .map((box) => {
          const days = f.elements[`days-${box.value}`]?.value;
          return days ? { extra: box.value, days: Number(days) } : { extra: box.value };
        }),
      remove: boxes.filter((box) => !box.checked && "held" in box.dataset).map((box) => box.value),
    };
  });
  // Réglages sensibles : ce qui ferme ou supprime (P2-T8a), protections du bot (P5-T17), IA (P6-T5b2d), connexions (P2-T40c), liens permis (P2-T37c), boîtes mail (P2-T38c), mises à jour (P2-T52b), profil (P2-T36b), fichier (P2-T42b). Un enregistrement par
  // confirmation, puis retour à la page.
  const setting = (id, path, read, back = "/admin/settings") => {
    const form = document.getElementById(id);
    form?.addEventListener("submit", async (event) => {
      event.preventDefault();
      const save = form.querySelector("button");
      if (save.disabled) return;
      save.disabled = true;
      try {
        const values = [...new FormData(form)].map(([name, value]) => [name, read(value)]);
        await post(path, Object.fromEntries(values));
        location.assign(form.dataset.back ?? `${back}?saved=1`);
      } catch (error) {
        const own = { locked: form.dataset.locked, key: form.dataset.key }[error.message];
        if (own) status.textContent = own;
        else explain(error, form.dataset);
        save.disabled = false;
      }
    });
  };
  setting("settings-lasting", "/admin/settings/lasting", Number);
  setting("settings-bot", "/admin/settings/bot", String);
  setting("settings-ai", "/admin/ai/confirm", Number, "/admin/ai");
  setting("settings-ai-service", "/admin/ai/service/confirm", String);
  setting("settings-sessions", "/admin/sessions/confirm", Number, "/admin/sessions");
  setting("settings-links", "/admin/links/confirm", String, "/admin/links");
  setting("settings-roles", "/admin/role-rights/confirm", String);
  setting("settings-updates", "/admin/updates/confirm", String, "/admin/updates");
  setting("settings-mailbox", "/admin/mailboxes/confirm", String, "/admin/mailboxes");
  setting("settings-profile", "/admin/profiles/confirm", String, "/admin/profiles");
  setting("settings-file", "/admin/settings-file/confirm", String, "/admin/settings-file");
  // Fichier des réglages (P2-T42b) : lu ici, montré par le serveur (avant et après) ; rien n'est enregistré avant la clé.
  const source = document.getElementById("settings-source");
  // Le même fichier, corrigé, peut être choisi de nouveau.
  source?.addEventListener("click", () => (source.value = ""));
  source?.addEventListener("change", async () => {
    const [picked] = source.files;
    // Le tableau encore attendu et la clé déjà donnée étaient pour le fichier d'avant.
    source.form.dispatchEvent(new Event("htmx:abort"));
    reauthToken = null;
    reauth.hidden = false;
    document.getElementById("settings-file").hidden = true;
    document.getElementById("revue").replaceChildren();
    status.textContent = "";
    if (!picked) return;
    if (picked.size > Number(source.dataset.max)) {
      status.textContent = source.dataset.large;
      return;
    }
    try {
      const text = await picked.text();
      // Un autre fichier choisi pendant la lecture : c'est lui qui compte.
      if (source.files[0] !== picked) return;
      source.form.elements.content.value = text;
      source.form.requestSubmit();
    } catch {
      status.textContent = source.dataset.error;
    }
  });
  // Effacement d'une personne (P2-T8b2) : un seul envoi ; la page relue dit que c'est fait.
  erase?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const go = erase.querySelector("button");
    if (go.disabled) return;
    go.disabled = true;
    try {
      const ids = (list) => list.split(" ").filter(Boolean);
      await post(location.pathname, { contact: erase.dataset.contact, apart: ids(erase.dataset.apart), merged: ids(erase.dataset.merged) });
      location.reload();
    } catch (error) {
      if (error.message === "423") status.textContent = erase.dataset.busy;
      else explain(error, erase.dataset);
      go.disabled = false;
    }
  });
  // Copie de toutes les données (P2-T13d) : le serveur la prépare, la page relue dit où elle en est.
  const everything = document.getElementById("export-everything");
  everything?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const go = everything.querySelector("button");
    if (go.disabled) return;
    go.disabled = true;
    try {
      await post("/admin/export", {});
      location.reload();
    } catch (error) {
      if (error.message === "423") status.textContent = everything.dataset.busy;
      else explain(error, everything.dataset);
      go.disabled = false;
    }
  });
  // Le nom que le serveur donne au fichier.
  const named = (res) => /filename="([^"]+)"/.exec(res.headers.get("Content-Disposition"))?.[1];
  // Un fichier reçu du serveur, remis au navigateur sous ce nom.
  const save = async (res, name) => {
    const file = URL.createObjectURL(await res.blob());
    const link = document.createElement("a");
    link.href = file;
    link.download = name;
    link.click();
    setTimeout(() => URL.revokeObjectURL(file), 60_000);
  };
  // Export du journal d'audit (P2-T24) : un fichier par confirmation, nommé par le serveur.
  const journal = document.getElementById("export-audit");
  journal?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const go = journal.querySelector("button");
    if (go.disabled) return;
    go.disabled = true;
    try {
      const res = await post(location.pathname, { after: Number(new FormData(journal).get("after")) });
      // Écrit au journal, mais coupé en route : à refaire depuis la même ligne.
      await save(res, named(res) ?? "journal-audit.jsonl").catch(() => {
        throw new Error("cut");
      });
      journal.hidden = true;
      document.getElementById("export-again").hidden = false;
      status.textContent = res.headers.get("X-Waqf-Complete") === "true" ? journal.dataset.done : journal.dataset.more;
    } catch (error) {
      const own = { cut: journal.dataset.cut, 423: journal.dataset.busy, 429: journal.dataset.limited }[error.message];
      if (own) status.textContent = own;
      else explain(error, journal.dataset);
      go.disabled = false;
    }
  });
  // Un fichier par confirmation, nommé par le serveur : export du bot (P5-T3g), changements en attente ou une version, et des
  // listes sans demande (P5-T16), la recherche de l'adresse.
  const download = (form, path, body, name) =>
    form?.addEventListener("submit", async (event) => {
      event.preventDefault();
      const go = form.querySelector("button");
      if (go.disabled) return;
      go.disabled = true;
      try {
        const res = await post(path, body());
        await save(res, named(res) ?? name);
        form.hidden = true;
        status.textContent = form.dataset.done;
        status.focus();
      } catch (error) {
        const own = form.dataset[error.message];
        if (own) status.textContent = own;
        else explain(error, form.dataset);
        go.disabled = false;
      }
    });
  download(out, "/bot/export", () => ({ version: out.elements.version.value }), "bot.json");
  download(document.getElementById("export-lists"), location.pathname + location.search, () => ({}), "waqf-lists.csv");
  // Export des données d'une personne (P2-T8b6) : le fichier est remis au navigateur, un par confirmation.
  take?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const go = take.querySelector("button");
    if (go.disabled) return;
    go.disabled = true;
    try {
      await save(await post(location.pathname, { contact: take.dataset.contact }), take.dataset.file);
      take.hidden = true;
      status.textContent = take.dataset.done;
    } catch (error) {
      const own = { 413: take.dataset.large, 423: take.dataset.busy }[error.message];
      if (own) status.textContent = own;
      else explain(error, take.dataset);
      go.disabled = false;
    }
  });
  // Invitation (P5-T14d2b3) : le lien est montré une seule fois, à transmettre à la personne.
  invite?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const send = invite.querySelector("button");
    if (send.disabled) return;
    send.disabled = true;
    try {
      const res = await post("/admin/team/invite", { email: invite.elements.email.value, role: invite.elements.role.value });
      const { link } = await res.json();
      invite.hidden = true;
      document.getElementById("invite-done").hidden = false;
      const shown = document.getElementById("invite-link");
      shown.value = link;
      shown.focus();
      shown.select();
    } catch (error) {
      explain(error, invite.dataset);
    } finally {
      send.disabled = false;
    }
  });
  // Arrêter, relancer ou mettre en ligne le bot (P5-T5c2, P5-T6c) : un seul envoi ; un refus dit par le serveur a son texte dans
  // la page. Renvoyé après une coupure, le geste garde son identifiant : il n'a pas de second effet.
  const op = bot && crypto.randomUUID();
  bot?.addEventListener("submit", async (event) => {
    event.preventDefault();
    const go = bot.querySelector("button");
    if (go.disabled || go.closest("[hidden]")) return;
    go.disabled = true;
    try {
      await post(bot.getAttribute("action"), { op, ...Object.fromEntries(new FormData(bot)) });
      location.assign(bot.dataset.next ?? "/bot/history");
    } catch (error) {
      const own = bot.dataset[error.message];
      if (own) status.textContent = own;
      else explain(error, bot.dataset);
      go.disabled = false;
    }
  });
  // Retrait d'un lien vivant (P5-T14d2b4) : un geste par confirmation, puis la page est relue.
  for (const button of invited?.querySelectorAll("button[data-email]") ?? []) {
    button.addEventListener("click", async () => {
      if (button.disabled) return;
      button.disabled = true;
      try {
        await post("/admin/team/invite/revoke", { email: button.dataset.email });
        location.reload();
      } catch (error) {
        explain(error, invited.dataset);
        button.disabled = false;
      }
    });
  }
  form?.addEventListener("submit", async (event) => {
    event.preventDefault();
    try {
      const { publicKey } = await (await post(location.pathname + "/options", { display_name: form.elements.display_name?.value })).json();
      publicKey.challenge = decode(publicKey.challenge);
      publicKey.user.id = decode(publicKey.user.id);
      for (const c of publicKey.excludeCredentials ?? []) c.id = decode(c.id);
      const cred = await navigator.credentials.create({ publicKey });
      // Session « recovery » (M3) : case cochée par défaut, les autres passkeys sont retirées avec l'ajout.
      const others = form.elements.remove_others?.checked ? "?remove_others=1" : "";
      const res = await post(location.pathname + "/passkey" + others, {
        id: cred.id,
        rawId: encode(cred.rawId),
        type: cred.type,
        extensions: cred.getClientExtensionResults(),
        response: {
          attestationObject: encode(cred.response.attestationObject),
          clientDataJSON: encode(cred.response.clientDataJSON),
          transports: cred.response.getTransports ? cred.response.getTransports() : [],
        },
      });
      const done = await res.json();
      show(done.recovery_codes);
      form.hidden = true;
      status.textContent = form.dataset.done;
      const next = document.getElementById("enrol-next");
      if (next && done.next) {
        next.href = done.next;
        next.hidden = false;
      }
    } catch (error) {
      if (reauth) explain(error, form.dataset);
      else status.textContent = form.dataset.error;
    }
  });
});
