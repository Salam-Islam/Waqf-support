// P5-T7 (F-BOT-12) : ce que l'éditeur du bot envoie. Un geste à la fois, dans l'ordre ; un ajout dont la réponse s'est perdue ne se
// fait pas deux fois ; partir avec un texte pas encore gardé prévient. Chaque essai remet le brouillon du bot, comme modifier.spec.ts.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import { type Page, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000b3";
const token = randomBytes(32);

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.beforeAll(() => {
  sql(`UPDATE bot_live SET version = NULL, state = 'stopped';
    INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'gestes-bot@example.org', 'Gestes', 'admin') ON CONFLICT DO NOTHING;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');`);
});

const blocks = [
  { id: 1, type: "start", next: 2 },
  { id: 2, type: "message", text: { fr: "Bienvenue." }, next: 3 },
  { id: 3, type: "message", text: { fr: "Ouvrez votre profil." }, next: 4 },
  { id: 4, type: "team" },
];

test.beforeEach(async ({ context }) => {
  await context.addInitScript(() => {
    if (origin !== "null") localStorage.setItem("waqf.bot-langue", "*");
  });
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Essai", kind: "default", blocks }], responses: [] });
  sql(`DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft;
    INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 2, $plan$${plan}$plan$, '${agent}', now());`);
});

test.afterAll(() => {
  sql("DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft;");
});

type Kept = { id: number; next?: number; text?: Record<string, string> };
const kept = () => JSON.parse(sql("SELECT plan FROM bot_draft")).flows[0].blocks as Kept[];
const gestures = () => sql("SELECT count(*) FROM bot_draft_ops");
const field = (page: Page, code: string) => page.locator(`#champ-3-${code}`);
const state = (page: Page) => page.locator("#etat");

test("ac_p5_t7_lost_answer_adds_one_block_e2e", async ({ page }) => {
  // Le bloc est ajouté, mais la réponse se perd : l'essai suivant est le même geste, pas un second bloc.
  await page.goto("/bot");
  let lost = 0;
  await page.route("**/bot", async (route) => {
    if (route.request().method() !== "POST" || lost > 0) return route.fallback();
    lost += 1;
    await route.fetch();
    await route.abort();
  });
  await page.locator("#bloc-3").click();
  await page.locator("#fiche-3 [data-ajoute]").click();
  await page.locator("#ajouter [data-sorte='message']").click();
  await expect.poll(gestures).toBe("1");
  await expect(state(page)).toHaveText("Enregistré", { timeout: 15_000 });
  expect(lost).toBe(1);
  const links = Object.fromEntries(kept().map(({ id, next }) => [id, next ?? null]));
  expect(links).toEqual({ 1: 2, 2: 3, 3: 200, 200: 4, 4: null });
  expect(gestures()).toBe("1");
  await expect(page.locator(".champ-refus")).toHaveCount(0);
});

test("ac_p5_t7_gestures_leave_one_at_a_time_e2e", async ({ page }) => {
  // Trois champs gardés plus vite que le serveur ne répond : jamais deux demandes en route, et les trois textes sont écrits.
  await page.goto("/bot");
  let [running, most] = [0, 0];
  const sent: string[] = [];
  await page.route("**/bot", async (route) => {
    if (route.request().method() !== "POST") return route.fallback();
    running += 1;
    most = Math.max(most, running);
    sent.push(new URLSearchParams(route.request().postData() ?? "").get("field") ?? "");
    await new Promise((done) => setTimeout(done, 500));
    const response = await route.fetch();
    running -= 1;
    await route.fulfill({ response });
  });
  await page.locator("#bloc-3").click();
  for (const [code, text] of [["text-fr", "Un."], ["text-ar", "واحد."], ["text-en", "One."]]) {
    await field(page, code).fill(text);
    await field(page, code).press("Control+Enter");
  }
  await expect.poll(() => kept().find(({ id }) => id === 3)?.text, { timeout: 10_000 }).toEqual({ fr: "Un.", ar: "واحد.", en: "One." });
  await expect(state(page)).toHaveText("Enregistré");
  expect(most).toBe(1);
  expect(sent).toHaveLength(3);
  expect(new Set(sent).size).toBe(3);
  expect(gestures()).toBe("3");
});

test("ac_p5_t7_leaving_with_unsaved_text_warns_e2e", async ({ page }) => {
  // Recharger avec un texte pas encore gardé : le navigateur demande. Rester le laisse en place ; gardé, plus rien n'est demandé.
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await field(page, "text-fr").fill("Pas encore gardé");
  const asked = page.waitForEvent("dialog");
  const reload = page.reload({ timeout: 2000 }).catch(() => null);
  const dialog = await asked;
  expect(dialog.type()).toBe("beforeunload");
  await dialog.dismiss();
  await reload;
  await expect(field(page, "text-fr")).toHaveValue("Pas encore gardé");
  await field(page, "text-fr").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  const dialogs: string[] = [];
  page.on("dialog", (one) => {
    dialogs.push(one.type());
    void one.accept();
  });
  await page.reload();
  await expect(field(page, "text-fr")).toHaveValue("Pas encore gardé");
  expect(dialogs).toEqual([]);
});

