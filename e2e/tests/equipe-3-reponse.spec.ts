// Écrire et envoyer une réponse : brouillon gardé, fichiers joints, aperçu, envoi, annulation.
// L'administrateur est celui qu'a enrôlé enrolment.spec.ts. Les essais se suivent : ils partagent sa page.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import AxeBuilder from "@axe-core/playwright";
import path from "node:path";
import { type Page, expect, test } from "@playwright/test";
import { asAdmin, consoleErrors, laptop, liveRead, page, problems, readable, replyableConversation, root, signedInTab, sql, urgentConversation } from "../equipe";

asAdmin();

test("ac_p1_t6_script_never_executes", async ({ browser }, info) => {
  // P1-T6c : un HTML piégé écrit directement en base (sans passer par le nettoyage de la réception) est nettoyé de
  // nouveau par la route, puis affiché dans l'iframe isolée : aucun script, aucune boîte de dialogue, aucune requête
  // vers un autre hôte. Données inventées, domaines example.*.
  sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Karim') RETURNING id),
             v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
                   SELECT id, 'email', 'Piège HTML', 'open', now() FROM c RETURNING id, contact_id),
             m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_html_clean)
                   SELECT id, 'inbound', contact_id, 'texte',
                          $h$<p>Salam</p><script>parent.document.title='pwned'</script>
                          <img src=x onerror="parent.document.title='pwned'"><svg onload="alert(1)"></svg>
                          <a href="javascript:alert(2)">lien</a><img src="https://track.example/p.gif">
                          <form action="https://evil.example"><button>envoyer</button></form>$h$
                   FROM v RETURNING id)
        INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion,
                                sender_mismatch, category, from_junk)
        SELECT id, sha256('t6c-key'), sha256('t6c-raw'), 'karim@example.net', '{}', '{}', false, 'human', false FROM m`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Piège HTML'");
  const baseURL = info.project.use.baseURL ?? "";
  const context = await browser.newContext({ baseURL, locale: "fr", extraHTTPHeaders: { "Accept-Language": "fr" } });
  await context.addCookies(await page.context().cookies());
  const tab = await context.newPage();
  // La page parente note tout message reçu d'une autre fenêtre (postMessage) : l'iframe ne doit jamais lui parler.
  await tab.addInitScript(() => {
    (window as unknown as { received: unknown[] }).received = [];
    window.addEventListener("message", (e) => (window as unknown as { received: unknown[] }).received.push(e.data));
  });
  const dialogs: string[] = [];
  tab.on("dialog", (dialog) => {
    dialogs.push(dialog.message());
    void dialog.dismiss();
  });
  const consoleLines: string[] = [];
  tab.on("console", (msg) => consoleLines.push(`${msg.type()}: ${msg.text()}`));
  tab.on("pageerror", (err) => consoleLines.push(`exception: ${err.message}`));
  const outside: string[] = [];
  context.on("request", (r) => {
    if (!r.url().startsWith(baseURL)) outside.push(r.url());
  });
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("details.more > summary", { hasText: "Email d'origine" }).click();
  const frame = tab.frameLocator("iframe");
  await expect(frame.locator("p").first()).toHaveText("Salam");
  await frame.getByText("lien").click();
  await expect(frame.locator("script, svg, form, button, [onerror], [onload], a[href^='javascript']")).toHaveCount(0);
  expect(await tab.title()).not.toBe("pwned");
  expect(await tab.evaluate(() => (window as unknown as { received: unknown[] }).received)).toEqual([]);
  // Le document de l'iframe a une origine opaque (sandbox), dans la page comme ouvert directement par son URL.
  const src = (await tab.locator("iframe").getAttribute("src")) ?? "";
  const inner = tab.frames().find((f) => f.url().endsWith(src));
  expect(await inner?.evaluate(() => window.origin)).toBe("null");
  const direct = await tab.goto(src);
  expect(direct?.headers()["content-security-policy"]).toContain("sandbox allow-popups allow-popups-to-escape-sandbox");
  expect(await tab.evaluate(() => window.origin)).toBe("null");
  expect(dialogs).toEqual([]);
  expect(consoleLines).toEqual([]);
  expect(outside).toEqual([]);
  await context.close();
});

test("ac_p1_t9a_reply_queued_e2e", async () => {
  // P1-T9a : réponse saisie dans le formulaire (htmx, jeton CSRF, corps urlencoded), mise en file, puis affichée
  // « en file d'envoi » et échappée. Boîte désactivée (aucune relève IMAP). Données inventées, domaines example.*.
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Yacine') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'yacine@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Horaires du vendredi', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Horaires du vendredi'");
  problems.length = 0;
  await page.goto(`/c/WS-${number}`);
  await page.getByLabel("Répondre au contact").fill("Wa alaykum salam,\n<b>c'est corrigé</b>.");
  const posted = page.waitForResponse((r) => r.url().endsWith("/reply"));
  await page.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await posted).status()).toBe(200);
  await expect(page.getByText("en file d'envoi", { exact: true })).toBeVisible();
  await expect(page.locator(".rich p", { hasText: "<b>c'est corrigé</b>." })).toBeVisible();
  expect(sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
              WHERE o.kind = 'send_email' AND o.sent_at IS NULL AND c.number = ${number}`)).toBe("1");
  expect(problems).toEqual([]);
});

