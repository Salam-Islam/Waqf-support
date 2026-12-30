// P5-T12a : la liste des parcours du bot (`/bot/flows`), dans un vrai navigateur : créer, dupliquer, régler qui voit un parcours,
// changer l'ordre au clavier, supprimer ; en français, en arabe, au téléphone.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000ea";
const token = randomBytes(32);

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  sql(`UPDATE bot_live SET version = NULL, state = 'stopped';
    INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'ranger@example.org', 'Ranger', 'admin') ON CONFLICT DO NOTHING;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');`);
});

const blocks = (first: number) => [
  { id: first, type: "start", next: first + 1 },
  { id: first + 1, type: "message", text: { fr: `Bonjour ${first}`, ar: "مرحبا", en: "Hello" }, next: first + 2 },
  { id: first + 2, type: "team" },
];

const flows = [
  { id: 1, name: "Application", kind: "main", trigger: { channels: ["app"], paths: [], locales: [] }, blocks: blocks(1) },
  { id: 2, name: "Aide en arabe", kind: "main", trigger: { channels: ["site"], paths: [], locales: ["ar"] }, blocks: blocks(11) },
  { id: 3, name: "Accueil", kind: "default", blocks: blocks(21) },
];

test.beforeEach(async ({ context }) => {
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
  const plan = JSON.stringify({ format: 3, flows, responses: [] });
  sql(`DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft; INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 4, $plan$${plan}$plan$, '${agent}', now());`);
});

test.afterAll(() => {
  sql("DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft;");
});

const speak = (context: BrowserContext, lang: string) =>
  context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);

function listen(page: Page) {
  const problems: string[] = [];
  page.on("console", (msg) => {
    // htmx place parfois le clavier (`autofocus`) avant Chromium, qui le note : rien d'anormal.
    if (!msg.text().startsWith("Autofocus processing was blocked")) problems.push(`${msg.type()}: ${msg.text()}`);
  });
  page.on("pageerror", (error) => problems.push(String(error)));
  return problems;
}

type Kept = { id: number; name: string; trigger?: unknown };
const kept = () => JSON.parse(sql("SELECT plan FROM bot_draft")).flows as Kept[];
const ids = () => kept().map((flow) => flow.id);
const row = (page: Page, id: number) => page.locator(`#parcours-${id}`);
const state = (page: Page) => page.locator("#parcours-etat");

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`parcours-${name}.png`), fullPage: true });
}

