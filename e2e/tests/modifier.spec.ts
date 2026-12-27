// P5-T7 : modifier le bot dans l'éditeur (`/bot`), dans un vrai navigateur : chaque champ quitté s'enregistre seul, le dessin
// suit, rien de ce qui est tapé ne se perd (coupure, refus, deux personnes à la fois), à la souris, au clavier, en arabe, au téléphone.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000e8";
const token = randomBytes(32);

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  // Aucune version en marche, quoi qu'aient laissé les essais d'avant : le bot parle français, arabe et anglais.
  sql(`UPDATE bot_live SET version = NULL, state = 'stopped';
    INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'corriger@example.org', 'Modifier', 'admin') ON CONFLICT DO NOTHING;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');`);
});

const blocks = [
  { id: 1, type: "start", next: 2 },
  { id: 2, type: "question", name: "Prénom", answer: "short_text", text: { fr: "Votre prénom ?", ar: "ما اسمكم؟", en: "Your first name?" }, fallback: {}, received: 3, skipped: 3 },
  { id: 3, type: "buttons", text: { fr: "Merci {{2}}. Quel souci ?" }, buttons: [{ label: { fr: "Compte" }, next: 4 }, { label: { fr: "Autre" }, next: 5 }] },
  { id: 4, type: "message", text: { fr: "Ouvrez votre profil." }, next: 5 },
  { id: 5, type: "team" },
];

test.beforeEach(async ({ context }) => {
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Essai", kind: "default", blocks }], responses: [] });
  sql(`DELETE FROM bot_draft_ops; DELETE FROM bot_draft; INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 2, $plan$${plan}$plan$, '${agent}', now());`);
});

test.afterAll(() => {
  sql("DELETE FROM bot_draft_ops; DELETE FROM bot_draft;");
});

const speak = (context: BrowserContext, lang: string) =>
  context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);

function listen(page: Page) {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  return problems;
}

type Kept = Record<string, unknown> & { id: number };
const kept = (id: number) => (JSON.parse(sql("SELECT plan FROM bot_draft")).flows[0].blocks as Kept[]).find((block) => block.id === id)!;
const field = (page: Page, id: number, code: string) => page.locator(`#champ-${id}-${code}`);
const state = (page: Page) => page.locator("#etat");

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`modifier-${name}.png`) });
}

test("ac_p5_t7_field_saved_when_left_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  for (const [lang, saved] of [["fr", "Enregistré"], ["ar", "تم الحفظ"]] as const) {
    await speak(context, lang);
    await page.goto("/bot");
    await page.locator("#bloc-3").click();
    const before = (await page.locator("#bloc-3").boundingBox())!;
    const text = field(page, 3, "text-fr");
    await expect(text).toHaveValue(lang === "fr" ? "Merci {{Prénom}}. Quel souci ?" : "Bonjour {{Prénom}} : fr");
    await text.fill(`Bonjour {{Prénom}} : ${lang}`);
    // Passer au champ suivant enregistre ; ce champ garde le clavier, et le dessin ne saute pas.
    await page.keyboard.press("Tab");
    const next = page.locator(":focus");
    const id = await next.getAttribute("id");
    await expect(state(page)).toHaveText(saved);
    await expect(page.locator(`#${id}`)).toBeFocused();
    await expect(page.locator("#bloc-3")).toContainText(`Bonjour Prénom : ${lang}`);
    expect((kept(3).text as Record<string, string>).fr).toBe(`Bonjour {{2}} : ${lang}`);
    const after = (await page.locator("#bloc-3").boundingBox())!;
    expect(Math.hypot(after.x - before.x, after.y - before.y)).toBeLessThan(2);
    await look(page, info, `champs-${lang}`);
  }
  expect(problems).toEqual([]);
});