test("ac_p1_t11_concurrent_replies_e2e", async ({ browser }, info) => {
  // AC-COLLAB-1 (P1-T11d) : deux agents ont la même demande ouverte et répondent. Le premier envoi part ; le second
  // est refusé avec le message de collision et la réponse reste dans le champ. (Le premier envoi demande d'abord une
  // confirmation, puisque le second agent écrit : présence, P1-T11c.) « Recharger en gardant ma réponse »
  // montre la réponse du premier agent et remet la réponse du second dans le champ ; il peut alors l'envoyer.
  // Second agent : session posée en base (jeton de test de faible entropie, empreinte SHA-256 comme en production).
  const raw = Buffer.alloc(32, 0xcd);
  const hash = createHash("sha256").update(raw).digest("hex");
  sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('karim@example.org', 'Karim', 'agent') RETURNING id)
        INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${hash}', 'hex'), id, now() + interval '1 day' FROM a`);
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-collision@example.org', 'reply-collision.example.org', 'imap', 993, 'smtp', 465, 'mailbox-collision', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Samir') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'samir@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Deux réponses en même temps', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Deux réponses en même temps'");
  const sent = () => sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                          WHERE c.number = ${number} AND m.kind = 'public_reply'`);
  const first = await signedInTab(browser, info, { language: "fr" });
  const second = await browser.newContext({ baseURL: info.project.use.baseURL, locale: "fr", extraHTTPHeaders: { "Accept-Language": "fr" } });
  // Même cookie que celui de la connexion de l'admin (domaine, drapeaux), avec le jeton du second agent.
  const admin = (await page.context().cookies()).find((c) => c.name === "__Host-sid");
  if (!admin) throw new Error("pas de session admin");
  await second.addCookies([{ ...admin, value: raw.toString("base64url") }]);
  const other = await second.newPage();
  const errors: string[] = [];
  for (const tab of [first.tab, other]) {
    tab.on("console", (msg) => {
      // Le refus 409 est attendu : Chromium l'écrit dans la console comme une ressource en échec.
      if ((msg.type() === "error" || msg.type() === "warning") && !msg.text().includes("409")) errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.goto(`/c/WS-${number}`);
  }
  await first.tab.getByLabel("Répondre au contact").fill("Réponse d'Aïcha");
  const draft = "Réponse de Karim,\nsur deux lignes.";
  const composing = other.waitForResponse((r) => r.url().endsWith("/presence") && r.request().postData() === "kind=composing");
  await other.getByLabel("Répondre au contact").fill(draft);
  expect((await composing).status()).toBe(200);
  // Karim écrit (présence, P1-T11c) : l'envoi d'Aïcha demande d'abord une confirmation, puis part.
  const asked = first.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await first.tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await asked).status()).toBe(409);
  await expect(first.tab.locator("#reply-status")).toContainText("Karim écrit une réponse à cette demande.");
  const ok = first.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await first.tab.locator("#reply-status").getByRole("button", { name: "Envoyer quand même" }).click();
  expect((await ok).status()).toBe(200);
  const refused = other.waitForResponse((r) => r.url().endsWith("/reply"));
  await other.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await refused).status()).toBe(409);
  await expect(other.locator("#reply-status")).toContainText("La demande a changé pendant que vous écriviez");
  await expect(other.getByLabel("Répondre au contact")).toHaveValue(draft);
  expect(sent()).toBe("1");
  await other.getByRole("button", { name: "Recharger en gardant ma réponse" }).click();
  await expect(other.locator(".rich p", { hasText: "Réponse d'Aïcha" })).toBeVisible();
  await expect(other.getByLabel("Répondre au contact")).toHaveValue(draft);
  await expect(other.locator("#reply-status")).toHaveText("Votre réponse est remise dans le champ. Relisez les nouveaux messages avant d'envoyer.");
  // Depuis P1-T20, le brouillon reste gardé tant qu'il n'est pas envoyé ; le message de collision ne sert qu'une fois.
  const drafts = () => other.evaluate(() => Object.keys(window.sessionStorage).filter((k) => k.startsWith("waqf.draft:")).length);
  expect(await drafts()).toBe(1);
  const again = other.waitForResponse((r) => r.url().endsWith("/reply"));
  await other.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await again).status()).toBe(200);
  await expect(other.locator(".rich p", { hasText: "sur deux lignes." })).toBeVisible();
  await expect(other.locator("#reply-status")).toHaveText("Réponse mise en file d'envoi.");
  expect(await drafts()).toBe(0);
  expect(sent()).toBe("2");
  expect(errors).toEqual([]);
  await first.context.close();
  await second.close();
});

test("ac_p1_t15_send_confirmation_e2e", async ({ browser }, info) => {
  // P1-T15c : la même personne a une autre demande en cours, assignée à un autre agent. L'envoi demande une
  // confirmation qui nomme l'autre demande ; « Envoyer quand même » renvoie le formulaire (même texte) et la réponse
  // part. Données inventées, domaines example.*.
  sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('leila@example.org', 'Leila', 'agent') RETURNING id),
             b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-confirm@example.org', 'reply-confirm.example.org', 'imap', 993, 'smtp', 465, 'mailbox-confirm', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Imane') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'imane@example.net', id FROM c),
             o AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, assignee_id)
                   SELECT c.id, b.id, 'email', 'Première demande d''Imane', 'open', now(), a.id FROM c, b, a)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Seconde demande d''Imane', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Seconde demande d''Imane'");
  const other = sql("SELECT number FROM conversations WHERE subject = 'Première demande d''Imane'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const errors: string[] = [];
  tab.on("console", (msg) => {
    // Le refus 409 (confirmation demandée) est attendu : Chromium l'écrit dans la console comme une ressource en échec.
    if ((msg.type() === "error" || msg.type() === "warning") && !msg.text().includes("409")) errors.push(msg.text());
  });
  tab.on("pageerror", (err) => errors.push(err.message));
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Wa alaykum salam Imane");
  const asked = tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await asked).status()).toBe(409);
  const status = tab.locator("#reply-status");
  await expect(status).toContainText("Cette personne a une autre demande en cours");
  await expect(status.getByRole("link", { name: `WS-${other}` })).toHaveAttribute("target", "_blank");
  await expect(status).toContainText("Assignée à Leila");
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("Wa alaykum salam Imane");
  const sentNow = tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await status.getByRole("button", { name: "Envoyer quand même" }).click();
  const answer = await sentNow;
  expect(answer.request().postData()).toContain("confirm=");
  expect(answer.status()).toBe(200);
  await expect(tab.locator(".rich p", { hasText: "Wa alaykum salam Imane" })).toBeVisible();
  expect(errors).toEqual([]);
  await context.close();
});

test("ac_p1_t11_presence_e2e", async ({ browser }, info) => {
  // P1-T11c (F-COLLAB-4) : deux agents ont la même demande ouverte. Dès que Nour écrit dans le champ de réponse, l'autre
  // agent voit « Nour écrit une réponse… » (à son battement suivant, au plus 10 s) ; s'il envoie quand même, l'envoi
  // demande une confirmation qui nomme Nour, puis part. Quand Nour vide le champ, elle redevient « consulte ».
  // Trois attentes d'un battement (au plus 10 s chacune) : le délai par défaut de 30 s ne suffit pas toujours.
  test.setTimeout(60_000);
  // Second agent : session posée en base (jeton de test de faible entropie, empreinte SHA-256 comme en production).
  const raw = Buffer.alloc(32, 0xce);
  const hash = createHash("sha256").update(raw).digest("hex");
  sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('nour@example.org', 'Nour', 'agent') RETURNING id)
        INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${hash}', 'hex'), id, now() + interval '1 day' FROM a`);
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-presence@example.org', 'reply-presence.example.org', 'imap', 993, 'smtp', 465, 'mailbox-presence', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Yasmine') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'yasmine@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Qui écrit ?', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Qui écrit ?'");
  const first = await signedInTab(browser, info, { language: "fr" });
  const second = await browser.newContext({ baseURL: info.project.use.baseURL, locale: "fr", extraHTTPHeaders: { "Accept-Language": "fr" } });
  const admin = (await page.context().cookies()).find((c) => c.name === "__Host-sid");
  if (!admin) throw new Error("pas de session admin");
  await second.addCookies([{ ...admin, value: raw.toString("base64url") }]);
  const nour = await second.newPage();
  const errors: string[] = [];
  for (const tab of [first.tab, nour]) {
    tab.on("console", (msg) => {
      // Le refus 409 (confirmation demandée) est attendu : Chromium l'écrit dans la console comme une ressource en échec.
      if ((msg.type() === "error" || msg.type() === "warning") && !msg.text().includes("409")) errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.goto(`/c/WS-${number}`);
  }
  const seen = first.tab.locator("#presence-list");
  await expect(seen).toHaveText("Nour consulte", { timeout: 15_000 });
  await expect(nour.locator("#presence-list")).toContainText("consulte", { timeout: 15_000 });
  await nour.getByLabel("Répondre au contact").fill("Je m'en occupe");
  await expect(seen).toHaveText("Nour écrit une réponse…", { timeout: 15_000 });
  await first.tab.getByLabel("Répondre au contact").fill("Wa alaykum salam Yasmine");
  const asked = first.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await first.tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await asked).status()).toBe(409);
  const status = first.tab.locator("#reply-status");
  await expect(status).toContainText("Nour écrit une réponse à cette demande.");
  expect(sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
              WHERE c.number = ${number} AND m.kind = 'public_reply'`)).toBe("0");
  const sentNow = first.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await status.getByRole("button", { name: "Envoyer quand même" }).click();
  expect((await sentNow).status()).toBe(200);
  await expect(first.tab.locator(".rich p", { hasText: "Wa alaykum salam Yasmine" })).toBeVisible();
  await nour.getByLabel("Répondre au contact").fill("");
  await expect(first.tab.locator("#presence-list")).toHaveText("Nour consulte", { timeout: 15_000 });
  expect(errors).toEqual([]);
  // Battement refusé (session finie, panne) : le bandeau est vidé, il ne montre pas une présence périmée.
  await first.tab.route("**/presence", (route) => route.fulfill({ status: 401, body: "" }));
  await first.tab.getByLabel("Répondre au contact").fill("Encore un mot");
  await expect(first.tab.locator("#presence-list")).toBeEmpty({ timeout: 15_000 });
  await first.context.close();
  await second.close();
});

test("ac_p1_t19c_format_buttons_e2e", async ({ browser }, info) => {
  // P1-T19c : les boutons du champ de réponse écrivent la syntaxe dans le texte (gras au clavier par Ctrl B, liste
  // et lien par leur bouton, activés au clavier) ; la réponse envoyée s'affiche avec du gras, une liste et un lien
  // qui montre son libellé.
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-ter@example.org', 'reply-ter.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support-ter', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia-forme@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Boutons de mise en forme', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Boutons de mise en forme'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  const tools = tab.getByRole("group", { name: "Mise en forme" });
  await expect(tools).toBeVisible();
  const select = (text: string) =>
    field.evaluate((el: HTMLTextAreaElement, part) => {
      const at = el.value.indexOf(part);
      el.setSelectionRange(at, at + part.length);
    }, text);
  await field.fill("Appuyez sur Enregistrer\nouvrir\nrégler\nle guide");
  await select("Enregistrer");
  await field.press("Control+b");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\nouvrir\nrégler\nle guide");
  // Une seconde fois sur la même sélection : le gras est retiré ; Ctrl Z le rend.
  await field.press("Control+b");
  await expect(field).toHaveValue("Appuyez sur Enregistrer\nouvrir\nrégler\nle guide");
  await field.press("Control+z");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\nouvrir\nrégler\nle guide");
  await select("ouvrir\nrég");
  await tools.getByRole("button", { name: "Liste" }).press("Enter");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\n- ouvrir\n- régler\nle guide");
  await expect(field).toBeFocused();
  await select("le guide");
  await tools.getByRole("button", { name: "Lien" }).press("Enter");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\n- ouvrir\n- régler\n[le guide](https://)");
  // L'adresse à remplacer est sélectionnée : la saisie la remplace.
  await tab.keyboard.type("https://example.org/aide");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\n- ouvrir\n- régler\n[le guide](https://example.org/aide)");
  // Sans sélection : le bouton Gras pose les étoiles et place le curseur entre elles.
  await field.press("Control+End");
  await tools.getByRole("button", { name: "Gras" }).click();
  await tab.keyboard.type("Merci");
  await expect(field).toHaveValue(/\(https:\/\/example\.org\/aide\)\*\*Merci\*\*$/);
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.getByText("en file d'envoi", { exact: true })).toBeVisible();
  const reply = tab.locator(".thread .message").last();
  await expect(reply.locator(".rich strong").first()).toHaveText("Enregistrer");
  await expect(reply.locator(".rich ul li")).toHaveText(["ouvrir", "régler"]);
  await expect(reply.getByRole("link", { name: "le guide" })).toHaveAttribute("href", "https://example.org/aide");
  await context.close();
});

test("ac_p1_t19c_email_preview_e2e", async ({ browser }, info) => {
  // P1-T19c2 : « Aperçu de l'email », au clavier. Le dialogue montre l'email tel qu'il partirait (mise en forme,
  // styles en ligne appliqués sous la CSP propre à l'iframe, message cité), dans la langue du contact (ici l'arabe,
  // alors que l'interface est en français). Le brouillon ne bouge pas, rien n'est envoyé ; Échap ferme et rend le
  // focus. Un texte vide n'ouvre rien et l'explique.
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-apercu@example.org', 'reply-apercu.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support-apercu', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia-apercu@example.net', id FROM c),
             v AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, language)
                   SELECT c.id, b.id, 'email', 'Aperçu avant envoi', 'open', now(), 'ar' FROM c, b RETURNING id, contact_id),
             m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                   SELECT id, 'inbound', contact_id, 'الشاشة سوداء' FROM v RETURNING id)
        INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, rfc_message_id)
        SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id::text || 'r', 'UTF8')),
               'nadia-apercu@example.net', '{}', 'human', 'apercu-1@example.net' FROM m`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Aperçu avant envoi'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const seen: string[] = [];
  tab.on("console", (msg) => {
    // L'iframe de l'aperçu n'exécute aucun script : le navigateur le note quand Playwright y clique (son propre
    // script d'action). L'email, lui, n'a pas de script (`ac_p1_t9b_html_has_no_script_or_tracking`).
    if (msg.text().startsWith("Blocked script execution in ")) return;
    if (msg.type() === "error" || msg.type() === "warning") seen.push(`${msg.type()}: ${msg.text()}`);
  });
  tab.on("pageerror", (err) => seen.push(`exception: ${err.message}`));
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  const open = tab.getByRole("button", { name: "Aperçu de l'email" });
  const dialog = tab.getByRole("dialog", { name: "Aperçu de l'email" });
  const draft = "السلام عليكم\n\nاضغط **حفظ** ثم [الدليل](https://example.org/aide).";
  await field.fill(draft);
  await open.press("Enter");
  await expect(dialog).toBeVisible();
  const email = tab.frameLocator("#email-preview iframe");
  await expect(email.locator("strong", { hasText: "حفظ" })).toBeVisible();
  await expect(email.getByRole("link", { name: "الدليل" })).toHaveAttribute("href", "https://example.org/aide");
  await expect(email.locator("html")).toHaveAttribute("dir", "rtl");
  await expect(email.locator("blockquote")).toHaveText("الشاشة سوداء");
  await expect(email.getByText(`WS-${number}`)).toBeVisible();
  // Les styles en ligne de l'email sont appliqués : la CSP de la page (sans style en ligne) ne s'y étend pas.
  expect(await email.locator("body").evaluate((el) => getComputedStyle(el).backgroundColor)).toBe("rgb(245, 242, 234)");
  // Un lien cliqué dans l'aperçu s'ouvre dans un autre onglet : l'aperçu reste en place.
  // (La page visée est simulée : le test ne sort pas sur le réseau.)
  await context.route("https://example.org/**", (route) => route.fulfill({ contentType: "text/plain", body: "guide" }));
  const [popup] = await Promise.all([context.waitForEvent("page"), email.getByRole("link", { name: "الدليل" }).click()]);
  await popup.waitForURL("https://example.org/aide");
  await popup.close();
  await expect(email.locator("strong", { hasText: "حفظ" })).toBeVisible();
  await dialog.getByRole("button", { name: "Fermer" }).focus();
  await tab.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(open).toBeFocused();
  await expect(tab.locator("#email-preview iframe")).toHaveCount(0);
  await expect(field).toHaveValue(draft);
  expect(sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number}`)).toBe("1");
  // Un second aperçu, après une retouche, montre le nouveau texte ; un double clic n'en demande qu'un.
  await field.fill("نص جديد");
  await open.dblclick();
  await expect(tab.frameLocator("#email-preview iframe").getByText("نص جديد")).toBeVisible();
  await dialog.getByRole("button", { name: "Fermer" }).click();
  await expect(dialog).toBeHidden();
  expect(seen).toEqual([]);
  // Texte vide : pas de dialogue, le message d'état du formulaire l'explique (le navigateur note le refus 422 dans
  // sa console : la console n'est donc plus lue ensuite).
  await field.fill("");
  await open.click();
  await expect(tab.locator("#reply-status")).toHaveText("La réponse est vide.");
  await expect(dialog).toBeHidden();
  // Demande refusée (ici un jeton CSRF abîmé, comme sur une page périmée) : rien ne s'ouvre, et c'est dit.
  await field.fill("نص جديد");
  await tab.evaluate(() => document.querySelector('meta[name="csrf-token"]')?.setAttribute("content", "x"));
  await open.click();
  await expect(tab.locator("#reply-status")).toContainText("L'aperçu n'a pas pu être préparé.");
  await expect(dialog).toBeHidden();
  await expect(tab.locator("#email-preview-body")).toBeEmpty();
  await context.close();
});

test("ac_p1_t8d_cancel_countdown_announced", async ({ browser }, info) => {
  // Compte à rebours de « Annuler l'envoi » : le nombre décroît (masqué aux lecteurs d'écran, qui reçoivent une
  // description fixe) ; à l'échéance le bouton disparaît et une zone role="status" déjà présente l'annonce.
  // L'horloge de la page est simulée (page.clock) : l'échéance côté page ne dépend que de data-hide-after-ms.
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-bis@example.org', 'reply-bis.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support-bis', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Samia') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'samia@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Compte à rebours', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Compte à rebours'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  // Sans temps réel (P1-T8c) : une relecture de la page arrivée après l'échéance simulée remettrait le bouton, que le
  // serveur, à l'heure réelle, offre encore.
  await tab.route("**/events", (route) => route.abort());
  await tab.clock.install();
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Wa alaykum salam.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  const form = tab.locator("form[data-hide-after-ms]");
  await expect(form).toBeVisible();
  const countdown = form.locator("[data-countdown]");
  await expect(countdown).toHaveAttribute("aria-hidden", "true");
  const first = Number(await countdown.textContent());
  expect(first).toBeGreaterThanOrEqual(8);
  expect(first).toBeLessThanOrEqual(10);
  const button = form.getByRole("button");
  await expect(button).toHaveAccessibleName("Annuler l'envoi");
  await expect(button).toHaveAccessibleDescription("possible pendant quelques secondes après l'envoi");
  const status = tab.locator("#cancel-expired[role=status]");
  await expect(status).toHaveCount(1);
  await expect(status).toHaveText("");
  await tab.clock.runFor(3000);
  const later = Number(await countdown.textContent());
  expect(later).toBeLessThan(first);
  expect(later).toBeLessThanOrEqual(first - 2);
  await expect(form).toBeVisible();
  await tab.clock.runFor(8000);
  await expect(form).toHaveCount(0);
  await expect(status).toHaveText("Délai d'annulation écoulé : la réponse est partie en file d'envoi");
  await context.close();
});

test("ac_p1_t20_draft_survives_a_panel_change", async ({ browser }, info) => {
  // Essai du 15 déc. : changer la priorité rechargeait la page et le texte en cours de saisie était perdu.
  const number = replyableConversation("Brouillon et priorité");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  await field.fill("Wa alaykum salam,\nmerci, nous regardons.");
  await tab.locator("#triage-priority").selectOption("high");
  const save = tab.locator("form[data-save-when-changed]", { has: tab.locator("#triage-priority") }).getByRole("button", { name: "Enregistrer" });
  await save.click();
  // Page relue sans rechargement (P1-T20c) : « Enregistrer » est caché car la valeur du serveur est maintenant « haute ».
  await expect(tab.locator("#triage-status")).toHaveText("Enregistré.");
  await expect(save).toBeHidden();
  expect(sql(`SELECT priority FROM conversations WHERE number = ${number}`)).toBe("high");
  await expect(field).toHaveValue("Wa alaykum salam,\nmerci, nous regardons.");
  // Le texte revient sans prendre le focus : l'agent garde sa place dans la page.
  await expect(field).not.toBeFocused();
  // Un rechargement de la page (F5) ne le perd pas non plus.
  await tab.reload();
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("Wa alaykum salam,\nmerci, nous regardons.");
  // Le brouillon est propre à la demande : une autre demande a un champ vide.
  const other = replyableConversation("Autre demande");
  await tab.goto(`/c/WS-${other}`);
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("");
  await context.close();
});

test("ac_p1_t26_ctrl_enter_sends_once_and_can_be_undone", async ({ browser }, info) => {
  // Ctrl Entrée dans le champ : même envoi que le bouton, annulable. Entrée seule va à la ligne, une touche tenue n'envoie rien
  // de plus, et le même geste range une note interne sans rien envoyer.
  const number = replyableConversation("Envoi au clavier");
  const count = (where: string) => sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                                        WHERE c.number = ${number} AND ${where}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const reply = tab.getByLabel("Répondre au contact");
  await reply.fill("Bonjour,");
  await reply.press("Enter");
  await reply.pressSequentially("on regarde.");
  await expect(reply).toHaveValue("Bonjour,\non regarde.");
  await reply.evaluate((area) => area.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, repeat: true, bubbles: true, cancelable: true })));
  expect(await count("m.kind = 'public_reply'")).toBe("0");
  // Ce qui est tapé avant la réponse du serveur n'est pas perdu : c'est le texte suivant.
  await tab.route(/\/reply$/, async (route) => {
    await new Promise((done) => setTimeout(done, 700));
    await route.continue();
  });
  await reply.press("Control+Enter");
  await reply.pressSequentially("Ensuite");
  const cancel = tab.locator("form[data-hide-after-ms]").getByRole("button");
  await expect(cancel).toBeVisible();
  await expect(reply).toHaveValue("Ensuite");
  expect(await count("m.kind = 'public_reply'")).toBe("1");
  await cancel.click();
  await expect(reply).toHaveValue("Bonjour,\non regarde.\n\nEnsuite");
  await expect.poll(() => sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id
                                JOIN conversations c ON c.id = m.conversation_id
                                WHERE c.number = ${number} AND o.cancelled_at IS NOT NULL`)).toBe("1");
  await tab.locator("#onglet-note").click();
  await tab.locator("#note-body").fill("Vu avec le bureau.");
  await tab.locator("#note-body").press("Meta+Enter");
  await expect(tab.locator("#main").getByText("Vu avec le bureau.").first()).toBeVisible();
  await expect(tab.locator("#note-body")).toHaveValue("");
  expect(await count("m.kind = 'public_reply'")).toBe("1");
  // Un geste replié dans un panneau fermé (fenêtre étroite) s'atteint par la palette, qui ouvre les deux.
  await tab.setViewportSize({ width: 1100, height: 800 });
  await tab.locator("#fiche").evaluate((panel: HTMLDetailsElement) => (panel.open = false));
  await tab.keyboard.press("Control+k");
  await tab.locator("#palette-input").fill("Gérer cette");
  await tab.keyboard.press("Enter");
  await expect(tab.locator("#gerer-personne")).toBeFocused();
  await expect(tab.locator("#gerer a").last()).toBeVisible();
  await context.close();
});

