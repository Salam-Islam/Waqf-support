// Gestes courants du champ de réponse et de la note interne (P1-T10, P1-T12, P1-T22 ; F-MAIL-OUT-5, F-COLLAB-5, AC-COLLAB-3,
// AC-RBAC-1-1) : recharger, fermer, revenir en arrière, double clic, réseau coupé, session finie, long texte, note jamais
// envoyée, lecteur sans champ. Chaque essai a sa demande et compte seulement ses propres lignes. Données inventées.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import path from "node:path";
import { type Browser, type Page, expect, test } from "@playwright/test";

const people = {
  agent: { id: "0190a8f0-0000-7000-8000-0000000000b1", token: randomBytes(32) },
  viewer: { id: "0190a8f0-0000-7000-8000-0000000000b2", token: randomBytes(32) },
  mate: { id: "0190a8f0-0000-7000-8000-0000000000b4", token: randomBytes(32) },
};
const url = "https://localhost:8080";
const hash = (token: Buffer) => createHash("sha256").update(token).digest("hex");

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}
const open = (id: string, token: Buffer) =>
  sql(`INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${hash(token)}', 'hex'), '${id}', now() + interval '1 day');`);

test.beforeAll(() => {
  for (const [role, { id, token }] of Object.entries(people)) {
    sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${id}', 'composeur-${role}@example.org', '${role === "mate" ? "Zohra" : "Composeur"}', '${role === "mate" ? "agent" : role}') ON CONFLICT DO NOTHING;`);
    open(id, token);
  }
});

/** Demande ouverte à laquelle on peut répondre ; sa boîte est éteinte, rien ne part vraiment. */
function request() {
  const name = `composeur-${randomUUID().slice(0, 8)}`;
  const number = sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('${name}@example.org', '${name}.example.org', 'imap', 993, 'smtp', 465, 'mailbox-${name}', false) RETURNING id),
            c AS (INSERT INTO contacts (display_name) VALUES ('Hafsa') RETURNING id),
            e AS (INSERT INTO contact_emails (email, contact_id) SELECT '${name}@example.net', id FROM c),
            v AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
                  SELECT c.id, b.id, 'email', '${name}', 'open', now() FROM c, b RETURNING id, contact_id, number),
            m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Salam.' FROM v)
       SELECT number FROM v`);
  const of = `JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number}`;
  return {
    path: `/c/WS-${number}`,
    /** Ce que l'équipe a écrit : le genre et le texte, dans l'ordre. */
    written: () => sql(`SELECT m.kind || ':' || m.body_text FROM messages m ${of} AND m.kind <> 'inbound' ORDER BY m.created_at, m.id`),
    /** Envois d'email demandés : un seul par réponse, aucun pour une note. */
    emails: () => sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id ${of} AND o.kind = 'send_email'`),
    draft: () => sql(`SELECT coalesce(max(d.body), '') FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`),
  };
}

async function enter(browser: Browser, lang = "fr", who: keyof typeof people = "agent", token = people[who].token) {
  const context = await browser.newContext({ baseURL: "http://localhost:8080", viewport: { width: 1440, height: 900 } });
  const sign = (value: Buffer) =>
    context.addCookies([
      { name: "__Host-sid", value: value.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
      { name: "__Host-waqf-lang", value: lang, url, secure: true },
    ]);
  await sign(token);
  const tab = await context.newPage();
  const problems: string[] = [];
  tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) problems.push(msg.text()); });
  tab.on("pageerror", (error) => problems.push(String(error)));
  return { context, tab, problems, sign };
}

// Rôle et zone fonctionnelle, jamais la mise en page : ces essais valent dans les deux langues.
const parts = (tab: Page) => ({
  reply: tab.locator("#reply-body"),
  note: tab.locator("#note-body"),
  toReply: tab.locator('[role="tab"][aria-controls="panneau-reponse"]'),
  toNote: tab.locator('[role="tab"][aria-controls="panneau-note"]'),
  send: tab.locator('form[hx-post$="/reply"] button:not([type="button"]):not([form])'),
  add: tab.locator('form[hx-post$="/note"] button:not([type="button"])'),
  banner: tab.locator("#request-error"),
});
const answered = (tab: Page, end: string) => tab.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith(end));