test("ac_p5_t7_click_elsewhere_saves_and_opens_e2e", async ({ page }) => {
  const problems = listen(page);
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await field(page, 4, "text-fr").fill("Ouvrez vos réglages.");
  // Un clic lent : la réponse arrive avant que le bouton de la souris ne soit relâché.
  await page.locator("#bloc-2").click({ delay: 900 });
  await expect(page.locator("#fiche-2")).toBeVisible();
  await expect(state(page)).toHaveText("Enregistré");
  await expect(page.locator("#fiche-2")).toBeVisible();
  await expect(page.locator("#bloc-4")).toContainText("Ouvrez vos réglages.");
  // Un choix part aussitôt ; « Non » retire la sortie « Passé ».
  await field(page, 2, "skip").selectOption("never");
  await expect(page.locator("#bloc-2 li")).toHaveCount(1);
  await field(page, 2, "answer").selectOption("email");
  await expect.poll(() => kept(2).answer).toBe("email");
  // Entrée enregistre un champ d'une ligne ; renommer la question suit partout.
  await field(page, 2, "name").fill("Nom");
  await field(page, 2, "name").press("Enter");
  await expect(page.locator("#bloc-3")).toContainText("Merci Nom.");
  await expect(field(page, 2, "name")).toBeFocused();
  expect(problems).toEqual([]);
});

test("ac_p5_t7_refused_text_stays_e2e", async ({ page }, info) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  const text = field(page, 4, "text-fr");
  await text.fill("Écrivez à aide@example.org");
  await text.press("Control+s");
  await expect(page.locator("#champ-4-text-fr-refus")).toContainText("Pas d’adresse email");
  await expect(state(page)).toHaveText("Pas enregistré : un champ est à corriger");
  await expect(text).toHaveValue("Écrivez à aide@example.org");
  await look(page, info, "refus");
  // Un autre geste ne l'efface pas.
  await field(page, 4, "text-en").fill("Open your profile.");
  await field(page, 4, "text-en").press("Control+Enter");
  await expect.poll(() => (kept(4).text as Record<string, string>).en).toBe("Open your profile.");
  await expect(page.locator("#champ-4-text-fr-refus")).toBeVisible();
  await expect(text).toHaveValue("Écrivez à aide@example.org");
  await text.fill("Écrivez-nous.");
  await text.press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await expect(page.locator(".champ-refus")).toHaveCount(0);
  expect((kept(4).text as Record<string, string>).fr).toBe("Écrivez-nous.");
});

test("ac_p5_t7_two_people_same_field_e2e", async ({ page, context }) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  const other = await context.newPage();
  await other.goto("/bot");
  await other.locator("#bloc-4").click();
  await field(other, 4, "text-fr").fill("Version de l'autre.");
  await field(other, 4, "text-fr").press("Control+Enter");
  await expect(state(other)).toHaveText("Enregistré");
  // Une autre langue du même bloc : personne ne se gêne.
  await field(page, 4, "text-en").fill("Mine.");
  await field(page, 4, "text-en").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await expect(field(page, 4, "text-fr")).toHaveValue("Version de l'autre.");
  // Le même champ : rien n'est écrasé sans le dire, et renvoyer remplace.
  await field(other, 4, "text-fr").fill("Encore l'autre.");
  await field(other, 4, "text-fr").press("Control+Enter");
  await expect(state(other)).toHaveText("Enregistré");
  await field(page, 4, "text-fr").fill("La mienne.");
  await field(page, 4, "text-fr").press("Control+Enter");
  await expect(page.locator("#champ-4-text-fr-refus")).toContainText("Encore l'autre.");
  await expect(field(page, 4, "text-fr")).toHaveValue("La mienne.");
  expect(kept(4).text).toEqual({ en: "Mine.", fr: "Encore l'autre." });
  // Quitter le champ ne tranche pas à sa place ; un bouton, si.
  await page.locator("#champ-4-text-en").click();
  expect((kept(4).text as Record<string, string>).fr).toBe("Encore l'autre.");
  await page.getByRole("button", { name: "Remplacer par ma saisie" }).click();
  await expect(state(page)).toHaveText("Enregistré");
  expect(kept(4).text).toEqual({ en: "Mine.", fr: "La mienne." });
  await expect(field(page, 4, "text-fr")).toBeFocused();
  // L'inverse : garder ce que l'autre a écrit.
  await field(other, 4, "text-fr").fill("Tant pis.");
  await field(other, 4, "text-fr").press("Control+Enter");
  await expect(other.locator("#champ-4-text-fr-refus")).toContainText("La mienne.");
  await other.getByRole("button", { name: "Garder l’autre texte" }).click();
  await expect(field(other, 4, "text-fr")).toHaveValue("La mienne.");
  await expect(state(other)).toHaveText("Enregistré");
  expect(kept(4).text).toEqual({ en: "Mine.", fr: "La mienne." });
});