test("ac_p1_t20_draft_cleared_after_send_and_back_after_cancel", async ({ browser }, info) => {
  // Après l'envoi, le champ est vide ; « Annuler l'envoi » remet le texte annulé dans le champ (il était perdu).
  const number = replyableConversation("Envoi puis annulation");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Réponse **annulée** ensuite.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  const cancel = tab.locator("form[data-hide-after-ms]").getByRole("button");
  await expect(cancel).toBeVisible();
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("");
  await cancel.click();
  await expect.poll(() => sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id
                                JOIN conversations c ON c.id = m.conversation_id
                                WHERE c.number = ${number} AND o.cancelled_at IS NOT NULL`)).toBe("1");
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("Réponse **annulée** ensuite.");
  await expect(tab.getByLabel("Répondre au contact")).toBeFocused();
  // Une réponse partie ne revient jamais dans le champ, même après F5.
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("form[data-hide-after-ms]")).toBeVisible();
  await tab.reload();
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("");
  await context.close();
});

/** Commande du serveur `app mailbox-send-mode`, par le binaire déjà construit pour le serveur de test (pas de `cargo`). */
function sendMode(address: string, mode: "parallel" | "live") {
  const app = path.join(process.env.CARGO_TARGET_DIR ?? path.join(root, "target"), "debug", "app");
  return execFileSync(app, ["mailbox-send-mode", "--address", address, mode, "e2e/config.toml"], { cwd: root, encoding: "utf8" });
}

test("ac_p2_t10_held_reply_shown_in_french_and_arabic", async ({ browser }, info) => {
  // P2-T10a : la boîte passe en marche parallèle par la commande du serveur ; l'agent en est prévenu avant d'écrire
  // (FR et AR), répond, puis l'envoi est rallumé : la réponse écrite pendant la marche parallèle est retenue (jamais
  // envoyée) et la page le dit, sans bouton d'annulation. Rien ne dépend du délai d'annulation : le rallumage retient
  // ce qui attend, que ce délai soit écoulé ou non.
  const number = replyableConversation("Marche parallèle");
  const address = sql(`SELECT b.address FROM mailboxes b JOIN conversations c ON c.mailbox_id = b.id WHERE c.number = ${number}`);
  expect(sendMode(address, "parallel")).toContain("0 réponse(s) retenue(s)");
  const fr = await signedInTab(browser, info, { language: "fr" });
  await fr.tab.goto(`/c/WS-${number}`);
  await expect(fr.tab.getByText("Marche parallèle : rien ne partira.", { exact: true })).toBeVisible();
  const ar = await signedInTab(browser, info, { language: "ar" });
  await ar.tab.goto(`/c/WS-${number}`);
  await expect(ar.tab.locator("html")).toHaveAttribute("dir", "rtl");
  await expect(ar.tab.getByText("تشغيل موازٍ: لن يُرسل شيء.", { exact: true })).toBeVisible();
  await ar.tab.screenshot({ path: info.outputPath("p2-t10-before-ar.png") });
  await fr.tab.getByLabel("Répondre au contact").fill("Wa alaykum salam, c'est corrigé.");
  const posted = fr.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await fr.tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await posted).status()).toBe(200);
  await expect(fr.tab.locator("#reply-status")).toHaveText("Réponse enregistrée. Marche parallèle : elle ne partira pas.");
  await fr.tab.screenshot({ path: info.outputPath("p2-t10-before-fr.png") });
  // Fin du délai d'annulation (P2-T10b, relecture de la PR 277) : le script annonce que la réponse ne partira pas.
  await expect(fr.tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
  await expect(fr.tab.locator("#cancel-expired")).toHaveText(
    "Délai d'annulation écoulé : réponse enregistrée, elle ne partira pas (marche parallèle)",
    { timeout: 20_000 },
  );
  await expect(fr.tab.locator("form[data-hide-after-ms]")).toHaveCount(0);
  expect(sendMode(address, "live")).toContain("1 réponse(s) retenue(s)");
  await fr.tab.reload();
  await expect(fr.tab.getByText("retenue, non envoyée (marche parallèle)", { exact: true })).toBeVisible();
  await expect(fr.tab.locator("form[data-hide-after-ms]")).toHaveCount(0);
  await expect(fr.tab.getByText("Marche parallèle : rien ne partira.", { exact: true })).toHaveCount(0);
  await ar.tab.reload();
  await expect(ar.tab.getByText("محتجزة، لم تُرسل (تشغيل موازٍ)", { exact: true })).toBeVisible();
  expect(sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
              WHERE c.number = ${number} AND o.held_at IS NOT NULL AND o.sent_at IS NULL AND m.delivery = 'held'`)).toBe("1");
  await fr.tab.screenshot({ path: info.outputPath("p2-t10-held-fr.png") });
  await ar.tab.screenshot({ path: info.outputPath("p2-t10-held-ar.png") });
  await fr.context.close();
  await ar.context.close();
});

