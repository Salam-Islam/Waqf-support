// P5-T16c1 : l'écran « Listes » (`/bot/lists`) dans un vrai navigateur, en français et en arabe, clair et sombre, téléphone
// compris. Textes et adresses inventés.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type Page, type TestInfo, expect, test } from "@playwright/test";

const id = (end: string) => `0190a8f0-0000-7000-8000-0000000005${end}`;
const token = randomBytes(32);

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input });
}

const texts = `{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[{"id":1,"type":"start","next":2},
  {"id":2,"type":"question","text":{"fr":"Quelle est votre idée ?","ar":"ما فكرتك؟"},"name":"Idée","answer":"long_text","fallback":{},"received":3},
  {"id":3,"type":"question","text":{"fr":"Votre adresse, si vous voulez une réponse","ar":"بريدك إن أردت ردا"},"name":"Adresse","answer":"email","fallback":{},"received":4,"skipped":4},
  {"id":4,"type":"team"}]}],"responses":[]}`.replaceAll("'", "''");

const sent = (end: string, locale: string, minute: number, said: string, email: string) => `
  INSERT INTO bot_list_entries (id, list_id, bot_version, bot_at, locale, created_at, status_since)
    VALUES ('${id(end)}', '${id("01")}', 51, '1.4.0', '${locale}', '2026-12-20 10:0${minute}Z', now());
  INSERT INTO bot_list_answers VALUES ('${id(end)}', 1, 2, false, '${said.replaceAll("'", "''")}')${email ? `, ('${id(end)}', 2, 3, true, '${email}')` : ""};`;

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${id("00")}', 'lecture-listes@example.org', 'Khadija Listes', 'admin');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id("00")}', now() + interval '1 day');
    INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
      VALUES (51, 'publish', '{fr,ar}', '${texts}', sha256('contenu-51'), sha256('version-51'), '${id("00")}', '2026-12-19 10:00Z');
    INSERT INTO bot_lists (id, name, created_at) VALUES ('${id("01")}', 'Idées reçues', now()), ('${id("02")}', 'Traductions à corriger', now());
    ${sent("11", "fr", 1, "Un thème sombre pour l'écran de la mosquée, plus reposant la nuit pendant tarawih.", "samira@example.net")}
    ${sent("12", "ar", 2, "أقترح إضافة وضع ليلي للشاشة\nلأن الضوء قوي بعد العشاء.", "")}
    ${sent("13", "fr", 3, "Afficher le nom de l'imam du jour", "yusuf@example.net")}`);
});

async function open(page: Page, lang: string) {
  await page.context().addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true },
  ]);
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  return problems;
}

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`listes-${name}.png`), fullPage: true });
}

async function read(page: Page, info: TestInfo, lang: string) {
  const problems = await open(page, lang);
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [320, 640, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await page.goto("/bot");
    await page.locator('a[href="/bot/lists"]').click();
    await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
    await page.locator(`.segments a[href="/bot/lists?list=${id("01")}"]`).click();
    await expect(page.locator(".entree")).toHaveCount(3);
    await look(page, info, `${lang}-${width}-${colorScheme}`);
    await page.getByRole("searchbox").fill("ليلي");
    await page.keyboard.press("Enter");
    await expect(page.locator(".entree")).toHaveCount(1);
  }
  expect(problems).toEqual([]);
}

test("ac_p5_t16_lists_screen_fr_e2e", ({ page }, info) => read(page, info, "fr"));
test("ac_p5_t16_lists_screen_ar_e2e", ({ page }, info) => read(page, info, "ar"));