test("ac_p5_t7_offline_gestures_applied_once_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  // La réponse se perd après l'écriture : le renvoi ne compte pas deux fois.
  let lost = 0;
  await page.route("**/bot", async (route) => {
    if (route.request().method() !== "POST" || lost > 0) return route.fallback();
    lost += 1;
    await route.fetch();
    await route.abort();
  });
  await field(page, 4, "text-fr").fill("Un.");
  await field(page, 4, "text-fr").press("Control+Enter");
  await expect(state(page)).toContainText("Pas encore enregistré");
  // Pendant la coupure, on continue d'écrire.
  await field(page, 4, "text-en").fill("One.");
  await page.getByRole("button", { name: "Réessayer" }).click();
  await expect(state(page)).toHaveText("Enregistré");
  await expect.poll(() => kept(4).text).toEqual({ en: "One.", fr: "Un." });
  expect(sql("SELECT count(*) FROM bot_draft_ops")).toBe("2");
});

test("ac_p5_t7_cite_an_answer_e2e", async ({ page }) => {
  const problems = listen(page);
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  const text = field(page, 4, "text-fr");
  await text.focus();
  await text.evaluate((area: HTMLTextAreaElement) => area.setSelectionRange(6, 6));
  await page.getByRole("button", { name: "Insérer : Prénom" }).click();
  await expect(text).toHaveValue("Ouvrez{{Prénom}} votre profil.");
  await expect(text).toBeFocused();
  // Quitter le texte suffit, sans rien taper de plus.
  await page.keyboard.press("Tab");
  await expect(page.locator("#bloc-4")).toContainText("OuvrezPrénom votre profil.");
  // La question elle-même n'est pas encore posée quand on la lit.
  await expect(page.locator("#fiche-2 [data-cite]")).toHaveCount(0);
  expect(problems).toEqual([]);
});

/** Chaque geste met du temps à répondre : ce qui se passe entre-temps devient visible. */
const slow = (page: Page) =>
  page.route("**/bot", async (route) => {
    if (route.request().method() === "POST") await new Promise((done) => setTimeout(done, 600));
    await route.fallback();
  });