test("ac_p1_t10_note_and_reply_never_swap_e2e", async ({ browser }) => {
  // F-MAIL-OUT-5 : deux textes ouverts ensemble. La note reste interne et la réponse seule part, quel que soit l'ordre.
  for (const lang of ["fr", "ar"]) {
    const { context, tab, problems } = await enter(browser, lang);
    const { path: at, written, emails } = request();
    const { reply, note, toReply, toNote, send, add } = parts(tab);
    await tab.goto(at);
    await expect(tab.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
    await reply.fill("Texte public");
    await toNote.click();
    await note.fill("Entre nous seulement");
    // Au clavier, du champ au bouton : Entrée n'envoie que la note.
    await add.press("Enter");
    await expect(note).toHaveValue("");
    await expect.poll(written).toBe("internal_note:Entre nous seulement");
    expect(emails()).toBe("0");
    await expect(reply).toHaveValue("Texte public");
    await note.fill("Seconde note, pas envoyée");
    await toReply.click();
    await send.press("Enter");
    await expect(reply).toHaveValue("");
    await expect.poll(written).toBe("internal_note:Entre nous seulement\npublic_reply:Texte public");
    expect(emails()).toBe("1");
    await expect(note).toHaveValue("Seconde note, pas envoyée");
    expect(problems, lang).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t9a_double_send_leaves_once_e2e", async ({ browser }) => {
  // Double clic, puis deux Entrées pendant l'envoi : une réponse, un email.
  const { context, tab, problems } = await enter(browser);
  for (const gesture of ["souris", "clavier"]) {
    const { path: at, written, emails } = request();
    const { reply, send } = parts(tab);
    await tab.goto(at);
    const asked: string[] = [];
    tab.on("request", (r) => { if (r.url().endsWith(`${at}/reply`)) asked.push(r.url()); });
    await tab.route(`**${at}/reply`, async (route) => {
      await new Promise((resolve) => setTimeout(resolve, 300));
      await route.continue();
    });
    await reply.fill(`Une seule fois, ${gesture}`);
    const done = answered(tab, "/reply");
    if (gesture === "souris") await send.dblclick();
    else {
      await send.press("Enter");
      await send.press("Enter");
    }
    expect((await done).status()).toBe(200);
    // La page relue montre la réponse : tout envoi de trop serait déjà parti.
    await expect(tab.getByText(`Une seule fois, ${gesture}`)).toBeVisible();
    await expect(reply).toHaveValue("");
    expect(asked).toHaveLength(1);
    expect(written()).toBe(`public_reply:Une seule fois, ${gesture}`);
    expect(emails()).toBe("1");
  }
  expect(problems).toEqual([]);
  await context.close();
});

test("ac_p1_t9a_lost_answer_never_sends_twice_e2e", async ({ browser }) => {
  // Réseau coupé avant l'envoi : rien ne part, le texte reste. Puis la réponse est écrite mais son « oui » se perd : la
  // renvoyer est refusé, la page le dit et le texte reste.
  const { context, tab } = await enter(browser);
  const { path: at, written, emails } = request();
  const { reply, send, banner } = parts(tab);
  await tab.goto(at);
  await reply.fill("Envoyée une fois");
  await context.setOffline(true);
  await send.click();
  await expect(banner).toContainText("Pas de réponse du serveur");
  await expect(reply).toHaveValue("Envoyée une fois");
  expect(written()).toBe("");
  await context.setOffline(false);
  await tab.route(`**${at}/reply`, async (route) => {
    await route.fetch();
    await route.abort();
  }, { times: 1 });
  await send.click();
  await expect.poll(written).toBe("public_reply:Envoyée une fois");
  await expect(banner).toContainText("Pas de réponse du serveur");
  await expect(reply).toHaveValue("Envoyée une fois");
  const again = answered(tab, "/reply");
  await send.click();
  expect((await again).status()).toBe(409);
  await expect(tab.locator("#reply-status")).toHaveText(/\S/);
  await expect(reply).toHaveValue("Envoyée une fois");
  expect(written()).toBe("public_reply:Envoyée une fois");
  expect(emails()).toBe("1");
  await context.close();
});

test("ac_p1_t12_draft_leaves_after_the_network_returns_e2e", async ({ browser }) => {
  // F-COLLAB-5 : un enregistrement perdu dans une coupure repart seul, sans autre frappe.
  const { context, tab } = await enter(browser);
  const { path: at, draft } = request();
  const { reply } = parts(tab);
  await tab.goto(at);
  await context.setOffline(true);
  const lost = tab.waitForEvent("requestfailed", { predicate: (r) => r.url().endsWith("/draft"), timeout: 15_000 });
  await reply.fill("Écrit pendant la coupure");
  await lost;
  expect(draft()).toBe("");
  await context.setOffline(false);
  await expect.poll(draft, { timeout: 15_000 }).toBe("Écrit pendant la coupure");
  await context.close();
});

test("ac_p1_t12_closed_tab_keeps_the_last_text_e2e", async ({ browser }) => {
  // L'onglet fermé juste après la frappe, sans attendre les 5 s : un nouvel onglet retrouve le texte.
  const { context, tab } = await enter(browser);
  const { path: at, draft } = request();
  await tab.goto(at);
  await parts(tab).reply.fill("Fermé aussitôt");
  const other = await context.newPage();
  await tab.close({ runBeforeUnload: true });
  await expect.poll(draft, { timeout: 4000 }).toBe("Fermé aussitôt");
  await other.goto(at);
  await expect(parts(other).reply).toHaveValue("Fermé aussitôt");
  await context.close();
});

test("ac_p1_t12_text_cleared_after_a_quick_reload_stays_cleared_e2e", async ({ browser }) => {
  // Page rechargée juste après la frappe : l'enregistrement arrive au serveur après la lecture de la page neuve, qui ne le sait
  // pas. Le texte effacé ensuite l'est aussi sur le serveur : il ne revient pas à la page suivante (P1-T22zb).
  const { context, tab, problems } = await enter(browser);
  const { path: at, draft } = request();
  const { reply } = parts(tab);
  await tab.goto(at);
  // L'enregistrement du départ est retenu jusqu'à ce que la page neuve soit lue, comme un réseau lent.
  let release = () => {};
  const read = new Promise<void>((done) => { release = done; });
  await context.route("**/draft", async (route) => {
    const body = route.request().postData() ?? "";
    await read;
    await context.request.post(route.request().url(), { data: body, headers: route.request().headers() });
    await route.abort();
  }, { times: 1 });
  await reply.fill("À ne pas garder");
  await tab.reload();
  await expect(reply).toHaveValue("À ne pas garder");
  await reply.fill("");
  release();
  await expect.poll(draft, { timeout: 4000 }).toBe("À ne pas garder");
  await expect.poll(draft, { timeout: 15_000 }).toBe("");
  // Le premier refus (le serveur a un texte plus récent, le nôtre) est attendu ; rien n'est annoncé à l'agent.
  await expect(tab.locator("#reply-status")).toBeEmpty();
  await tab.reload();
  await expect(reply).toHaveValue("");
  expect(problems.filter((said) => !/409|ERR_FAILED/.test(said))).toEqual([]);
  await context.close();
});

test("ac_p1_t12_text_cleared_after_a_lost_answer_stays_cleared_e2e", async ({ browser }) => {
  // Le serveur enregistre, sa réponse se perd, et le texte est effacé : il ne revient pas, même si la page est quittée
  // avant l'enregistrement suivant (P1-T22zb).
  const { context, tab } = await enter(browser);
  const { reply } = parts(tab);
  const lose = (times: number) =>
    context.route("**/draft", async (route) => {
      await context.request.post(route.request().url(), { data: route.request().postData() ?? "", headers: route.request().headers() });
      await route.abort();
    }, { times });
  for (const leaves of [false, true]) {
    const { path: at, draft } = request();
    await tab.goto(at);
    await lose(1);
    await reply.fill("Réponse perdue");
    await expect.poll(draft, { timeout: 15_000 }).toBe("Réponse perdue");
    await reply.fill("");
    if (!leaves) await expect.poll(draft, { timeout: 15_000 }).toBe("");
    await tab.reload();
    await expect(reply).toHaveValue("");
    await expect(tab.locator("#reply-status")).toBeEmpty();
    await expect.poll(draft, { timeout: 15_000 }).toBe("");
  }
  await context.close();
});

test("ac_p1_t22_note_kept_when_the_page_is_left_e2e", async ({ browser }) => {
  // La note n'est enregistrée nulle part ailleurs : recharger, ou aller voir une autre demande et revenir, la garde. Ajoutée,
  // elle ne revient pas.
  const { context, tab, problems } = await enter(browser);
  const [first, second] = [request(), request()];
  const { reply, note, toNote, add } = parts(tab);
  await tab.goto(first.path);
  await reply.fill("Réponse en cours");
  await toNote.click();
  await note.fill("Note en cours");
  await tab.reload();
  await expect(note).toHaveValue("Note en cours");
  await expect(reply).toHaveValue("Réponse en cours");
  await tab.goto(second.path);
  await expect(note).toHaveValue("");
  await expect(reply).toHaveValue("");
  await tab.goBack();
  await expect(note).toHaveValue("Note en cours");
  await expect(reply).toHaveValue("Réponse en cours");
  await toNote.click();
  await add.click();
  await expect(note).toHaveValue("");
  await expect.poll(first.written).toBe("internal_note:Note en cours");
  await tab.reload();
  await expect(reply).toHaveValue("Réponse en cours");
  await expect(note).toHaveValue("");
  expect(first.written()).toBe("internal_note:Note en cours");
  expect(problems).toEqual([]);
  // Ajoutée, mais la page n'a pas pu se relire (elle garde alors le texte) : rechargée, la note est dans le fil, pas dans le champ.
  await toNote.click();
  await note.fill("Note suivante");
  await tab.route(`**${first.path}`, (route) => (route.request().isNavigationRequest() ? route.continue() : route.abort()));
  const added = answered(tab, "/note");
  await add.click();
  expect((await added).status()).toBe(200);
  await expect(tab.locator("#note-status")).toHaveText(/\S/);
  await tab.reload();
  await expect(reply).toHaveValue("Réponse en cours");
  await expect(note).toHaveValue("");
  expect(first.written()).toBe("internal_note:Note en cours\ninternal_note:Note suivante");
  await context.close();
});

test("ac_p1_t20_session_ended_while_writing_keeps_both_texts_e2e", async ({ browser }) => {
  // Session finie pendant la saisie : « Envoyer » le dit, rien ne part ; reconnecté puis rechargé, les deux textes sont là et
  // la réponse part une fois.
  const [old, fresh] = [randomBytes(32), randomBytes(32)];
  open(people.agent.id, old);
  const { context, tab, sign } = await enter(browser, "fr", "agent", old);
  const { path: at, written, emails } = request();
  const { reply, note, toReply, toNote, send, banner } = parts(tab);
  await tab.goto(at);
  await toNote.click();
  await note.fill("Note tardive");
  await toReply.click();
  await reply.fill("Réponse tardive");
  sql(`UPDATE sessions SET revoked_at = now() WHERE id_hash = decode('${hash(old)}', 'hex')`);
  const refused = answered(tab, "/reply");
  await send.click();
  expect((await refused).status()).toBe(401);
  await expect(banner).toContainText("Votre session est terminée");
  await expect(reply).toHaveValue("Réponse tardive");
  expect(written()).toBe("");
  open(people.agent.id, fresh);
  await sign(fresh);
  await tab.reload();
  await expect(reply).toHaveValue("Réponse tardive");
  await expect(note).toHaveValue("Note tardive");
  await send.click();
  await expect.poll(written).toBe("public_reply:Réponse tardive");
  expect(emails()).toBe("1");
  await context.close();
});

test("ac_p1_t12_long_pasted_text_is_kept_and_sent_whole_e2e", async ({ browser }) => {
  // 19 000 lettres arabes collées : plus de 64 Kio une fois encodées, au-delà de ce qu'un envoi de page fermée accepte.
  const { context, tab, problems } = await enter(browser, "ar");
  const { path: at, written, draft } = request();
  const { reply, send } = parts(tab);
  const text = `${"السلام عليكم ".repeat(1500)}آخر`;
  await context.grantPermissions(["clipboard-read", "clipboard-write"], { origin: "http://localhost:8080" });
  await tab.goto(at);
  await tab.evaluate((long) => navigator.clipboard.writeText(long), text);
  await reply.focus();
  await tab.keyboard.press("Control+v");
  await expect(reply).toHaveValue(text);
  await expect.poll(() => draft() === text, { timeout: 15_000 }).toBe(true);
  await tab.reload();
  await expect(reply).toHaveValue(text);
  await send.click();
  await expect(reply).toHaveValue("");
  expect(written() === `public_reply:${text}`).toBe(true);
  expect(problems).toEqual([]);
  await context.close();
});

test("ac_p1_t9a_reader_has_no_field_and_no_shortcut_e2e", async ({ browser }) => {
  // AC-RBAC-1-1 : un lecteur lit, sans champ ; les touches de réponse et de note n'ouvrent rien, et la page n'écrit rien.
  for (const lang of ["fr", "ar"]) {
    const { context, tab, problems } = await enter(browser, lang, "viewer");
    const { path: at, written } = request();
    const posts: string[] = [];
    tab.on("request", (r) => { if (r.method() === "POST") posts.push(new URL(r.url()).pathname.split("/").at(-1) ?? ""); });
    await tab.goto(at);
    await expect(tab.locator("#main article").getByText("Salam.", { exact: true })).toBeVisible();
    await tab.locator("h1").click();
    for (const key of ["r", "n"]) await tab.keyboard.press(key);
    // La palette répond : les scripts de la page sont bien là, ce silence n'est pas celui d'une page morte.
    await tab.keyboard.press("Control+k");
    await expect(tab.locator("#palette")).toBeVisible();
    await tab.keyboard.press("Escape");
    await expect(tab.locator("#main textarea")).toHaveCount(0);
    expect(posts.filter((name) => ["reply", "note", "draft"].includes(name))).toEqual([]);
    expect(written()).toBe("");
    expect(problems, lang).toEqual([]);
    await context.close();
  }
});

test("ac_p0_t8b_signed_out_for_good_e2e", async ({ browser }) => {
  // Parcours 1 de TESTING §5, sa fin : la vraie déconnexion (les autres essais la remplacent). La session est fermée en base,
  // et ni l'ancien témoin ni « page précédente » ne rouvrent la demande.
  const token = randomBytes(32);
  open(people.agent.id, token);
  const { context, tab, sign } = await enter(browser, "fr", "agent", token);
  const { path: at } = request();
  await tab.goto(at);
  await parts(tab).reply.fill("Texte privé");
  await tab.locator(".profile-menu > summary").click();
  const left = answered(tab, "/logout");
  await tab.getByRole("button", { name: "Se déconnecter" }).click();
  expect((await left).status()).toBeLessThan(400);
  await expect(tab.getByRole("button", { name: "Se déconnecter" })).toHaveCount(0);
  expect(sql(`SELECT count(*) FROM sessions WHERE id_hash = decode('${hash(token)}', 'hex') AND revoked_at IS NULL`)).toBe("0");
  await tab.goBack();
  await expect(tab).toHaveURL(/\/login\?next=/);
  await expect(tab.locator("#reply-body")).toHaveCount(0);
  await sign(token);
  await tab.goto(at);
  await expect(tab).toHaveURL(/\/login/);
  expect(await tab.evaluate(() => JSON.stringify(sessionStorage))).not.toContain("Texte privé");
  await context.close();
});

test("ac_p1_t10_mention_reaches_the_colleague_e2e", async ({ browser }) => {
  // Parcours 4 de TESTING §5 : une note nomme une collègue au clavier ; elle trouve la demande dans « Mentions », la lit, et
  // rien de la note n'entre dans ce qui part par email, pas même dans l'annonce qui la prévient.
  const { context, tab, problems } = await enter(browser);
  const { path: at, written, emails } = request();
  const { note, toNote, add } = parts(tab);
  await tab.goto(at);
  await toNote.click();
  await note.pressSequentially("Peux-tu regarder, @Zoh");
  await expect(tab.getByRole("option", { name: "@Zohra" })).toBeVisible();
  await tab.keyboard.press("Enter");
  await expect(note).toHaveValue("Peux-tu regarder, @Zohra ");
  await tab.keyboard.type("secret-interne");
  await add.press("Enter");
  await expect.poll(written).toBe("internal_note:Peux-tu regarder, @Zohra secret-interne");
  expect(emails()).toBe("0");
  expect(sql("SELECT count(*) FROM outbox WHERE payload::text LIKE '%secret-interne%'")).toBe("0");
  const mate = await enter(browser, "fr", "mate");
  await mate.tab.goto("/inbox?view=mentions");
  await mate.tab.locator(`a[href^="${at}?"]`).first().click();
  await expect(mate.tab.locator("#main article").getByText("secret-interne")).toBeVisible();
  // Celle ou celui qui a écrit la note n'est pas nommé : sa propre vue reste sans cette demande.
  await tab.goto("/inbox?view=mentions");
  await expect(tab.locator("h1")).toBeVisible();
  await expect(tab.locator(`a[href^="${at}?"]`)).toHaveCount(0);
  expect([...problems, ...mate.problems]).toEqual([]);
  await mate.context.close();
  await context.close();
});

test("ac_p1_t7_leaving_during_an_upload_warns_e2e", async ({ browser }) => {
  // Un fichier en route : recharger demande d'abord. Rester laisse l'envoi finir ; ensuite, plus rien n'est demandé.
  const { context, tab } = await enter(browser);
  const { path: at } = request();
  let release = () => {};
  const held = new Promise<void>((done) => { release = done; });
  await tab.route(`**${at}/files/new`, async (route) => {
    await held;
    await route.continue();
  });
  await tab.goto(at);
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  const started = tab.waitForRequest(`**${at}/files/new`);
  await parts(tab).reply.fill("Avec une photo");
  await tab.locator('input[type="file"]').setInputFiles({ name: "photo.png", mimeType: "image/png", buffer: png });
  await started;
  const asked = tab.waitForEvent("dialog");
  const reload = tab.reload({ timeout: 2000 }).catch(() => null);
  const dialog = await asked;
  expect(dialog.type()).toBe("beforeunload");
  await dialog.dismiss();
  await reload;
  release();
  const joined = tab.locator("#reply-files").getByText("photo.png");
  await expect(joined).toBeVisible();
  const dialogs: string[] = [];
  tab.on("dialog", (one) => {
    dialogs.push(one.type());
    void one.accept();
  });
  await tab.reload();
  await expect(joined).toBeVisible();
  expect(dialogs).toEqual([]);
  await context.close();
});

test("ac_p1_t20_next_account_in_the_same_tab_finds_no_text_e2e", async ({ browser }) => {
  // Session finie sans déconnexion, puis un autre compte dans le même onglet : aucun autre onglet n'est là pour le dire, les textes
  // du premier quittent quand même le navigateur.
  const { context, tab, sign } = await enter(browser);
  const { path: at } = request();
  await tab.route("**/draft", (route) => route.abort());
  await tab.goto(at);
  await parts(tab).reply.fill("Texte privé");
  await tab.reload();
  await expect(parts(tab).reply).toHaveValue("Texte privé");
  const stored = () => tab.evaluate(() => JSON.stringify(sessionStorage));
  expect(await stored()).toContain("Texte privé");
  await sign(people.mate.token);
  await tab.goto("/inbox");
  await expect(tab.locator("h1")).toBeVisible();
  await expect.poll(stored).not.toContain("Texte privé");
  await tab.goto(at);
  await expect(parts(tab).reply).toHaveValue("");
  await context.close();
});

test("ac_p1_t12_text_chosen_after_a_conflict_is_saved_e2e", async ({ browser }) => {
  // Deux onglets : le vieux est refusé. L'agent regarde l'autre texte, revient au sien : c'est son choix, il s'enregistre.
  const { context, tab } = await enter(browser);
  const { path: at, draft } = request();
  const other = await context.newPage();
  await tab.goto(at);
  await other.goto(at);
  await parts(other).reply.fill("Écrit dans l'autre onglet");
  await expect.poll(draft, { timeout: 15_000 }).toBe("Écrit dans l'autre onglet");
  await other.close();
  const refused = tab.waitForResponse((r) => r.url().endsWith("/draft") && r.status() === 409, { timeout: 15_000 });
  await parts(tab).reply.fill("Écrit ici");
  await refused;
  const swap = tab.getByRole("button", { name: "Afficher l'autre texte" });
  await swap.click();
  await expect(parts(tab).reply).toHaveValue("Écrit dans l'autre onglet");
  await swap.click();
  await expect(parts(tab).reply).toHaveValue("Écrit ici");
  await expect.poll(draft, { timeout: 15_000 }).toBe("Écrit ici");
  await context.close();
});
