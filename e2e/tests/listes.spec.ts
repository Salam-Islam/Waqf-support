// P5-T16b : l'écran « Ajouter à une liste » dans un vrai navigateur, et le vrai envoi. Le serveur d'essai sert le bot d'exemple, qui
// n'a pas de liste : l'écran est celui que Rust écrit (`crates/web/tests/fixtures/liste.*.html`, tenu à jour par
// `ac_p5_t16_list_screen_written_before_any_send`), posé dans la page après la question « idée ». La base porte la version qui l'explique.
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type Page, type Route, type TestInfo, expect, test } from "@playwright/test";

const root = join(__dirname, "../..");
const psql = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
const sql = (input: string) => execFileSync("docker", psql, { cwd: root, input }).toString().trim();
const LIST = "0193b5f0-0000-7000-8000-0000000000d1";
let mark = "";

test.beforeAll(() => {
  const bot = JSON.parse(readFileSync(join(root, "docs/bot-exemple.json"), "utf8"));
  const { blocks } = bot.flows[0];
  blocks.find((block: { id: number }) => block.id === 21).received = 90;
  blocks.push({ id: 90, type: "list", list: LIST, text: { ar: "شكرًا", en: "Thanks", fr: "Merci" } });
  mark = sql(`
    INSERT INTO bot_lists (id, name, created_at) VALUES ('${LIST}', 'Idées', now()) ON CONFLICT DO NOTHING;
    INSERT INTO agents (email, display_name, role) VALUES ('listes@example.org', 'Idris', 'agent') ON CONFLICT DO NOTHING;
    INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
      SELECT 90, 'publish', '{ar,en,fr}', $t$${JSON.stringify(bot)}$t$, sha256('listes'), sha256('listes'), id, now()
      FROM agents WHERE email = 'listes@example.org' ON CONFLICT DO NOTHING;
    UPDATE bot_live SET version = 90, state = 'running';
    SELECT left(encode(record_digest, 'hex'), 16) FROM bot_versions WHERE number = 90`);
});

const words = {
  fr: { other: "Autre chose", idea: "Proposer une idée", next: "Continuer", title: "Relire et envoyer", send: "Envoyer", remove: "Retirer", sent: "C’est envoyé", empty: "Vous n’avez rien écrit", reminder: "Vous attendez une réponse ?", write: "Écrire à l’équipe", restart: "Retour au début", back: "Retour à l’aide" },
  ar: { other: "شيء آخر", idea: "اقتراح فكرة", next: "متابعة", title: "المراجعة والإرسال", send: "إرسال", remove: "إزالة", sent: "تم الإرسال", empty: "لم تكتبوا شيئًا", reminder: "هل تنتظرون ردًّا؟", write: "راسلوا الفريق", restart: "العودة إلى البداية", back: "العودة إلى المساعدة" },
} as const;
type Lang = keyof typeof words;

// Les idées de cet essai, retrouvées par leur texte.
const stored = (idea: string) => sql(`SELECT count(*) FROM bot_list_answers WHERE value = '${idea}'`);

// Quand l'envoi s'arrête dans la page, un défi d'essai suffit : le serveur n'en donne que 30 par adresse en 10 minutes.
const easy = (route: Route) => route.fulfill({ json: { challenge: "essai", bits: 1 } });

async function open(page: Page, lang: Lang) {
  const w = words[lang];
  const screen = readFileSync(join(root, `crates/web/tests/fixtures/liste.${lang}.html`), "utf8")
    .replace(/"([et])1"/g, (_, kind) => `"${kind}90"`).replaceAll("f".repeat(16), mark);
  const posts: string[] = [];
  const problems: string[] = [];
  page.on("request", (request) => request.method() === "POST" && posts.push(new URL(request.url()).pathname));
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await page.route("**/w/v1/bot?*", async (route) => {
    const response = await route.fetch();
    const html = await response.text();
    const at = html.indexOf('<section class="ecran" id="e1"');
    const asking = html.indexOf('data-question="21"');
    const body = html.slice(0, at) + screen + html.slice(at, asking) + html.slice(asking).replace(/href="#ecrire"(?=[^>]* data-tap="r")/, 'href="#e90"');
    await route.fulfill({ response, body });
  });
  await page.goto(`/w/v1/bot?lang=${lang}#e0`);
  const shown = page.locator(".ecran:visible");
  const link = (name: string) => shown.getByRole("link", { name, exact: true }).click();
  const toIdea = async () => {
    await link(w.other);
    await link(w.idea);
  };
  const answer = async (text: string) => {
    if (text) await shown.locator("[data-question]").fill(text);
    await link(w.next);
  };
  return { w, posts, problems, shown, link, toIdea, answer, title: shown.locator("h2"), send: shown.getByRole("button", { name: w.send, exact: true }) };
}

