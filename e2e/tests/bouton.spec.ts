// P3-T2b : le bouton posé par une balise <script> sur un vrai site d'une autre origine, dont la CSP est stricte. Aucune vraie
// demande ici : la limite par IP est prise par formulaire.spec.ts, la réponse du serveur est donc jouée.
import { createServer } from "node:http";
import AxeBuilder from "@axe-core/playwright";
import { type Page, type TestInfo, expect, test } from "@playwright/test";

const tool = "http://localhost:8081";
const script = `${tool}/w/v1/button.js`;
const words = {
  fr: { dir: "ltr", title: "Aide", write: "Écrire à l’équipe", form: "Écrire au support", back: "Retour à l’aide", close: "Fermer", apart: "Ouvrir dans un nouvel onglet", message: "Votre message", email: "Votre adresse email", send: "Envoyer" },
  ar: { dir: "rtl", title: "المساعدة", write: "راسلوا الفريق", form: "راسلوا فريق الدعم", back: "العودة إلى المساعدة", close: "إغلاق", apart: "فتح في علامة تبويب جديدة", message: "رسالتكم", email: "عنوان بريدكم الإلكتروني", send: "إرسال" },
  en: { dir: "ltr", title: "Help", write: "Write to the team", form: "Write to support", back: "Back to help", close: "Close", apart: "Open in a new tab", message: "Your message", email: "Your email address", send: "Send" },
} as const;
type Lang = keyof typeof words;

// Le site de l'association : seuls le script et le cadre de l'outil y sont permis, aucun style en ligne.
async function site(page: Page, { lang = "fr", tag = `<script src="${script}" defer></script>`, frames = tool, port = 8097 } = {}) {
  const csp = `default-src 'none'; script-src ${tool}; frame-src ${frames}; require-trusted-types-for 'script'`;
  const body = `<!doctype html><html lang="${lang}"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><title>Site</title>${tag}</head><body><main><h1>Site</h1><p><a href="#x">Lien du site</a></p></main></body></html>`;
  const server = createServer((_, answer) => answer.setHeader("content-type", "text/html").setHeader("content-security-policy", csp).end(body)).listen(port, "127.0.0.1");
  await page.goto(`http://localhost:${port}/`);
  server.close();
}
const opener = (page: Page, lang: Lang = "fr") => page.getByRole("button", { name: words[lang].title, exact: true });
const inside = (page: Page) => page.frameLocator("iframe");
const field = (page: Page, lang: Lang = "fr") => inside(page).getByLabel(words[lang].message, { exact: true });

// De l'accueil (P3-T5) au formulaire.
const write = (page: Page, lang: Lang = "fr") => inside(page).getByRole("link", { name: words[lang].write }).click();
const home = (page: Page, lang: Lang = "fr") => inside(page).getByRole("heading", { name: words[lang].title, exact: true });

