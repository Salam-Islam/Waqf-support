// P5-T8b : l'écran des chiffres du bot (`/bot/figures`), sur le serveur qui lit le journal d'audit (`app_ro`) : la version en ligne y a
// donc sa ligne, comme en service.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

function sql(input: string): string {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

/** Une version en ligne avec sa ligne d'audit, et un compte connecté de ce rôle. */
async function begin(page: Page, context: BrowserContext, info: TestInfo, { version, role }: { version: number; role: string }) {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const agent = `0190a8f0-0000-7000-8000-0000000001${version}`;
  const token = randomBytes(32);
  const said = (fr: string, ar: string) => ({ fr, ar });
  const button = (fr: string, ar: string, next: number) => ({ label: said(fr, ar), next });
  const ask = (id: number, fr: string, ar: string, buttons: object[]) => ({ id, type: "buttons", text: said(fr, ar), buttons });
  const answer = (n: number, fr: string, ar: string) => ({ id: `0190a8f0-0000-7000-8000-0000000000f${n}`, title: fr, official: false, texts: { ar, fr } });
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Accueil", kind: "default", blocks: [
    { id: 1, type: "start", next: 2 },
    ask(2, "Quel est votre besoin ?", "كيف نساعدكم؟", [button("Mon compte", "حسابي", 3), button("Horaires affichés", "المواقيت المعروضة", 4), button("Application mobile", "التطبيق", 5), button("Écrire", "مراسلة", 9)]),
    ask(3, "Que se passe-t-il avec votre compte ?", "ما المشكلة في حسابكم؟", [button("Adresse perdue", "بريد مفقود", 6), button("Changer d’adresse", "تغيير البريد", 7)]),
    ask(4, "Que voyez-vous à l’écran ?", "ماذا ترون على الشاشة؟", [button("Une heure décalée", "وقت خاطئ", 8), button("Rien", "لا شيء", 9)]),
    ask(5, "Quel téléphone ?", "أي هاتف؟", [button("Android", "أندرويد", 9), button("iPhone", "آيفون", 9)]),
    { id: 6, type: "answer", response: "0190a8f0-0000-7000-8000-0000000000f6" },
    { id: 7, type: "answer", response: "0190a8f0-0000-7000-8000-0000000000f7" },
    { id: 8, type: "answer", response: "0190a8f0-0000-7000-8000-0000000000f8" },
    { id: 9, type: "team" }] }], responses: [
    answer(6, "Adresse perdue", "بريد مفقود"), answer(7, "Changer d’adresse", "تغيير البريد"), answer(8, "Heure décalée", "وقت خاطئ")] });
  const live = sql("SELECT coalesce(version::text, 'NULL') FROM bot_live;");
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'chiffres${version}@example.org', 'Salma Chiffres', '${role}');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');
    INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, note, author_id, created_at)
      SELECT ${version}, 'publish', '{fr,ar}', '', t, c, sha256(convert_to('waqf-bot-version/1' || chr(10) || '${version}' || chr(10) || 'publish' || chr(10), 'UTF8') || c), '', '${agent}'::uuid, now() - interval '30 days'
      FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,ar,' || chr(10) || t, 'UTF8')) AS c FROM (SELECT '${plan}'::text AS t) AS a) AS b;
    SELECT audit.audit_append('agent', '${agent}', 'bot.version.published', NULL, NULL, jsonb_build_object('version', number,
        'content', encode(content_digest, 'hex'), 'record', encode(record_digest, 'hex'))) FROM bot_versions WHERE number = ${version};
    UPDATE bot_live SET version = ${version};`);
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8080", secure: true, httpOnly: true, sameSite: "Strict" }]);
  const look = async (name: string) => {
    expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    // Toute la page : elle défile dans son cadre.
    const { width, height } = page.viewportSize() ?? { width: 1440, height: 900 };
    await page.setViewportSize({ width, height: 2600 });
    await page.screenshot({ path: info.outputPath(`chiffres-${name}.png`) });
    await page.setViewportSize({ width, height });
  };
  const speak = (value: string) => context.addCookies([{ name: "__Host-waqf-lang", value, url: "https://localhost:8080", secure: true }]);
  return { problems, agent, plan, live, look, speak };
}

// Ouvert depuis l'éditeur par un observateur, clair et sombre, au téléphone, au clavier.
test("ac_p5_t8_figures_screen_e2e", async ({ page, context }, info) => {
  // Une trentaine d'écrans : 19 à 27 s sur une machine ordinaire de la CI, trop près des 30 s d'un test simple.
  test.slow();
  const { problems, agent, plan, live, look, speak } = await begin(page, context, info, { version: 21, role: "viewer" });
  try {
    await page.goto("/bot/figures");
    await expect(page.getByText("Aucune visite n’est comptée")).toBeVisible();
    await look("vide");
    // Treize semaines, avec une tendance ; la troisième est presque vide.
    sql(`INSERT INTO bot_stats_daily SELECT date_trunc('week', now() AT TIME ZONE 'UTC')::date - 2 - 7 * w, 21, 'fr', 'site', block, event,
        CASE WHEN w = 10 THEN 2 ELSE count + (12 - w) * grow + (w * 7) % 5 END
      FROM generate_series(0, 12) AS w, (VALUES (2, 'shown', 110, 5), (2, 'next', 90, 4), (2, 'team', 6, 0), (3, 'shown', 40, 2), (3, 'next', 28, 2), (3, 'team', 5, 0),
        (4, 'shown', 30, 1), (4, 'next', 20, 1), (5, 'shown', 14, 0), (5, 'next', 5, 0), (6, 'shown', 18, 1), (6, 'solved', 7, 1), (6, 'team', 7, 0), (7, 'shown', 12, 0),
        (7, 'solved', 8, 0), (8, 'shown', 16, 1), (8, 'solved', 9, 1), (9, 'shown', 40, 1), (9, 'team', 30, 0)) AS v (block, event, count, grow);
      UPDATE bot_stats_daily SET count = 5000 WHERE version = 21 AND block = 5 AND event = 'shown' AND day > now() - interval '10 days';`);
    for (const lang of ["fr", "ar"]) {
      await speak(lang);
      for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 800, "light"], [320, 640, "light"]] as const) {
        await page.setViewportSize({ width, height });
        await page.emulateMedia({ colorScheme });
        await page.goto("/bot");
        await page.locator('a[href="/bot/figures"]').click();
        await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
        await expect(page.locator(".chemin .etape")).toHaveCount(8);
        // Un nombre douteux et des suites comptées tiennent dans la carte.
        const full = await page.locator(".chemin .etape").evaluateAll((all) => all.filter((e) => e.scrollHeight > e.clientHeight).length);
        expect(full).toBe(0);
        await expect(page.locator("details tbody tr")).toHaveCount(13 + 8);
        await look(`${lang}-${width}-${colorScheme}`);
      }
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    // Le relevé d'une semaine sous la souris, et les tableaux dépliés au clavier.
    await page.locator(".trace li").nth(5).hover();
    await expect(page.locator(".releve:visible b")).toHaveCount(4);
    await page.locator("details.repli > summary").focus();
    await page.keyboard.press("Enter");
    await look("nombres");
    await page.locator('a[href="/bot/figures?weeks=4"]').focus();
    await page.keyboard.press("Enter");
    await expect(page.locator('.segments [aria-current="true"]')).toHaveAttribute("href", "/bot/figures?weeks=4");
    // Du schéma au bloc, panneau ouvert.
    await page.locator('.chemin a[href$="#ouvrir-2"]').focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#fiche-2")).toBeFocused();
    // Les mêmes nombres sur le dessin, et dans le panneau du bloc choisi.
    await page.locator('.bascule a[href$="version=live&layer=figures"]').click();
    await expect(page.locator(".bloc-couche")).toHaveCount(8);
    for (const lang of ["fr", "ar"]) {
      await speak(lang);
      for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 800, "light"], [320, 640, "light"]] as const) {
        await page.setViewportSize({ width, height });
        await page.emulateMedia({ colorScheme });
        await page.goto("about:blank");
        await page.goto("/bot?version=live&layer=figures#ouvrir-2");
        await expect(page.locator("#fiche-2 .reglage-chiffres dd")).toHaveCount(4);
        await expect(page.locator("#fiche-2 .reglage-chiffres")).toBeVisible();
        // Chaque ligne tient sur son bloc.
        const cut = await page.locator(".bloc-couche > span").evaluateAll((all) => all.filter((e) => e.scrollWidth > e.clientWidth).map((e) => e.textContent));
        expect(cut).toEqual([]);
        await look(`dessin-${lang}-${width}-${colorScheme}`);
      }
    }
    // En préparation aussi, depuis la liste des parcours, pour qui suit le bot.
    sql(`UPDATE agents SET role = 'agent' WHERE id = '${agent}';
      INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 20, 5, '${JSON.stringify({ ...JSON.parse(plan), responses: [] })}', '${agent}', now());`);
    await page.goto("/bot/flows");
    await look("liste-ar");
    await speak("fr");
    await page.goto("/bot/flows");
    await expect(page.getByText(/^Sur 4 semaines : \d+ visites$/)).toBeVisible();
    await look("liste-fr");
    await page.locator('a[href="/bot?flow=1&layer=figures"]').focus();
    await page.keyboard.press("Enter");
    await expect(page.locator(".bloc-couche[data-reste]")).not.toHaveCount(0);
    // Qui suit le bot exporte les tableaux, au clavier.
    for (const lang of ["ar", "fr"]) {
      await speak(lang);
      await page.goto("/bot/figures");
      await page.locator("details.repli > summary").click();
      await look(`export-${lang}`);
    }
    // Les écrans à regarder se retrouvent dans « À faire ».
    for (const lang of ["ar", "fr"]) {
      await speak(lang);
      await page.goto("/bot/todo");
      await expect(page.locator('.signalements a[href^="/bot?flow=1#ouvrir-"]')).not.toHaveCount(0);
      await look(`a-faire-${lang}`);
    }
    // La revue du bot, dite faite au clavier par qui le modifie : la page le dit.
    sql(`UPDATE agents SET role = 'admin' WHERE id = '${agent}';`);
    await page.goto("/bot/todo");
    await page.getByRole("button", { name: "Revue faite" }).focus();
    await page.keyboard.press("Enter");
    await expect(page.getByRole("status")).toBeFocused();
    await expect(page.getByText(/^La prochaine revue est à faire à partir du /)).toBeVisible();
    await look("revue-fr");
    await page.goto("/admin/settings#revue");
    await look("reglage-revue-fr");
    await page.goto("/bot/figures");
    await page.locator("details.repli > summary").click();
    for (const table of ["weeks", "screens"]) {
      await page.locator(`a[href="/bot/figures/csv?table=${table}&weeks=13"]`).focus();
      const [download] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("Enter")]);
      expect(download.suggestedFilename()).toMatch(new RegExp(`^waqf-bot-${table}-13-\\d{4}-\\d{2}-\\d{2}\\.csv$`));
    }
  } finally {
    sql(`DELETE FROM bot_stats_daily WHERE version = 21; DELETE FROM bot_draft; UPDATE bot_live SET version = ${live};`);
  }
  expect(problems).toEqual([]);
});

// Ce que le bot ne couvre pas, ouvert depuis « À faire », avec les messages reçus ; un message arabe reste lisible en français.
test("ac_p6_t8_uncovered_topics_e2e", async ({ page, context }, info) => {
  const { problems, live, look, speak } = await begin(page, context, info, { version: 22, role: "agent" });
  try {
    sql(`WITH v AS (SELECT * FROM (VALUES (1, '1.2.0.d', 'Je cherche comment déclarer une nouvelle mosquée dans ma ville, je ne vois rien pour cela.'), (2, '1.2.0.d', 'كيف أضيف مسجد الحي؟ الرقم 12 لا يظهر.'),
          (3, '1.9.0.b', 'Je voudrais proposer mon aide comme traducteur.'), (4, '1.9.0.b', 'Peut-on imprimer les horaires ?'), (5, '1.9.0.b', 'Bonjour'), (6, '1.9.0.b', 'Bonsoir'),
          (7, '1.8.0.w', 'L’heure est toujours fausse après avoir suivi vos étapes.'), (8, '1.3.0.w', 'Je préfère vous écrire.')) AS v (n, origin, said)),
        p AS (INSERT INTO contacts (display_name) SELECT 'Sujet oublié ' || n FROM v RETURNING id, display_name),
        c AS (INSERT INTO conversations (contact_id, channel, status, status_since, created_at, bot_version, bot_from)
          SELECT p.id, 'widget', 'open', now(), now() - v.n * interval '1 day', 22, v.origin FROM v JOIN p ON p.display_name = 'Sujet oublié ' || v.n RETURNING id, contact_id)
      INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
        SELECT c.id, 'inbound', c.contact_id, v.said FROM c JOIN p ON p.id = c.contact_id JOIN v ON p.display_name = 'Sujet oublié ' || v.n;`);
    for (const lang of ["ar", "fr"]) {
      await speak(lang);
      for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 800, "light"], [320, 640, "light"]] as const) {
        await page.setViewportSize({ width, height });
        await page.emulateMedia({ colorScheme });
        await page.goto("/bot/uncovered");
        await expect(page.locator(".a-regarder > li")).toHaveCount(3);
        await look(`oublis-${lang}-${width}-${colorScheme}`);
      }
    }
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto("/bot/todo");
    await page.locator('a[href="/bot/uncovered"]').focus();
    await page.keyboard.press("Enter");
    await expect(page.getByText("4 demandes.")).toBeVisible();
    await page.locator('.a-regarder h2 a[href$="#ouvrir-2"]').focus();
    await page.keyboard.press("Enter");
    await expect(page.locator("#fiche-2")).toBeFocused();
  } finally {
    sql(`CREATE TEMP TABLE gone AS SELECT id FROM contacts WHERE display_name LIKE 'Sujet oublié %';
      DELETE FROM messages WHERE author_contact_id IN (SELECT id FROM gone); DELETE FROM conversations WHERE contact_id IN (SELECT id FROM gone); DELETE FROM contacts WHERE id IN (SELECT id FROM gone);
      DELETE FROM bot_draft; UPDATE bot_live SET version = ${live};`);
  }
  expect(problems).toEqual([]);
});
