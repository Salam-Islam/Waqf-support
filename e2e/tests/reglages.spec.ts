// P1-T27e : les petites aides des pages de réglages, dans un navigateur en allemand, pour voir ce qui vient de l'outil et non de lui.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, expect, test } from "@playwright/test";

function sql(input: string): string {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

const OWNER = "0190a8f0-0000-7000-8000-000000000271";

test.use({ locale: "de-DE" });

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${OWNER}', 'reglages@example.org', 'Salma Réglages', 'owner') ON CONFLICT (id) DO UPDATE SET disabled_at = NULL;`);
});

test.afterAll(() => {
  sql(`DELETE FROM sessions WHERE agent_id = '${OWNER}'; UPDATE agents SET disabled_at = now() WHERE id = '${OWNER}';`);
});

/** Une session de propriétaire dans cette langue ; `problems` reçoit les erreurs de la console. */
async function begin(page: Page, context: BrowserContext, language: string) {
  const problems: string[] = [];
  page.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) problems.push(msg.text()); });
  page.on("pageerror", (error) => problems.push(String(error)));
  const token = randomBytes(32);
  sql(`INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${OWNER}', now() + interval '1 day');`);
  const cookie = { url: "https://localhost:8080", secure: true };
  await context.addCookies([
    { ...cookie, name: "__Host-sid", value: token.toString("base64url"), httpOnly: true, sameSite: "Strict" },
    { ...cookie, name: "__Host-waqf-lang", value: language },
  ]);
  return problems;
}

async function sound(page: Page) {
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  const { violations } = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
}

for (const [language, week, two] of [["fr", "Soit 7 jours.", "Soit 2 jours."], ["ar", "أي 7 أيام.", "أي يومان."]] as const) {
  test(`ac_p1_t27_hours_said_in_days_e2e (${language})`, async ({ page, context }, info) => {
    const problems = await begin(page, context, language);
    await page.goto("/admin/settings");
    const field = page.locator("#auto_resolve_hours");
    const said = page.locator('[data-pour="auto_resolve_hours"]');
    const before = await field.inputValue();
    await field.fill("168");
    await expect(said).toHaveText(week);
    // Le texte est dans la description du champ, pour qui ne voit pas l'écran.
    await expect(field).toHaveAccessibleDescription(new RegExp(`^${week.replaceAll(" ", "\\s")}`));
    await field.fill("48");
    await expect(said).toHaveText(two);
    for (const odd of ["36", "0", ""]) {
      await field.fill(odd);
      await expect(said, `« ${odd} »`).toHaveText("");
    }
    // Des secondes ne se disent jamais en jours.
    await expect(page.locator('[data-pour="reply_cancel_secs"]')).toHaveCount(0);
    await page.locator("#sla_low_resolution_hours").fill("168");
    await expect(page.locator('[data-pour="sla_low_resolution_hours"]')).toHaveText(week);
    await page.locator("#bot_lockout_hours").fill("48");
    await expect(page.locator('[data-pour="bot_lockout_hours"]')).toHaveText(two);
    // Après l'enregistrement, la page est remplacée : le texte est toujours là.
    await page.reload();
    await field.fill("168");
    await field.press("Enter");
    await expect(page.locator("main [role=status].fait")).toBeVisible();
    await expect(said).toHaveText(week);
    await sound(page);
    await page.screenshot({ path: info.outputPath(`delais-${language}.png`), fullPage: true });
    await field.fill(before);
    await field.press("Enter");
    await expect(field).toHaveValue(before);
    expect(problems).toEqual([]);
  });
}

test("ac_p1_t27_direct_link_opens_the_fold_e2e", async ({ page, context }) => {
  const problems = await begin(page, context, "fr");
  await page.goto("/admin/settings#sla_soon_hours");
  const field = page.locator("#sla_soon_hours");
  await expect(field).toBeInViewport();
  // Chromium ouvre seul le repli d'un lien direct : refermé, c'est le script qui le rouvre, comme sur un navigateur qui ne le fait pas.
  await page.locator("details.plus:has(#sla_soon_hours) > summary").click();
  await expect(field).toBeHidden();
  await page.evaluate(() => { scrollTo(0, 0); dispatchEvent(new HashChangeEvent("hashchange")); });
  await expect(field).toBeInViewport();
  // Une adresse sans cible ne fait rien.
  await page.locator("details.plus:has(#sla_soon_hours) > summary").click();
  await page.goto("/admin/settings#inconnu");
  await expect(field).toBeHidden();
  expect(problems).toEqual([]);
});

