// P5-T8a : ce que la page du bot dit de ses écrans quand le visiteur la quitte (BOT §11), dans un vrai navigateur. Le bot d'exemple ne
// compte rien : la page reçoit ici la version qu'une page en service porterait, et l'envoi est lu au départ.
import { type Page, expect, test } from "@playwright/test";

const VERSION = "0123456789abcdef";

async function open(page: Page, lang = "fr", counted = true) {
  const sent: string[] = [];
  const bodies: Record<string, unknown>[] = [];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  page.on("request", (request) => {
    if (!request.url().endsWith("/w/v1/bot/events")) return;
    const body = JSON.parse(request.postData() ?? "");
    bodies.push(body);
    sent.push(...body.events);
  });
  await page.route("**/w/v1/bot?*", async (route) => {
    const response = await route.fetch();
    const html = await response.text();
    await route.fulfill({ response, body: counted ? html.replace("<main ", `<main data-version="${VERSION}" data-canal="site" `) : html });
  });
  await page.goto(`/w/v1/bot?lang=${lang}`);
  const shown = page.locator(".ecran:visible");
  const block = () => shown.getAttribute("data-bloc");
  const tap = (code: string) => shown.locator(`[data-tap="${code}"]`).click();
  // Le visiteur passe à un autre onglet.
  const hide = () => page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
    Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
  });
  return { sent, bodies, problems, shown, block, tap, hide };
}

test("ac_p5_t8_page_tells_screens_and_exits", async ({ page }) => {
  const { sent, bodies, problems, shown, block, tap, hide } = await open(page);
  await hide();
  expect(sent, "choix de la langue : aucun écran du bot n'est encore vu").toEqual([]);
  await shown.getByRole("link", { name: "Français" }).click();
  const home = await block();
  // Jusqu'à une réponse, par les premiers boutons.
  while (!(await shown.locator('[data-tap="s"]').count())) await tap("0");
  const answer = await block();
  await tap("s");
  await hide();
  await expect.poll(() => sent).toContain(`${answer}.solved`);
  expect(sent).toContain(`${home}.shown`);
  expect(sent).toContain(`${home}.next`);
  expect(sent).toContain(`${answer}.shown`);
  expect(new Set(sent).size, "chacun une fois").toBe(sent.length);
  // Rien de neuf : rien ne repart.
  const before = bodies.length;
  await hide();
  await page.waitForTimeout(200);
  expect(bodies.length).toBe(before);
  expect(bodies[0]).toEqual({ version: VERSION, lang: "fr", channel: "site", events: expect.any(Array) });
  expect(problems).toEqual([]);
});

test("ac_p5_t8_last_exit_counts_once", async ({ page }) => {
  const { sent, shown, block, tap, hide } = await open(page, "ar");
  await shown.getByRole("link", { name: "العربية" }).click();
  const home = await block();
  // Vers le formulaire, puis retour : la sortie d'avant ne compte pas, la dernière seule.
  await tap("w");
  await expect(page.locator("#ecrire")).toBeVisible();
  await page.goBack();
  expect(await block()).toBe(home);
  await tap("0");
  await expect(shown).not.toHaveAttribute("data-bloc", home ?? "");
  const last = await block();
  await page.goto("about:blank");
  await expect.poll(() => sent.slice().sort()).toEqual([`${home}.next`, `${home}.shown`, `${last}.shown`].sort());
});

test("ac_p5_t8_example_page_sends_nothing", async ({ page }) => {
  const { sent, shown, tap, hide } = await open(page, "fr", false);
  await shown.getByRole("link", { name: "Français" }).click();
  await tap("w");
  await hide();
  await page.waitForTimeout(200);
  expect(sent).toEqual([]);
});
