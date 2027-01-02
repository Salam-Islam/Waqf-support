// P5-T12b : modifier le bot à plusieurs, deux navigateurs sur le même bot : chacun voit où est l'autre, la page suit ses changements
// sans être rechargée, et rien de ce qui est tapé ne bouge.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type Browser, type BrowserContext, type Page, expect, test } from "@playwright/test";

const people = [
  { id: "0190a8f0-0000-7000-8000-0000000000f8", name: "Karim", token: randomBytes(32) },
  { id: "0190a8f0-0000-7000-8000-0000000000f9", name: "Amina", token: randomBytes(32) },
] as const;

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  sql(`UPDATE bot_live SET version = NULL, state = 'stopped';` + people.map(({ id, name, token }) => `
    INSERT INTO agents (id, email, display_name, role) VALUES ('${id}', '${name.toLowerCase()}.t12b@example.org', '${name}', 'admin') ON CONFLICT (id) DO NOTHING;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id}', now() + interval '1 day');`).join(""));
});

const flows = [
  { id: 1, name: "Accueil", kind: "default", blocks: [
    { id: 1, type: "start", next: 2 },
    { id: 2, type: "message", text: { fr: "Bienvenue.", ar: "أهلًا وسهلًا." }, next: 3 },
    { id: 3, type: "buttons", text: { fr: "Quel souci ?" }, buttons: [{ label: { fr: "Compte" }, next: 4 }, { label: { fr: "Autre" }, next: 5 }] },
    { id: 4, type: "message", text: { fr: "Ouvrez votre profil." }, next: 5 },
    { id: 5, type: "team" },
  ] },
  { id: 2, name: "Vérifier", kind: "sub", exits: ["Réglé"], blocks: [{ id: 6, type: "start", next: 7 }, { id: 7, type: "message", text: { fr: "Est-ce réglé ?" }, next: 8 }, { id: 8, type: "sub_end", exit: 0 }] },
];

test.beforeEach(() => {
  sql(`DELETE FROM bot_presence; DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft; INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 3, $plan$${JSON.stringify({ format: 3, flows, responses: [] })}$plan$, '${people[0].id}', now());`);
});

test.afterAll(() => {
  sql("DELETE FROM bot_presence; DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft;");
});

// Une page laissée ouverte dirait encore où est sa personne.
const opened: BrowserContext[] = [];
test.afterEach(async () => {
  for (const context of opened.splice(0)) await context.close();
});

/** La page de cette personne, dans son propre navigateur. */
async function open(browser: Browser, who: 0 | 1, { lang = "fr", to = "/bot", viewport = { width: 1440, height: 900 }, colorScheme = "light" as "light" | "dark" } = {}) {
  const context = await browser.newContext({ baseURL: "http://localhost:8081", viewport, colorScheme });
  opened.push(context);
  await context.addInitScript(() => {
    if (origin !== "null") localStorage.setItem("waqf.bot-langue", "*");
  });
  const cookie = { url: "https://localhost:8081", secure: true };
  await context.addCookies([
    { ...cookie, name: "__Host-sid", value: people[who].token.toString("base64url"), httpOnly: true, sameSite: "Strict" },
    { ...cookie, name: "__Host-waqf-lang", value: lang },
  ]);
  const page = await context.newPage();
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await page.goto(to);
  return { page, problems };
}

const field = (page: Page, id: number, code = "text-fr") => page.locator(`#champ-${id}-${code}`);
const others = (page: Page) => page.locator("#collegues");
const badge = (page: Page, id: number) => page.locator(`#bloc-${id} .bloc-qui`);

async function clean(page: Page) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
}

