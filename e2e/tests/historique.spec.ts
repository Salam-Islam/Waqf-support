// P5-T5c : l'historique du bot (`/bot/history`) dans un vrai navigateur : liste, comparaison, en français et en arabe, clair et
// sombre, téléphone compris.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000e6";
const token = randomBytes(32);

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input });
}

const plan = (question: string, more: string, first: number) => `{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[
  {"id":1,"type":"start","next":2},
  {"id":2,"type":"buttons","text":{"fr":"${question}"${more}},"buttons":[{"label":{"fr":"Accès"},"next":${first}},{"label":{"fr":"Autre"},"next":4}]},
  {"id":3,"type":"message","text":{"fr":"Un instant."},"next":4},{"id":4,"type":"team"}]}],"responses":[]}`;

// Numéros à part : `parcours.spec.ts` pose sa propre version 1 dans la même base.
const version = (number: number, languages: string, texts: string, note: string) => `
  INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, note, author_id, created_at)
  SELECT ${number}, o, '{${languages}}', '', t, c, sha256(convert_to('waqf-bot-version/1' || chr(10) || '${number}' || chr(10) || o || chr(10), 'UTF8') || c || convert_to('${note}', 'UTF8')),
    '${note}', '${agent}'::uuid, '2026-12-2${number - 40} 10:05:00Z'
  FROM (SELECT o, t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || '${languages},' || chr(10) || t, 'UTF8')) AS c
    FROM (SELECT 'publish'::text AS o, '${texts}'::text AS t) AS a) AS b;`;

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'historique@example.org', 'Yusuf Historique', 'agent');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');
    ${version(41, "fr", plan("Quel souci ?", "", 3), "")}
    ${version(42, "fr,ar", plan("Quel est votre besoin ?", ',"ar":"كيف نساعدكم؟"', 4), "Question plus claire, et en arabe.")}
    UPDATE bot_live SET version = 42;`);
});

test.beforeEach(async ({ context }) => {
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
});

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`historique-${name}.png`), fullPage: true });
}

async function read(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [320, 640, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await page.goto("/bot");
    await page.locator('a[href="/bot/history"]').click();
    await expect(page.locator('.cles a[href="/bot/history/41"]')).toBeVisible();
    await look(page, info, `${lang}-${width}-${colorScheme}`);
    await page.locator('a[href="/bot/history/42"]').click();
    await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
    await expect(page.locator(".ecarts > li")).toHaveCount(2);
    await expect(page.locator('dd[lang="ar"] ins')).toContainText("كيف نساعدكم؟");
    await expect(page.locator("del").last()).toContainText("Un instant.");
    await look(page, info, `version-${lang}-${width}-${colorScheme}`);
  }
  expect(problems).toEqual([]);
}

test("ac_p5_t5_history_fr_e2e", ({ page, context }, info) => read(page, context, info, "fr"));
test("ac_p5_t5_history_ar_e2e", ({ page, context }, info) => read(page, context, info, "ar"));