test("ac_p5_t7_typing_while_saving_e2e", async ({ page }) => {
  const problems = listen(page);
  await slow(page);
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  const [fr, en] = [field(page, 4, "text-fr"), field(page, 4, "text-en")];
  await fr.fill("Un. ");
  await en.click();
  await page.keyboard.type("O");
  await expect(page.locator("#bloc-4")).toContainText("Un.");
  // La page vient d'être remplacée : le mot continue, puis part en une fois, sans faux conflit.
  await expect(en).toBeFocused();
  await page.keyboard.type("ne.");
  await fr.click();
  await expect(state(page)).toHaveText("Enregistré");
  await expect.poll(() => kept(4).text).toEqual({ en: "One.", fr: "Un. " });
  // Un nom est rangé par le serveur (espaces retirés) pendant que l'on continue d'y écrire.
  await page.locator("#bloc-2").click();
  const name = field(page, 2, "name");
  await name.fill("Nom ");
  await name.press("Enter");
  await page.keyboard.type("complet");
  await expect(page.locator("#bloc-2")).toContainText("Question : Nom");
  await page.keyboard.press("Enter");
  await expect.poll(() => kept(2).name).toBe("Nom complet");
  // Renommer, puis corriger aussitôt un texte qui cite l'ancien nom.
  await name.fill("Titre");
  await page.locator("#bloc-3").click();
  const text = field(page, 3, "text-fr");
  await text.fill((await text.inputValue()).replace("Quel souci", "Quelle question"));
  await page.locator("#bloc-1").click();
  await expect(page.locator("#bloc-3")).toContainText("Merci Titre. Quelle question ?");
  expect((kept(3).text as Record<string, string>).fr).toBe("Merci {{2}}. Quelle question ?");
  await expect(page.locator(".champ-refus")).toHaveCount(0);
  const warns = await page.evaluate(() => {
    const event = new Event("beforeunload", { cancelable: true });
    window.dispatchEvent(event);
    return event.defaultPrevented;
  });
  expect(warns).toBe(false);
  expect(problems).toEqual([]);
});

test("ac_p5_t7_keyboard_stays_after_saving_e2e", async ({ page }) => {
  await slow(page);
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await page.locator("#champ-3-button-0-en").fill("Account");
  await page.keyboard.press("Tab");
  const way = page.locator("#fiche-3 [data-vers='4']");
  await expect(way).toBeFocused();
  await expect(state(page)).toHaveText("Enregistré");
  await expect(way).toBeFocused();
});

test("ac_p5_t7_vanished_block_text_kept_e2e", async ({ page }, info) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await field(page, 4, "text-fr").fill("Un long texte.");
  const left = [{ id: 1, type: "start", next: 5 }, { id: 5, type: "team" }];
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Essai", kind: "default", blocks: left }], responses: [] });
  sql(`UPDATE bot_draft SET plan = $plan$${plan}$plan$;`);
  await field(page, 4, "text-fr").press("Control+Enter");
  await expect(page.locator("#perdus")).toContainText("Un long texte.");
  await expect(state(page)).toHaveText("Pas enregistré : un champ est à corriger");
  await look(page, info, "perdu");
  await page.locator("#perdus").getByRole("button", { name: "Fermer" }).click();
  await expect(page.locator("#perdus")).toBeHidden();
});

test("ac_p5_t7_refusal_found_from_another_block_e2e", async ({ page }) => {
  const problems = listen(page);
  await slow(page);
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  const text = field(page, 4, "text-fr");
  await text.fill("Voir www.exemple.org");
  await page.locator("#bloc-3").click();
  const see = page.getByRole("button", { name: "Voir le texte à corriger" });
  await see.click();
  await expect(text).toBeFocused();
  // Corrigé pendant que le refus arrive : ce texte-là part en quittant le champ, sans rien redemander.
  await text.fill("Voir www.exemple.com");
  await text.press("Control+Enter");
  await text.fill("Voir le site.");
  await expect(page.locator("#champ-4-text-fr-refus")).toHaveCount(0);
  await page.locator("#bloc-3").click();
  await expect(state(page)).toHaveText("Enregistré");
  expect((kept(4).text as Record<string, string>).fr).toBe("Voir le site.");
  await expect(see).toBeHidden();
  expect(problems.filter((said) => !said.includes("422"))).toEqual([]);
});

test("ac_p5_t7_real_mouse_while_saving_e2e", async ({ page }) => {
  await slow(page);
  await page.goto("/bot");
  await page.locator("#bloc-2").click();
  // Une liste ouverte pendant l'enregistrement ne se referme pas sous la souris.
  await field(page, 2, "text-fr").fill("Votre nom ?");
  const answer = field(page, 2, "answer");
  await answer.click();
  await expect.poll(() => (kept(2).text as Record<string, string>).fr).toBe("Votre nom ?");
  await page.waitForTimeout(600);
  expect(await answer.evaluate((select) => select.matches(":open"))).toBe(true);
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect.poll(() => kept(2).answer).toBe("long_text");
  await expect(state(page)).toHaveText("Enregistré");
  // Un bouton dont le relâchement se perd (menu du clic droit) ne retient rien.
  await field(page, 2, "text-fr").fill("Votre prénom ?");
  await page.evaluate(() => document.dispatchEvent(new PointerEvent("pointerdown", { button: 2 })));
  await field(page, 2, "text-fr").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
});

