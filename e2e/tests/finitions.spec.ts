// P1-T29 : dernières retouches de l'interface. Au téléphone, l'en-tête d'une demande tient en une ligne de gestes et la réponse
// s'atteint sans tout dérouler ; les outils du clavier ont leur nom, sous le profil ; un réglage changé allume son bouton.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes, randomUUID } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type Browser, type Page, expect, test } from "@playwright/test";

const OWNER = "0190a8f0-0000-7000-8000-000000000291";
const MATE = "0190a8f0-0000-7000-8000-000000000292";
const token = randomBytes(32);
const url = "https://localhost:8080";

function sql(input: string): string {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${OWNER}', 'finitions@example.org', 'Salma Finitions', 'owner'), ('${MATE}', 'finitions.mate@example.org', 'Yahya Finitions', 'agent')
      ON CONFLICT (id) DO UPDATE SET disabled_at = NULL;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${OWNER}', now() + interval '1 day');`);
});

test.afterAll(() => {
  sql(`DELETE FROM sessions WHERE agent_id = '${OWNER}'; UPDATE agents SET disabled_at = now() WHERE id IN ('${OWNER}', '${MATE}');`);
});

/** Demande à laquelle on peut répondre, avec ce nombre de messages reçus ; sa boîte est éteinte, rien ne part. */
function request(messages: number): string {
  const name = `finitions-${randomUUID().slice(0, 8)}`;
  return sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
          VALUES ('${name}@example.org', '${name}.example.org', 'imap', 993, 'smtp', 465, 'mailbox-${name}', false) RETURNING id),
        c AS (INSERT INTO contacts (display_name) VALUES ('Hafsa') RETURNING id),
        e AS (INSERT INTO contact_emails (email, contact_id) SELECT '${name}@example.net', id FROM c),
        v AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
          SELECT c.id, b.id, 'email', '${name}', 'open', now() FROM c, b RETURNING id, contact_id, number),
        m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
          SELECT v.id, 'inbound', v.contact_id, repeat('Le boîtier redémarre tout seul. ', 12) FROM v, generate_series(1, ${messages}))
      SELECT number FROM v`);
}

async function enter(browser: Browser, language: string, width: number, colorScheme: "light" | "dark" = "light") {
  const context = await browser.newContext({ baseURL: "http://localhost:8080", viewport: { width, height: 844 }, colorScheme });
  await context.addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: language, url, secure: true },
  ]);
  const page = await context.newPage();
  const problems: string[] = [];
  page.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) problems.push(msg.text()); });
  page.on("pageerror", (error) => problems.push(String(error)));
  return { context, page, problems };
}

async function sound(page: Page, where: string) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), where).toBe(true);
  const { violations } = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`), where).toEqual([]);
}

