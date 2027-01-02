// P5-T5b : l'aperçu du bot à côté du dessin (`/bot`), dans un vrai navigateur sous la CSP : cadre d'une autre origine où styles,
// polices et script passent leur contrôle d'empreinte, parcours suivi jusqu'au bout, langue au choix, rien d'autre d'accessible.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000e7";
const token = randomBytes(32);

test.beforeAll(() => {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input: `
    INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'apercu@example.org', 'Aperçu', 'agent');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');` });
});

test.beforeEach(async ({ context }) => {
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
});

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`apercu-${name}.png`) });
}

async function follow(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [320, 640, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await page.goto("/bot?version=example");
    if (width < 960) await page.locator("button[data-vue=visiteur]").click();
    const frame = page.frameLocator('iframe[name="apercu"]');
    const shown = frame.locator(".ecran:visible");
    await expect(frame.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
    await expect(shown).toHaveCount(1);
    await expect(shown).toHaveAttribute("id", "langue");
    await look(page, info, `langue-${lang}-${width}-${colorScheme}`);
    await shown.locator(`a[lang=${lang}]`).click();
    await expect(shown).toHaveAttribute("id", "e0");
    await look(page, info, `${lang}-${width}-${colorScheme}`);
    // Jusqu'au bout : le premier choix à chaque écran, puis la phrase qui remplace le formulaire.
    await shown.locator(".choix a").last().click();
    await expect(shown).toHaveCount(1);
    await expect(shown).not.toHaveAttribute("id", "e0");
  }
  await expect(page).toHaveURL(/\/bot\?version=example$/);
  expect(problems).toEqual([]);
}

test("ac_p5_t5_preview_fr_e2e", ({ page, context }, info) => follow(page, context, info, "fr"));
test("ac_p5_t5_preview_ar_e2e", ({ page, context }, info) => follow(page, context, info, "ar"));

test("ac_p5_t5_preview_stays_in_its_frame_e2e", async ({ page }) => {
  await page.goto("/bot?version=example");
  const inner = () => page.frames().find((frame) => frame.name() === "apercu")!;
  await expect.poll(() => inner().evaluate(() => document.readyState)).toBe("complete");
  // Styles et polices appliqués malgré l'origine isolée.
  expect(await inner().evaluate(async () => [origin, (await document.fonts.ready).size > 0, document.styleSheets.length > 1])).toEqual(["null", true, true]);
  expect(await inner().evaluate(() => [...document.fonts].some((font) => font.status === "loaded"))).toBe(true);
  const refused = await inner().evaluate(async () => {
    const out: boolean[] = [];
    const attempt = async (act: () => unknown) => out.push(await Promise.resolve().then(act).then(() => false, () => true));
    await attempt(() => parent.document.title);
    await attempt(() => document.cookie);
    await attempt(() => sessionStorage.length);
    await attempt(() => fetch("/bot"));
    return out;
  });
  expect(refused).toEqual([true, true, true, true]);
  // Changer de langue ne recharge que le cadre ; « Retour au début » reste dans le cadre.
  const frame = page.frameLocator('iframe[name="apercu"]');
  await frame.locator("#langue a[lang=en]").click();
  await expect(frame.locator("html")).toHaveAttribute("lang", "en");
  await expect(frame.locator("#e0")).toBeVisible();
  // Le cadre ne fait que choisir une langue : tout autre message est ignoré, comme celui d'une autre fenêtre.
  await inner().evaluate(() => { for (const said of ["de", "/bot/import", { lang: "ar" }]) parent.postMessage(said, "*"); });
  await page.evaluate(() => window.postMessage("ar", "*"));
  await expect(frame.locator("html")).toHaveAttribute("lang", "en");
  // Les blocs éclairés ne viennent que du cadre : la même phrase dite par la page n'éteint rien.
  const lit = page.locator(".bloc[data-vu]");
  await expect(lit).not.toHaveCount(0);
  const count = await lit.count();
  await page.evaluate(() => new Promise((done) => {
    addEventListener("message", () => setTimeout(done), { once: true });
    window.postMessage({ blocs: "", langue: "fr" }, "*");
  }));
  await expect(lit).toHaveCount(count);
  await page.locator('.visiteur a[lang="ar"]').click();
  await expect(frame.locator("html")).toHaveAttribute("lang", "ar");
  await expect(page.locator("html")).toHaveAttribute("lang", "fr");
  await page.locator('.visiteur a[lang="fr"]').click();
  await frame.locator("#e0 .choix a").first().click();
  await expect(frame.locator("#e0")).toBeHidden();
  await frame.getByRole("link", { name: "Écran précédent" }).click();
  await expect(frame.locator("#e0")).toBeVisible();
  await frame.locator("#e0 .choix a").first().click();
  await expect(frame.locator("#e0")).toBeHidden();
  await frame.getByRole("link", { name: "Retour au début" }).click();
  await expect(frame.locator("#e0")).toBeVisible();
  await expect(page).toHaveURL(/\/bot\?version=example$/);
});

test("ac_p5_t5_preview_shares_its_place_e2e", async ({ page }) => {
  const [preview, panel, plan] = [page.locator(".visiteur"), page.locator("#reglage"), page.locator("#plan")];
  const view = (name: string) => page.locator(`button[data-vue=${name}]`);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/bot?version=example");
  await expect(preview).toBeVisible();
  await expect(view("visiteur")).toBeHidden();
  // Le bloc choisi passe devant ; « Fermer » rend l'aperçu là où il en était.
  const frame = page.frameLocator('iframe[name="apercu"]');
  await frame.locator("#langue a[lang=fr]").click();
  await frame.locator("#e0 .choix a").first().click();
  await expect(frame.locator("#e0")).toBeHidden();
  await page.locator(".bloc").first().click();
  await expect(panel).toBeVisible();
  await expect(preview).toBeHidden();
  await page.locator("#reglage-ferme").click();
  await expect(preview).toBeVisible();
  await expect(frame.locator("#e0")).toBeHidden();
  // Un téléphone : une zone à la fois, l'aperçu en troisième vue, jamais ouverte d'office.
  await page.setViewportSize({ width: 390, height: 760 });
  await page.reload();
  await expect(plan).toBeVisible();
  await expect(preview).toBeHidden();
  await view("visiteur").click();
  await expect(preview).toBeVisible();
  await expect(plan).toBeHidden();
  await expect(view("visiteur")).toHaveAttribute("aria-pressed", "true");
  // Chercher rend la liste, sans quoi rien ne se verrait.
  await page.locator("#bot-cherche").fill("a");
  await expect(plan).toBeVisible();
  await expect(preview).toBeHidden();
  await expect(view("plan")).toHaveAttribute("aria-pressed", "true");
  await view("visiteur").click();
  await page.reload();
  await expect(plan).toBeVisible();
  await view("visiteur").click();
  await view("dessin").click();
  await expect(page.locator("#toile")).toBeVisible();
  await expect(preview).toBeHidden();
});

test("ac_p5_t7_preview_follows_the_chosen_block_e2e", async ({ page }) => {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/bot?version=example");
  const [preview, panel, frame] = [page.locator(".visiteur"), page.locator("#reglage"), page.frameLocator('iframe[name="apercu"]')];
  const shown = frame.locator(".ecran:visible");
  await expect(shown).toHaveAttribute("id", "langue");
  // Le bloc choisi, puis « Aperçu » : l'écran où le visiteur le lit, marqué dans le dessin ; le clavier reste dans l'éditeur.
  const lit = page.locator("#apercu-montre");
  await expect(lit).toHaveAttribute("aria-pressed", "true");
  await page.locator("#bloc-3").click();
  // P1-T29 : derrière le panneau du bloc, l'aperçu ne se voit pas ; son bouton n'est donc pas allumé.
  await expect(lit).toHaveAttribute("aria-pressed", "false");
  await page.locator("#cote-apercu").click();
  await expect(lit).toHaveAttribute("aria-pressed", "true");
  await expect(panel).toBeHidden();
  await expect(preview).toBeVisible();
  await expect(shown).toHaveAttribute("data-blocs", /(^| )3 /);
  await expect(page.locator("#bloc-3")).toHaveAttribute("data-vu", "");
  await expect(page.locator("#cote-bloc")).toBeFocused();
  await expect(page.locator('.visiteur a[lang="fr"]')).toHaveAttribute("aria-current", "true");
  // Le visiteur avance : le dessin le suit.
  await shown.locator(".choix a").first().click();
  await expect(page.locator("#bloc-3")).not.toHaveAttribute("data-vu", "");
  await expect(page.locator(".bloc[data-vu]")).not.toHaveCount(0);
  // « Bloc » rend le panneau, du même bloc.
  await page.locator("#cote-bloc").click();
  await expect(page.locator("#fiche-3")).toBeVisible();
  // Masqué, il laisse la place, et le reste à la page suivante.
  await page.locator("#reglage-ferme").click();
  const width = async () => (await page.locator("#toile").boundingBox())!.width;
  const narrow = await width();
  await page.locator("#apercu-ferme").click();
  await expect(preview).toBeHidden();
  await expect(page.locator("#apercu-montre")).toBeFocused();
  expect(await width()).toBeGreaterThan(narrow + 300);
  await page.reload();
  await expect(preview).toBeHidden();
  await page.locator("#apercu-montre").click();
  await expect(preview).toBeVisible();
  await expect(page.locator("#apercu-montre")).toHaveAttribute("aria-pressed", "true");
  expect(problems).toEqual([]);
});

// P5-T5e : le bot posé sur un site inventé, ouvert et suivi comme un visiteur, en ordinateur, en téléphone et sur un vrai petit écran.
const site = {
  fr: { dir: "ltr", open: "Aide", close: "Fermer", phone: "Téléphone", back: "Retour au bot", end: "L’aperçu n’envoie rien" },
  ar: { dir: "rtl", open: "المساعدة", close: "إغلاق", phone: "هاتف", back: "العودة إلى الروبوت", end: "المعاينة لا ترسل شيئًا" },
} as const;

async function visitSite(page: Page, context: BrowserContext, info: TestInfo, lang: keyof typeof site) {
  const w = site[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  page.on("request", (request) => request.method() !== "GET" && problems.push(request.url()));
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [320, 640, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await page.goto("/bot?version=example");
    if (width < 960) await page.locator("button[data-vue=visiteur]").click();
    await look(page, info, `site-${lang}-${width}-${colorScheme}-entree`);
    await page.locator('a[href="/bot/site?version=example"]').click();
    await expect(page.locator("#site")).toHaveAttribute("dir", w.dir);
    await look(page, info, `site-${lang}-${width}-${colorScheme}`);
    // Au clavier : ouvrir, choisir sa langue, aller jusqu'à l'équipe, fermer.
    const button = page.getByRole("button", { name: w.open, exact: true });
    await button.press("Enter");
    const dialog = page.getByRole("dialog", { name: w.open });
    const frame = page.frameLocator("#aide-bot");
    const shown = frame.locator(".ecran:visible");
    await expect(shown).toHaveAttribute("id", "langue");
    await look(page, info, `site-${lang}-${width}-${colorScheme}-langue`);
    await shown.locator(`a[lang=${lang}]`).press("Enter");
    await expect(shown).toHaveAttribute("id", "e0");
    await look(page, info, `site-${lang}-${width}-${colorScheme}-bot`);
    await shown.locator('a[href="#ecrire"]').last().click();
    await expect(frame.getByText(w.end)).toBeVisible();
    if (width > 768) {
      // La taille change sans rien perdre de la conversation.
      await page.getByRole("button", { name: w.phone, exact: true }).click();
      await expect(frame.getByText(w.end)).toBeVisible();
      const [phone, window] = [await page.locator("#site").boundingBox(), await dialog.boundingBox()];
      expect(phone!.width).toBe(390);
      expect(window!.width).toBeGreaterThan(385);
      await look(page, info, `site-${lang}-${width}-${colorScheme}-telephone`);
    }
    await page.getByRole("button", { name: w.close, exact: true }).click();
    await expect(dialog).toBeHidden();
    await expect(button).toBeFocused();
    // Rouverte, elle en est au même point ; Échap la ferme.
    await button.click();
    await expect(frame.getByText(w.end)).toBeVisible();
    await page.getByRole("button", { name: w.close, exact: true }).focus();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
    // Aussi quand le clavier est dans le bot.
    await button.press("Enter");
    await shown.locator(".choix a").first().focus();
    await page.keyboard.press("Escape");
    await expect(dialog).toBeHidden();
  }
  await page.getByRole("link", { name: w.back }).click();
  await expect(page).toHaveURL(/\/bot\?version=example$/);
  expect(problems).toEqual([]);
}

test("ac_p5_t5_site_fr_e2e", ({ page, context }, info) => visitSite(page, context, info, "fr"));
test("ac_p5_t5_site_ar_e2e", ({ page, context }, info) => visitSite(page, context, info, "ar"));

test("ac_p5_t5_site_language_from_the_bot_e2e", async ({ page }) => {
  await page.goto("/bot/site?version=example");
  await page.getByRole("button", { name: "Aide", exact: true }).click();
  const frame = page.frameLocator("#aide-bot");
  await frame.locator("#langue a[lang=ar]").click();
  await expect(frame.locator("html")).toHaveAttribute("lang", "ar");
  await expect(frame.locator("#e0")).toBeVisible();
  // Le site garde sa langue, et n'obéit qu'à une langue offerte, dite par ce cadre.
  await expect(page.locator("#site")).toHaveAttribute("lang", "fr");
  const inner = page.frames().find((one) => one.url().includes("/bot/preview"))!;
  const loaded: string[] = [];
  page.on("request", (request) => loaded.push(new URL(request.url()).searchParams.get("lang") ?? ""));
  await page.evaluate(() => window.postMessage("en", "*"));
  await inner.evaluate(() => { for (const said of ["de", "/bot/import", { lang: "en" }, "fr"]) parent.postMessage(said, "*"); });
  // Le dernier message est bon : seul lui a rechargé le cadre.
  await expect(frame.locator("html")).toHaveAttribute("lang", "fr");
  expect(loaded.filter(Boolean)).toEqual(["fr"]);
});