test("ac_p1_t12_draft_saved_every_5_seconds", async ({ browser }, info) => {
  // Brouillon enregistré (P1-T12f2) : le texte du champ part au serveur toutes les 5 s ; un autre onglet (sans le
  // brouillon de l'onglet) le retrouve dans le champ ; une fois la réponse envoyée, il ne revient plus.
  const number = replyableConversation("Brouillon enregistré");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Salam, je vérifie l'heure du Asr.");
  await expect
    .poll(() => sql(`SELECT body FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`), { timeout: 15000 })
    .toBe("Salam, je vérifie l'heure du Asr.");
  const other = await context.newPage();
  await other.goto(`/c/WS-${number}`);
  await expect(other.getByLabel("Répondre au contact")).toHaveValue("Salam, je vérifie l'heure du Asr.");
  await expect(other.locator("#reply-status")).toHaveText("Brouillon enregistré remis dans le champ.");
  await other.close();
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("form[data-hide-after-ms]")).toBeVisible();
  const again = await context.newPage();
  await again.goto(`/c/WS-${number}`);
  await expect(again.getByLabel("Répondre au contact")).toHaveValue("");
  await context.close();
});

test("ac_p1_t22_emptied_field_erases_the_saved_draft", async ({ browser }, info) => {
  // P1-T22h (audit du 22 déc., G1) : vider le champ efface le brouillon du serveur, même après un enregistrement refusé ;
  // il ne revient ni au rechargement, ni dans un autre onglet.
  const number = replyableConversation("Brouillon vidé");
  const saved = () => sql(`SELECT coalesce(max(body), 'aucun') FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  await field.fill("Texte à oublier");
  await expect.poll(saved, { timeout: 15000 }).toBe("Texte à oublier");
  const refusals: string[] = [];
  await tab.route(`**/c/WS-${number}/draft`, async (route) => {
    refusals.push(route.request().postData() ?? "");
    await route.fulfill({ status: 422, body: "" });
  });
  await field.fill("Texte refusé");
  await expect.poll(() => refusals.length, { timeout: 15000 }).toBeGreaterThan(0);
  await tab.unroute(`**/c/WS-${number}/draft`);
  await field.fill("");
  await expect.poll(saved, { timeout: 15000 }).toBe("aucun");
  await tab.reload();
  await expect(field).toHaveValue("");
  const other = await context.newPage();
  await other.goto(`/c/WS-${number}`);
  await expect(other.getByLabel("Répondre au contact")).toHaveValue("");
  await context.close();
});

test("ac_p1_t22_reload_while_writing_keeps_the_last_text_e2e", async ({ browser }, info) => {
  // Deuxième essai du 31 déc. 2026 (lot 1) : recharger pendant qu'on écrit ramenait un texte plus ancien, dit « écrit
  // ailleurs ». Un enregistrement est écrit par le serveur mais sa réponse n'est jamais lue ; le suivant part, est refusé, et
  // sa réponse se perd aussi.
  test.setTimeout(90_000); // Plusieurs tours de 5 s entre deux enregistrements.
  const number = replyableConversation("Rechargée en écrivant");
  const saved = () => sql(`SELECT coalesce(max(body), 'aucun') FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  const status = tab.locator("#reply-status");
  await field.fill("Premier");
  await expect.poll(saved, { timeout: 15000 }).toBe("Premier");
  const answers: [string, number][] = [];
  await tab.route(`**/c/WS-${number}/draft`, async (route) => {
    const body = new URLSearchParams(route.request().postData() ?? "").get("body") ?? "";
    const answer = await route.fetch();
    answers.push([body, answer.status()]);
    await route.abort();
  });
  await field.fill("Premier, la suite");
  await expect.poll(saved, { timeout: 15000 }).toBe("Premier, la suite");
  await field.fill("Premier, la suite et la fin");
  await expect.poll(() => answers.some(([body, code]) => body.endsWith("la fin") && code === 409), { timeout: 15000 }).toBe(true);
  await tab.unroute(`**/c/WS-${number}/draft`);
  await tab.reload();
  await expect(field).toHaveValue("Premier, la suite et la fin");
  await expect(status).toHaveText("");
  await expect.poll(saved, { timeout: 15000 }).toBe("Premier, la suite et la fin");
  // Le même geste, à la vitesse d'une personne : l'enregistrement fait en quittant croise la page relue.
  for (let turn = 1; turn <= 5; turn++) {
    for (const text of [`Tour ${turn}`, `Tour ${turn}, puis la fin`]) {
      await field.fill(text);
      await tab.reload();
      await expect(field).toHaveValue(text);
      await expect(status).toHaveText("");
    }
  }
  await expect.poll(saved, { timeout: 15000 }).toBe("Tour 5, puis la fin");
  // Un texte vraiment écrit ailleurs reste annoncé, et l'autre proposé.
  sql(`UPDATE drafts d SET body = 'Écrit ailleurs', updated_at = d.updated_at + interval '1 minute' FROM conversations c WHERE c.id = d.conversation_id AND c.number = ${number}`);
  await field.fill("Ici");
  await tab.reload();
  await expect(field).toHaveValue("Écrit ailleurs");
  await expect(status).toContainText("écrit ailleurs");
  await context.close();
});

test("ac_p1_t22_long_cut_keeps_the_last_text_e2e", async ({ browser }, info) => {
  // Réseau coupé longtemps (deuxième essai du 31 déc. 2026, lot 1) : le premier texte est arrivé, sa réponse non, et bien
  // d'autres partent en vain. Le premier reste reconnu. L'onglet « caché » envoie tout de suite.
  const number = replyableConversation("Coupée longtemps");
  const saved = () => sql(`SELECT coalesce(max(body), 'aucun') FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  const status = tab.locator("#reply-status");
  const accepted = tab.waitForResponse((res) => res.url().endsWith("/draft") && res.status() === 204);
  await field.fill("Avant la coupure");
  await accepted;
  const sent: string[] = [];
  await tab.route(`**/c/WS-${number}/draft`, async (route) => {
    const body = new URLSearchParams(route.request().postData() ?? "").get("body") ?? "";
    if (body === "Coupure 1") await route.fetch();
    sent.push(body);
    await route.abort();
  });
  await tab.evaluate(() => Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true }));
  for (let n = 1; n <= 7; n++) {
    await field.fill(`Coupure ${n}`);
    await expect.poll(async () => {
      await tab.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      return sent.includes(`Coupure ${n}`);
    }).toBe(true);
  }
  // Le réseau revient après le rechargement seulement : rétabli avant, le dernier texte partirait parfois aussitôt.
  expect(saved()).toBe("Coupure 1");
  await tab.reload();
  await expect(field).toHaveValue("Coupure 7");
  await expect(status).toHaveText("");
  expect(saved()).toBe("Coupure 1");
  await tab.unroute(`**/c/WS-${number}/draft`);
  await expect.poll(saved, { timeout: 15000 }).toBe("Coupure 7");
  await context.close();
});

const onePixel = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");

test("ac_p1_t7_reply_waits_for_the_upload_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E1) : « Envoyer » pendant l'envoi d'un fichier. La réponse attend, l'écran le dit (zone
  // visible), puis elle part seule avec le fichier. Texte repris entre-temps : elle ne part pas seule. Fichier refusé :
  // elle ne part pas, et la raison se lit. Français et arabe, au clavier.
  const texts = [
    ["fr", "Envoi du fichier…", "La réponse partira dès que les fichiers seront joints. Pour y renoncer, modifiez le texte ou annulez le fichier.", "la réponse ne partira pas seule", "La réponse n'est pas partie"],
    ["ar", "جارٍ رفع الملف…", "سيُرسل الرد فور إرفاق الملفات. للتراجع، عدّل النص أو ألغِ الملف.", "لن يُرسل الرد تلقائيًا", "لم يُرسل الرد"],
  ] as const;
  for (const [language, sending, waiting, resumed, notSent] of texts) {
    const number = replyableConversation(`Fichier lent ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language, width: 1440 });
    const errors = consoleErrors(tab);
    // L'écran annonce l'envoi avant que la requête n'arrive ici : l'attendre, sinon c'est la porte d'avant qui s'ouvre.
    let held: (() => void) | undefined;
    const open = async () => {
      await expect.poll(() => held !== undefined).toBe(true);
      held?.();
      held = undefined;
    };
    await tab.route("**/files/new", async (route) => {
      await new Promise<void>((resolve) => (held = resolve));
      await route.continue();
    });
    await tab.goto(`/c/WS-${number}`);
    const field = tab.locator("#reply-body");
    const files = tab.locator("#reply-attach-status");
    const status = tab.locator("#reply-status");
    const send = tab.locator("form.reply .gestes button");
    const sent = `SELECT count(*) FROM reply_files f JOIN conversations c ON c.id = f.conversation_id
                  WHERE c.number = ${number} AND f.message_id IS NOT NULL`;
    const replies = `SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                     WHERE c.number = ${number} AND m.kind = 'public_reply'`;
    await field.fill(`Voir le fichier joint ${language}`);
    await tab.locator("#reply-attach-input").setInputFiles({ name: "écran-صالة.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toContainText(sending);
    await expect(files).toContainText("écran-صالة.png");
    await readable(files);
    await send.focus();
    await tab.keyboard.press("Enter");
    await expect(status).toHaveText(waiting);
    await readable(status);
    expect(sql(replies)).toBe("0");
    const axe = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(axe.violations.map((v) => `${language} : ${v.id}`)).toEqual([]);
    await tab.locator("form.reply").scrollIntoViewIfNeeded();
    await tab.screenshot({ path: info.outputPath(`fichier-en-cours-${language}.png`) });
    await open();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
    expect(sql(sent)).toBe("1");
    expect(sql(replies)).toBe("1");
    await expect(field).toHaveValue("");
    await expect(files).toHaveText("");
    // Texte repris pendant l'attente : la réponse ne part pas sans un nouveau geste.
    await field.fill("Autre réponse");
    await tab.locator("#reply-attach-input").setInputFiles({ name: "deux.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toContainText(sending);
    await send.click();
    await expect(status).toHaveText(waiting);
    await field.pressSequentially(", suite");
    await expect(status).toContainText(resumed);
    await open();
    await expect(tab.locator("#reply-files li")).toHaveCount(1);
    await expect(files).not.toContainText(sending);
    expect(sql(replies)).toBe("1");
    // Fichier refusé pendant l'attente : rien ne part, la raison et le nom du fichier restent lisibles.
    await tab.locator("#reply-attach-input").setInputFiles({ name: "programme.png", mimeType: "image/png", buffer: Buffer.from("MZ programme") });
    await expect(files).toContainText(sending);
    await send.click();
    await expect(status).toHaveText(waiting);
    await open();
    await expect(status).toContainText(notSent);
    await expect(files).toContainText("programme.png");
    await readable(files);
    await expect(field).toHaveValue("Autre réponse, suite");
    expect(sql(replies)).toBe("1");
    // La décision revient à l'agent : un nouvel envoi part avec le fichier bien joint.
    await send.click();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(2);
    expect(sql(sent)).toBe("2");
    expect(errors.filter((text) => !text.includes("415 (Unsupported Media Type)"))).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t7_joined_file_survives_an_older_read_e2e", async ({ browser }, info) => {
  // Un fichier joint pendant que la page se relit (temps réel, ou geste accepté) reste sous le champ : la page relue,
  // écrite par le serveur avant l'ajout, ne remet pas l'ancienne liste. Un fichier retiré ne revient pas non plus.
  // L'ordre est forcé : la relecture est lue avant l'ajout, et remise à htmx après.
  for (const reread of ["fond", "geste"]) {
    const number = replyableConversation(`Fichier et relecture (${reread})`);
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    const errors = consoleErrors(tab);
    // Le geste se relit seul : sans flux, aucune autre relecture ne se mêle à la sienne.
    if (reread === "geste") await tab.route("**/events", (route) => route.fulfill({ status: 204 }));
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${number}`);
    expect((await stream).status()).toBe(reread === "geste" ? 204 : 200);
    await tab.evaluate(() => {
      const held: (() => void)[] = [];
      let merged = 0;
      Object.assign(window, { waqfRetenues: () => held.length, waqfFondues: () => merged, waqfLaisser: () => held.splice(0).forEach((go) => go()) });
      const real = window.fetch.bind(window);
      window.fetch = async (input, init) => {
        const answer = await real(input, init);
        if (!/^\/c\/[^/?]+(\?|$)/.test(String(input)) || (init?.method ?? "GET") !== "GET") return answer;
        const text = await answer.text();
        const opened = new Promise<void>((resolve) => held.push(resolve));
        answer.text = () => opened.then(() => text);
        return answer;
      };
      document.addEventListener("htmx:finally:request", (event) => {
        if ((event as CustomEvent).detail?.ctx?.target?.id === "main") merged += 1;
      });
    });
    type Probe = { waqfRetenues: () => number; waqfFondues: () => number; waqfLaisser: () => void };
    const heldReads = () => tab.evaluate(() => (window as unknown as Probe).waqfRetenues());
    const merges = () => tab.evaluate(() => (window as unknown as Probe).waqfFondues());
    // Une relecture lue maintenant par le serveur, gardée jusqu'à `release`.
    let urgent = false;
    const startRead = async () => {
      if (reread === "fond") {
        sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
      } else {
        urgent = !urgent;
        await tab.locator("#triage-priority").selectOption(urgent ? "urgent" : "normal");
        await tab.locator("form", { has: tab.locator("#triage-priority") }).locator("button[data-save]").click();
      }
      await expect.poll(heldReads).toBeGreaterThan(0);
    };
    const release = async () => {
      const before = await merges();
      await tab.evaluate(() => (window as unknown as Probe).waqfLaisser());
      await expect.poll(merges).toBeGreaterThan(before);
    };
    const files = tab.locator("#reply-files li");
    await startRead();
    await tab.locator("#reply-attach-input").setInputFiles({ name: "écran.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toHaveCount(1);
    await release();
    await expect(files, `${reread} : fichier joint`).toHaveCount(1);
    await startRead();
    await files.getByRole("button").click();
    await expect(files).toHaveCount(0);
    await release();
    await expect(files, `${reread} : fichier retiré`).toHaveCount(0);
    // Une relecture partie après l'ajout montre toujours la liste du serveur (fichier retiré dans un autre onglet).
    await tab.locator("#reply-attach-input").setInputFiles({ name: "deux.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toHaveCount(1);
    sql(`DELETE FROM reply_files f USING conversations c WHERE c.id = f.conversation_id AND c.number = ${number}`);
    await startRead();
    await release();
    await expect(files, `${reread} : liste du serveur`).toHaveCount(0);
    // Retrait refusé (fichier déjà parti ailleurs) pendant une relecture : le fichier ne reste pas affiché pour autant.
    await tab.locator("#reply-attach-input").setInputFiles({ name: "trois.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toHaveCount(1);
    sql(`DELETE FROM reply_files f USING conversations c WHERE c.id = f.conversation_id AND c.number = ${number}`);
    await startRead();
    const refused = tab.waitForResponse((r) => r.url().endsWith("/remove") && r.status() === 404);
    await files.getByRole("button").click();
    await (await refused).finished();
    await release();
    await expect(files, `${reread} : retrait refusé`).toHaveCount(0);
    await expect(tab.locator("#reply-files[hx-morph-skip]")).toHaveCount(0);
    expect(errors.filter((text) => !text.includes("404 (Not Found)"))).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t7_attach_refusals_stay_readable_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E1) : chaque refus s'affiche avec le nom de son fichier et survit au fichier suivant accepté ;
  // au-delà de 5 fichiers choisis, le reste est annoncé ; des fichiers ajoutés pendant un envoi attendent leur tour.
  // Une relecture en direct de la demande n'efface pas ces messages.
  for (const [language, refused, big, many] of [
    ["fr", "Format refusé", "Fichier trop lourd", "Pas plus de 5 fichiers"],
    ["ar", "صيغة مرفوضة", "الملف كبير جدًا", "لا أكثر من 5 ملفات"],
  ] as const) {
    const number = replyableConversation(`Refus lisibles ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors = consoleErrors(tab);
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${number}`);
    expect((await stream).status()).toBe(200);
    const image = (name: string) => ({ name, mimeType: "image/png", buffer: Buffer.concat([onePixel, Buffer.from(name)]) });
    const input = tab.locator("#reply-attach-input");
    const status = tab.locator("#reply-attach-status");
    await input.setInputFiles([
      { name: "programme.png", mimeType: "image/png", buffer: Buffer.from("MZ programme") },
      { name: "lourd.png", mimeType: "image/png", buffer: Buffer.alloc(10 * 1024 * 1024 + 1) },
      image("bon.png"),
    ]);
    await expect(tab.locator("#reply-files li")).toHaveCount(1);
    await expect(status.locator("p")).toHaveCount(2);
    await expect(status.locator("p").nth(0)).toContainText("programme.png");
    await expect(status.locator("p").nth(0)).toContainText(refused);
    await expect(status.locator("p").nth(1)).toContainText("lourd.png");
    await expect(status.locator("p").nth(1)).toContainText(big);
    await readable(status);
    const live = await liveRead(tab, "main");
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await live();
    await expect(status.locator("p")).toHaveCount(2);
    // Six fichiers d'un coup : cinq au plus sont essayés, le reste est dit.
    await input.setInputFiles(["1", "2", "3", "4", "5", "6"].map((n) => image(`${n}.png`)));
    await expect(tab.locator("#reply-files li")).toHaveCount(5);
    await expect(status).toContainText(many);
    await expect(status).toContainText("5.png");
    await readable(status);
    for (let left = 4; left >= 0; left -= 1) {
      await tab.locator("#reply-files li button").first().click();
      await expect(tab.locator("#reply-files li")).toHaveCount(left);
    }
    // Un second choix pendant un envoi n'est pas perdu.
    let first = true;
    await tab.route("**/files/new", async (route) => {
      if (first) await new Promise((resolve) => setTimeout(resolve, 1000));
      first = false;
      await route.continue();
    });
    await input.setInputFiles(image("un.png"));
    await input.setInputFiles(image("deux.png"));
    await expect(tab.locator("#reply-files li")).toHaveCount(2);
    expect(errors.filter((text) => !/415 \(Unsupported Media Type\)|409 \(Conflict\)/.test(text))).toEqual([]);
    await context.close();
  }
});

const draftBody = (number: string) =>
  sql(`SELECT body FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`);

test("ac_p1_t12_old_tab_keeps_the_newer_draft_e2e", async ({ browser }, info) => {
  test.setTimeout(120_000); // chaque enregistrement attend 5 s, dans deux langues
  // Audit du 22 déc. 2026 (E2) : un agent commence une réponse au bureau, la termine ailleurs, puis revient au premier
  // onglet. Ni une frappe dans ce vieil onglet, ni son rechargement n'écrasent la version complète ; l'autre texte reste
  // à portée d'un bouton, dans les deux sens.
  const saves = { timeout: 15_000 };
  for (const [language, elsewhere, newer, swap] of [
    ["fr", "ce texte n'est plus enregistré", "écrit ailleurs, est dans le champ", "Afficher l'autre texte"],
    ["ar", "لم يعد هذا النص يُحفظ", "كُتبت في مكان آخر", "عرض النص الآخر"],
  ] as const) {
    const [swapped, kept] = language === "fr" ? ["L'autre texte est dans le champ", "Un autre texte écrit ici est gardé"] : ["النص الآخر في الحقل", "نص آخر كُتب هنا محفوظ"];
    const number = replyableConversation(`Deux postes ${language}`);
    const a = await signedInTab(browser, info, { language });
    const b = await signedInTab(browser, info, { language });
    const errors = consoleErrors(a.tab);
    const field = a.tab.locator("#reply-body");
    const status = a.tab.locator("#reply-status");
    await a.tab.goto(`/c/WS-${number}`);
    await field.fill("vieux");
    await expect.poll(() => draftBody(number), saves).toBe("vieux");
    await b.tab.goto(`/c/WS-${number}`);
    await expect(b.tab.locator("#reply-body")).toHaveValue("vieux");
    await b.tab.locator("#reply-body").fill("vieux, puis complet");
    await expect.poll(() => draftBody(number), saves).toBe("vieux, puis complet");
    // Rechargé sans avoir été retouché : le plus récent est dans le champ.
    await a.tab.reload();
    await expect(field).toHaveValue("vieux, puis complet");
    // Resté ouvert et retouché : le serveur refuse, l'agent lit pourquoi, son texte reste dans le champ.
    await b.tab.locator("#reply-body").fill("la version complète");
    await expect.poll(() => draftBody(number), saves).toBe("la version complète");
    const refusedSave = a.tab.waitForResponse((r) => r.url().endsWith("/draft") && r.status() === 409, saves);
    await field.fill("vieux, retouché");
    await refusedSave;
    await expect(status).toContainText(elsewhere);
    await readable(status);
    await expect(field).toHaveValue("vieux, retouché");
    expect(draftBody(number)).toBe("la version complète");
    // Les refus suivants ne répètent pas l'annonce : le message et son bouton restent en place.
    await status.getByRole("button", { name: swap }).evaluate((b) => b.setAttribute("data-same", ""));
    const again = a.tab.waitForResponse((r) => r.url().endsWith("/draft") && r.status() === 409, saves);
    await field.fill("vieux, retouché !");
    await again;
    await a.tab.waitForTimeout(300);
    await expect(status.locator("[data-same]")).toHaveCount(1);
    await expect(status).toContainText(elsewhere);
    // Rechargé alors : le plus récent dans le champ, l'autre à portée d'un bouton (au clavier).
    await a.tab.reload();
    await expect(field).toHaveValue("la version complète");
    await expect(status).toContainText(newer);
    await a.tab.waitForTimeout(6_000);
    expect(draftBody(number)).toBe("la version complète");
    // Le texte de l'onglet n'est nulle part ailleurs : une frappe puis un rechargement ne le perdent pas.
    await field.fill("la version complète.");
    await expect.poll(() => draftBody(number), saves).toBe("la version complète.");
    await a.tab.reload();
    await expect(field).toHaveValue("la version complète.");
    await expect(status).toContainText(kept);
    const button = status.getByRole("button", { name: swap });
    await button.focus();
    await a.tab.keyboard.press("Enter");
    await expect(field).toHaveValue("vieux, retouché !");
    await expect(status).toContainText(swapped);
    await expect(button).toBeFocused();
    await a.tab.keyboard.press("Enter");
    await expect(field).toHaveValue("la version complète.");
    // Reprendre l'ancien texte est un choix de l'agent : il est alors enregistré.
    await a.tab.keyboard.press("Enter");
    await expect.poll(() => draftBody(number), saves).toBe("vieux, retouché !");
    expect(errors.filter((text) => !text.includes("409 (Conflict)"))).toEqual([]);
    await a.context.close();
    await b.context.close();
  }
});

/** Textes propres à l'onglet, posés dans son stockage comme `waqf-compose.js` les y garde. */
const keepTexts = (tab: Page, texts: string[]) =>
  tab.evaluate((list) => {
    const owner = document.querySelector<HTMLElement>("form.reply")?.dataset.owner ?? "";
    sessionStorage.setItem(`waqf.others:${owner}:${location.pathname}`, JSON.stringify(list));
  }, texts);

test("ac_p1_t12_other_texts_bounded_and_focus_kept_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : cinq textes gardés par l'onglet n'évincent jamais celui du serveur ; quand il n'y a plus
  // d'autre texte à afficher, le bouton disparaît et le focus va dans le champ.
  const number = replyableConversation("Textes gardés");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const field = tab.locator("#reply-body");
  const swap = tab.locator("#reply-status").getByRole("button", { name: "Afficher l'autre texte" });
  await tab.goto(`/c/WS-${number}`);
  await keepTexts(tab, ["gardé seul"]);
  await tab.reload();
  await expect(field).toHaveValue("");
  await swap.focus();
  await tab.keyboard.press("Enter");
  await expect(field).toHaveValue("gardé seul");
  await expect(swap).toHaveCount(0);
  await expect(field).toBeFocused();
  await expect.poll(() => draftBody(number), { timeout: 15_000 }).toBe("gardé seul");
  await keepTexts(tab, ["un", "deux", "trois", "quatre", "cinq"]);
  await tab.reload();
  await expect(swap).toBeVisible();
  sql(`UPDATE drafts SET body = 'écrit ailleurs', updated_at = updated_at + interval '1 second'
       WHERE conversation_id = (SELECT id FROM conversations WHERE number = ${number})`);
  const refusedSave = tab.waitForResponse((r) => r.url().endsWith("/draft") && r.status() === 409);
  await field.fill("en cours");
  await refusedSave;
  await expect(tab.locator("#reply-status")).toContainText("ce texte n'est plus enregistré");
  await swap.click();
  await expect(field).toHaveValue("écrit ailleurs");
  await expect(swap).toBeFocused();
  await context.close();
});

test("ac_p1_t20_logout_forgets_the_texts_of_the_tab_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : sur un poste partagé, aucun texte de réponse ne reste dans l'onglet après « Se
  // déconnecter ». Une session finie (page de connexion) ne perd pas ce qui n'est que dans l'onglet. Les réglages du
  // poste (`localStorage`) restent.
  const number = replyableConversation("Poste partagé");
  const kept = (tab: Page) => tab.evaluate(() => Object.keys(sessionStorage).filter((key) => key.startsWith("waqf.")));
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-body").fill("Texte privé");
  expect(await kept(tab)).not.toEqual([]);
  await tab.evaluate(() => localStorage.setItem("waqf.volet", "ouvert"));
  await tab.goto("/login");
  await expect(tab.locator("#login")).toBeVisible();
  expect(await kept(tab)).not.toEqual([]);
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-body").fill("Texte privé, suite");
  expect(await kept(tab)).not.toEqual([]);
  // Session propre à cet onglet : la déconnexion ne ferme pas celle des autres tests.
  await tab.route("**/logout", (route) => route.fulfill({ status: 200, headers: { "HX-Redirect": "/healthz" } }));
  await tab.locator(".profile-menu > summary").click();
  await tab.getByRole("button", { name: "Se déconnecter" }).click();
  await expect(tab).toHaveURL(/healthz/);
  expect(await kept(tab)).toEqual([]);
  expect(await tab.evaluate(() => localStorage.getItem("waqf.volet"))).toBe("ouvert");
  await context.close();
});

test("ac_p1_t12_draft_resumed_after_a_change_warns_e2e", async ({ browser }, info) => {
  test.setTimeout(120_000); // chaque enregistrement attend 5 s, dans deux langues
  // Audit du 22 déc. 2026 (E2) : brouillon repris alors que la demande a changé depuis : l'agent est averti, dans un
  // onglet neuf comme dans le même onglet rechargé, tant qu'il n'a pas retouché le texte.
  for (const [language, warning] of [["fr", "La demande a changé depuis ce brouillon"], ["ar", "تغيّر الطلب منذ هذه المسودة"]] as const) {
    const number = replyableConversation(`Reprise ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors = consoleErrors(tab);
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").fill(`Brouillon ${language}`);
    await expect.poll(() => draftBody(number), { timeout: 15_000 }).toBe(`Brouillon ${language}`);
    // Sans changement : aucun avertissement.
    await tab.reload();
    await expect(tab.locator("#reply-body")).toHaveValue(`Brouillon ${language}`);
    await expect(tab.locator("#reply-status")).not.toContainText(warning);
    await tab.goto("/inbox");
    sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}`);
    const fresh = await context.newPage();
    for (const reopened of [tab, fresh, tab]) {
      await reopened.goto(`/c/WS-${number}`);
      await expect(reopened.locator("#reply-body")).toHaveValue(`Brouillon ${language}`);
      await expect(reopened.locator("#reply-status")).toContainText(warning);
      await readable(reopened.locator("#reply-status"));
      await reopened.waitForTimeout(6_000);
    }
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t10_double_click_writes_once_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E5) : un double clic n'écrit qu'une fois, même si la première réponse arrive entre les deux
  // clics ; deux Entrées de suite pendant l'envoi non plus. Note interne et création d'une réponse type.
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const errors = consoleErrors(tab);
  const notes = (number: string) =>
    sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number} AND m.kind = 'internal_note'`);
  for (const delay of [0, 40, 120]) {
    const number = replyableConversation(`Double clic ${delay}`);
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#onglet-note").click();
    await tab.locator("#note-body").fill("Une seule fois");
    const button = tab.locator(".note-form .note-bas > button");
    const box = (await button.boundingBox()) ?? { x: 0, y: 0, width: 0, height: 0 };
    await button.scrollIntoViewIfNeeded();
    if (delay === 0) await button.dblclick();
    else {
      const seen = (await button.boundingBox()) ?? box;
      const at = [seen.x + seen.width / 2, seen.y + seen.height / 2] as const;
      await tab.mouse.click(...at);
      await tab.waitForTimeout(delay);
      await tab.mouse.click(...at, { clickCount: 2 });
    }
    await expect(tab.locator("#note-status")).toHaveText("Note ajoutée.");
    await tab.waitForTimeout(500);
    expect(notes(number), `écart de ${delay} ms`).toBe("1");
  }
  await tab.goto("/responses/new");
  await tab.getByLabel("Titre").fill("Double clic, une fiche");
  await tab.getByLabel("Texte de l'original").fill("Une seule fiche.");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).dblclick();
  await expect(tab.getByRole("heading", { level: 1, name: "Double clic, une fiche" })).toBeVisible();
  await tab.waitForTimeout(500);
  expect(sql("SELECT count(*) FROM responses WHERE title = 'Double clic, une fiche'")).toBe("1");
  // Au clavier, pendant l'envoi : le second geste tombe.
  const number = replyableConversation("Deux Entrées");
  await tab.goto(`/c/WS-${number}`);
  await tab.route("**/note", async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 400));
    await route.continue();
  });
  await tab.locator("#onglet-note").click();
  await tab.locator("#note-body").fill("Une seule fois");
  await tab.locator(".note-form .note-bas > button").focus();
  await tab.keyboard.press("Enter");
  await tab.keyboard.press("Enter");
  await expect(tab.locator("#note-status")).toHaveText("Note ajoutée.");
  await tab.waitForTimeout(800);
  expect(notes(number)).toBe("1");
  expect(errors).toEqual([]);
  await context.close();
});

