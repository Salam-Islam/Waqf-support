// F-INBOX-4 : les raccourcis d'une seule touche marchent aussi avec un clavier arabe, où la touche J donne « ت ». Les autres tests
// du clavier envoient la lettre latine, ce qu'un clavier arabe ne fait jamais.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import { type Page, expect, test } from "@playwright/test";

const id = "0190a8f0-0000-7000-8000-0000000000e7";
const token = randomBytes(32);
const url = "https://localhost:8080";

function sql(input: string): string {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

const request = (subject: string) =>
  sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('نادية') RETURNING id),
      n AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, priority)
        SELECT id, 'email', '${subject}', 'open', now(), 'urgent' FROM c RETURNING id, number, contact_id),
      m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'السلام عليكم' FROM n)
    SELECT number FROM n`);

/** Une touche du clavier arabe, comme le navigateur la reçoit : la lettre écrite et la place de la touche. */
async function tap(page: Page, key: string, code: string, modifiers = 0) {
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Input.dispatchKeyEvent", { type: "keyDown", key, code, text: key, modifiers });
  await cdp.send("Input.dispatchKeyEvent", { type: "keyUp", key, code, modifiers });
  await cdp.detach();
}

const SHIFT = 8;

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${id}', 'clavier-arabe@example.org', 'سلمى', 'agent') ON CONFLICT DO NOTHING;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id}', now() + interval '1 day');`);
});

test.beforeEach(async ({ context }) => {
  await context.addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: "ar", url, secure: true },
  ]);
});

test("ac_p1_t8d_shortcuts_with_an_arabic_keyboard_e2e", async ({ page }) => {
  const number = request("اختصارات لوحة المفاتيح");
  request("طلب آخر");
  await page.goto("/inbox?view=open");
  const rows = page.locator(".conversation a:visible");
  await tap(page, "ت", "KeyJ");
  await expect(rows.first()).toBeFocused();
  await tap(page, "ت", "KeyJ");
  await expect(rows.nth(1)).toBeFocused();
  await tap(page, "ن", "KeyK");
  await expect(rows.first()).toBeFocused();
  // « ؟ » (Maj + /) ouvre l'aide des raccourcis.
  await tap(page, "؟", "Slash", SHIFT);
  await expect(page.locator("#shortcuts-help")).toBeVisible();
  await page.keyboard.press("Escape");

  await page.goto(`/c/WS-${number}`);
  const title = page.getByRole("heading", { level: 1 });
  await tap(page, "ق", "KeyR");
  await expect(page.locator("#reply-body")).toBeFocused();
  // Dans le champ, la même touche écrit sa lettre.
  await tap(page, "ق", "KeyR");
  await expect(page.locator("#reply-body")).toHaveValue("ق");
  await page.locator("#reply-body").fill("");
  await title.click();
  await tap(page, "ى", "KeyN");
  await expect(page.locator("#note-body")).toBeFocused();
  await title.click();
  await tap(page, "ش", "KeyA");
  await expect(page.locator("#triage-assignee")).toBeFocused();
  await title.click();
  // Maj + une lettre n'est pas un raccourci, comme avec un clavier latin.
  await tap(page, "ُ", "KeyE", SHIFT);
  await expect(page.locator("#triage-status form")).toHaveCount(0);
  await tap(page, "ث", "KeyE");
  await expect(page.locator("#triage-status form").getByRole("button").first()).toBeFocused();
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("open");
});

test("ac_p1_t8d_search_page_with_an_arabic_keyboard_e2e", async ({ page }) => {
  request("شاشة سوداء");
  request("شاشة صامتة");
  // « ظ » est sur la touche « / » : la recherche s'ouvre depuis la file, puis son champ prend le focus.
  await page.goto("/inbox?view=open");
  await tap(page, "ظ", "Slash");
  await page.waitForURL((to) => to.pathname === "/search");
  await page.goto(`/search?q=${encodeURIComponent("شاشة")}`);
  await tap(page, "ظ", "Slash");
  await expect(page.locator("#search-q")).toBeFocused();
  await page.keyboard.press("ArrowDown");
  const rows = page.locator("a.res:visible");
  await expect(rows.first()).toBeFocused();
  await tap(page, "ت", "KeyJ");
  await expect(rows.nth(1)).toBeFocused();
  await tap(page, "ن", "KeyK");
  await expect(rows.first()).toBeFocused();
  await tap(page, "ء", "KeyX");
  await expect(page.locator("#lot-compte")).toHaveText("1");
});

test("ac_p1_t21_bulk_count_true_after_going_back_e2e", async ({ page }) => {
  // Le navigateur remet les cases cochées au retour arrière : le nombre affiché doit être le leur, pas zéro.
  request("بطاقة أولى");
  request("بطاقة ثانية");
  await page.goto(`/search?q=${encodeURIComponent("بطاقة")}`);
  const count = page.locator("#lot-compte");
  const boxes = page.locator("input.pick:visible");
  await boxes.nth(0).check();
  await boxes.nth(1).check();
  await expect(count).toHaveText("2");
  await page.locator("a.res:visible").first().click();
  await page.waitForURL((to) => to.pathname.startsWith("/c/"));
  await page.goBack();
  await expect(boxes.nth(0)).toBeChecked();
  await expect(boxes.nth(1)).toBeChecked();
  await expect(count).toHaveText("2");
});