test("ac_p5_t12_colleague_seen_and_followed_e2e", async ({ browser }, info) => {
  const [mine, hers] = [await open(browser, 0), await open(browser, 1)];
  await expect(others(mine.page)).toHaveText("Amina regarde");
  // Elle ouvre un bloc, puis y écrit.
  await hers.page.locator("#bloc-3").click();
  await expect(others(mine.page)).toContainText("Amina regarde · Boutons");
  await expect(badge(mine.page, 3)).toHaveText("Amina");
  await field(hers.page, 3).focus();
  await expect(others(mine.page)).toContainText("Amina modifie · Boutons");
  // Son nom mène à son bloc, où la fiche prévient.
  await others(mine.page).getByRole("button").click();
  await expect(mine.page.locator("#fiche-3")).toBeVisible();
  await expect(mine.page.locator("#collegues-ici")).toHaveText("Sur ce bloc en ce moment : Amina modifie");
  await clean(mine.page);
  await mine.page.screenshot({ path: info.outputPath("collegues-fr.png") });
  // Ce qu'elle garde arrive ici sans recharger : le bloc ouvert le reste.
  await mine.page.evaluate(() => document.body.setAttribute("data-meme-page", ""));
  await field(hers.page, 3).fill("Que se passe-t-il ?");
  await hers.page.keyboard.press("Tab");
  await expect(mine.page.locator("#bloc-3")).toContainText("Que se passe-t-il ?");
  await expect(field(mine.page, 3)).toHaveValue("Que se passe-t-il ?");
  await expect(mine.page.locator("#etat")).toHaveText("À jour : le bot vient de changer ailleurs");
  await expect(mine.page.locator("body")).toHaveAttribute("data-meme-page", "");
  await expect(mine.page.locator("#fiche-3")).toBeVisible();
  // Une place et une note suivent aussi.
  await hers.page.locator("#bloc-4").click();
  await expect(badge(mine.page, 4)).toHaveText("Amina");
  await expect(badge(mine.page, 3)).toHaveCount(0);
  await field(hers.page, 4, "note").fill("Relu avec Karim");
  await hers.page.keyboard.press("Tab");
  await expect(mine.page.locator("#bloc-4 .bloc-note")).toContainText("Relu avec Karim");
  await hers.page.locator("#bloc-4").focus();
  await hers.page.keyboard.press("Alt+ArrowDown");
  await expect(mine.page.locator("#bloc-4")).not.toHaveAttribute("data-gy", "0");
  // Dans un autre parcours : son nom, qui y mène.
  await hers.page.goto("/bot?flow=2#ouvrir-7");
  await expect(others(mine.page)).toContainText("Amina regarde · Vérifier");
  await others(mine.page).getByRole("link").click();
  await expect(mine.page.locator("#fiche-7")).toBeVisible();
  expect([...mine.problems, ...hers.problems]).toEqual([]);
});

test("ac_p5_t12_text_being_typed_never_moves_e2e", async ({ browser }) => {
  const [mine, hers] = [await open(browser, 0), await open(browser, 1)];
  await mine.page.locator("#bloc-2").click();
  await field(mine.page, 2).fill("Bienvenue à tous");
  await hers.page.locator("#bloc-4").click();
  await field(hers.page, 4).fill("Ouvrez le menu.");
  await hers.page.keyboard.press("Tab");
  // Au milieu d'un texte : la page le dit et attend ; le champ est resté le même élément.
  await field(mine.page, 2).evaluate((at) => { (at as HTMLElement & { meme?: boolean }).meme = true; });
  await expect(mine.page.locator("#etat")).toHaveText(/^Le bot a changé ailleurs/);
  expect(await field(mine.page, 2).evaluate((at) => (at as HTMLElement & { meme?: boolean }).meme && at === document.activeElement)).toBe(true);
  await expect(mine.page.locator("#bloc-4")).toContainText("Ouvrez votre profil.");
  await mine.page.keyboard.press("Tab");
  await expect(mine.page.locator("#bloc-4")).toContainText("Ouvrez le menu.");
  await expect(hers.page.locator("#bloc-2")).toContainText("Bienvenue à tous");
  // Le même texte, tous les deux : le second choisit, rien n'est écrasé.
  await field(mine.page, 2).fill("Le mien");
  await hers.page.locator("#bloc-2").click();
  await field(hers.page, 2).fill("Le sien");
  await hers.page.keyboard.press("Tab");
  await expect(hers.page.locator("#etat")).toHaveText("Enregistré");
  await mine.page.keyboard.press("Tab");
  await expect(mine.page.locator("#fiche-2 .champ-refus")).toContainText("Le sien");
  await expect(field(mine.page, 2)).toHaveValue("Le mien");
  expect(sql("SELECT plan FROM bot_draft")).toContain("Le sien");
});

// Écrire sur le bloc (P5-T18b) : ouvert sans rien taper, le texte suit celui du collègue, qu'une première lettre n'écrase donc pas.
test("ac_p5_t18_write_on_the_block_follows_a_colleague_e2e", async ({ browser }) => {
  const [mine, hers] = [await open(browser, 0), await open(browser, 1)];
  const area = mine.page.locator(".ecrire textarea");
  await mine.page.locator("#bloc-2 [data-ecrit]").dblclick();
  await expect(area).toHaveValue("Bienvenue.");
  await hers.page.locator("#bloc-2").click();
  await field(hers.page, 2).fill("Bonjour à tous");
  await hers.page.keyboard.press("Tab");
  await expect(area).toHaveValue("Bonjour à tous");
  // Un mot se choisit d'un double clic, sans refermer.
  await area.dblclick({ position: { x: 14, y: 10 } });
  await expect(area).toBeFocused();
  expect(await area.evaluate((at) => (at as HTMLTextAreaElement).selectionEnd - (at as HTMLTextAreaElement).selectionStart)).toBeGreaterThan(0);
  await area.press("End");
  await area.press("Control+End");
  await area.pressSequentially(" !");
  await area.press("Control+Enter");
  await expect(mine.page.locator("#etat")).toHaveText("Enregistré");
  expect(sql("SELECT plan FROM bot_draft")).toContain("Bonjour à tous !");
  expect([...mine.problems, ...hers.problems]).toEqual([]);
});