test("ac_p1_t7_stuck_upload_can_be_given_up_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : un envoi de fichier figé ne retient jamais « Envoyer » sans issue. « Annuler » sur la
  // ligne du fichier (au clavier), un délai côté navigateur et une coupure du réseau rendent la main.
  for (const [language, cancel, cancelled, failed, notSent] of [
    ["fr", "Annuler le fichier", "Envoi du fichier annulé.", "Le fichier n'a pas pu être joint", "La réponse n'est pas partie"],
    ["ar", "إلغاء الملف", "أُلغي رفع الملف.", "تعذّر إرفاق الملف", "لم يُرسل الرد"],
  ] as const) {
    const number = replyableConversation(`Envoi figé ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors = consoleErrors(tab);
    let cut = false;
    await tab.route("**/files/new", async (route) => {
      if (cut) await route.abort("internetdisconnected");
    });
    await tab.goto(`/c/WS-${number}`);
    const field = tab.locator("#reply-body");
    const files = tab.locator("#reply-attach-status");
    const status = tab.locator("#reply-status");
    const send = tab.locator("form.reply .gestes button");
    const replies = () => sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                               WHERE c.number = ${number} AND m.kind = 'public_reply'`);
    const choose = (name: string) => tab.locator("#reply-attach-input").setInputFiles({ name, mimeType: "image/png", buffer: onePixel });
    await field.fill("Avec un fichier");
    await choose("figé.png");
    await send.click();
    const button = files.getByRole("button", { name: `${cancel} figé.png` });
    await readable(button);
    const axe = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(axe.violations.map((v) => `${language} : ${v.id}`)).toEqual([]);
    await button.focus();
    await tab.keyboard.press("Enter");
    await expect(files).toContainText(cancelled);
    await expect(files).toContainText("figé.png");
    await expect(status).toContainText(notSent);
    await expect(field).toBeFocused();
    expect(replies()).toBe("0");
    // Délai du navigateur, raccourci ici : même issue, dite comme un échec.
    const max = await tab.locator("#reply-attach").getAttribute("data-max-ms");
    expect(max).toBe("900000");
    await tab.locator("#reply-attach").evaluate((b) => b.setAttribute("data-max-ms", "700"));
    await choose("lent.png");
    await send.click();
    await expect(files).toContainText(failed);
    await expect(status).toContainText(notSent);
    // Réseau coupé.
    cut = true;
    await choose("coupé.png");
    await expect(files).toContainText("coupé.png");
    await expect(files).toContainText(failed);
    await expect(files.getByRole("button")).toHaveCount(0);
    expect(replies()).toBe("0");
    // Plus rien ne retient la réponse.
    await send.click();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
    expect(replies()).toBe("1");
    expect(errors.filter((text) => !text.includes("ERR_INTERNET_DISCONNECTED"))).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t7_held_reply_never_leaves_with_another_text_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : « Annuler l'envoi » de la réponse précédente remet son texte dans le champ pendant qu'une
  // autre attend son fichier. Ce texte n'a pas été validé : rien ne part seul.
  const number = replyableConversation("Retenue et annulation");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const field = tab.locator("#reply-body");
  const status = tab.locator("#reply-status");
  const send = tab.locator("form.reply .gestes button");
  let open = () => {};
  await tab.route("**/files/new", async (route) => {
    await new Promise<void>((resolve) => (open = resolve));
    await route.continue();
  });
  await tab.goto(`/c/WS-${number}`);
  await field.fill("Première.");
  await send.click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
  await field.fill("Seconde.");
  await tab.locator("#reply-attach-input").setInputFiles({ name: "un.png", mimeType: "image/png", buffer: onePixel });
  await send.click();
  await expect(status).toContainText("La réponse partira");
  await tab.locator("form[data-hide-after-ms]").getByRole("button").click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(0);
  await expect(field).toHaveValue("Première.\n\nSeconde.");
  let posted = 0;
  tab.on("request", (r) => (posted += r.url().endsWith("/reply") ? 1 : 0));
  open();
  await expect(tab.locator("#reply-files li")).toHaveCount(1);
  await expect(status).toContainText("la réponse ne partira pas seule");
  await tab.waitForTimeout(500);
  expect(posted).toBe(0);
  await expect(field).toHaveValue("Première.\n\nSeconde.");
  await context.close();
});