test("ac_p5_t7_held_undo_goes_back_once_e2e", async ({ page }) => {
  // Ctrl Z gardé enfoncé : le clavier répète la touche, un seul geste est annulé.
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  for (const text of ["Premier.", "Second."]) {
    await field(page, "text-fr").fill(text);
    await field(page, "text-fr").press("Control+Enter");
    await expect.poll(() => kept().find(({ id }) => id === 3)?.text?.fr).toBe(text);
    await expect(state(page)).toHaveText("Enregistré");
  }
  await page.locator("#bloc-1").focus();
  await page.keyboard.down("Control");
  for (let press = 0; press < 4; press += 1) await page.keyboard.down("z");
  await page.keyboard.up("z");
  await page.keyboard.up("Control");
  await expect.poll(() => kept().find(({ id }) => id === 3)?.text?.fr).toBe("Premier.");
  await expect(field(page, "text-fr")).toHaveValue("Premier.");
  // Rétablir, ensuite, retrouve le second : il n'y a eu qu'un pas en arrière.
  await page.locator("#retablir").click();
  await expect.poll(() => kept().find(({ id }) => id === 3)?.text?.fr).toBe("Second.");
  await expect(page.locator("#retablir")).toBeDisabled();
});

test("ac_p5_t7_copy_key_leaves_selected_text_alone_e2e", async ({ page }) => {
  // Du texte est choisi dans la page : Ctrl C le copie, comme partout. Sans rien de choisi, il copie le bloc.
  await page.goto("/bot");
  const said = page.locator("#copie");
  await page.locator("#bloc-3").focus();
  await page.evaluate(() => window.getSelection()?.selectAllChildren(document.querySelector("#bloc-2")!));
  await page.keyboard.press("Control+c");
  await expect(page.locator("#bloc-3")).toBeFocused();
  await expect(said).toBeEmpty();
  await page.evaluate(() => window.getSelection()?.removeAllRanges());
  await page.keyboard.press("Control+c");
  await expect(said).toContainText("Copié :");
});

test("ac_p5_t7_held_delete_removes_one_block_e2e", async ({ page }) => {
  // Suppr gardée enfoncée : le clavier répète la touche, un seul bloc part.
  await page.goto("/bot");
  await page.locator("#bloc-2").focus();
  await page.keyboard.down("Delete");
  // Le bloc parti, le clavier passe à un autre : la touche toujours enfoncée ne le retire pas.
  await expect(page.locator("#bloc-2")).toHaveCount(0);
  await expect(state(page)).toHaveText("Enregistré");
  await page.locator("#bloc-3").focus();
  await page.keyboard.down("Delete");
  await page.keyboard.up("Delete");
  // Un texte gardé ensuite : aucun autre retrait n'attendait avant lui.
  await page.locator("#bloc-3").click();
  await field(page, "text-fr").fill("Toujours là.");
  await field(page, "text-fr").press("Control+Enter");
  await expect.poll(() => kept().find(({ id }) => id === 3)?.text?.fr).toBe("Toujours là.");
  expect(kept().map(({ id }) => id)).toEqual([1, 3, 4]);
  expect(gestures()).toBe("2");
});

test("ac_p5_t7_held_enter_moves_one_button_only_e2e", async ({ page }) => {
  // Entrée gardée enfoncée sur le premier bouton : on passe au second, sans en ajouter un troisième.
  const choices = [
    { id: 1, type: "start", next: 2 },
    { id: 2, type: "buttons", text: { fr: "Quel souci ?" }, buttons: [{ label: { fr: "Compte" }, next: 3 }, { label: { fr: "Autre" }, next: 3 }] },
    { id: 3, type: "team" },
  ];
  sql(`UPDATE bot_draft SET plan = $plan$${JSON.stringify({ format: 3, flows: [{ id: 1, name: "Essai", kind: "default", blocks: choices }], responses: [] })}$plan$`);
  await page.goto("/bot");
  await page.locator("#bloc-2").click();
  const labels = page.locator('#fiche-2 li.suite [data-langue="fr"] > input[data-champ]');
  await labels.first().focus();
  for (let press = 0; press < 4; press += 1) await page.keyboard.down("Enter");
  await page.keyboard.up("Enter");
  await expect(labels.nth(1)).toBeFocused();
  // Le geste suivant est gardé, et reste le seul : la répétition n'en avait envoyé aucun.
  await page.locator("#champ-2-text-fr").fill("Lequel ?");
  await page.locator("#champ-2-text-fr").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await expect(labels).toHaveCount(2);
  expect(gestures()).toBe("1");
});