// Ce qu'un collègue change pendant que l'on écrit : dit une seule fois ; et la page demandée juste avant n'arrive pas sous les doigts.
test("ac_p5_t12_late_page_never_lands_on_a_text_e2e", async ({ browser }) => {
  const [mine, hers] = [await open(browser, 0), await open(browser, 1)];
  const frames: string[] = [];
  mine.page.on("request", (request) => { if (request.url().includes("/bot/preview")) frames.push(request.url()); });
  // La page demandée seule attend ici, le temps de se mettre à écrire.
  let [asked, go] = [() => {}, () => {}];
  const [requested, free] = [new Promise<void>((done) => { asked = done; }), new Promise<void>((done) => { go = done; })];
  await mine.page.route((url) => url.pathname === "/bot", async (route) => {
    if (!route.request().headers()["x-waqf-background"]) return route.continue();
    asked();
    await free;
    return route.continue();
  });
  await mine.page.locator("#bloc-2").click();
  await hers.page.locator("#bloc-4").click();
  await field(hers.page, 4).fill("Un premier changement.");
  await hers.page.keyboard.press("Tab");
  await requested;
  await field(mine.page, 2).evaluate((at) => { (at as HTMLElement & { meme?: boolean }).meme = true; });
  await field(mine.page, 2).pressSequentially(" Oui");
  go();
  await expect(mine.page.locator("#etat")).toHaveText(/^Le bot a changé ailleurs/);
  expect(await field(mine.page, 2).evaluate((at) => (at as HTMLElement & { meme?: boolean }).meme && at === document.activeElement)).toBe(true);
  // Une lettre de plus efface la phrase : le battement suivant ne la redit pas.
  await mine.page.keyboard.type("!");
  await expect(mine.page.locator("#etat")).toBeEmpty();
  await mine.page.waitForResponse((answer) => answer.url().endsWith("/bot/presence"), { timeout: 15_000 });
  await mine.page.waitForTimeout(300);
  await expect(mine.page.locator("#etat")).toBeEmpty();
  await mine.page.keyboard.press("Tab");
  await expect(mine.page.locator("#bloc-4")).toContainText("Un premier changement.");
  // Rechargé par la page seule, le cadre de l'aperçu le dit : il ne prolonge pas la session.
  frames.length = 0;
  await mine.page.locator("#bloc-1").click();
  await field(hers.page, 4).fill("Un second changement.");
  await hers.page.keyboard.press("Tab");
  await expect(mine.page.locator("#bloc-4")).toContainText("Un second changement.");
  await expect.poll(() => frames.length).toBeGreaterThan(0);
  expect(frames.every((url) => url.includes("alone=1"))).toBe(true);
});

// Le droit retiré pendant que la page est ouverte : elle se relit seule, sans plus rien à modifier. Retiré pour de vrai, en base : une
// réponse remplacée dans le navigateur ne l'était pas à chaque rechargement, et l'essai échouait au hasard.
test("ac_p5_t12_right_withdrawn_seen_on_the_page_e2e", async ({ browser }) => {
  const { page } = await open(browser, 0);
  await page.locator("#bloc-2").click();
  await expect(field(page, 2)).toBeVisible();
  const again = page.waitForEvent("load", { timeout: 15_000 });
  sql(`UPDATE agents SET role = 'viewer' WHERE id = '${people[0].id}';`);
  try {
    await again;
    await expect(page.locator("#etat")).toHaveCount(0);
    // Relue une seule fois : sans le droit, plus de battement, donc plus de rechargement.
    await page.evaluate(() => document.body.setAttribute("data-meme-page", ""));
    await page.waitForTimeout(1_500);
    await expect(page.locator("body")).toHaveAttribute("data-meme-page", "");
  } finally {
    sql(`UPDATE agents SET role = 'admin' WHERE id = '${people[0].id}';`);
  }
});