test("ac_p5_t12_order_changes_at_the_keyboard_e2e", async ({ page }) => {
  const problems = listen(page);
  await page.goto("/bot");
  await page.getByText("Gérer le bot", { exact: true }).click();
  await page.getByRole("link", { name: "Parcours", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Parcours du bot");
  await row(page, 2).getByRole("button", { name: "Placer avant : Application" }).focus();
  await page.keyboard.press("Enter");
  await expect(state(page)).toHaveText("L’ordre des parcours est changé.");
  expect(ids()).toEqual([2, 1, 3]);
  // Arrivé en tête, le clavier passe à l'autre flèche du même parcours : la même touche le redescend.
  await expect(row(page, 2).getByRole("button", { name: "Placer après : Application" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect.poll(ids).toEqual([1, 2, 3]);
  await expect(row(page, 2).getByRole("button", { name: "Placer avant : Application" })).toBeFocused();
  expect(problems).toEqual([]);
});

test("ac_p5_t12_flow_duplicated_then_set_and_removed_e2e", async ({ page }) => {
  const problems = listen(page);
  await page.goto("/bot/flows");
  await row(page, 2).getByRole("link", { name: "Dupliquer" }).click();
  const fresh = page.locator("#nouveau");
  await expect(fresh.getByLabel("Partir de")).toHaveValue("2");
  await fresh.getByLabel("Nom du parcours").fill("Aide en français");
  await fresh.getByRole("checkbox", { name: "Français" }).check();
  await fresh.getByRole("button", { name: "Créer le parcours" }).click();
  // La copie s'ouvre dans l'éditeur, avec ses blocs.
  await expect(page).toHaveURL(/\/bot\?flow=4$/);
  await expect(page.locator("#main")).toContainText("Bonjour 11");
  await page.goto("/bot/flows");
  expect(ids()).toEqual([1, 2, 4, 3]);
  await row(page, 4).locator("summary", { hasText: "Modifier" }).click();
  await row(page, 4).getByRole("checkbox", { name: "Le site" }).check();
  await row(page, 4).getByRole("button", { name: "Enregistrer" }).click();
  await expect(state(page)).toHaveText("Le parcours est enregistré.");
  await expect(state(page)).toBeFocused();
  expect(kept()[2]!.trigger).toEqual({ channels: ["site"], paths: [], locales: ["fr"] });
  await row(page, 4).locator("summary", { hasText: "Supprimer" }).click();
  await row(page, 4).getByRole("button", { name: "Supprimer ce parcours" }).click();
  await expect(state(page)).toContainText("Le parcours est supprimé.");
  expect(ids()).toEqual([1, 2, 3]);
  expect(problems).toEqual([]);
});

test("ac_p5_t12_refusal_keeps_the_form_open_e2e", async ({ page }) => {
  await page.goto("/bot/flows");
  const fresh = page.locator("#nouveau");
  await fresh.locator("summary").click();
  await fresh.getByLabel("Nom du parcours").fill("Pour tous");
  await fresh.getByRole("button", { name: "Créer le parcours" }).click();
  await expect(state(page)).toContainText("choisissez au moins un critère");
  await expect(state(page)).toBeInViewport();
  await expect(fresh.getByLabel("Nom du parcours")).toHaveValue("Pour tous");
  await expect(fresh.getByRole("button", { name: "Créer le parcours" })).toBeVisible();
  expect(kept()).toHaveLength(3);
});

test("ac_p5_t12_sub_flow_made_then_removed_e2e", async ({ page }) => {
  const problems = listen(page);
  await page.goto("/bot/flows");
  const fresh = page.locator("#nouveau-sous");
  await fresh.locator("summary").click();
  await fresh.getByLabel("Nom du sous-parcours").fill("Numéro de compte");
  await fresh.getByLabel("Ses sorties").fill("Donné\nInconnu");
  await fresh.getByRole("button", { name: "Créer le sous-parcours" }).click();
  await expect(page).toHaveURL(/\/bot\?flow=4$/);
  await page.goto("/bot/flows");
  const sub = row(page, 4);
  const exits = sub.locator("summary", { hasText: "Ajouter ou retirer une sortie" });
  await exits.focus();
  await page.keyboard.press("Enter");
  await sub.getByLabel("Nom de la nouvelle sortie").fill("inconnu");
  await page.keyboard.press("Enter");
  await expect(state(page)).toContainText("deux sorties portent le même nom");
  await expect(sub.getByLabel("Nom de la nouvelle sortie")).toHaveValue("inconnu");
  await sub.getByLabel("Nom de la nouvelle sortie").fill("Plus tard");
  await sub.getByRole("button", { name: "Ajouter la sortie" }).click();
  await expect(state(page)).toContainText("La sortie est ajoutée.");
  await expect(state(page)).toBeFocused();
  await exits.click();
  await sub.getByRole("button", { name: "Retirer la sortie « Inconnu »" }).click();
  await expect(state(page)).toContainText("La sortie est retirée.");
  expect((kept()[3] as unknown as { exits: string[] }).exits).toEqual(["Donné", "Plus tard"]);
  await sub.getByRole("link", { name: "Dupliquer" }).click();
  await expect(fresh.getByLabel("Partir de")).toHaveValue("4");
  await sub.locator("summary", { hasText: "Supprimer" }).click();
  await sub.getByRole("button", { name: "Supprimer ce sous-parcours" }).click();
  await expect(state(page)).toContainText("Le parcours est supprimé.");
  expect(ids()).toEqual([1, 2, 3]);
  // Le navigateur note le refus voulu, et rien d'autre.
  expect(problems).toEqual([expect.stringContaining("422")]);
});

test("ac_p5_t12_who_sees_what_e2e", async ({ page }) => {
  const problems = listen(page);
  await page.goto("/bot/flows");
  const tool = page.locator("#qui");
  await tool.locator("summary").focus();
  await page.keyboard.press("Enter");
  await tool.getByRole("radio", { name: "Arabe" }).check();
  await tool.getByLabel("Page où il se trouve").fill("https://site.example.org/ar/aide?q=1");
  await page.keyboard.press("Enter");
  const answer = page.locator("#qui-reponse");
  await expect(answer).toBeFocused();
  await expect(answer).toBeInViewport();
  // Le bot d'exemple est servi aujourd'hui ; celui en préparation a un parcours pour l'arabe.
  await expect(answer.locator("dd").nth(1)).toContainText("Aide en arabe");
  await expect(answer).toContainText("/ar/aide");
  await expect(tool.getByRole("radio", { name: "Arabe" })).toBeChecked();
  // Un seul critère changé : un autre parcours.
  await tool.getByRole("radio", { name: "L’application" }).check();
  await tool.getByLabel("Page où il se trouve").fill("aide");
  await tool.getByRole("button", { name: "Voir son parcours" }).click();
  await expect(tool.getByLabel("Page où il se trouve")).toBeFocused();
  await expect(tool).toContainText("Adresse illisible");
  await tool.getByLabel("Page où il se trouve").fill("");
  await page.keyboard.press("Enter");
  await answer.getByRole("link", { name: "Application" }).click();
  await expect(page).toHaveURL(/\/bot\?flow=1$/);
  expect(problems).toEqual([]);
});

test("ac_p5_t12_list_readable_everywhere_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  // Un sous-parcours appelé, avec une sortie à retirer.
  const sub = { id: 4, name: "Numéro de compte", kind: "sub", exits: ["Donné", "Inconnu"], blocks: [{ id: 31, type: "start", next: 32 }, { id: 32, type: "sub_end", exit: 0 }] };
  const caller = { id: 3, name: "Accueil", kind: "default", blocks: [{ id: 21, type: "start", next: 22 }, { id: 22, type: "go_to", flow: 4, exits: [23, 23] }, { id: 23, type: "team" }] };
  sql(`UPDATE bot_draft SET next_flow = 5, plan = $plan$${JSON.stringify({ format: 3, flows: [...flows.slice(0, 2), caller, sub], responses: [] })}$plan$;`);
  for (const [lang, width] of [["fr", 1440], ["ar", 1440], ["fr", 390], ["ar", 390], ["fr", 320], ["ar", 320]] as const) {
    await speak(context, lang);
    await page.setViewportSize({ width, height: 900 });
    await page.goto("/bot/flows?channel=app&language=ar&page=/ar/aide");
    await look(page, info, `${lang}-${width}-qui`);
    await page.goto("/bot/flows");
    await look(page, info, `${lang}-${width}`);
    await row(page, 2).locator("summary").first().click();
    await page.locator("#nouveau > summary").click();
    await row(page, 4).locator("summary").nth(0).click();
    await row(page, 4).locator("summary").nth(1).click();
    await page.locator("#nouveau-sous > summary").click();
    await look(page, info, `${lang}-${width}-ouvert`);
  }
  expect(problems).toEqual([]);
});
