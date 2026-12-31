// P1-T22r (AC-MAIL-OUT-5) : une réponse refusée le dit sans recharger la page. « Mise en file » s'efface seulement une fois
// l'issue connue, et la raison se lit et s'annonce. Qui ne peut pas répondre n'a pas cette zone : sa page suit quand même.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import { type Browser, expect, test } from "@playwright/test";

const people = { admin: { id: "0190a8f0-0000-7000-8000-0000000000f1", token: randomBytes(32) }, viewer: { id: "0190a8f0-0000-7000-8000-0000000000f2", token: randomBytes(32) } };
const url = "https://localhost:8080";

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.beforeAll(() => {
  for (const [role, { id, token }] of Object.entries(people))
    sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${id}', 'issue-${role}@example.org', 'Issue', '${role}') ON CONFLICT DO NOTHING;
      INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id}', now() + interval '1 day');`);
});

const request = (name: string) =>
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('${name}@example.org', '${name}.example.org', 'imap', 993, 'smtp', 465, 'mailbox-${name}', false) RETURNING id),
            c AS (INSERT INTO contacts (display_name) VALUES ('Hafsa') RETURNING id),
            e AS (INSERT INTO contact_emails (email, contact_id) SELECT '${name}@example.net', id FROM c),
            v AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
                  SELECT c.id, b.id, 'email', '${name}', 'open', now() FROM c, b RETURNING id, contact_id, number),
            m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Salam.' FROM v)
       SELECT number || ' ' || id FROM v`).split(" ");

async function enter(browser: Browser, who: keyof typeof people, lang: string) {
  const context = await browser.newContext();
  await context.addCookies([
    { name: "__Host-sid", value: people[who].token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url, secure: true },
  ]);
  const tab = await context.newPage();
  const problems: string[] = [];
  tab.on("pageerror", (error) => problems.push(String(error)));
  return { context, tab, problems };
}

test("ac_p1_t22_refused_reply_replaces_the_queued_message_e2e", async ({ browser }) => {
  for (const [lang, queued, why] of [
    ["fr", "Réponse mise en file d'envoi.", "Un serveur de messagerie a refusé cet email"],
    ["ar", "", ""],
  ] as const) {
    const [number, id] = request(`issue-${lang}`);
    const { context, tab, problems } = await enter(browser, "admin", lang);
    await tab.goto(`/c/WS-${number}`);
    const [status, news] = [tab.locator("#reply-status"), tab.locator("#delivery-news")];
    await tab.locator("form.reply textarea").first().fill("Wa alaykum salam.");
    await tab.locator("form.reply button.btn").press("Enter");
    await expect(status).toHaveText(queued || /\S/);
    // Toujours en file, même quand la pastille ne se relit plus : le message reste.
    await expect(tab.locator("[data-in-queue]")).toHaveCount(1);
    await expect(status).toHaveText(/\S/);
    sql(`UPDATE outbox SET send_error = 'smtp_permanent:550' WHERE message_id IN (SELECT id FROM messages WHERE conversation_id = '${id}');
      UPDATE messages SET delivery = 'failed' WHERE conversation_id = '${id}' AND kind = 'public_reply';`);
    await expect(tab.locator("p.echec")).toContainText(why || /\S/, { timeout: 15_000 });
    await expect(status).toHaveText("");
    await expect(news).toContainText((await tab.locator("p.echec").textContent())!);
    expect(problems).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t22_reader_page_still_follows_e2e", async ({ browser }) => {
  const [number, id] = request("issue-lecture");
  const { context, tab, problems } = await enter(browser, "viewer", "fr");
  const live = tab.waitForResponse((response) => response.url().endsWith("/events"));
  await tab.goto(`/c/WS-${number}`);
  await live;
  await expect(tab.locator("#reply-status")).toHaveCount(0);
  sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Une suite.' FROM conversations WHERE id = '${id}';
    SELECT pg_notify('conv_changed', '${id}');`);
  await expect(tab.locator("article.message-inbound")).toHaveCount(2, { timeout: 15_000 });
  await expect(tab.locator("#live-news")).toHaveText(/\S/);
  expect(problems).toEqual([]);
  await context.close();
});