// Au milieu d'un texte, la page ne se relit pas : elle dit pourquoi ce texte ne pourra pas être gardé, avant de quitter le champ.
test("ac_p5_t18_typing_without_the_right_or_session_is_told_e2e", async ({ browser }) => {
  const { page } = await open(browser, 0);
  await page.locator("#bloc-2").click();
  const text = field(page, 2);
  const session = createHash("sha256").update(people[0].token).digest("hex");
  try {
    sql(`UPDATE agents SET role = 'viewer' WHERE id = '${people[0].id}';`);
    await text.fill("Un texte en cours.");
    await expect(page.locator("#etat")).toHaveText("Vous ne pouvez plus modifier ce bot. Copiez votre texte, puis rechargez la page.", { timeout: 15_000 });
    await expect(text).toHaveValue("Un texte en cours.");
    sql(`UPDATE agents SET role = 'admin' WHERE id = '${people[0].id}'; UPDATE sessions SET expires_at = now() - interval '1 minute' WHERE id_hash = decode('${session}', 'hex');`);
    await expect(page.locator("#etat")).toHaveText("Votre session est finie. Reconnectez-vous dans un autre onglet avant de continuer.", { timeout: 15_000 });
    await expect(text).toHaveValue("Un texte en cours.");
  } finally {
    sql(`UPDATE agents SET role = 'admin' WHERE id = '${people[0].id}'; UPDATE sessions SET expires_at = now() + interval '1 day' WHERE id_hash = decode('${session}', 'hex');`);
  }
});

test("ac_p5_t12_followed_without_the_live_stream_e2e", async ({ browser }) => {
  // Deux attentes réelles : un battement (10 s), puis l'oubli de sa place (environ 20 s en tout, 30 s permises d'office).
  test.setTimeout(60_000);
  const mine = await open(browser, 0, { to: "/bot?version=example" });
  await mine.page.route("**/events", (route) => route.abort());
  await mine.page.goto("/bot");
  const hers = await open(browser, 1);
  await hers.page.locator("#bloc-3").click();
  await expect(badge(mine.page, 3)).toHaveText("Amina", { timeout: 12_000 });
  // Partie : son nom s'efface. Le serveur ne répond plus : on ne sait plus qui est là.
  await mine.page.route("**/bot/presence", (route) => route.abort());
  await expect(others(mine.page)).toBeEmpty({ timeout: 12_000 });
  await expect(badge(mine.page, 3)).toHaveCount(0);
});

test("ac_p5_t12_hidden_tab_says_nothing_and_still_page_does_not_wake_others_e2e", async ({ browser }) => {
  // Un battement réel (10 s). Une page qui n'a pas bougé le dit au serveur, sinon deux fenêtres se répondraient sans fin ;
  // un onglet ouvert caché ne dit pas où est sa personne.
  test.setTimeout(60_000);
  const { page } = await open(browser, 0, { to: "/bot?version=example" });
  const sent: string[] = [];
  page.on("request", (request) => request.url().endsWith("/bot/presence") && sent.push(new URLSearchParams(request.postData() ?? "").get("moved") ?? ""));
  await page.goto("/bot");
  await expect.poll(() => sent.at(0)).toBe("1");
  await expect.poll(() => sent.at(-1), { timeout: 25_000 }).toBe("0");
  // Ouvert en arrière-plan : rien ne part, jusqu'à ce qu'on le regarde.
  await page.addInitScript(() => {
    let hidden = true;
    Object.defineProperty(document, "hidden", { configurable: true, get: () => hidden });
    addEventListener("waqf-test:montre", () => {
      hidden = false;
      document.dispatchEvent(new Event("visibilitychange"));
    });
  });
  // L'ancienne page s'en va d'abord : un de ses battements ne doit pas compter.
  await page.goto("about:blank");
  sent.length = 0;
  await page.goto("/bot");
  await page.waitForTimeout(1500);
  expect(sent).toEqual([]);
  await page.evaluate(() => dispatchEvent(new Event("waqf-test:montre")));
  await expect.poll(() => sent.length).toBeGreaterThan(0);
});

test("ac_p5_t12_colleague_seen_in_arabic_on_a_phone_e2e", async ({ browser }, info) => {
  const hers = await open(browser, 1);
  await hers.page.locator("#bloc-3").click();
  await field(hers.page, 3).focus();
  for (const colorScheme of ["light", "dark"] as const) {
    const mine = await open(browser, 0, { lang: "ar", viewport: { width: 390, height: 740 }, colorScheme });
    await expect(others(mine.page)).toContainText("Amina بصدد التعديل");
    // La liste, d'office au téléphone.
    await expect(mine.page.locator('#plan [data-montre][data-bloc="3"] .bloc-qui')).toHaveText("Amina");
    await clean(mine.page);
    await mine.page.screenshot({ path: info.outputPath(`collegues-ar-390-${colorScheme}.png`) });
    await others(mine.page).getByRole("button").click();
    await expect(mine.page.locator("#collegues-ici")).toBeVisible();
    await clean(mine.page);
    await mine.page.screenshot({ path: info.outputPath(`collegues-ar-390-fiche-${colorScheme}.png`) });
    expect(mine.problems).toEqual([]);
    await mine.page.context().close();
  }
});