test("ac_p1_t20_accepted_but_not_reread_says_so_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : la réponse ou la note est acceptée, puis la page ne peut pas être relue (réseau coupé,
  // panne). La page reste en place et le dit, au lieu d'un champ vidé sans un mot.
  for (const [language, said] of [["fr", "la page n'a pas pu être relue"], ["ar", "تعذّرت إعادة قراءة الصفحة"]] as const) {
    for (const failure of ["coupure", "panne"]) {
      const number = replyableConversation(`Relecture ${failure} ${language}`);
      const { context, tab } = await signedInTab(browser, info, { language });
      await tab.goto(`/c/WS-${number}`);
      await tab.route(`**/c/WS-${number}`, async (route) => {
        if (route.request().headers()["x-waqf-background"]) return route.continue();
        if (failure === "coupure") return route.abort();
        return route.fulfill({ status: 503, body: "" });
      });
      await tab.locator("#reply-body").fill("Salam.");
      await tab.locator("form.reply .gestes button").click();
      await expect(tab.locator("#reply-status")).toContainText(said);
      await readable(tab.locator("#reply-status"));
      await expect(tab.locator("#reply-body")).toHaveValue("");
      await tab.locator("#onglet-note").click();
      await tab.locator("#note-body").fill("Une note.");
      await tab.locator(".note-form .note-bas > button").click();
      await expect(tab.locator("#note-status")).toContainText(said);
      await tab.unroute(`**/c/WS-${number}`);
      await tab.reload();
      await expect(tab.getByText("Une note.", { exact: true })).toHaveCount(1);
      await context.close();
    }
  }
});

