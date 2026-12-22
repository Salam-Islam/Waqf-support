// Connexion par passkey (P0-T8b2b), ou par code de récupération (P0-T8b3b2). Rien n'est injecté en HTML : `textContent` et attributs seulement.
// Le chemin de retour vient du serveur, qui n'accepte qu'un chemin relatif.
document.addEventListener("DOMContentLoaded", () => {
  const form = document.getElementById("login");
  if (!form) return;
  const recovery = document.getElementById("recovery-login");
  const status = document.getElementById("login-status");
  const link = document.getElementById("login-next");
  const csrf = document.querySelector('meta[name="csrf-token"]').content;
  const decode = (text) => {
    const b64 = text.replace(/-/g, "+").replace(/_/g, "/");
    return Uint8Array.from(atob(b64.padEnd(Math.ceil(b64.length / 4) * 4, "=")), (c) => c.charCodeAt(0)).buffer;
  };
  const encode = (buffer) =>
    btoa(String.fromCharCode(...new Uint8Array(buffer))).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
  const post = async (path, body) => {
    const res = await fetch(path, {
      method: "POST",
      headers: { "Content-Type": "application/json", "HX-CSRF": csrf },
      body: JSON.stringify(body),
    });
    if (!res.ok) throw new Error(String(res.status));
    return res.json();
  };
  // Lien de remise à zéro d'un accès (`app agent-reset`) : le code est après `#`, que le navigateur n'envoie jamais au
  // serveur. Il passe dans son champ et quitte la barre d'adresse (l'historique du navigateur, lui, garde le lien, qui ne sert
  // qu'une fois et une heure au plus) ; la personne saisit son adresse.
  const readLink = () => {
    const code = /^#recovery=([A-Z2-7-]{1,64})$/.exec(location.hash)?.[1];
    if (!code) return;
    history.replaceState(null, "", location.pathname + location.search);
    recovery.elements.code.value = code;
    recovery.closest("details").open = true;
    recovery.elements.email.focus();
  };
  readLink();
  addEventListener("hashchange", readLink);
  form.addEventListener("submit", async (event) => {
    event.preventDefault();
    status.textContent = "";
    try {
      const options = await post("/login/options", { email: form.elements.email.value });
      const { publicKey } = options;
      publicKey.challenge = decode(publicKey.challenge);
      for (const c of publicKey.allowCredentials) c.id = decode(c.id);
      const cred = await navigator.credentials.get({ publicKey });
      const r = cred.response;
      const done = await post("/login/finish", {
        login_id: options.login_id,
        next: form.dataset.next,
        credential: {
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
        },
      });
      if (!done.reminder) {
        location.assign(done.next);
        return;
      }
      form.hidden = true;
      status.textContent = form.dataset.reminder;
      link.href = done.next;
      link.hidden = false;
    } catch {
      status.textContent = form.dataset.error;
    }
  });
  recovery.addEventListener("submit", async (event) => {
    event.preventDefault();
    try {
      const { email, code } = recovery.elements;
      const done = await post("/login/recovery", { email: email.value, code: code.value });
      location.assign(done.next);
    } catch {
      document.getElementById("recovery-status").textContent = recovery.dataset.error;
    }
  });
});