test("ac_p1_t29_phone_header_keeps_one_row_of_actions_e2e", async ({ browser }) => {
  const number = request(1);
  for (const [language, scheme] of [["fr", "light"], ["ar", "dark"]] as const) {
    const { context, page, problems } = await enter(browser, language, 390, scheme);
    await page.goto(`/c/WS-${number}`);
    // Une seule ligne de gestes, chacun assez grand pour un doigt.
    const shown = page.locator(".conv-actions :is(.btn-2, .btn-3, .icon-button):visible");
    const boxes = await shown.evaluateAll((all) => all.map((e) => e.getBoundingClientRect()).map(({ y, height }) => [Math.round(y + height / 2), height]));
    expect(boxes.length, language).toBe(3);
    expect(new Set(boxes.map(([middle]) => middle)).size, language).toBe(1);
    for (const [, height] of boxes) expect(height, language).toBeGreaterThanOrEqual(44);
    await expect(page.locator("#triage-assignee")).toBeHidden();
    // « … » mène aux deux menus rangés, au clavier ; Échap rend le clavier à « … », le seul bouton visible.
    const more = page.locator("#menu-autres > summary");
    for (const menu of ["menu-passer", "menu-pause"]) {
      await more.press("Enter");
      await page.locator(`[data-menu-ouvre="${menu}"]`).press("Enter");
      await expect(page.locator(".menu[open]")).toHaveCount(1);
      await expect(page.locator(`#${menu} .menu-choix button`).first()).toBeFocused();
      await page.keyboard.press("Escape");
      await expect(page.locator(".menu[open]")).toHaveCount(0);
      await expect(more).toBeFocused();
    }
    await sound(page, language);
    expect(problems, language).toEqual([]);
    await context.close();
  }
  // Sur un petit écran avec un clavier (page agrandie), la touche A et la palette placent aussi le clavier dans le menu.
  {
    const { context, page } = await enter(browser, "fr", 390);
    await page.goto(`/c/WS-${number}`);
    await page.locator("h1").click();
    await page.keyboard.press("a");
    await expect(page.locator("#menu-passer .menu-choix button").first()).toBeFocused();
    await page.keyboard.press("Escape");
    await page.keyboard.press("Control+k");
    await page.locator('#palette [data-target="#triage-assignee"]').click();
    await expect(page.locator("#menu-passer .menu-choix button").first()).toBeFocused();
    await context.close();
  }
  // Passer la demande depuis « … » va jusqu'au bout.
  const { context, page } = await enter(browser, "fr", 390);
  await page.goto(`/c/WS-${number}`);
  await page.locator("#menu-autres > summary").click();
  await page.locator('[data-menu-ouvre="menu-passer"]').click();
  await page.locator("#menu-passer").getByRole("button", { name: "Yahya Finitions" }).click();
  await expect(page.locator(".statut")).toContainText("Yahya Finitions");
  expect(sql(`SELECT assignee_id FROM conversations WHERE number = ${number}`)).toBe(MATE);
  await context.close();
  // Sur un grand écran, rien n'a bougé : les deux menus sont à leur place, sans copie.
  const wide = await enter(browser, "fr", 1440);
  await wide.page.goto(`/c/WS-${number}`);
  await expect(wide.page.locator("#triage-assignee")).toBeVisible();
  await wide.page.locator("#menu-autres > summary").click();
  await expect(wide.page.locator("#menu-autres .menu-choix")).toBeVisible();
  await expect(wide.page.locator("[data-menu-ouvre]:visible")).toHaveCount(0);
  await wide.context.close();
});

test("ac_p1_t29_phone_goes_straight_to_the_reply_e2e", async ({ browser }) => {
  const number = request(8);
  for (const [language, scheme] of [["fr", "light"], ["ar", "dark"]] as const) {
    const { context, page, problems } = await enter(browser, language, 390, scheme);
    await page.goto(`/c/WS-${number}`);
    const go = page.locator("#aller-repondre");
    await page.evaluate(() => scrollTo(0, 0));
    await expect(go).toBeInViewport({ ratio: 1 });
    await sound(page, language);
    // Écrire une note, remonter, puis « Aller à la réponse » : c'est le champ de la réponse, et le bouton s'efface.
    await page.locator("#onglet-note").click();
    await page.evaluate(() => scrollTo(0, 0));
    await go.click();
    await expect(page.locator("#reply-body")).toBeFocused();
    await expect(page.locator("#reply-body")).toBeInViewport();
    await expect(go).toBeHidden();
    expect(problems, language).toEqual([]);
    await context.close();
  }
  // Une conversation courte n'en a pas besoin ; un grand écran non plus.
  for (const [width, messages] of [[1440, 8], [390, 0]] as const) {
    const { context, page } = await enter(browser, "fr", width);
    await page.goto(`/c/WS-${messages ? number : request(0)}`);
    await page.evaluate(() => scrollTo(0, 0));
    await expect(page.locator("#reply-body")).toBeInViewport();
    await expect(page.locator("#aller-repondre")).toBeHidden();
    await context.close();
  }
});