test("ac_p1_t10_quick_clicks_on_other_buttons_all_count_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : seuls les clics répétés sur le même bouton tombent ; retirer vite trois fichiers les
  // retire tous. Une seconde Entrée pendant qu'une fiche créée s'ouvre n'en crée pas une autre.
  const number = replyableConversation("Trois retraits");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-attach-input").setInputFiles(
    ["1", "2", "3"].map((n) => ({ name: `${n}.png`, mimeType: "image/png", buffer: Buffer.concat([onePixel, Buffer.from(n)]) })),
  );
  const items = tab.locator("#reply-files li");
  await expect(items).toHaveCount(3);
  for (const clickCount of [1, 2, 3]) {
    const box = (await items.last().getByRole("button").boundingBox()) ?? { x: 0, y: 0, width: 0, height: 0 };
    await tab.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await tab.mouse.down({ clickCount });
    await tab.mouse.up({ clickCount });
    await expect(items).toHaveCount(3 - clickCount);
  }
  await tab.goto("/responses/new");
  await tab.route("**/responses/*", async (route) => {
    if (route.request().isNavigationRequest()) await new Promise((resolve) => setTimeout(resolve, 1500));
    await route.continue();
  });
  await tab.getByLabel("Texte de l'original").fill("Une seule fiche.");
  await tab.getByLabel("Titre").fill("Entrée maintenue, une fiche");
  const created = tab.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith("/responses"));
  await tab.getByLabel("Titre").press("Enter");
  await created;
  await tab.waitForTimeout(200);
  await tab.keyboard.press("Enter");
  await expect(tab.getByRole("heading", { level: 1, name: "Entrée maintenue, une fiche" })).toBeVisible();
  expect(sql("SELECT count(*) FROM responses WHERE title = 'Entrée maintenue, une fiche'")).toBe("1");
  await context.close();
});

