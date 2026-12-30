// P4-T4d (F-BULLETIN-2, AC-BULLETIN-2) : un bulletin publié paraît au-dessus des demandes d'un écran déjà ouvert, sans le
// recharger, se lit, suit son avancement, se corrige (P4-T4e) et disparaît une fois clos.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const people = [["0190a8f0-0000-7000-8000-0000000000d4", "admin"], ["0190a8f0-0000-7000-8000-0000000000d5", "viewer"]].map(([id, role]) => ({ id, role, token: randomBytes(32) }));

test.beforeAll(() => {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  const input = people.map(({ id, role, token }) => `
    INSERT INTO agents (id, email, display_name, role) VALUES ('${id}', 'incidents-${role}@example.org', 'Incidents', '${role}') ON CONFLICT DO NOTHING;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id}', now() + interval '1 day');`).join("") + `
    INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position) VALUES ('product', 'e2e-ecran', 'Écran mural', 'شاشة جدارية', 'Wall screen', 901), ('product', 'e2e-horloge', 'Horloge d’essai', 'ساعة تجريبية', 'Test clock', 902) ON CONFLICT DO NOTHING;`;
  execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input });
});

const url = "https://localhost:8080";
const enter = (context: BrowserContext, who: number, lang: string) =>
  context.addCookies([
    { name: "__Host-sid", value: people[who].token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url, secure: true },
  ]);

const words = {
  fr: { title: "Écran noir <b>", message: "Nous cherchons.\nMerci de patienter.", help: "Redémarrer l’écran.", found: "Cause trouvée", correct: "Corriger", saved: "Bulletin corrigé.", kept: "Version enregistrée", fixed: "Écran figé", meanwhile: "Que faire en attendant", product: "Écran mural", other: "Horloge d’essai" },
  ar: { title: "شاشة سوداء", message: "نبحث عن السبب.\nشكرًا لصبركم.", help: "أعيدوا تشغيل الشاشة.", found: "حُدّد السبب", correct: "تصحيح", saved: "تم تصحيح النشرة.", kept: "النسخة المحفوظة", fixed: "شاشة متجمدة", meanwhile: "ما العمل في الأثناء", product: "شاشة جدارية", other: "ساعة تجريبية" },
} as const;

async function journey(browser: import("@playwright/test").Browser, info: TestInfo, lang: keyof typeof words) {
  const w = words[lang];
  const [team, watching] = await Promise.all([browser.newContext(), browser.newContext()]);
  await enter(team, 0, lang);
  await enter(watching, 1, lang);
  const [desk, page] = [await team.newPage(), await watching.newPage()];
  const problems: string[] = [];
  for (const p of [desk, page]) {
    p.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) problems.push(`${msg.type()}: ${msg.text()}`); });
    p.on("pageerror", (error) => problems.push(String(error)));
  }
  const live = page.waitForResponse((response) => response.url().endsWith("/events"));
  await page.goto("/inbox?view=open");
  await live;
  const block = page.locator("#incidents");
  await expect(block).toHaveCount(0);

  await desk.goto("/kb/bulletins");
  await desk.locator(`[name="title-${lang}"]`).fill(w.title);
  await desk.locator(`[name="message-${lang}"]`).fill(w.message);
  await desk.locator(`[name="workaround-${lang}"]`).fill(w.help);
  // P4-T4f : le produit concerné, coché au clavier.
  await desk.getByRole("checkbox", { name: w.product }).focus();
  await desk.keyboard.press("Space");
  for (const [name, width, scheme] of [["1440", 1440, "light"], ["320-sombre", 320, "dark"]] as const) {
    await desk.setViewportSize({ width, height: 844 });
    await desk.emulateMedia({ colorScheme: scheme });
    await look(desk, info, `produits-${lang}-${name}`);
  }
  await desk.setViewportSize({ width: 1280, height: 720 });
  await desk.emulateMedia({ colorScheme: "light" });
  await desk.locator('form[action="/kb/bulletins"] button').click();
  await desk.locator('form[action$="/publish"] button').click();

  // Sans recharger, en bien moins de 60 s ; replié, il ne prend qu'une ligne.
  await expect(block).toBeVisible({ timeout: 10_000 });
  await expect(block.getByText(w.help)).toBeHidden();
  expect((await block.boundingBox())?.height).toBeLessThan(48);
  // Au clavier.
  await block.locator("summary").focus();
  await page.keyboard.press("Enter");
  await expect(block.getByRole("heading", { name: w.title })).toBeVisible();
  await expect(block.getByText(w.meanwhile)).toBeVisible();
  await expect(block.getByText(w.product)).toBeVisible();
  await expect(block.getByText(w.other)).toHaveCount(0);
  await expect(block.locator("time")).not.toContainText("UTC");

  // L'avancement suit ; ce que l'agent a ouvert le reste, et l'heure reste celle du navigateur.
  await desk.locator('form[action$="/advance"] select').selectOption("identified");
  await desk.locator('form[action$="/advance"] button').click();
  await expect(block.getByText(w.found)).toBeVisible({ timeout: 10_000 });
  await expect(block.getByText(w.help)).toBeVisible();
  await expect(block.locator("time")).not.toContainText("UTC");

  for (const [name, width, scheme] of [["1440", 1440, "light"], ["1440-sombre", 1440, "dark"], ["390", 390, "light"], ["320", 320, "light"]] as const) {
    await page.setViewportSize({ width, height: 844 });
    await page.emulateMedia({ colorScheme: scheme });
    await look(page, info, `${lang}-${name}`);
  }
  await correct(desk, page, info, lang);
  await desk.locator('form[action$="/resolve"] button').click();
  await expect(block).toHaveCount(0, { timeout: 10_000 });
  expect(problems).toEqual([]);
  await Promise.all([team.close(), watching.close()]);
}