async function journey(page: Page, info: TestInfo, lang: Lang) {
  const { w, posts, problems, shown, link, toIdea, answer, title, send } = await open(page, lang);
  const idea = `Un rappel avant la prière\n<b>${lang}</b>`;
  const look = async (name: string) => {
    for (const [width, colorScheme] of [[1440, "light"], [390, "dark"]] as const) {
      await page.setViewportSize({ width, height: 800 });
      await page.emulateMedia({ colorScheme });
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
      await page.screenshot({ path: info.outputPath(`liste-${lang}-${width}-${name}.png`), fullPage: true });
    }
  };
  await toIdea();
  await answer("Amina");
  await answer(idea);
  // Ce qui partira se montre, et rien n'est encore parti.
  await expect(title).toHaveText(w.title);
  await expect(shown).toBeFocused();
  expect(await shown.locator(".texte").allInnerTexts()).toEqual(["Amina", idea]);
  await expect(shown.locator("b")).toHaveCount(0);
  await expect(shown.getByText("Amina, <merci>")).toBeHidden();
  await look("relire");
  expect(posts).toEqual([]);
  // Reculer pour corriger : avant l'envoi seulement.
  const back = page.locator(".choix a", { hasText: /Écran précédent|الشاشة السابقة/ });
  await expect(back).toHaveCount(1);
  await send.click();
  await expect(title).toHaveText(w.sent);
  await expect(back).toHaveCount(0);
  const thanks = shown.locator("[tabindex='-1']:visible");
  await expect(thanks).toBeFocused();
  await expect(thanks).toContainText("Amina, <merci>");
  await expect(thanks).toContainText(w.reminder);
  await expect(send).toBeHidden();
  await look("merci");
  expect(posts).toEqual(["/w/v1/entries"]);
  expect(stored(idea)).toBe("1");
  // Revenir puis avancer montre encore le remerciement : le même texte ne part pas deux fois.
  await page.goBack();
  await page.goForward();
  await expect(title).toHaveText(w.sent);
  await expect(back).toHaveCount(0);
  // Rien ne serait perdu : quitter la page ne demande rien.
  await page.getByRole("link", { name: w.back }).click();
  await expect(page).toHaveURL(/\/w\/v1\/home/);
  expect(problems).toEqual([]);
}
test("ac_p5_t16_idea_sent_once_and_thanked_fr", ({ page }, info) => journey(page, info, "fr"));
test("ac_p5_t16_idea_sent_once_and_thanked_ar", ({ page }, info) => journey(page, info, "ar"));

// Au clavier : retirer une réponse, puis l'autre ; il ne reste rien à envoyer, et la page le dit.
test("ac_p5_t16_removed_answer_never_sent", async ({ page }) => {
  const { w, posts, shown, toIdea, answer, send } = await open(page, "fr");
  await toIdea();
  await answer("Amina");
  await answer("Une idée à retirer");
  const remove = shown.getByRole("button", { name: w.remove });
  await expect(remove).toHaveCount(2);
  await remove.first().focus();
  await page.keyboard.press("Enter");
  await expect(remove).toBeFocused();
  await expect(shown.locator(".texte")).toHaveText("Une idée à retirer");
  // La question citait le prénom retiré : elle reprend son mot de remplacement.
  await expect(shown.getByRole("listitem").first()).toContainText("cher visiteur");
  await page.keyboard.press("Enter");
  await expect(shown.getByText(w.empty)).toBeVisible();
  await expect(shown).toBeFocused();
  await expect(send).toBeHidden();
  expect(posts).toEqual([]);
});