test("ac_p1_t20_cancel_gives_back_the_cancelled_text", async ({ browser }, info) => {
  // Deux réponses envoyées dans les 10 s : annuler la première remet la première, jamais la seconde (déjà partie).
  const number = replyableConversation("Deux envois, une annulation");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  await field.fill("Première réponse.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
  await field.fill("Seconde réponse.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(2);
  await tab.locator("form[data-hide-after-ms]").first().getByRole("button").click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
  await expect(field).toHaveValue("Première réponse.");
  await context.close();
});

test("ac_p1_t20_cancel_button_in_view_on_a_laptop", async ({ browser }, info) => {
  // Sur un portable (529 px utiles), « Annuler l'envoi » était à moitié caché sous le champ de réponse.
  const number = replyableConversation("Annuler visible");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.setViewportSize(laptop);
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Un texte assez long pour la bulle.\n\n- point un\n- point deux\n- point trois");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  const cancel = tab.locator("form[data-hide-after-ms]").getByRole("button");
  await expect(cancel).toBeVisible();
  await expect(cancel).toBeInViewport({ ratio: 1 });
  // P1-T22b : l'annulation est juste au-dessus du champ, hors de la conversation qui défile.
  const composer = await tab.locator(".composer").boundingBox();
  const box = await cancel.boundingBox();
  expect(composer && box && box.y + box.height <= composer.y).toBeTruthy();
  await context.close();
});

test("ac_p1_t20_reply_field_leaves_room_to_read", async ({ browser }, info) => {
  // Sur un portable, le champ de réponse vide prenait la moitié de la colonne : on ne lisait que deux messages.
  // Vide, il laisse au moins 60 % de la hauteur de la colonne au fil ; il grandit quand on écrit, sans dépasser 40 %.
  const number = replyableConversation("Place pour lire");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.setViewportSize(laptop);
  await tab.goto(`/c/WS-${number}`);
  const height = async (selector: string) => (await tab.locator(selector).boundingBox())?.height ?? 0;
  const column = await height(".screen > main");
  // P1-T22b : une seule colonne ; champ vide, la conversation garde plus de la moitié de la hauteur.
  expect(await height("#fil")).toBeGreaterThanOrEqual(column * 0.5);
  const send = tab.getByRole("button", { name: "Envoyer", exact: true });
  await expect(send).toBeInViewport({ ratio: 1 });
  const field = tab.getByLabel("Répondre au contact");
  const empty = await height("#reply-body");
  await field.fill(Array.from({ length: 6 }, (_, i) => `ligne ${i + 1}`).join("\n"));
  expect(await height("#reply-body")).toBeGreaterThan(empty);
  await field.fill(Array.from({ length: 60 }, (_, i) => `ligne ${i + 1}`).join("\n"));
  expect(await height(".reply")).toBeLessThanOrEqual(column * 0.4 + 120);
  await context.close();
});

test("ac_p1_t20_snooze_menu_with_keyboard", async ({ browser }, info) => {
  // « Mettre en pause » s'ouvre au clavier et propose des délais ; la demande dit jusqu'à quand, et la vue « En pause » la montre.
  const number = urgentConversation("Pause au clavier");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const summary = tab.locator(".snooze-menu > summary");
  await expect(summary).toHaveAccessibleName("Mettre en pause");
  await summary.focus();
  await tab.keyboard.press("Enter");
  const choices = tab.locator(".snooze-menu button");
  await expect(choices).toHaveText(["1 heure", "4 heures", "1 jour", "3 jours", "1 semaine"]);
  // Échap referme le menu et rend le focus à « Mettre en pause » ; on le rouvre, puis Tab mène aux délais.
  await tab.keyboard.press("Escape");
  await expect(choices.first()).toBeHidden();
  await expect(summary).toBeFocused();
  await tab.keyboard.press("Enter");
  await tab.keyboard.press("Tab");
  await tab.keyboard.press("Tab");
  await expect(choices.nth(1)).toBeFocused();
  await tab.keyboard.press("Enter");
  await expect(tab.locator("#fait")).toContainText("Demande en pause.");
  await expect(tab.locator(".statut")).toContainText("En pause");
  await expect(tab.locator(".snoozed-until time")).toBeVisible();
  // Sur un portable, l'échéance se lit en entier : dans l'en-tête, elle passait sous le bouton « Reprendre ».
  await tab.setViewportSize(laptop);
  const until = tab.locator(".snoozed-until");
  expect(await until.evaluate((node) => node.scrollWidth <= node.clientWidth && node.getBoundingClientRect().right <= innerWidth)).toBe(true);
  const hours = Number(sql(`SELECT round(extract(epoch FROM snoozed_until - now()) / 3600) FROM conversations WHERE number = ${number}`));
  expect(hours).toBe(4);
  await tab.goto("/inbox?view=snoozed");
  await expect(tab.locator(".conversation", { hasText: "Pause au clavier" })).toBeVisible();
  await context.close();
});
