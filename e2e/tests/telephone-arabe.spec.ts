// P1-T22x : défauts de l'arabe et du téléphone (deuxième essai complet du 31 déc. 2026), dans un vrai navigateur à 390 px.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, expect, test } from "@playwright/test";

const id = "0190a8f0-0000-7000-8000-0000000000f2";
const other = "0190a8f0-0000-7000-8000-0000000000f3";
const token = randomBytes(32);
const url = "https://localhost:8080";
const long = "Abderrahmane-Mouhammadoullah Benabdelkrim-Elhassani de Saint-Quentin";

function sql(input: string): string {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.use({ viewport: { width: 390, height: 844 } });

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${id}', 'telephone.t22x@example.org', 'Telephone', 'owner'), ('${other}', 'collegue.t22x@example.org', '${long}', 'agent') ON CONFLICT (id) DO NOTHING;
    INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position) VALUES ('product', 'ecran-t22x', 'Écran', 'شاشة', 'Screen', 901) ON CONFLICT DO NOTHING;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id}', now() + interval '1 day');
    WITH c AS (INSERT INTO contacts (display_name) VALUES ('Zainab Telephone') RETURNING id),
      n AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, assignee_id) SELECT id, 'email', 'Essai du telephone', 'open', now(), '${other}' FROM c RETURNING id, contact_id)
    INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Bonjour' FROM n;
    INSERT INTO tags (slug, label, color, description) SELECT 'noire-t22x', '{"fr":"Noire","ar":"سوداء","en":"Black"}', '#000000', 'Une description assez longue pour tenir sur plusieurs mots'
      WHERE NOT EXISTS (SELECT 1 FROM tags WHERE slug = 'noire-t22x');`);
});

async function open(context: BrowserContext, page: Page, lang: string, address: string) {
  await context.addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url, secure: true },
  ]);
  await page.goto(address);
}

const width = (page: Page) => page.evaluate(() => document.documentElement.scrollWidth);

test("ac_p1_t22_phone_long_names_stay_on_screen_e2e", async ({ context, page }) => {
  for (const lang of ["fr", "ar"]) {
    for (const address of ["/search?q=telephone", "/admin/routing/rules/new", "/admin/tags", "/admin/catalogue"]) {
      await open(context, page, lang, address);
      await expect(page.locator("#main h1")).toBeVisible();
      expect(await width(page), `${lang} ${address}`).toBeLessThanOrEqual(390);
    }
  }
});

test("ac_p1_t22_phone_tag_actions_visible_and_catalogue_accessible_e2e", async ({ context, page }) => {
  await open(context, page, "ar", "/admin/tags");
  const edit = page.locator("table.tags a.btn-2").first();
  const box = await edit.boundingBox();
  expect(box && box.x >= 0 && box.x + box.width <= 390).toBe(true);
  for (const address of ["/admin/tags", "/admin/catalogue"]) {
    await page.goto(address);
    expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => v.id), address).toEqual([]);
  }
});

test("ac_p1_t22_phone_small_links_are_24px_e2e", async ({ context, page }) => {
  await open(context, page, "fr", "/search?q=telephone");
  for (const address of ["/search?q=telephone", "/reports", "/bot/figures", "/bot/uncovered"]) {
    await page.goto(address);
    const found = page.locator("#main .segments a");
    expect(await found.count(), address).toBeGreaterThan(0);
    for (const link of await found.all()) {
      if (await link.isVisible()) expect((await link.boundingBox())!.height, `${address} ${await link.textContent()}`).toBeGreaterThanOrEqual(24);
    }
  }
});

// Dans un texte arabe, le navigateur inversait « +33 6 12 34 56 78 » et « mailbox- ».
test("ac_p1_t22_phone_latin_pieces_keep_their_order_e2e", async ({ context, page }) => {
  const number = sql(`SELECT c.number FROM conversations c WHERE c.subject = 'Essai du telephone' ORDER BY c.number DESC LIMIT 1`);
  sql(`UPDATE messages SET body_text = 'اتصل على +33 6 12 34 56 78 من فضلك' WHERE conversation_id = (SELECT id FROM conversations WHERE number = ${number})`);
  await open(context, page, "ar", `/c/WS-${number}`);
  await expect(page.locator(".bubble bdi[dir=ltr]")).toHaveText("+33 6 12 34 56 78");
  await page.goto("/admin/mailboxes/edit");
  // Aucun signe collé à un mot latin, et aucun caractère invisible dans un exemple à recopier.
  await expect(page.locator("#aide-secret")).toContainText("mailbox-support");
  await expect(page.locator("#aide-secret")).not.toContainText(/mailbox-»|[\u2066-\u2069]/);
});

// P1-T22y : la raison d'un refus se lit à côté de la réponse refusée, pas à l'autre bout de la ligne.
test("ac_p1_t22_refusal_reads_beside_the_reply_e2e", async ({ context, page }) => {
  const number = sql(`SELECT c.number FROM conversations c WHERE c.subject = 'Essai du telephone' ORDER BY c.number DESC LIMIT 1`);
  sql(`INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery) SELECT id, 'public_reply', '${id}', 'Salam', 'failed' FROM conversations WHERE number = ${number}`);
  await page.setViewportSize({ width: 1440, height: 900 });
  await open(context, page, "fr", `/c/WS-${number}`);
  // La raison, longue, prenait toute la largeur et se lisait à gauche, loin de la bulle.
  const why = page.locator(".message-outbound .echec");
  await expect(why).toHaveCSS("text-align", "end");
  expect((await why.boundingBox())!.width).toBeLessThanOrEqual(560);
});
