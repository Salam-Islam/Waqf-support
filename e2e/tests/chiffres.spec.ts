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
  // Le changement d'écran suit le clic : attendu ici, pour lire ensuite le bon.
  const tap = async (code: string) => {
    const from = await shown.getAttribute("id");
    await shown.locator(`[data-tap="${code}"]`).click();
    await expect(shown).not.toHaveAttribute("id", from ?? "");
  };
  // Le visiteur passe à un autre onglet.
  const hide = () => page.evaluate(() => {
    Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true });
    document.dispatchEvent(new Event("visibilitychange"));
    Object.defineProperty(document, "visibilityState", { value: "visible", configurable: true });
  });
  // Une demande de plus, vue à son tour : tout ce que la page avait envoyé avant elle l'a été aussi.
  const settled = () => page.evaluate(() => fetch("/healthz").then((answer) => answer.text()));
  return { sent, bodies, problems, shown, block, tap, hide, settled };
}

test("ac_p5_t8_page_tells_screens_and_exits", async ({ page }) => {
  const { sent, bodies, problems, shown, block, tap, hide, settled } = await open(page);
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
  await settled();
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
  await hide();
  await expect.poll(() => sent.slice().sort()).toEqual([`${home}.next`, `${home}.shown`, `${last}.shown`].sort());
});

test("ac_p5_t8_solved_again_after_the_form", async ({ page }) => {
  const { sent, shown, block, tap, hide } = await open(page);
  await shown.getByRole("link", { name: "Français" }).click();
  while (!(await shown.locator('[data-tap="s"]').count())) await tap("0");
  const answer = await block();
  await tap("s");
  await tap("w");
  await expect(page.locator("#ecrire")).toBeVisible();
  await page.goBack();
  await expect(shown).toHaveAttribute("data-regle", answer ?? "");
  await hide();
  await expect.poll(() => sent).toContain(`${answer}.solved`);
  expect(sent).not.toContain(`${answer}.team`);
});

// Lue, puis « Écran précédent » : cette réponse n'a rien réglé.
test("ac_p5_t8_going_back_is_not_an_exit", async ({ page }) => {
  const { sent, shown, block, tap, hide } = await open(page);
  await shown.getByRole("link", { name: "Français" }).click();
  while (!(await shown.locator('[data-tap="s"]').count())) await tap("0");
  const answer = await block();
  await shown.getByRole("link", { name: "Écran précédent" }).click();
  const before = await block();
  await hide();
  await expect.poll(() => sent).toContain(`${answer}.shown`);
  expect(sent.filter((event) => event.startsWith(`${answer}.`))).toEqual([`${answer}.shown`]);
  expect(before).not.toBe(answer);
});

// Le site ferme le panneau en retirant le cadre.
test("ac_p5_t8_removed_frame_still_tells", async ({ page }) => {
  const { sent, bodies } = await open(page);
  await page.goto("/demo?lang=fr");
  bodies.length = sent.length = 0;
  await page.evaluate(() => document.body.append(Object.assign(document.createElement("iframe"), { id: "essai", src: "/w/v1/bot?lang=fr#e0", width: 400, height: 600 })));
  await expect(page.frameLocator("#essai").locator("#e0")).toBeVisible();
  await page.evaluate(() => document.getElementById("essai")?.remove());
  await expect.poll(() => sent.length).toBe(1);
  expect(sent[0]).toMatch(/^\d+\.shown$/);
});

test("ac_p5_t8_example_page_sends_nothing", async ({ page }) => {
  const { sent, shown, tap, hide, settled } = await open(page, "fr", false);
  await shown.getByRole("link", { name: "Français" }).click();
  await tap("w");
  await hide();
  await settled();
  expect(sent).toEqual([]);
});