// Coupure, refus, puis reprise : le texte reste, et la même idée n'est rangée qu'une fois.
test("ac_p5_t16_failed_send_keeps_the_text", async ({ page }) => {
  const { w, shown, link, toIdea, answer, title, send, posts } = await open(page, "fr");
  const idea = "Une idée coupée en route";
  let refusal: "lost" | "changed" | null = "lost";
  await page.route("**/w/v1/entries", async (route) => {
    if (refusal === "changed") return route.fulfill({ status: 409, json: { error: "unlisted", message: "Cette page a changé" } });
    // La réponse se perd, après que le serveur a rangé l'idée.
    const response = await route.fetch();
    return refusal === "lost" ? route.abort() : route.fulfill({ response });
  });
  await toIdea();
  await answer("Amina");
  await answer(idea);
  await send.click();
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(shown.locator(".texte").last()).toHaveText(idea);
  refusal = "changed";
  await send.click();
  await expect(page.getByRole("alert")).toHaveText("Cette page a changé");
  refusal = null;
  await send.click();
  await expect(title).toHaveText(w.sent);
  await expect(page.getByRole("alert")).toBeHidden();
  expect(posts.length).toBeGreaterThanOrEqual(3);
  expect(stored(idea)).toBe("1");
  // Une autre idée ensuite : nouvelle preuve, nouvelle entrée ; le prénom, lui, est déjà là.
  await link(w.restart);
  await toIdea();
  await answer("");
  await answer("Une seconde idée");
  await expect(title).toHaveText(w.title);
  await send.click();
  await expect(title).toHaveText(w.sent);
  expect(stored("Une seconde idée")).toBe("1");
  // Écrire quand même à l'équipe : le formulaire montre les réponses.
  await link(w.write);
  await expect(shown.getByRole("listitem").filter({ hasText: "Une seconde idée" }).first()).toBeVisible();
});

// Pendant l'envoi, le parcours ne bouge pas et un second appui n'envoie rien.
test("ac_p5_t16_path_frozen_while_sending", async ({ page }) => {
  const { w, posts, link, toIdea, answer, title, send, shown } = await open(page, "fr");
  let release = () => {};
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route("**/w/v1/challenge", easy);
  await page.route("**/w/v1/entries", async (route) => {
    await held;
    await route.fulfill({ status: 202, json: { status: "received" } });
  });
  await toIdea();
  await answer("Amina");
  await answer("Une idée lente");
  await expect(title).toHaveText(w.title);
  await send.click();
  await expect(shown.getByRole("status")).not.toBeEmpty();
  await expect(send).toHaveAttribute("aria-disabled", "true");
  await send.dispatchEvent("click");
  await link(w.restart);
  await shown.getByRole("button", { name: w.remove }).first().click();
  await expect(title).toHaveText(w.title);
  await page.goBack();
  await expect(title).toHaveText(w.title);
  await expect(page).toHaveURL(/#e90$/);
  release();
  await expect(title).toHaveText(w.sent);
  expect(posts).toEqual(["/w/v1/entries"]);
});

// Suivant pendant l'envoi, vers le formulaire déjà visité : l'écran de la liste revient, et son reçu s'y montre.
test("ac_p5_t16_forward_while_sending_comes_back", async ({ page }) => {
  const { w, link, toIdea, answer, title, send } = await open(page, "fr");
  let release = () => {};
  const held = new Promise<void>((resolve) => { release = resolve; });
  await page.route("**/w/v1/challenge", easy);
  await page.route("**/w/v1/entries", async (route) => {
    await held;
    await route.fulfill({ status: 202, json: { status: "received" } });
  });
  await toIdea();
  await answer("Amina");
  await answer("Une idée relue");
  await link(w.write);
  await page.goBack();
  await expect(title).toHaveText(w.title);
  await send.click();
  await page.evaluate(() => history.forward());
  await page.waitForTimeout(300);
  await expect(page).toHaveURL(/#e90$/);
  await expect(title).toHaveText(w.title);
  release();
  await expect(title).toHaveText(w.sent);
});

// Une réponse d'une autre branche n'est pas partie avec l'idée : la page prévient encore avant de la perdre.
test("ac_p5_t16_unsent_answer_still_warns", async ({ page }) => {
  const { w, link, toIdea, answer, title, send, shown } = await open(page, "fr");
  await link("Appareil connecté");
  await link("L'affichage est illisible");
  await answer("12");
  await link(w.restart);
  await toIdea();
  await answer("Amina");
  await answer("Une idée d'à côté");
  await send.click();
  await expect(title).toHaveText(w.sent);
  await page.getByRole("link", { name: w.back }).click();
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(page).toHaveURL(/\/w\/v1\/bot/);
  await expect(shown).toBeVisible();
});

// Sans script, rien ne peut partir : la page le dit, et mène à l'équipe.
test("ac_p5_t16_list_screen_without_script", async ({ browser }, info) => {
  const context = await browser.newContext({ baseURL: info.project.use.baseURL, javaScriptEnabled: false });
  const page = await context.newPage();
  const { w, shown, link, toIdea, title, send } = await open(page, "fr");
  await toIdea();
  await link(w.next);
  await link(w.next);
  await expect(title).toHaveText(w.title);
  await expect(shown.getByText("Sans JavaScript")).toBeVisible();
  await expect(send).toBeHidden();
  await expect(shown.getByText("Amina")).toBeHidden();
  await expect(shown.getByRole("link", { name: w.write })).toBeVisible();
  await context.close();
});
