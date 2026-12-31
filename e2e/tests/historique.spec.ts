// P5-T5c : l'historique du bot (`/bot/history`) dans un vrai navigateur : liste, comparaison, en français et en arabe, clair et
// sombre, téléphone compris ; puis arrêter et relancer le bot avec une vraie clé d'accès (authentificateur virtuel de Chromium).
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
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
    await page.locator("#bot-gerer summary").click();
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

// P5-T12c : du changement lu au bloc dessiné, puis « Avant » et « Après », ordinateur et téléphone.
test("ac_p5_t12_compare_on_the_drawing_e2e", async ({ page, context }, info) => {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  for (const [lang, before, after, asked] of [["fr", "Avant", "Après", "Quel est votre besoin ?"], ["ar", "قبل", "بعد", "كيف نساعدكم؟"]] as const) {
    await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
    for (const [width, colorScheme] of [[1440, "light"], [1440, "dark"], [390, "light"], [320, "dark"]] as const) {
      await page.setViewportSize({ width, height: 800 });
      await page.emulateMedia({ colorScheme });
      await page.goto("/bot/history/42");
      await page.locator('.ecarts a[href$="#ouvrir-2"]').click();
      await expect(page.locator("#fiche-2")).toBeVisible();
      await expect(page.locator("#fiche-2 ins", { hasText: "Quel est votre besoin ?" }).first()).toBeVisible();
      // Rien ne se modifie ici.
      await expect(page.locator("#fiche-2 :is(input, textarea, select)")).toHaveCount(0);
      if (width < 960) await page.locator("#reglage-ferme").click();
      await look(page, info, `apres-${lang}-${width}-${colorScheme}`);
      await page.getByRole("link", { name: before, exact: true }).click();
      await expect(page.getByRole("link", { name: after, exact: true })).toBeVisible();
      const block = width < 960 ? '#plan [data-bloc="2"][data-montre]' : "#bloc-2";
      await expect(page.locator(block)).toContainText("Quel souci ?");
      await look(page, info, `avant-${lang}-${width}-${colorScheme}`);
      await page.getByRole("link", { name: after, exact: true }).click();
      await expect(page.locator(block)).toContainText(asked);
    }
  }
  expect(problems).toEqual([]);
});

// Un administrateur invité crée sa clé, arrête deux fois et relance deux fois : la seconde fois, l'arrêt demande aussi la clé.
test("ac_p5_t5_stop_and_resume_e2e", async ({ page, context }, info) => {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const invitation = randomBytes(32);
  sql(`INSERT INTO agents (email, display_name, role) VALUES ('second-admin@example.org', 'Second', 'owner');
    INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
      SELECT decode('${createHash("sha256").update(invitation).digest("hex")}', 'hex'), 'arret@example.org', 'admin', id, now() + interval '1 hour' FROM agents WHERE email = 'second-admin@example.org';
    UPDATE bot_live SET state = 'running';`);
  await context.clearCookies();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await page.goto(`/invitation/${invitation.toString("base64url")}`);
  await page.getByLabel("Votre nom affiché").fill("Maryam Arrêt");
  await page.getByRole("button", { name: "Créer ma passkey" }).click();
  await expect(page.locator("#enrol-status")).toHaveText("Votre passkey est enregistrée.");
  // Compte et clé anciens : un délai de sécurité coché serait passé.
  sql("UPDATE agents SET security_changed_at = now() - interval '2 days' WHERE email = 'arret@example.org';");
  await page.goto("/login");
  await page.getByLabel("Adresse email", { exact: true }).fill("arret@example.org");
  await page.getByRole("button", { name: "Se connecter" }).click();
  await expect(page.locator("#login-status")).toContainText("Vous êtes connecté");
  const confirm = page.locator("#reauth button");
  const gesture = page.locator("#bot-gesture button");
  for (const again of [false, true]) {
    await page.goto("/bot/history");
    await page.locator(".bot-etat summary").click();
    await expect(confirm).toHaveCount(again ? 1 : 0);
    if (again) await confirm.click();
    await page.getByLabel("Une réponse est fausse").check();
    await look(page, info, `arret-${again}`);
    await gesture.click();
    await expect(page.getByText("Le bot est arrêté.")).toBeVisible();
    await look(page, info, `arrete-${again}`);
    await page.getByRole("link", { name: "Relancer le bot…" }).click();
    await expect(page.getByText("Rien n’a changé depuis l’arrêt")).toBeVisible();
    await expect(gesture).toBeHidden();
    await look(page, info, `relance-${again}`);
    await confirm.click();
    await gesture.click();
    await expect(page.getByText("Le bot est en marche.")).toBeVisible();
  }
  // En arabe, au téléphone.
  await context.addCookies([{ name: "__Host-waqf-lang", value: "ar", url: "https://localhost:8081", secure: true }]);
  await page.setViewportSize({ width: 320, height: 640 });
  await page.goto("/bot/history");
  await page.locator(".bot-etat summary").click();
  await look(page, info, "arret-ar-320");
  expect(problems).toEqual([]);
});