async function looks(page: Page, info: TestInfo, lang: Lang) {
  const w = words[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  for (const [width, height] of [[1440, 900], [360, 740], [740, 360]] as const) {
    for (const colorScheme of ["light", "dark"] as const) {
      await page.setViewportSize({ width, height });
      await page.emulateMedia({ colorScheme });
      await site(page, { lang });
      const shot = (name: string) => page.screenshot({ path: info.outputPath(`bouton-${lang}-${width}-${colorScheme}-${name}.png`) });
      const box = await opener(page, lang).boundingBox();
      expect(box?.height).toBeGreaterThanOrEqual(44);
      // En bas, du côté où la lecture finit.
      expect(Math.round(w.dir === "rtl" ? box!.x : width - box!.x - box!.width)).toBe(16);
      await shot("ferme");
      await opener(page, lang).click();
      await expect(home(page, lang)).toBeVisible();
      await expect(inside(page).locator("html")).toHaveAttribute("lang", lang);
      const panel = await page.getByRole("dialog", { name: w.title }).boundingBox();
      if (width < 480 || height < 480) expect(panel).toEqual({ x: 0, y: 0, width, height });
      expect(panel!.y).toBeGreaterThanOrEqual(0);
      // Le bouton, son panneau et la page du cadre ; le site autour n'est pas à nous.
      const axe = await new AxeBuilder({ page }).include("waqf-aide").analyze();
      expect(axe.passes.length).toBeGreaterThan(5);
      expect(axe.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
      await shot("ouvert");
      await write(page, lang);
      await expect(field(page, lang)).toBeVisible();
      const form = await new AxeBuilder({ page }).include("waqf-aide").analyze();
      expect(form.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
      await shot("formulaire");
      await inside(page).getByRole("link", { name: w.back }).click();
      await expect(home(page, lang)).toBeVisible();
    }
  }
  expect(problems).toEqual([]);
}
test("ac_p3_t2_button_looks_fr", async ({ page }, info) => looks(page, info, "fr"));
test("ac_p3_t2_button_looks_ar", async ({ page }, info) => looks(page, info, "ar"));
test("ac_p3_t2_button_looks_en", async ({ page }, info) => looks(page, info, "en"));

test("ac_p3_t2_nothing_loaded_before_the_click", async ({ page }) => {
  const asked: string[] = [];
  page.on("request", (request) => request.url().startsWith(tool) && asked.push(request.url()));
  await site(page);
  await expect(opener(page)).toBeVisible();
  await expect(page.locator("iframe")).toHaveCount(0);
  expect(asked).toEqual([script]);
  await opener(page).click();
  await expect(home(page)).toBeVisible();
  expect(asked).toContain(`${tool}/w/v1/home?lang=fr&page=%2F`);
  expect(await page.evaluate(() => [localStorage.length, sessionStorage.length, document.cookie])).toEqual([0, 0, ""]);
});

// Au clavier seul : ouvrir, écrire, Échap depuis le cadre ou depuis la barre ; le message commencé reste.
test("ac_p3_t2_escape_returns_to_the_button_and_keeps_the_message", async ({ page }) => {
  await site(page);
  const button = opener(page);
  await button.focus();
  await page.keyboard.press("Enter");
  await inside(page).getByRole("link", { name: words.fr.write }).focus();
  await page.keyboard.press("Enter");
  await field(page).fill("Pas encore fini");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await expect(button).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(field(page)).toHaveValue("Pas encore fini");
  await page.getByRole("button", { name: "Fermer" }).focus();
  await page.keyboard.press("Escape");
  await expect(button).toBeFocused();
  await button.click();
  await page.getByRole("button", { name: "Fermer" }).click();
  await expect(page.getByRole("dialog")).toBeHidden();
  await button.click();
  await page.mouse.click(5, 5);
  await expect(page.getByRole("dialog")).toBeHidden();
  await button.click();
  await expect(field(page)).toHaveValue("Pas encore fini");
});

// Dès l'ouverture, le clavier est dans le cadre : la première tabulation atteint son contenu.
test("ac_p3_t2_focus_enters_the_frame", async ({ page }) => {
  await site(page);
  await opener(page).click();
  await expect(home(page)).toBeVisible();
  await expect.poll(() => page.evaluate(() => document.querySelector("waqf-aide")?.shadowRoot?.activeElement?.tagName)).toBe("IFRAME");
  await page.keyboard.press("Tab");
  await expect(inside(page).getByRole("link", { name: "Français" })).toBeFocused();
});

// Envoyée puis fermée : le formulaire est neuf à la prochaine ouverture. « Écrire une autre demande » garde ce qu'on y tape.
test("ac_p3_t2_sent_form_is_fresh_next_time", async ({ page }) => {
  await page.route("**/w/v1/conversations", (route) => route.fulfill({ status: 201, json: { message: "Bien arrivée" } }));
  await site(page);
  const send = async () => {
    await inside(page).getByLabel(words.fr.email).fill("nadia@example.net");
    await field(page).fill("Demande jouée");
    await inside(page).getByRole("button", { name: "Envoyer" }).click();
    await expect(inside(page).getByRole("heading", { name: "Demande envoyée" })).toBeVisible();
  };
  await opener(page).click();
  await write(page);
  await send();
  await page.keyboard.press("Escape");
  await expect(page.locator("iframe")).toHaveCount(0);
  await opener(page).click();
  await write(page);
  await expect(field(page)).toHaveValue("");
  await send();
  await inside(page).getByRole("link", { name: "Écrire une autre demande" }).click();
  await field(page).fill("La suivante");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await opener(page).click();
  await expect(field(page)).toHaveValue("La suivante");
});

// `data-lang` passe avant la langue de la page ; une langue inconnue laisse la place à celle du navigateur (français ici).
test("ac_p3_t2_button_language_follows_the_site", async ({ page }) => {
  await site(page, { lang: "ar", tag: `<script src="${script}" data-lang="en-GB" defer></script>` });
  await expect(opener(page, "en")).toBeVisible();
  await site(page, { lang: "ar-MA" });
  await expect(opener(page, "ar")).toBeVisible();
  await site(page, { lang: "de" });
  await expect(opener(page, "fr")).toBeVisible();
});

// La balise dans l'en-tête sans `defer`, ou posée deux fois : un seul bouton.
test("ac_p3_t2_button_is_added_once", async ({ page }) => {
  await site(page, { tag: `<script src="${script}"></script><script src="${script}" defer></script>` });
  await expect(opener(page)).toHaveCount(1);
});

// Un site qui interdit les cadres : le lien mène à la même page, seule.
test("ac_p3_t2_blocked_frame_offers_the_page", async ({ page, context }) => {
  await site(page, { frames: "'none'" });
  await opener(page).click();
  const other = context.waitForEvent("page");
  await page.getByRole("link", { name: "Ouvrir dans un nouvel onglet" }).click();
  await expect((await other).getByRole("heading", { name: "Aide", exact: true })).toBeVisible();
});

// Un site que l'outil n'admet pas : le cadre reste vide, le lien marche.
test("ac_p3_t2_unknown_site_offers_the_page", async ({ page, context }) => {
  const refused = page.waitForEvent("console", (msg) => msg.text().includes("frame-ancestors"));
  await site(page, { port: 8096 });
  await opener(page).click();
  await refused;
  const other = context.waitForEvent("page");
  await page.getByRole("link", { name: "Ouvrir dans un nouvel onglet" }).click();
  await expect((await other).getByRole("heading", { name: "Aide", exact: true })).toBeVisible();
});

// Une coupure au premier clic : fermer puis rouvrir charge la page de nouveau.
test("ac_p3_t2_failed_frame_is_loaded_again", async ({ page }) => {
  await page.route("**/w/v1/home?*", (route) => route.abort(), { times: 1 });
  await site(page);
  await opener(page).click();
  await page.getByRole("button", { name: "Fermer" }).click();
  await opener(page).click();
  await expect(home(page)).toBeVisible();
});

// Sur l'accueil : Échap tapé dans le cadre ferme, et l'accueil repart à neuf (bulletins à jour). Revenir du formulaire
// prévient d'abord si un message est commencé.
test("ac_p3_t5_home_closes_on_escape_and_starts_fresh", async ({ page }) => {
  await site(page);
  await opener(page).click();
  await inside(page).getByRole("link", { name: words.fr.write }).focus();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await expect(opener(page)).toBeFocused();
  await expect(page.locator("iframe")).toHaveCount(0);
  await opener(page).click();
  await write(page);
  await field(page).fill("À ne pas perdre");
  const back = inside(page).getByRole("link", { name: words.fr.back });
  await back.click();
  await expect(inside(page).getByRole("alert")).toContainText("effacera votre message");
  await expect(field(page)).toHaveValue("À ne pas perdre");
  await back.click();
  await expect(home(page)).toBeVisible();
  await page.getByRole("button", { name: "Fermer" }).click();
  await expect(page.locator("iframe")).toHaveCount(0);
});

// Les styles du site ne cachent pas le bouton et ne le déplacent pas.
test("ac_p3_t2_site_styles_do_not_hide_the_button", async ({ page }) => {
  await site(page);
  const before = await opener(page).boundingBox();
  await page.evaluate(() => {
    const sheet = new CSSStyleSheet();
    sheet.replaceSync("body > * { transform: translateY(9px); opacity: 0; } :empty { display: none; }");
    document.adoptedStyleSheets = [sheet];
  });
  await expect(opener(page)).toBeVisible();
  expect(await opener(page).boundingBox()).toEqual(before);
  expect(await page.locator("waqf-aide").evaluate((host) => getComputedStyle(host).opacity)).toBe("1");
});

// Seul le cadre du panneau ferme : ni une autre fenêtre de la même origine, ni ce cadre passé à une autre origine.
test("ac_p3_t2_only_the_frame_can_close", async ({ page }) => {
  await site(page);
  await opener(page).click();
  await write(page);
  await expect(field(page)).toBeVisible();
  await page.evaluate((address) => {
    addEventListener("message", (event) => (document.title = `${event.data} ${event.origin}`));
    document.body.append(Object.assign(document.createElement("iframe"), { src: address, name: "autre" }));
  }, `${tool}/w/v1/form?lang=en`);
  await expect(page).toHaveTitle(`waqf-prete ${tool}`);
  await page.frame("autre")?.evaluate(() => parent.postMessage("waqf-fermer", "*"));
  await expect(page).toHaveTitle(`waqf-fermer ${tool}`);
  await expect(page.getByRole("dialog")).toBeVisible();
  await page.evaluate(() => {
    document.title = "";
    document.querySelector("waqf-aide")?.shadowRoot?.querySelector("iframe")?.setAttribute("src", "about:blank");
  });
  const own = () => page.frames().find((frame) => frame.parentFrame() && frame.name() !== "autre");
  await expect.poll(() => own()?.url()).toBe("about:blank");
  await own()?.evaluate(() => parent.postMessage("waqf-fermer", "*"));
  await expect(page).toHaveTitle("waqf-fermer http://localhost:8097");
  await expect(page.getByRole("dialog")).toBeVisible();
});

// P5-T4c : de l'accueil au bot, puis au formulaire, sans quitter le cadre ; Échap ferme aussi depuis le parcours.
test("ac_p5_t4_bot_opens_from_the_button", async ({ page }) => {
  await site(page);
  await opener(page).click();
  await inside(page).getByRole("link", { name: "Poser une question", exact: true }).click();
  await inside(page).locator("#langue").getByRole("link", { name: "Français", exact: true }).click();
  const shown = inside(page).locator(".ecran:visible");
  await shown.getByRole("link", { name: "Mon compte", exact: true }).click();
  await expect(shown).toContainText("Que voulez-vous faire avec votre compte ?");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await opener(page).click();
  await inside(page).getByRole("link", { name: "Poser une question", exact: true }).click();
  await inside(page).locator("#langue").getByRole("link", { name: "Français", exact: true }).click();
  await shown.getByRole("link", { name: words.fr.write, exact: true }).click();
  await expect(field(page)).toBeVisible();
});

// Un site qui change de page sans se recharger : le bot reçoit la page affichée au clic, sans ses paramètres.
test("ac_p5_t4_button_says_the_page_shown_at_the_click", async ({ page }) => {
  await site(page);
  await page.evaluate(() => history.pushState(null, "", "/aide/compte?secret=1#ancre"));
  await opener(page).click();
  await expect(page.locator("iframe")).toHaveAttribute("src", `${tool}/w/v1/home?lang=fr&page=%2Faide%2Fcompte`);
});

// P5-T15c : une réponse commencée survit à la fermeture du panneau, comme un message ; un parcours sans saisie repart à neuf.
test("ac_p5_t15_typed_answer_kept_when_the_panel_closes", async ({ page }) => {
  await site(page);
  await opener(page).click();
  const shown = inside(page).locator(".ecran:visible");
  await inside(page).getByRole("link", { name: "Poser une question", exact: true }).click();
  await inside(page).locator("#langue").getByRole("link", { name: "Français", exact: true }).click();
  await shown.getByRole("link", { name: "Autre chose", exact: true }).click();
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await opener(page).click();
  await inside(page).getByRole("link", { name: "Poser une question", exact: true }).click();
  await inside(page).locator("#langue").getByRole("link", { name: "Français", exact: true }).click();
  for (const name of ["Autre chose", "Proposer une idée"]) await shown.getByRole("link", { name, exact: true }).click();
  await shown.locator("[data-question]").fill("Amina");
  await page.keyboard.press("Escape");
  await expect(page.getByRole("dialog")).toBeHidden();
  await opener(page).click();
  await expect(shown.locator("[data-question]")).toHaveValue("Amina");
});