test("ac_p5_t7_caret_and_state_stay_true_e2e", async ({ page }) => {
  await slow(page);
  await page.goto("/bot");
  await page.locator("#bloc-2").click();
  await field(page, 2, "name").fill("Petit nom");
  await page.locator("#bloc-3").click();
  // Le nom cité s'allonge sous le curseur : on continue d'écrire au même endroit.
  const text = field(page, 3, "text-fr");
  await text.evaluate((area: HTMLTextAreaElement) => {
    area.focus();
    area.setSelectionRange(area.value.indexOf("Quel"), area.value.indexOf("Quel"));
  });
  await expect(text).toHaveValue("Merci {{Petit nom}}. Quel souci ?");
  await page.keyboard.type("Alors, ");
  await expect(text).toHaveValue("Merci {{Petit nom}}. Alors, Quel souci ?");
  await text.press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  // Insérer une réponse change le texte : il n'est plus « enregistré » tant qu'on ne l'a pas quitté.
  await page.locator("#fiche-3").getByRole("button", { name: "Insérer" }).first().click();
  await expect(state(page)).toHaveText("");
  // La langue choisie dans l'aperçu y reste.
  await page.locator("a[target=apercu][lang=ar]").evaluate((link: HTMLElement) => link.click());
  await page.locator("#bloc-1").click();
  await expect(state(page)).toHaveText("Enregistré");
  await expect(page.locator("iframe[name=apercu]")).toHaveAttribute("src", /lang=ar$/);
  // Le droit de modifier est retiré : on le dit, et la saisie reste.
  sql(`UPDATE agents SET role = 'agent' WHERE id = '${agent}';`);
  try {
    await page.locator("#bloc-4").click();
    await field(page, 4, "text-fr").fill("Encore.");
    await field(page, 4, "text-fr").press("Control+Enter");
    await expect(state(page)).toContainText("vous ne pouvez plus modifier ce bot");
    await expect(field(page, 4, "text-fr")).toHaveValue("Encore.");
  } finally {
    sql(`UPDATE agents SET role = 'admin' WHERE id = '${agent}';`);
  }
});

test("ac_p5_t7_leaving_waits_for_the_save_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await field(page, 4, "text-fr").fill("Avant de partir.");
  await page.getByRole("link", { name: "Traductions" }).click();
  await expect(page).toHaveURL(/layer=translations/);
  await expect(field(page, 4, "text-fr")).toHaveValue("Avant de partir.");
  // Un geste garde la couche montrée.
  await page.locator("#bloc-4").click();
  await field(page, 4, "text-en").fill("Before leaving.");
  await field(page, 4, "text-en").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await expect(page.locator(".bloc-couche").first()).toBeVisible();
});

test("ac_p5_t7_on_a_phone_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  await page.setViewportSize({ width: 320, height: 700 });
  for (const lang of ["fr", "ar"]) {
    await speak(context, lang);
    await page.goto("/bot");
    await page.locator("#plan [data-bloc='4'][data-montre]").click();
    const text = field(page, 4, "text-ar");
    await text.fill(lang === "fr" ? "افتحوا ملفكم." : "افتحوا حسابكم.");
    await text.blur();
    await expect(state(page)).toHaveText(lang === "fr" ? "Enregistré" : "تم الحفظ");
    await expect(page.locator("#fiche-4")).toBeVisible();
    await look(page, info, `telephone-${lang}`);
  }
  expect(problems).toEqual([]);
});