// P5-T5d : signaler un texte depuis son bloc, puis y répondre dans « À faire », au clavier, dans les deux langues et sur un téléphone.
test("ac_p5_t5_report_a_text_e2e", async ({ page, context }, info) => {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  sql(`UPDATE agents SET role = 'admin' WHERE id = '${agent}'; DELETE FROM bot_reports;`);
  for (const lang of ["fr", "ar"] as const) {
    await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto("/bot?version=live#ouvrir-2");
    // L'adresse nomme le bloc : son panneau est ouvert, le clavier dedans.
    await expect(page.locator("#fiche-2")).toBeFocused();
    const link = page.locator('#fiche-2 a[href^="/bot/report"]');
    await link.focus();
    await page.keyboard.press("Enter");
    await expect(page.locator(".signaler-bloc")).toContainText("كيف نساعدكم؟");
    for (const [width, colorScheme] of [[1440, "light"], [1440, "dark"], [320, "light"]] as const) {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme });
      await look(page, info, `signaler-${lang}-${width}-${colorScheme}`);
    }
    await page.locator('input[value="translation:ar"]').focus();
    await page.keyboard.press("Space");
    await page.locator("textarea").fill("La question a changé.");
    await page.locator("form.response-form button").focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("status")).toBeFocused();
    await expect(page.locator(".cles")).toContainText("La question a changé.");
    await look(page, info, `signale-${lang}`);
    await page.locator('.back a[href="/bot/todo"]').click();
    for (const [width, colorScheme] of [[1440, "light"], [1440, "dark"], [320, "light"]] as const) {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme });
      await look(page, info, `a-faire-${lang}-${width}-${colorScheme}`);
    }
    await page.locator("select[name=outcome]").selectOption("up_to_date");
    await page.locator(".signalement-suite button").click();
    await expect(page.locator(".signalement-suite")).toHaveCount(0);
    await expect(page.getByRole("status")).toBeFocused();
    await expect(page.locator(".cles li")).toHaveCount(lang === "fr" ? 1 : 2);
    await look(page, info, `traite-${lang}`);
  }
  sql(`UPDATE agents SET role = 'agent' WHERE id = '${agent}';`);
  expect(problems).toEqual([]);
});

// P5-T3g : un administrateur exporte une ancienne version, puis en efface les textes, chaque geste avec sa clé d'accès.
test("ac_p5_t3_redact_and_export_a_version_e2e", async ({ page, context }, info) => {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const invitation = randomBytes(32);
  sql(`INSERT INTO agents (email, display_name, role) VALUES ('efface-owner@example.org', 'Efface', 'owner');
    INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
      SELECT decode('${createHash("sha256").update(invitation).digest("hex")}', 'hex'), 'efface@example.org', 'admin', id, now() + interval '1 hour' FROM agents WHERE email = 'efface-owner@example.org';`);
  await context.clearCookies();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await page.goto(`/invitation/${invitation.toString("base64url")}`);
  await page.getByLabel("Votre nom affiché").fill("Safiya Efface");
  await page.getByRole("button", { name: "Créer ma passkey" }).click();
  await expect(page.locator("#enrol-status")).toHaveText("Votre passkey est enregistrée.");
  await page.goto("/login");
  await page.getByLabel("Adresse email", { exact: true }).fill("efface@example.org");
  await page.getByRole("button", { name: "Se connecter" }).click();
  await expect(page.locator("#login-status")).toContainText("Vous êtes connecté");
  const confirm = page.locator("#reauth button");
  const erase = page.locator("#bot-gesture button");
  for (const [lang, width, colorScheme] of [["fr", 1440, "light"], ["fr", 1440, "dark"], ["fr", 320, "light"], ["ar", 1440, "light"], ["ar", 320, "dark"]] as const) {
    await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
    await page.setViewportSize({ width, height: 900 });
    await page.emulateMedia({ colorScheme });
    for (const [name, address] of [["page", "/bot/history/41"], ["exporter", "/bot/history/41/export"], ["effacer", "/bot/history/41/redact"], ["en-place", "/bot/history/42/redact"]]) {
      await page.goto(address);
      await look(page, info, `${name}-${lang}-${width}-${colorScheme}`);
    }
  }
  await context.addCookies([{ name: "__Host-waqf-lang", value: "fr", url: "https://localhost:8081", secure: true }]);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ colorScheme: "light" });
  await page.goto("/bot/history/41");
  await page.getByRole("link", { name: "Exporter cette version…" }).click();
  await confirm.click();
  await expect(page.locator("#bot-export button")).toBeFocused();
  const [download] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("Enter")]);
  expect(download.suggestedFilename()).toBe("bot-version-41.json");
  expect(readFileSync(await download.path(), "utf8")).toBe(plan("Quel souci ?", "", 3));
  await page.locator(".back a").click();
  await page.getByRole("link", { name: "Effacer ses textes…" }).click();
  await expect(erase).toBeHidden();
  await confirm.click();
  await expect(erase).toBeFocused();
  await look(page, info, "effacer-pret");
  await page.keyboard.press("Enter");
  await expect(page.getByText("Les textes de cette version ont été effacés.")).toBeVisible();
  await expect(page).toHaveURL("/bot/history/41");
  await expect(page.locator('main a[href$="/redact"], main a[href$="/export"]')).toHaveCount(0);
  await look(page, info, "efface");
  expect(problems).toEqual([]);
});