// P4-T4e : deux onglets ouverts sur le même bulletin ; le second voit le conflit, garde sa saisie, puis enregistre.
async function correct(desk: Page, page: Page, info: TestInfo, lang: keyof typeof words) {
  const w = words[lang];
  const link = desk.getByRole("link", { name: w.correct, exact: true });
  const late = await desk.context().newPage();
  await late.goto((await link.getAttribute("href")) as string);
  await link.focus();
  await desk.keyboard.press("Enter");
  const title = (tab: Page) => tab.locator(`[name="title-${lang}"]`);
  await expect(title(desk)).toHaveValue(w.title);
  await expect(desk.locator(`[name="message-${lang}"]`)).toHaveValue(w.message);
  await expect(desk.getByRole("checkbox", { name: w.product })).toBeChecked();
  await desk.getByRole("checkbox", { name: w.other }).check();
  await title(desk).fill(`${w.fixed} 1`);
  await title(desk).press("Enter");
  await expect(desk.getByRole("status").filter({ hasText: w.saved })).toBeFocused();
  await expect(page.locator("#incidents").getByRole("heading", { name: `${w.fixed} 1` })).toBeVisible({ timeout: 10_000 });
  await expect(page.locator("#incidents").getByText(w.other)).toBeVisible();

  await title(late).fill(w.fixed);
  await title(late).press("Enter");
  await expect(late.locator("#kb-problem")).toBeFocused();
  await expect(late.getByRole("heading", { name: w.kept })).toBeVisible();
  await expect(late.locator("#main").getByText(`${w.fixed} 1`)).toBeVisible();
  await expect(title(late)).toHaveValue(w.fixed);
  for (const [name, width, scheme] of [["1440", 1440, "light"], ["1440-sombre", 1440, "dark"], ["320", 320, "light"]] as const) {
    await late.setViewportSize({ width, height: 844 });
    await late.emulateMedia({ colorScheme: scheme });
    await look(late, info, `corriger-${lang}-${name}`);
  }
  await title(late).press("Enter");
  await expect(late.getByRole("status").filter({ hasText: w.saved })).toBeFocused();
  await expect(page.locator("#incidents").getByRole("heading", { name: w.fixed, exact: true })).toBeVisible({ timeout: 10_000 });
  await late.close();
  await desk.locator(".back a").click();
}

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`incidents-${name}.png`) });
}

// Une seule base : l'un après l'autre, sinon chacun verrait le bulletin de l'autre.
test("ac_p4_t4_incident_reaches_open_screens_e2e", async ({ browser }, info) => {
  for (const lang of ["fr", "ar"] as const) await journey(browser, info, lang);
});