test("ac_p1_t29_unconfirmed_address_explains_itself_e2e", async ({ browser }) => {
  const number = request(1);
  for (const [language, width] of [["fr", 390], ["ar", 390], ["fr", 1440]] as const) {
    const { context, page, problems } = await enter(browser, language, width);
    await page.goto(`/c/WS-${number}`);
    const badge = page.locator(".mot-dit > summary");
    await expect(page.locator("#address-why")).toBeHidden();
    await badge.press("Enter");
    await expect(page.locator("#address-why")).toBeInViewport({ ratio: 1 });
    await sound(page, `${language} ${width}`);
    await page.keyboard.press("Escape");
    await expect(page.locator("#address-why")).toBeHidden();
    await expect(badge).toBeFocused();
    expect(problems, language).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t29_keyboard_tools_live_under_the_profile_e2e", async ({ browser }) => {
  for (const language of ["fr", "ar"]) {
    const { context, page, problems } = await enter(browser, language, 1440);
    await page.goto("/inbox");
    const profile = page.locator(".profile-menu > summary");
    for (const [tool, dialog] of [["#palette-open", "#palette"], ["#shortcuts-open", "#shortcuts-help"]] as const) {
      await expect(page.locator(tool)).toBeHidden();
      await profile.press("Enter");
      await expect(page.locator(tool)).toBeInViewport({ ratio: 1 });
      await page.locator(tool).press("Enter");
      await expect(page.locator(dialog)).toBeVisible();
      await expect(page.locator(".profile-choices")).toBeHidden();
      await page.keyboard.press("Escape");
      await expect(page.locator(dialog)).toBeHidden();
      await expect(profile, `${language} ${tool}`).toBeFocused();
    }
    expect(problems, language).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t29_changed_setting_lights_its_own_button_e2e", async ({ browser }) => {
  const { context, page, problems } = await enter(browser, "fr", 1440);
  await page.goto("/admin/settings");
  const button = (field: string) => page.locator(`form:has([name="${field}"]) button.button-neutral:not([type="button"])`).last();
  const colour = (field: string) => button(field).evaluate((e) => getComputedStyle(e).backgroundColor);
  const [quiet, other] = [await colour("auto_resolve_hours"), await colour("auto_close_hours")];
  const field = page.locator("#auto_resolve_hours");
  const before = await field.inputValue();
  await field.fill(before === "96" ? "120" : "96");
  await expect.poll(() => colour("auto_resolve_hours")).not.toBe(quiet);
  expect(await colour("auto_close_hours"), "les autres restent discrets").toBe(other);
  await sound(page, "réglage changé");
  // Rien d'enregistré : la page neuve est calme. (Enregistrer ici croiserait reglages.spec.ts, qui change la même durée.)
  await page.reload();
  expect(await colour("auto_resolve_hours")).toBe(quiet);
  expect(problems).toEqual([]);
  await context.close();
});

test("ac_p1_t29_folded_mistake_is_said_and_shown_e2e", async ({ browser }) => {
  // Un nombre refusé, puis le repli refermé : l'envoi est arrêté, et le repli s'ouvre sur le champ. « 1e » n'est pas un nombre : il
  // ne doit pas partir vide, ce qui voudrait dire « jamais ».
  const { context, page, problems } = await enter(browser, "fr", 1440);
  await page.goto("/admin/settings");
  const field = page.locator('input[name="mailbox_archive_months"]');
  const fold = page.locator('details.plus:has(input[name="mailbox_archive_months"]) > summary');
  await expect(field).toBeHidden();
  for (const wrong of ["99999", "1e"]) {
    await fold.click();
    await field.fill("");
    await field.pressSequentially(wrong);
    await fold.click();
    await expect(field).toBeHidden();
    await page.locator('form[action="/admin/settings/lasting"] button').last().click();
    await expect(field, wrong).toBeVisible();
    await expect(field, wrong).toBeFocused();
    expect(new URL(page.url()).pathname, wrong).toBe("/admin/settings");
    await fold.click();
  }
  expect(problems).toEqual([]);
  await context.close();
});