test("ac_p1_t27_password_name_proposed_from_address_e2e", async ({ page, context }) => {
  const problems = await begin(page, context, "fr");
  await page.goto("/admin/mailboxes/edit");
  const [address, secret] = [page.locator('input[name="address"]'), page.locator('input[name="secret"]')];
  const say = async (text: string) => { await address.fill(text); await address.press("Tab"); };
  await say("Contact@Exemple.org");
  await expect(secret).toHaveValue("mailbox-contact-exemple.org");
  // Corriger l'adresse corrige le nom ; chaque nom proposé est un nom que la page accepte.
  await say("contact+aide@exemple.org");
  await expect(secret).toHaveValue("mailbox-contact-aide-exemple.org");
  expect(await secret.evaluate((e: HTMLInputElement) => e.validity.valid)).toBe(true);
  // Trop long, ou pas une adresse : rien n'est proposé.
  await say(`${"a".repeat(60)}@exemple.org`);
  await expect(secret).toHaveValue("");
  await say("contact");
  await expect(secret).toHaveValue("");
  // Un nom écrit à la main reste.
  await secret.fill("mailbox-support");
  await say("autre@exemple.org");
  await expect(secret).toHaveValue("mailbox-support");
  expect(problems).toEqual([]);
});

for (const [language, image, file] of [["fr", "Choisir une image", "Choisir le fichier des réglages"], ["ar", "اختيار صورة", "اختيار ملف الإعدادات"]] as const) {
  test(`ac_p1_t27_file_button_in_the_tool_language_e2e (${language})`, async ({ page, context }, info) => {
    const problems = await begin(page, context, language);
    for (const [url, id, name] of [["/admin/organisation", "#logo-fichier", image], ["/admin/settings-file", "#settings-source", file]] as const) {
      await page.goto(url);
      const input = page.locator(id);
      await expect(page.getByText(name, { exact: true })).toBeVisible();
      await expect(input).toHaveAccessibleName(name);
      // Le bouton du navigateur ne se voit plus, mais le champ couvre le nôtre : clic, dépôt d'un fichier et clavier marchent.
      await expect(input).toHaveCSS("opacity", "0");
      const [over, under] = [await input.boundingBox(), await page.locator(".fichier .button").boundingBox()];
      expect(Math.abs(over!.width - under!.width) + Math.abs(over!.height - under!.height)).toBeLessThan(4);
      for (const gesture of [() => page.getByText(name, { exact: true }).click({ force: true }), () => input.press("Enter")]) {
        const opened = page.waitForEvent("filechooser");
        await gesture();
        await opened;
      }
      await sound(page);
      await page.screenshot({ path: info.outputPath(`${id.slice(1)}-${language}.png`) });
    }
    await page.locator("#settings-source").setInputFiles({ name: "réglages.json", mimeType: "application/json", buffer: Buffer.from("{}") });
    await expect(page.locator(".fichier bdi")).toHaveText("réglages.json");
    await expect(page.locator("#revue [role=alert]")).toBeVisible();
    expect(problems.filter((text) => !/ 422 /.test(text))).toEqual([]);
  });
}

test("ac_p1_t27_settings_on_a_phone_e2e", async ({ page, context }, info) => {
  const problems = await begin(page, context, "fr");
  await page.setViewportSize({ width: 390, height: 800 });
  for (const url of ["/admin/settings", "/admin/mailboxes/edit", "/admin/organisation"]) {
    await page.goto(url);
    await page.evaluate(() => document.querySelectorAll("main details").forEach((d) => ((d as HTMLDetailsElement).open = true)));
    const small = await page.locator('.reglages-form :is(input:not([type="hidden"], [type="checkbox"], [type="radio"]), select, button:not(.button-link))')
      .evaluateAll((all) => all.filter((e) => e.getBoundingClientRect().height < 44).map((e) => e.outerHTML));
    expect(small, url).toEqual([]);
    await sound(page);
  }
  // Chiffres : trois semaines entières au moins, et une colonne coupée quand le tableau défile.
  for (const weeks of [4, 13]) {
    await page.goto(`/reports?weeks=${weeks}`);
    const edges = await page.locator("#weeks ~ .tableau thead th").evaluateAll((all) => all.slice(1).map((e) => e.getBoundingClientRect()).map((r) => [r.left, r.right]));
    const limit = (await page.locator("#weeks ~ .tableau").evaluate((e) => e.getBoundingClientRect().right)) + 1;
    expect(edges.filter(([, right]) => right <= limit).length, `${weeks} semaines`).toBeGreaterThanOrEqual(3);
    if (edges.some(([, right]) => right > limit)) expect(edges.some(([left, right]) => left < limit - 8 && right > limit), `${weeks} semaines : colonne coupée`).toBe(true);
    await page.screenshot({ path: info.outputPath(`chiffres-${weeks}.png`) });
  }
  expect(problems).toEqual([]);
});
