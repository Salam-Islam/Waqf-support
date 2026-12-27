// P5-T8b : l'écran des chiffres du bot (`/bot/figures`), sur le serveur qui lit le journal d'audit (`app_ro`) : la version en ligne y a
// donc sa ligne, comme en service.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";

function sql(input: string): string {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

// Ouvert depuis l'éditeur par un observateur, clair et sombre, au téléphone, au clavier.
test("ac_p5_t8_figures_screen_e2e", async ({ page, context }, info) => {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const agent = "0190a8f0-0000-7000-8000-0000000000f8";
  const token = randomBytes(32);
  const said = (fr: string, ar: string) => ({ fr, ar });
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Accueil", kind: "default", blocks: [
    { id: 1, type: "start", next: 2 },
    { id: 2, type: "buttons", text: said("Quel est votre besoin ?", "كيف نساعدكم؟"), buttons: [{ label: said("Mon compte", "حسابي"), next: 3 }, { label: said("Écrire à l’équipe", "مراسلة الفريق"), next: 4 }] },
    { id: 3, type: "buttons", text: said("Que se passe-t-il avec votre compte ?", "ما المشكلة في حسابكم؟"), buttons: [{ label: said("Je n’ai plus accès à mon adresse", "لم أعد أملك بريدي"), next: 4 }, { label: said("Autre chose", "أمر آخر"), next: 4 }] },
    { id: 4, type: "team" }] }], responses: [] });
  const live = sql("SELECT coalesce(version::text, 'NULL') FROM bot_live;");
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'chiffres@example.org', 'Salma Chiffres', 'viewer');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');
    INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, note, author_id, created_at)
      SELECT 21, 'publish', '{fr,ar}', '', t, c, sha256(convert_to('waqf-bot-version/1' || chr(10) || '21' || chr(10) || 'publish' || chr(10), 'UTF8') || c), '', '${agent}'::uuid, now() - interval '30 days'
      FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,ar,' || chr(10) || t, 'UTF8')) AS c FROM (SELECT '${plan}'::text AS t) AS a) AS b;
    SELECT audit.audit_append('agent', '${agent}', 'bot.version.published', NULL, NULL, jsonb_build_object('version', number,
        'content', encode(content_digest, 'hex'), 'record', encode(record_digest, 'hex'))) FROM bot_versions WHERE number = 21;
    UPDATE bot_live SET version = 21;`);
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8080", secure: true, httpOnly: true, sameSite: "Strict" }]);
  const look = async (name: string) => {
    expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`chiffres-${name}.png`), fullPage: true });
  };
  const speak = (value: string) => context.addCookies([{ name: "__Host-waqf-lang", value, url: "https://localhost:8080", secure: true }]);
  try {
    await page.goto("/bot/figures");
    await expect(page.getByText("Aucune visite n’est comptée")).toBeVisible();
    await look("vide");
    sql(`INSERT INTO bot_stats_daily SELECT date_trunc('week', now() AT TIME ZONE 'UTC')::date - 2, 21, 'fr', 'site', block, event, count
      FROM (VALUES (2, 'shown', 412), (2, 'next', 263), (2, 'team', 48), (3, 'shown', 5000), (3, 'team', 87), (4, 'shown', 135)) AS v (block, event, count);`);
    for (const lang of ["fr", "ar"]) {
      await speak(lang);
      for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 800, "light"], [320, 640, "light"]] as const) {
        await page.setViewportSize({ width, height });
        await page.emulateMedia({ colorScheme });
        await page.goto("/bot");
        await page.locator('a[href="/bot/figures"]').click();
        await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
        await expect(page.locator("tbody tr")).toHaveCount(3);
        await look(`${lang}-${width}-${colorScheme}`);
      }
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.locator('a[href="/bot/figures?weeks=13"]').focus();
    await page.keyboard.press("Enter");
    await expect(page.locator('.segments [aria-current="true"]')).toHaveAttribute("href", "/bot/figures?weeks=13");
    // De la liste « À regarder » au bloc, panneau ouvert.
    await page.locator('ol a[href$="#ouvrir-2"]').focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#fiche-2")).toBeFocused();
  } finally {
    sql(`DELETE FROM bot_stats_daily WHERE version = 21; UPDATE bot_live SET version = ${live};`);
  }
  expect(problems).toEqual([]);
});
