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
  // Toutes les langues à la fois dans le panneau ; une seule : `ac_p5_t7_one_language_at_a_time_e2e`. Le cadre de l'aperçu n'a pas de stockage.
  await context.addInitScript(() => {
    if (origin !== "null" && !localStorage.getItem("waqf.bot-langue")) localStorage.setItem("waqf.bot-langue", "*");
  });
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Essai", kind: "default", blocks }], responses: [] });
  sql(`DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft; INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 2, $plan$${plan}$plan$, '${agent}', now());`);
});

test.afterAll(() => {
  sql("DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft;");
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
  await expect(state(page)).toHaveText("Pas enregistré : lisez le message affiché");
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
  // Le même champ, écrit en même temps : rien n'est écrasé sans le dire, et renvoyer remplace.
  await field(page, 4, "text-fr").fill("La mienne.");
  await field(other, 4, "text-fr").fill("Encore l'autre.");
  await field(other, 4, "text-fr").press("Control+Enter");
  await expect(state(other)).toHaveText("Enregistré");
  await field(page, 4, "text-fr").press("Control+Enter");
  await expect(page.locator("#champ-4-text-fr-refus")).toContainText("Encore l'autre.");
  await expect(field(page, 4, "text-fr")).toHaveValue("La mienne.");
  expect(kept(4).text).toEqual({ en: "Mine.", fr: "Encore l'autre." });
  // Quitter le champ ne tranche pas à sa place ; un bouton, si.
  await page.locator("#champ-4-text-en").click();
  expect((kept(4).text as Record<string, string>).fr).toBe("Encore l'autre.");
  await field(other, 4, "text-fr").fill("Tant pis.");
  await page.getByRole("button", { name: "Remplacer par ma saisie" }).click();
  await expect(state(page)).toHaveText("Enregistré");
  expect(kept(4).text).toEqual({ en: "Mine.", fr: "La mienne." });
  await expect(field(page, 4, "text-fr")).toBeFocused();
  // L'inverse : garder ce que l'autre a écrit.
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
  await expect(page.locator("#bloc-2")).toContainText("Champ à remplir : Nom");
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
  await page.keyboard.press("Tab");
  const way = page.locator("#fiche-3 [data-ajoute]").first();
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
  await expect(state(page)).toHaveText("Pas enregistré : lisez le message affiché");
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
  await expect(page.locator("iframe[name=apercu]")).toHaveAttribute("src", /lang=ar(&block=\d+)?$/);
  // Le droit de modifier est retiré : on le dit, et la saisie reste. Le battement de présence se tait : il l'apprendrait parfois avant
  // le geste et rechargerait la page (c'est `ac_p5_t12_right_withdrawn_seen_on_the_page_e2e`).
  await page.route("**/bot/presence", (route) => route.abort());
  sql(`UPDATE agents SET role = 'viewer' WHERE id = '${agent}';`);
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

const suite = (page: Page, id: number, rank: number) => page.locator(`#suite-${id}-${rank}`);
/** Choisit où mène une sortie, comme une personne : la liste se remplit quand on y vient. */
async function link(page: Page, id: number, rank: number, to: string) {
  await suite(page, id, rank).focus();
  await suite(page, id, rank).selectOption(to);
}

test("ac_p5_t7_link_an_exit_e2e", async ({ page }, info) => {
  const problems = listen(page);
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await link(page, 3, 1, "4");
  await expect(state(page)).toHaveText("Enregistré");
  await expect(page.locator("#fiche-4 [data-origine]")).toHaveCount(1);
  expect((kept(3).buttons as { next: number }[]).map(({ next }) => next)).toEqual([4, 4]);
  await expect(suite(page, 3, 1)).toBeFocused();
  // D'où l'on vient ferait tourner en rond : montré, pas offert. Le Début n'est jamais une suite.
  const before = suite(page, 3, 1).locator("option[value='2']");
  await expect(before).toBeDisabled();
  await expect(before).toContainText("déjà avant ce bloc");
  await expect(suite(page, 3, 1).locator("option[value='1']")).toHaveCount(0);
  await look(page, info, "relier");
  await link(page, 3, 1, "");
  await expect(page.locator("#bloc-3 .bloc-faute")).toBeVisible();
  await expect.poll(() => (kept(3).buttons as { next: number | null }[])[1].next).toBeNull();
  expect(problems).toEqual([]);
});

test("ac_p5_t7_add_a_block_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  for (const lang of ["fr", "ar"]) {
    await speak(context, lang);
    await page.goto("/bot");
    // Depuis le dessin, par le « + » d'une sortie : entre les deux blocs, sans casser le chemin.
    await page.locator("#bloc-3").hover();
    await page.locator("#bloc-3 .bloc-plus").first().click();
    await expect(page.locator("#ajouter")).toBeVisible();
    await expect(page.locator("#ajouter [data-sorte='team']")).toBeHidden();
    await look(page, info, `palette-${lang}`);
    await page.locator("#ajouter [data-sorte='message']").click();
    const id = Number(sql("SELECT next_id FROM bot_draft"));
    await expect(page.locator("[id^=fiche-]:not([hidden]) textarea").first()).toBeFocused();
    const added = lang === "fr" ? 200 : 201;
    expect(id).toBeLessThanOrEqual(added + 1);
    await page.keyboard.type(lang === "fr" ? "Un instant." : "لحظة.");
    await page.keyboard.press("Control+Enter");
    await expect(page.locator(`#bloc-${added}`)).toContainText(lang === "fr" ? "Un instant." : "لحظة.");
    expect((kept(3).buttons as { next: number }[])[0].next).toBe(added);
    expect(kept(added).next).toBe(lang === "fr" ? 4 : 200);
    await look(page, info, `ajoute-${lang}`);
  }
  expect(problems).toEqual([]);
});

test("ac_p5_t7_add_what_needs_an_address_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await page.locator("#fiche-4 [data-ajoute]").click();
  await page.locator("#ajouter [data-sorte='video']").click();
  const address = page.getByLabel("Adresse de la vidéo YouTube");
  await expect(address).toBeFocused();
  await address.fill("https://aide.example.org/film");
  await address.press("Enter");
  await expect(page.locator("#ajouter")).toContainText("Ce n’est pas l’adresse d’une vidéo YouTube.");
  await expect(address).toHaveValue("https://aide.example.org/film");
  await address.fill("https://youtu.be/dQw4w9_Wg-Q");
  await address.press("Enter");
  await expect(page.locator("#ajouter")).toBeHidden();
  await expect(page.locator("#fiche-200")).toBeVisible();
  await expect(field(page, 200, "address")).toHaveValue("https://www.youtube.com/watch?v=dQw4w9_Wg-Q");
  await expect(state(page)).toHaveText("Enregistré");
  // Fermer la palette ne change rien et rend le clavier au bouton.
  await page.locator("#fiche-200 [data-ajoute]").click();
  await page.keyboard.press("Escape");
  await expect(page.locator("#ajouter")).toBeHidden();
  await expect(page.locator("#fiche-200 [data-ajoute]")).toBeFocused();
  expect(sql("SELECT count(*) FROM bot_draft_ops")).toBe("1");
});

test("ac_p5_t7_remove_a_block_e2e", async ({ page }) => {
  const problems = listen(page);
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await page.getByRole("button", { name: "Retirer ce bloc" }).click();
  await expect(page.locator("#bloc-4")).toHaveCount(0);
  expect((kept(3).buttons as { next: number }[]).map(({ next }) => next)).toEqual([5, 5]);
  await expect(page.locator("#fiche-3")).toBeFocused();
  // Le Début ne se retire pas.
  await page.locator("#bloc-1").click();
  await expect(page.locator("#fiche-1 [data-retire]")).toHaveCount(0);
  expect(problems).toEqual([]);
});

// Dupliquer pose la copie à côté, ouverte, avec ses suites ; copier puis coller la pose sur une sortie, même d'un autre parcours.
test("ac_p5_t7_copy_a_block_by_clicks_e2e", async ({ page, context }, info) => {
  const sub = { id: 2, name: "Connexion", kind: "sub", exits: ["Réglé"], blocks: [{ id: 20, type: "start", next: 21 }, { id: 21, type: "sub_end", exit: 0 }] };
  sql(`UPDATE bot_draft SET next_flow = 3, plan = jsonb_insert(plan::jsonb, '{flows,1}', $sub$${JSON.stringify(sub)}$sub$)::text;`);
  const problems = listen(page);
  for (const [lang, first, paste, copied] of [["fr", 200, "Coller la copie", "Copié :"], ["ar", 201, "لصق النسخة", "نُسخ:"]] as const) {
    await speak(context, lang);
    await page.goto("/bot");
    await page.locator("#bloc-4").click();
    // Ce qui vient d'être tapé est dans la copie.
    await field(page, 4, "text-fr").fill(`Ouvrez votre profil : ${lang}`);
    await page.locator("#double-4").click();
    await expect(page.locator(`#fiche-${first}`)).toBeFocused();
    expect(kept(first)).toEqual({ id: first, type: "message", text: { fr: `Ouvrez votre profil : ${lang}` }, next: 5 });
    // Dans la colonne de l'original, sans le cacher.
    const [from, to] = [await box(page, 4), await box(page, first)];
    expect(Math.abs(from.x - to.x)).toBeLessThan(2);
    expect(to.y).toBeGreaterThanOrEqual(from.y + from.height);
    await look(page, info, `duplique-${lang}`);
    if (lang === "fr") continue;
    await page.locator("#bloc-4").click();
    await page.locator("#copie-4").click();
    await expect(page.locator("#copie")).toContainText(copied);
    await look(page, info, `copie-${lang}`);
    await page.locator("#bloc-3").click();
    await page.locator("#ajoute-3-0").click();
    await expect(page.locator("#ajouter-copie")).toContainText(paste);
    await expect(page.locator("#ajouter-copie bdi")).toContainText("Ouvrez votre profil : ar");
    await look(page, info, `coller-${lang}`);
    await page.locator("[data-colle]").click();
    await expect(page.locator("#fiche-202")).toBeFocused();
    expect((kept(3).buttons as { next: number }[])[0].next).toBe(202);
    expect(kept(202).next).toBe(4);
    // Dans l'autre parcours, une autre page ; en passant par la liste des parcours, où l'on ne colle rien.
    await page.goto("/bot/flows");
    await page.goto("/bot?flow=2");
    await page.locator("#bloc-20").click();
    await page.locator("#ajoute-20-0").click();
    await page.locator("[data-colle]").click();
    await expect(page.locator("#fiche-203")).toBeFocused();
    await expect(page.locator("#suite-203-0")).toHaveValue("21");
    // Annuler la retire.
    await page.locator("#annuler").click();
    await expect(page.locator("#bloc-203")).toHaveCount(0);
  }
  // Rien de copié dans un onglet neuf : rien à coller.
  const other = await context.newPage();
  await other.goto("/bot");
  await other.locator("#bloc-1").click();
  await expect(other.locator("#fiche-1 [data-copie], #fiche-1 [data-double]")).toHaveCount(0);
  await other.locator("#ajoute-1-0").click();
  await expect(other.locator("#ajouter-copie")).toBeHidden();
  expect(problems).toEqual([]);
});

test("ac_p5_t7_copy_a_block_by_keys_e2e", async ({ page }, info) => {
  const problems = listen(page);
  await page.goto("/bot");
  const at = (id: number) => page.locator(`#bloc-${id}`);
  // Une touche sans effet le dit.
  const said = page.locator("#copie");
  await at(4).focus();
  await page.keyboard.press("Control+v");
  await expect(said).toHaveText("Rien à coller : copiez d’abord un bloc");
  await at(1).focus();
  await page.keyboard.press("Control+c");
  await expect(said).toHaveText("Le Début ne se copie pas");
  await at(4).focus();
  await page.keyboard.press("Control+c");
  await expect(said).toHaveText("Copié : Message : Ouvrez votre profil.");
  await at(5).focus();
  await page.keyboard.press("Control+v");
  await expect(said).toHaveText("Rien ne suit ce bloc : choisissez-en un autre");
  // Plusieurs suites, toutes reliées : à la personne de dire laquelle.
  await at(2).focus();
  await page.keyboard.press("Control+v");
  await expect(page.locator("#copie")).toHaveText("Choisissez la suite où coller");
  // Sur sa seule suite : entre les deux.
  await at(1).focus();
  await page.keyboard.press("Control+v");
  await expect(page.locator("#fiche-200")).toBeFocused();
  expect([kept(1).next, kept(200).next]).toEqual([200, 2]);
  // Depuis le panneau aussi, puis Ctrl Z.
  await page.keyboard.press("Control+d");
  await expect(page.locator("#fiche-201")).toBeFocused();
  await page.keyboard.press("Control+z");
  await expect(at(201)).toHaveCount(0);
  // Un clavier arabe : la touche compte, pas la lettre. Dans la liste aussi.
  await page.locator('[data-vue="plan"]').click();
  await page.locator('#plan [data-montre][data-bloc="4"]').first().focus();
  await page.evaluate(() => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "ي", code: "KeyD", ctrlKey: true, bubbles: true, cancelable: true })));
  await expect(page.locator("#fiche-202")).toBeFocused();
  // Changé par une collègue depuis : rien n'est collé, et la page dit de recommencer.
  sql(`UPDATE bot_draft SET revision = revision + 1, plan = replace(plan, 'Ouvrez votre profil.', 'Fermez tout.');`);
  await page.locator('#plan [data-montre][data-bloc="1"]').first().focus();
  await page.keyboard.press("Control+v");
  await expect(page.locator("#suite-1-0-refus")).toHaveText("Ce que vous avez copié a changé ou n’existe plus : copiez-le de nouveau.");
  await expect(page.locator("#fiche-4-nom")).toContainText("Fermez tout.");
  await page.locator("#etat-voir").click();
  await expect(page.locator("#suite-1-0-refus")).toBeVisible();
  await look(page, info, "copie-perimee");
  // La sortie visée a changé, puis le bloc à dupliquer n'est plus là : la page le dit, et rien n'est écrit.
  await page.locator('#plan [data-montre][data-bloc="4"]').first().focus();
  await page.keyboard.press("Control+c");
  sql(`UPDATE bot_draft SET revision = revision + 1, plan = regexp_replace(plan, '("next": ?)200', '\\14');`);
  expect(kept(1).next).toBe(4);
  await page.locator('#plan [data-montre][data-bloc="1"]').first().focus();
  await page.keyboard.press("Control+v");
  await expect(page.locator("#suite-1-0-refus")).toHaveText("Le bot a changé entre-temps. Voici la page à jour : recommencez si c’est encore utile.");
  sql(`UPDATE bot_draft SET revision = revision + 1, plan = (SELECT jsonb_set(plan::jsonb, '{flows,0,blocks}', jsonb_agg(block)) FROM jsonb_array_elements(plan::jsonb #> '{flows,0,blocks}') block WHERE block->>'id' <> '202')::text;`);
  await page.locator('#plan [data-montre][data-bloc="202"]').first().focus();
  await page.keyboard.press("Control+d");
  await expect(said).toContainText("Le bot a changé entre-temps.");
  await look(page, info, "dupliquer-refuse");
  await expect(at(202)).toHaveCount(0);
  // Dans un texte, les touches restent celles du navigateur.
  await page.locator('[data-vue="dessin"]').click();
  await at(4).click();
  const count = gestures();
  await field(page, 4, "text-fr").focus();
  await page.keyboard.press("Control+a");
  await page.keyboard.press("Control+v");
  await expect(at(203)).toHaveCount(0);
  expect(gestures()).toBe(count);
  // Sur la ligne d'une sortie, dans la liste : c'est elle.
  await page.locator('[data-vue="plan"]').click();
  await page.locator('.plan-sortie[data-bloc="3"]').nth(1).focus();
  await page.keyboard.press("Control+v");
  await expect(page.locator("#fiche-203")).toBeFocused();
  expect((kept(3).buttons as { next: number }[])[1].next).toBe(203);
  expect(problems).toEqual(Array(3).fill(expect.stringContaining("409 (Conflict)")));
});

test("ac_p5_t7_several_blocks_at_once_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const at = (id: number) => page.locator(`#bloc-${id}`);
  const picked = () => page.locator(".bloc[data-groupe]").evaluateAll((all) => all.map((block) => Number(block.id.slice(5))));
  await page.goto("/bot");
  // Un clic, puis Maj et un clic : deux blocs, une seule fiche ; un de trop s'enlève.
  await at(3).click();
  await at(4).click({ modifiers: ["Shift"] });
  await at(5).click({ modifiers: ["Shift"] });
  await expect(page.locator("#fiche-groupe-nom")).toHaveText("Blocs choisis : 3");
  await at(5).click({ modifiers: ["Shift"] });
  expect(await picked()).toEqual([3, 4]);
  await expect(page.locator("#reglage > section:visible")).toHaveCount(1);
  await look(page, info, "groupe-fr");
  // Glisser l'un déplace les deux, en un seul geste, et ils restent choisis.
  const [three, four] = [await box(page, 3), await box(page, 4)];
  await page.mouse.move(three.x + 60, three.y + 15);
  await page.mouse.down();
  await page.mouse.move(three.x + 60, three.y + 95, { steps: 4 });
  await page.mouse.up();
  await expect(state(page)).toHaveText("Enregistré");
  expect(offset(3)).not.toBe("");
  expect(offset(4)).toBe(offset(3));
  expect(await picked()).toEqual([3, 4]);
  expect((await box(page, 4)).y - four.y).toBeCloseTo((await box(page, 3)).y - three.y, 0);
  // Les flèches du panneau aussi ; un seul « Annuler » pour les deux.
  const before = offset(4);
  await page.locator("#pousse-groupe-down").click();
  await expect.poll(() => offset(4)).not.toBe(before);
  expect(offset(3)).toBe(offset(4));
  await page.locator("#annuler").click();
  await expect.poll(() => [offset(3), offset(4)]).toEqual([before, before]);
  // Dupliquer : les copies se mènent l'une à l'autre et sont choisies à leur tour.
  await page.locator("#double-groupe").click();
  await expect.poll(picked).toEqual([200, 201]);
  expect((kept(200).buttons as { next: number }[]).map(({ next }) => next)).toEqual([201, 5]);
  await expect(page.locator("#fiche-groupe-nom")).toHaveText("Blocs choisis : 2");
  // Retirer les deux, puis annuler.
  await page.locator("#retire-groupe").click();
  await expect(at(200)).toHaveCount(0);
  await expect(at(201)).toHaveCount(0);
  await expect(page.locator("#fiche-groupe")).toBeHidden();
  await page.locator("#annuler").click();
  await expect(at(201)).toHaveCount(1);
  await expect(at(200)).toHaveCount(1);
  await page.locator("#retablir").click();
  await expect(at(201)).toHaveCount(0);
  // Un cadre tracé avec Maj, dans le vide.
  await page.locator("#zoom-fit").click();
  const [first, second] = [await box(page, 3), await box(page, 4)];
  const top = Math.min(first.y, second.y);
  await page.keyboard.down("Shift");
  await page.mouse.move(first.x + 5, top - 12);
  await page.mouse.down();
  await page.mouse.move(second.x + 20, Math.max(first.y, second.y) + 10, { steps: 4 });
  await expect(page.locator(".lasso")).toBeVisible();
  await page.mouse.up();
  await page.keyboard.up("Shift");
  await expect(page.locator(".lasso")).toHaveCount(0);
  expect(await picked()).toEqual([3, 4]);
  // Un clic simple : un seul bloc.
  await at(2).click();
  expect(await picked()).toEqual([]);
  await expect(page.locator("#fiche-2")).toBeVisible();
  await expect(page.locator("#fiche-groupe")).toBeHidden();

  // Au clavier, en arabe : Maj et Espace, copier, coller, tout choisir, Échap.
  await speak(context, "ar");
  await page.goto("/bot");
  await at(3).focus();
  await page.keyboard.press("Shift+Space");
  await at(4).focus();
  await page.keyboard.press("Shift+Space");
  await expect(page.locator("#fiche-groupe-nom")).toHaveText("المربعات المختارة: 2");
  await expect(at(4)).toBeFocused();
  await look(page, info, "groupe-ar");
  await page.keyboard.press("Control+c");
  await expect(page.locator("#copie")).toContainText("المربعات المختارة: 2");
  await at(1).focus();
  await page.keyboard.press("Control+v");
  await expect.poll(picked).toEqual([202, 203]);
  expect(kept(1).next).toBe(202);
  expect((kept(202).buttons as { next: number | null }[]).map(({ next }) => next ?? null)).toEqual([203, 2]);
  await page.keyboard.press("Control+a");
  expect((await picked()).length).toBe(7);
  // Le Début ne se copie pas et ne se retire pas : les autres, si.
  await page.keyboard.press("Alt+ArrowDown");
  await expect.poll(() => offset(1)).toBe("0,40");
  await page.keyboard.press("Escape");
  expect(await picked()).toEqual([]);
  await expect(page.locator("#reglage")).toBeHidden();
  await page.keyboard.press("Control+a");
  await page.locator("#retire-groupe").click();
  await expect(page.locator(".bloc")).toHaveCount(1);
  expect(problems).toEqual([]);
});

// Deux blocs deviennent un sous-parcours, puis servent ailleurs : le même, appelé deux fois. En français à la souris, en arabe au clavier.
test("ac_p5_t7_blocks_into_a_sub_flow_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const at = (id: number) => page.locator(`#bloc-${id}`);
  const flows = () => JSON.parse(sql("SELECT plan FROM bot_draft")).flows as { name: string; exits?: string[]; blocks: Kept[] }[];
  const [name, make] = [page.locator("#groupe-sous-nom"), page.locator("#groupe-sous-fait")];
  await page.goto("/bot");
  // Deux entrées : la raison est sous le bouton, le nom tapé reste ; un autre choix l'efface.
  await at(2).click();
  await at(4).click({ modifiers: ["Shift"] });
  await name.fill("Quel souci");
  await make.click();
  await expect(page.locator("#groupe-sous-nom-refus")).toContainText("par plusieurs");
  await expect(name).toBeFocused();
  await expect(name).toHaveAttribute("aria-describedby", /groupe-sous-nom-refus/);
  await expect(name).toHaveValue("Quel souci");
  await at(2).click({ modifiers: ["Shift"] });
  await at(3).click({ modifiers: ["Shift"] });
  await expect(page.locator("#groupe-sous-nom-refus")).toHaveCount(0);
  await expect(name).not.toHaveAttribute("aria-invalid");
  await look(page, info, "sous-parcours-choix-fr");
  // Un autre geste pendant que l'on tape le nom : il reste.
  await page.locator("#pousse-groupe-down").click();
  await expect(state(page)).toHaveText("Enregistré");
  await expect(name).toHaveValue("Quel souci");
  // Sans nom, le navigateur le demande et rien ne part.
  await name.fill("");
  await make.click();
  expect(flows().length).toBe(1);
  await name.fill("Quel souci");
  await name.press("Enter");
  await expect(page.locator("#fiche-202")).toBeVisible();
  await expect(page.locator("#copie")).toContainText("Sous-parcours créé");
  await expect(page.locator("#fiche-groupe")).toBeHidden();
  await expect(at(3)).toHaveCount(0);
  expect(kept(2).received).toBe(202);
  expect(kept(202)).toEqual({ id: 202, type: "go_to", flow: 2, exits: [5] });
  const [, sub] = flows();
  expect([sub.name, sub.exits, sub.blocks.map(({ id }) => id)]).toEqual(["Quel souci", ["Écrire à l’équipe"], [200, 3, 4, 201]]);
  await look(page, info, "sous-parcours-fait-fr");
  // Appelé d'un autre bloc : la palette le propose par son nom.
  await page.locator("#bloc-2").click();
  await page.locator("#ajoute-2-1").click();
  await page.locator('[data-sorte="call"]').click();
  await page.locator("#ajouter-options").selectOption({ label: "Quel souci" });
  await page.locator("#ajouter-parmi button").click();
  await expect(page.locator("#fiche-203")).toBeVisible();
  expect([kept(203).flow, kept(2).skipped]).toEqual([2, 203]);
  // Deux « Annuler » : le bot d'avant, puis rétablir.
  await page.locator("#annuler").click();
  await expect(at(203)).toHaveCount(0);
  await page.locator("#annuler").click();
  await expect(at(3)).toBeVisible();
  expect(flows()).toEqual([{ id: 1, name: "Essai", kind: "default", blocks: expect.anything() }]);
  expect(kept(2).received).toBe(3);

  await speak(context, "ar");
  await page.goto("/bot");
  // Tout choisir : le Début reste.
  await at(1).focus();
  await page.keyboard.press("Control+a");
  await name.focus();
  await page.keyboard.type("كل شيء");
  await look(page, info, "sous-parcours-choix-ar");
  await page.keyboard.press("Enter");
  // Tout s'y finirait : la raison se lit, et laisser la fin dehors suffit.
  await expect(page.locator("#groupe-sous-nom-refus")).toContainText("كل شيء ينتهي");
  await look(page, info, "sous-parcours-refus-ar");
  await at(5).click({ modifiers: ["Shift"] });
  await expect(name).toHaveValue("كل شيء");
  await name.press("Enter");
  await expect(page.locator(".bloc")).toHaveCount(3);
  await expect(page.locator("#copie")).toContainText("أُنشئ المسار الفرعي");
  expect(flows()[1].exits?.length).toBe(1);
  await look(page, info, "sous-parcours-fait-ar");
  // Dans un sous-parcours, on ne le propose pas.
  await page.goto("/bot?flow=3");
  await at(2).click();
  await at(3).click({ modifiers: ["Shift"] });
  await expect(page.locator("#fiche-groupe")).toBeVisible();
  await expect(name).toHaveCount(0);
  expect(problems).toEqual(Array(2).fill(expect.stringContaining("422 (Unprocessable")));
});

test("ac_p5_t7_shape_changed_meanwhile_e2e", async ({ page, context }) => {
  // Le battement de présence se tait : il apprendrait parfois le changement avant le geste, et rien ne serait refusé.
  await page.route("**/bot/presence", (route) => route.fulfill({ status: 204 }));
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  const other = await context.newPage();
  await other.goto("/bot");
  await other.locator("#bloc-3").click();
  await link(other, 3, 0, "5");
  await expect(state(other)).toHaveText("Enregistré");
  await link(page, 3, 0, "");
  await expect(page.locator("#fiche-3")).toContainText("Le bot a changé entre-temps");
  await expect(suite(page, 3, 0)).toHaveValue("5");
  expect((kept(3).buttons as { next: number }[])[0].next).toBe(5);
  await link(page, 3, 0, "4");
  await expect(state(page)).toHaveText("Enregistré");
  expect((kept(3).buttons as { next: number }[])[0].next).toBe(4);
});

test("ac_p5_t7_several_blocks_refused_e2e", async ({ page }) => {
  const problems = listen(page);
  const at = (id: number) => page.locator(`#bloc-${id}`);
  const both = async () => {
    await at(3).click();
    await at(4).click({ modifiers: ["Shift"] });
    await expect(page.locator("#fiche-groupe-nom")).toHaveText("Blocs choisis : 2");
  };
  const moved = "Le bot a changé entre-temps. Voici la page à jour : recommencez si c’est encore utile.";
  await page.goto("/bot");
  // Un texte tapé, puis un geste sur le groupe aussitôt : il part avec ce que cette page vient d'écrire.
  await at(4).click();
  await field(page, 4, "text-fr").fill("Un autre texte.");
  await at(3).click({ modifiers: ["Shift"] });
  await page.locator("#double-groupe").click();
  await expect(at(201)).toBeVisible();
  expect(kept(201).text).toEqual({ fr: "Un autre texte." });
  // Changé par une autre personne : la raison est sous le bouton, « Voir » y mène ; un autre choix l'efface. Le battement de présence se
  // tait : il apprendrait parfois le changement avant le geste, et la page se mettrait à jour toute seule, sans rien refuser.
  await page.route("**/bot/presence", (route) => route.fulfill({ status: 204 }));
  await both();
  sql(`UPDATE bot_draft SET revision = revision + 1, plan = replace(plan, 'Quel souci', 'Quel sujet');`);
  await page.locator("#double-groupe").click();
  await expect(page.locator("#double-groupe-refus")).toHaveText(moved);
  await page.locator("#etat-voir").click();
  await expect(page.locator("#double-groupe")).toBeFocused();
  await at(5).click({ modifiers: ["Shift"] });
  await expect(page.locator("#double-groupe-refus")).toHaveCount(0);
  await expect(state(page)).toHaveText("Enregistré");
  // L'un des deux n'est plus là : le groupe se défait, et la page le dit quand même.
  await both();
  sql(`UPDATE bot_draft SET plan = regexp_replace(plan, '"(id|next)": ?4\\M', '"\\1": 240', 'g'), next_id = 241, revision = revision + 1;`);
  await page.locator("#retire-groupe").click();
  await expect(page.locator("#copie")).toHaveText(moved);
  await expect(page.locator("#reglage")).toBeHidden();
  await expect(at(3)).toHaveCount(1);
  // Dans la liste, une seule copie s'ouvre ; la vue changée ne prend pas le clavier.
  await at(3).click();
  await at(240).click({ modifiers: ["Shift"] });
  await page.keyboard.press("Control+c");
  await page.locator('[data-vue="plan"]').focus();
  await page.keyboard.press("Enter");
  await expect(page.locator('[data-vue="plan"]')).toBeFocused();
  await expect(page.locator("#reglage")).toBeHidden();
  await page.locator('#plan [data-montre][data-bloc="1"]').first().focus();
  await page.keyboard.press("Control+v");
  await expect(page.locator("#fiche-241")).toBeFocused();
  expect(await page.locator(".bloc[data-groupe]").count()).toBe(0);
  await page.locator('[data-vue="dessin"]').click();
  // Le cadre : Échap l'abandonne.
  await page.locator("#zoom-fit").click();
  const stage = (await page.locator("#toile").boundingBox())!;
  await page.keyboard.down("Shift");
  await page.mouse.move(stage.x + 10, stage.y + 10);
  await page.mouse.down();
  await page.mouse.move(stage.x + stage.width - 30, stage.y + stage.height - 90, { steps: 3 });
  await expect(page.locator(".lasso")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator(".lasso")).toHaveCount(0);
  await page.mouse.up();
  await page.keyboard.up("Shift");
  expect(await page.locator(".bloc[data-groupe]").count()).toBe(0);
  expect(problems).toEqual(Array(2).fill(expect.stringContaining("409 (Conflict)")));
});

/** Chaque enregistrement attend `release` : ce que la personne fait pendant ce temps se voit. */
async function held(page: Page) {
  let release = () => {};
  const open = new Promise<void>((done) => { release = done; });
  await page.route("**/bot", async (route) => {
    if (route.request().method() === "POST") await open;
    await route.continue();
  });
  return release;
}
const gestures = () => sql("SELECT count(*) FROM bot_draft_ops");

test("ac_p5_t7_slow_answers_never_disturb_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  let release = await held(page);
  // Entrée deux fois : un seul bloc, et rien ne reste « pas enregistré ».
  await page.locator("#fiche-4 [data-ajoute]").click();
  await page.locator("#ajouter [data-sorte='video']").click();
  await page.keyboard.type("https://youtu.be/dQw4w9_Wg-Q");
  await page.keyboard.press("Enter");
  await page.keyboard.press("Enter");
  // Fermée, puis rouverte pour une autre sortie : la réponse ne ferme pas celle-ci.
  await page.keyboard.press("Escape");
  await page.locator("#bloc-3").click();
  await page.locator("#ajoute-3-1").click();
  release();
  await expect(page.locator("#bloc-200")).toBeVisible();
  await expect(state(page)).toHaveText("Enregistré");
  await expect(page.locator("#ajouter")).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(page.locator("#ajoute-3-1")).toBeFocused();
  expect(gestures()).toBe("1");
  // Le clavier reste où l'on écrit quand la réponse d'un ajout arrive ; un double clic ne retire qu'un bloc.
  await page.unrouteAll();
  release = await held(page);
  await page.locator("#ajoute-3-1").click();
  await page.locator("#ajouter [data-sorte='message']").click();
  await field(page, 3, "text-fr").click();
  await page.keyboard.press("End");
  release();
  await expect(page.locator("#bloc-201")).toBeVisible();
  await expect(field(page, 3, "text-fr")).toBeFocused();
  await page.locator("#bloc-201").click();
  await page.unrouteAll();
  release = await held(page);
  await page.locator("#retire-201").dblclick();
  release();
  await expect(page.locator("#bloc-201")).toHaveCount(0);
  await expect(state(page)).toHaveText("Enregistré");
  expect(gestures()).toBe("3");
});

test("ac_p5_t7_one_refusal_keeps_the_others_e2e", async ({ page }, info) => {
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  let calls = 0;
  let release = () => {};
  const open = new Promise<void>((done) => { release = done; });
  await page.route("**/bot", async (route) => {
    calls += 1;
    if (calls > 1) return route.continue();
    await open;
    return route.fulfill({ status: 422, contentType: "text/plain; charset=utf-8", body: "Le chemin deviendrait trop long." });
  });
  await link(page, 3, 0, "5");
  await link(page, 3, 1, "4");
  await field(page, 3, "button-1-en").fill("Other");
  await field(page, 3, "button-1-en").press("Tab");
  release();
  await expect(page.locator("#suite-3-0-refus")).toContainText("trop long");
  await expect(suite(page, 3, 0)).toHaveValue("4");
  await expect.poll(gestures).toBe("2");
  await expect(suite(page, 3, 1)).toHaveValue("4");
  // Les gestes suivants sont gardés, et la raison du refus se lit encore.
  await expect(state(page)).toHaveText("Pas enregistré : lisez le message affiché");
  await expect(page.locator("#suite-3-0-refus")).toBeVisible();
  await look(page, info, "refus-relier");
  await page.locator("#bloc-4").click();
  await page.locator("#etat-voir").click();
  await expect(suite(page, 3, 0)).toBeFocused();
  await link(page, 3, 0, "5");
  await expect(state(page)).toHaveText("Enregistré");
  expect((kept(3).buttons as { next: number }[]).map(({ next }) => next)).toEqual([5, 4]);
});

test("ac_p5_t7_way_chosen_with_arrows_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await suite(page, 3, 1).focus();
  // De « Écrire à l'équipe » à « À relier », ligne par ligne : seul le choix fini compte.
  await page.keyboard.press("Home");
  await expect(suite(page, 3, 1)).toHaveValue("");
  await page.keyboard.press("ArrowDown");
  await expect(suite(page, 3, 1)).toHaveValue("4");
  await page.waitForTimeout(300);
  expect(gestures()).toBe("0");
  await page.keyboard.press("Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await expect(suite(page, 3, 1)).toBeFocused();
  await page.keyboard.press("Home");
  await page.keyboard.press("Tab");
  await expect.poll(gestures).toBe("2");
  expect((kept(3).buttons as { next: number | null }[])[1].next).toBeNull();
});

test("ac_p5_t7_undo_from_the_page_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  await page.goto("/bot");
  const [undo, redo] = [page.getByRole("button", { name: "Annuler", exact: true }), page.getByRole("button", { name: "Rétablir", exact: true })];
  await expect(undo).toBeDisabled();
  await page.locator("#bloc-4").click();
  // Taper puis cliquer « Annuler » : c'est ce texte-là qui s'annule, une fois gardé.
  await field(page, 4, "text-fr").fill("Un.");
  await field(page, 4, "text-fr").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await field(page, 4, "text-fr").fill("Deux.");
  await undo.click();
  await expect(state(page)).toHaveText("Annulé");
  expect(kept(4).text).toEqual({ fr: "Un." });
  await expect(field(page, 4, "text-fr")).toHaveValue(/^Un\./);
  await expect(undo).toBeFocused();
  // Au clavier, deux fois de suite, depuis le dessin ; le bloc touché s'ouvre.
  await page.locator("#bloc-2").click();
  await page.keyboard.press("Control+z");
  await expect(page.locator("#fiche-4")).toBeVisible();
  expect(kept(4).text).toEqual({ fr: "Ouvrez votre profil." });
  await expect(undo).toBeDisabled();
  await look(page, info, "annuler");
  await page.keyboard.press("Control+Shift+Z");
  await page.keyboard.press("Control+y");
  await expect(redo).toBeDisabled();
  await expect(state(page)).toHaveText("Rétabli");
  expect(kept(4).text).toEqual({ fr: "Deux." });
  // Un texte refusé n'est pas écrit : « Annuler » ne défait pas le geste d'avant à sa place.
  await field(page, 4, "text-fr").fill("Voir www.exemple.org");
  await undo.click();
  await expect(page.locator("#champ-4-text-fr-refus")).toBeVisible();
  await expect(state(page)).toContainText("Pas enregistré");
  expect(kept(4).text).toEqual({ fr: "Deux." });
  // Dans un texte en cours, Ctrl Z reste celui du navigateur.
  await field(page, 4, "text-fr").press("Control+z");
  expect(kept(4).text).toEqual({ fr: "Deux." });
  await field(page, 4, "text-fr").fill("Deux.");
  await field(page, 4, "text-fr").blur();
  // Un bloc retiré revient avec ses liens.
  await page.getByRole("button", { name: "Retirer ce bloc" }).click();
  await expect(page.locator("#bloc-4")).toHaveCount(0);
  await undo.click();
  await expect(page.locator("#fiche-4")).toBeVisible();
  expect((kept(3).buttons as { next: number }[])[0].next).toBe(4);
  // Le dernier geste d'une autre personne se refuse avec son nom, dans les trois langues.
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('0190a8f0-0000-7000-8000-0000000000e9', 'samira@example.org', 'Samira', 'agent') ON CONFLICT DO NOTHING;
    UPDATE bot_draft_ops SET author_id = '0190a8f0-0000-7000-8000-0000000000e9';`);
  for (const lang of ["fr", "ar"]) {
    await speak(context, lang);
    await page.goto("/bot");
    await page.locator("#annuler").click();
    await expect(page.locator("#annuler-refus")).toContainText("Samira");
    await look(page, info, `annuler-refus-${lang}`);
  }
  expect(problems.filter((said) => !said.includes("422"))).toEqual([]);
});

test("ac_p5_t7_rework_the_buttons_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  const sheet = page.locator("#fiche-3");
  const labels = () => (kept(3).buttons as { label: { fr?: string }; next: number | null }[]).map(({ label, next }) => `${label.fr ?? ""}>${next ?? ""}`);
  await expect(sheet.getByRole("button", { name: "Retirer ce bouton" })).toHaveCount(0);
  // Ajouté, il s'écrit tout de suite.
  await sheet.getByRole("button", { name: "Ajouter un bouton" }).click();
  await expect(field(page, 3, "button-2-fr")).toBeFocused();
  await page.keyboard.type("Horaires");
  // Un texte pas encore quitté, puis « Monter » : gardé d'abord, déplacé ensuite ; le clavier suit le bouton.
  await sheet.getByRole("group", { name: "Bouton 3" }).getByRole("button", { name: "Monter ce bouton" }).click();
  await expect(field(page, 3, "button-1-fr")).toHaveValue("Horaires");
  await expect(state(page)).toHaveText("Enregistré");
  expect(labels()).toEqual(["Compte>4", "Horaires>", "Autre>5"]);
  await expect(page.locator("#monte-3-1")).toBeFocused();
  await look(page, info, "boutons");
  await page.keyboard.press("Enter");
  await expect(page.locator("#descend-3-0")).toBeFocused();
  expect(labels()).toEqual(["Horaires>", "Compte>4", "Autre>5"]);
  // Un texte refusé suit son bouton.
  await field(page, 3, "button-1-fr").fill("a@exemple.org");
  await page.locator("#descend-3-1").click();
  await expect(field(page, 3, "button-2-fr")).toHaveValue("a@exemple.org");
  await expect(page.locator("#champ-3-button-2-fr-refus")).toBeVisible();
  await expect(field(page, 3, "button-1-fr")).toHaveValue("Autre");
  expect(labels()).toEqual(["Horaires>", "Autre>5", "Compte>4"]);
  await field(page, 3, "button-2-fr").fill("Compte");
  await field(page, 3, "button-2-fr").blur();
  await page.locator("#ote-3-0").click();
  await expect(page.locator("#ote-3-0")).toHaveCount(0);
  await expect(sheet).toBeFocused();
  expect(labels()).toEqual(["Autre>5", "Compte>4"]);
  await page.keyboard.press("Control+z");
  await expect(field(page, 3, "button-0-fr")).toHaveValue("Horaires");
  // Neuf boutons : on dit pourquoi l'on n'en ajoute plus.
  for (let n = 4; n <= 9; n += 1) {
    await sheet.getByRole("button", { name: "Ajouter un bouton" }).click();
    await expect(field(page, 3, `button-${n - 1}-fr`)).toBeFocused();
  }
  await expect(sheet).toContainText("Ce bloc a tous les boutons permis.");
  await expect(sheet.getByRole("button", { name: "Ajouter un bouton" })).toHaveCount(0);
  await speak(context, "ar");
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await look(page, info, "boutons-ar");
  expect(problems.filter((said) => !said.includes("422"))).toEqual([]);
});

test("ac_p5_t7_undo_never_goes_too_far_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await link(page, 3, 1, "4");
  await expect(state(page)).toHaveText("Enregistré");
  // Une espace de trop ne s'enregistre pas : « Annuler », demandé pour elle, ne défait pas le lien d'avant.
  await field(page, 3, "button-0-fr").fill("Compte ");
  await page.locator("#annuler").click();
  await expect(field(page, 3, "button-0-fr")).toHaveValue("Compte");
  await expect(state(page)).toHaveText("Enregistré");
  expect(gestures()).toBe("1");
  // Ctrl Z gardé enfoncé dans un texte s'arrête au texte ; Ctrl Y y remet la saisie.
  await field(page, 3, "text-en").click();
  await page.keyboard.type("Thanks");
  for (let n = 0; n < 9; n += 1) await page.keyboard.press("Control+z");
  await expect(field(page, 3, "text-en")).toHaveValue("");
  for (let n = 0; n < 9; n += 1) await page.keyboard.press("Control+y");
  await expect(field(page, 3, "text-en")).toHaveValue("Thanks");
  expect(gestures()).toBe("1");
  await field(page, 3, "text-en").fill("");
  // La réponse d'un « Annuler » ne prend pas le clavier à qui s'est remis à écrire.
  const release = await held(page);
  await page.locator("#annuler").click();
  await field(page, 3, "text-ar").click();
  release();
  await expect(state(page)).toHaveText("Annulé");
  await expect(field(page, 3, "text-ar")).toBeFocused();
  expect((kept(3).buttons as { next: number }[])[1].next).toBe(5);
});

test("ac_p5_t7_double_click_moves_one_button_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  for (const [n, name] of [[2, "Trois"], [3, "Quatre"]] as const) {
    await page.locator("#bouton-plus-3").click();
    await expect(field(page, 3, `button-${n}-fr`)).toBeFocused();
    await page.keyboard.type(name);
    await page.keyboard.press("Tab");
    await expect(state(page)).toHaveText("Enregistré");
  }
  const labels = () => (kept(3).buttons as { label: { fr: string } }[]).map(({ label }) => label.fr);
  let release = await held(page);
  await page.locator("#ote-3-1").dblclick();
  release();
  await expect(page.locator("#ote-3-3")).toHaveCount(0);
  await expect(state(page)).toHaveText("Enregistré");
  expect(labels()).toEqual(["Compte", "Trois", "Quatre"]);
  await page.unrouteAll();
  release = await held(page);
  await page.locator("#monte-3-2").dblclick();
  release();
  await expect(field(page, 3, "button-1-fr")).toHaveValue("Quatre");
  await expect(state(page)).toHaveText("Enregistré");
  expect(labels()).toEqual(["Compte", "Quatre", "Trois"]);
});

test("ac_p5_t7_choose_what_a_block_shows_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const [access, times, lists] = ["01", "02", "03"].map((n) => `0190a8f0-0000-7000-8000-0000000007${n}`);
  sql(`INSERT INTO responses (id, title, scope, owner_id, verified_at, created_at) VALUES ('${access}', 'Réactiver une clé perdue', 'public', '${agent}', now(), now()), ('${times}', 'Corriger les horaires', 'public', '${agent}', now(), now()) ON CONFLICT DO NOTHING;
    INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at) VALUES ('${access}', 'fr', 1, 'Ouvrez votre compte.', '${agent}', now()), ('${times}', 'fr', 1, 'Ouvrez les réglages.', '${agent}', now()) ON CONFLICT DO NOTHING;
    INSERT INTO bot_lists (id, name, created_at) VALUES ('${lists}', 'Idées', now()) ON CONFLICT DO NOTHING;`);
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await link(page, 3, 0, "");
  await expect(state(page)).toHaveText("Enregistré");
  const palette = page.getByRole("dialog", { name: "Ajouter un bloc" });
  const add = page.locator("#fiche-3").getByRole("button", { name: "Ajouter un bloc ici" });
  await add.first().click();
  await palette.getByRole("button", { name: /^Réponse/ }).click();
  // Chercher sans accent, puis Entrée depuis le champ.
  const options = palette.getByRole("listbox");
  await expect(options.getByRole("option", { name: "Corriger les horaires" })).toBeAttached();
  await palette.getByLabel("Chercher").fill("zzz");
  await expect(palette).toContainText("Aucun");
  await expect(options).toBeHidden();
  await palette.getByLabel("Chercher").fill("reactiver cle");
  await expect(options.getByRole("option")).toHaveCount(1);
  await look(page, info, "choisir");
  await page.keyboard.press("Enter");
  await expect(palette).toBeHidden();
  await expect(page.locator("#fiche-200")).toBeVisible();
  await expect(page.locator("#bloc-200")).toContainText("Réactiver une clé perdue");
  expect(kept(200)).toEqual({ id: 200, type: "answer", response: access });
  // Une autre réponse pour ce bloc : celle d'aujourd'hui est déjà désignée.
  const swap = page.locator("#fiche-200").getByRole("button", { name: "Choisir autre chose" });
  await swap.click();
  const other = page.getByRole("dialog", { name: "Choisir autre chose" });
  await expect(other.getByRole("listbox")).toHaveValue(access);
  // Archivée pendant que la fenêtre est ouverte : refusé, avec sa raison, et la fenêtre reste.
  sql(`UPDATE responses SET archived_at = now() WHERE id = '${times}';`);
  await other.getByRole("listbox").selectOption(times);
  await other.getByRole("button", { name: "Choisir", exact: true }).click();
  await expect(other).toContainText("Ce choix n’est plus disponible");
  sql(`UPDATE responses SET archived_at = NULL WHERE id = '${times}';`);
  await other.getByRole("button", { name: "Choisir", exact: true }).click();
  await expect(other).toBeHidden();
  await expect(page.locator("#bloc-200")).toContainText("Corriger les horaires");
  await expect(swap).toBeFocused();
  // En arabe : un classement entre deux blocs, une liste au bout.
  await speak(context, "ar");
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await page.locator("#fiche-3 [data-ajoute]").nth(1).click();
  await expect(page.locator("#ajouter [data-sorte=list]")).toBeHidden();
  await page.locator("#ajouter [data-sorte=mark]").click();
  await page.locator("#ajouter-options").selectOption("priority:high");
  await look(page, info, "choisir-ar");
  await page.locator("#ajouter-parmi button").click();
  await expect(page.locator("#fiche-201")).toBeVisible();
  expect(kept(201)).toEqual({ id: 201, type: "mark", priority: "high", next: 5 });
  expect(problems.filter((said) => !said.includes("422"))).toEqual([]);
});

test("ac_p5_t7_choice_changed_meanwhile_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await page.locator("#ajoute-4-0").click();
  await page.locator("#ajouter [data-sorte=mark]").click();
  await page.locator("#ajouter-options").selectOption("priority:high");
  // Entrée gardée enfoncée : un seul bloc.
  const release = await held(page);
  await page.locator("#ajouter-options").press("Enter");
  await page.locator("#ajouter-options").press("Enter");
  release();
  await expect(page.locator("#fiche-200")).toBeVisible();
  await expect(state(page)).toHaveText("Enregistré");
  expect(gestures()).toBe("1");
  await page.unrouteAll();
  // Changé par une autre personne pendant que la fenêtre est ouverte : dit une fois, puis le choix passe.
  const [swap, options] = [page.locator("#autre-200"), page.locator("#ajouter-options")];
  await swap.click();
  await expect(options).toHaveValue("priority:high");
  sql("UPDATE bot_draft SET plan = replace(plan, '\"high\"', '\"low\"'), revision = revision + 1;");
  await options.selectOption("priority:urgent");
  await options.press("Enter");
  await expect(page.locator("#ajouter")).toContainText("Le bot a changé entre-temps");
  await options.press("Enter");
  await expect(page.locator("#ajouter")).toBeHidden();
  await expect(swap).toBeFocused();
  expect(kept(200).priority).toBe("urgent");
  // Session finie : la fenêtre le dit, au lieu d'inviter à réessayer sans fin.
  await page.route("**/bot/choices*", (route) => route.fulfill({ status: 401, contentType: "text/plain", body: "" }));
  await swap.click();
  await expect(page.locator("#ajouter")).toContainText("Votre session est finie");
});

test("ac_p5_t7_image_sent_from_a_block_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  // Un carré uni, et sa copie déjà faite : la préparation (`render`) a ses propres essais.
  const png = "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR4nGNQd36CFTEMLQkA2XxNwe5yRSEAAAAASUVORK5CYII=";
  const settle = (how: string) => sql(`UPDATE article_images SET source = NULL, settled_at = now(), ${how} WHERE state = 'pending';`);
  const copied = `state = 'ready', png = decode('${png}', 'base64'), width = 8, height = 8`;
  sql("DELETE FROM article_images;");
  const file = (name: string, mimeType: string, content: string) => ({ name, mimeType, buffer: Buffer.from(content, "base64") });
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await page.locator("#ajoute-4-0").click();
  const palette = page.locator("#ajouter");
  await palette.locator("[data-sorte=image]").click();
  const input = palette.getByLabel("Fichier de l’image");
  await expect(input).toBeFocused();
  // Rien de choisi, puis pas une image : dit sur place, rien d'ajouté.
  const send = palette.getByRole("button", { name: "Envoyer l’image" });
  await send.click();
  await expect(palette).toContainText("Choisissez un fichier.");
  await input.setInputFiles(file("texte.png", "image/png", "bm9u"));
  await expect(palette).not.toContainText("Choisissez un fichier.");
  await send.click();
  await expect(palette).toContainText("n’est pas une image");
  await input.setInputFiles(file("secret.png", "image/png", png));
  await look(page, info, "image-envoi");
  await send.click();
  await send.click();
  await expect(palette).toContainText("Préparation de l’image");
  expect(gestures()).toBe("0");
  settle("state = 'refused', refusal = 'unreadable'");
  await expect(palette).toContainText("Cette image ne se lit pas");
  await send.click();
  await expect(palette).toContainText("Préparation de l’image");
  settle(copied);
  await expect(palette).toBeHidden();
  // Le bloc s'ouvre sur sa description, l'image au-dessus de son bouton.
  await expect(field(page, 200, "label-fr")).toBeFocused();
  await page.keyboard.type("Écran noir");
  await page.keyboard.press("Control+s");
  await expect(state(page)).toHaveText("Enregistré");
  expect(kept(200)).toMatchObject({ type: "image", text: { fr: "Écran noir" }, next: 5 });
  const shown = page.locator("#fiche-200 img");
  await expect.poll(() => shown.evaluate((img: HTMLImageElement) => img.naturalWidth)).toBe(8);
  await look(page, info, "image");
  // Session finie, puis retrouvée dans un autre onglet : la fenêtre le dit, puis le même envoi passe avec le jeton du jour.
  const swap = page.locator("#autre-200");
  await swap.click();
  await expect(input).toHaveAttribute("aria-describedby", "ajouter-image-aide");
  await input.setInputFiles(file("b.png", "image/png", png));
  for (const [status, said] of [[401, "Votre session est finie"], [429, "D’autres envois sont en cours"], [413, "dépasse 10 Mio"], [409, "permis par personne"]] as const) {
    await page.route("**/kb/images", (route) => route.fulfill({ status, body: status === 409 ? "person" : "" }), { times: 1 });
    await send.click();
    await expect(palette).toContainText(said);
  }
  await page.route("**/kb/images", (route) => route.abort(), { times: 1 });
  await send.click();
  await expect(palette).toContainText("L’image n’est pas partie");
  await page.evaluate(() => { document.querySelector<HTMLMetaElement>('meta[name="csrf-token"]')!.content = "vieux"; });
  await send.click();
  await expect(palette).toContainText("Préparation de l’image");
  // Session finie pendant la préparation ; puis un autre fichier choisi en route : le premier ne part pas dans le bot.
  await page.route("**/kb/images/*", (route) => route.fulfill({ status: 401, body: "" }), { times: 1 });
  await expect(palette).toContainText("Votre session est finie");
  await send.click();
  await expect(palette).toContainText("Préparation de l’image");
  await input.setInputFiles(file("c.png", "image/png", png));
  await expect(palette).not.toContainText("Préparation de l’image");
  settle(copied);
  await page.waitForTimeout(2_000);
  await expect(palette).toBeVisible();
  expect(gestures()).toBe("2");
  await page.keyboard.press("Escape");
  // Fermée pendant l'envoi : rien n'est ajouté.
  await swap.click();
  await input.setInputFiles(file("b.png", "image/png", png));
  await send.click();
  await expect(palette).toContainText("Préparation de l’image");
  await page.keyboard.press("Escape");
  settle(copied);
  await expect(swap).toBeFocused();
  await page.waitForTimeout(2_000);
  expect(gestures()).toBe("2");
  const first = kept(200).image;
  // Une autre image, en arabe : le reste du bloc ne change pas.
  await speak(context, "ar");
  await page.goto("/bot?open=200");
  await page.locator("#bloc-200").click();
  await swap.click();
  await palette.locator("input[type=file]").setInputFiles(file("c.png", "image/png", png));
  await look(page, info, "image-ar");
  await palette.locator("#ajouter-image button").click();
  await expect(palette).toContainText("جارٍ تجهيز");
  settle(copied);
  await expect(palette).toBeHidden();
  await expect(swap).toBeFocused();
  expect(kept(200).image).not.toBe(first);
  expect(kept(200)).toMatchObject({ text: { fr: "Écran noir" }, next: 5 });
  expect(problems.filter((said) => !/ (415|401|409|429|413|403) |ERR_FAILED/.test(said))).toEqual([]);
});

const offset = (id: number) => sql(`SELECT x || ',' || y FROM bot_layout WHERE block = ${id}`);
/** Place du bloc ; attend qu'il soit là : après un geste, la page redessine et il manque un instant. */
async function box(page: Page, id: number) {
  let found = await page.locator(`#bloc-${id}`).boundingBox();
  await expect.poll(async () => (found = await page.locator(`#bloc-${id}`).boundingBox())).not.toBeNull();
  return found!;
}
async function drag(page: Page, id: number, by: [number, number], drop = true) {
  const { x, y } = await box(page, id);
  await page.mouse.move(x + 40, y + 12);
  await page.mouse.down();
  for (const part of [0.3, 0.7, 1]) await page.mouse.move(x + 40 + by[0] * part, y + 12 + by[1] * part);
  if (drop) await page.mouse.up();
}

test("ac_p5_t7_block_dragged_elsewhere_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  await page.goto("/bot");
  // Toute la largeur au dessin ; gardé d'une page à l'autre.
  await page.locator("#apercu-ferme").click();
  await expect(page.locator(".visiteur")).toBeHidden();
  await page.locator("#zoom-in").click();
  const zoom = (Number.parseInt((await page.locator("#zoom").textContent())!, 10)) / 100;
  const [start, still] = [await box(page, 4), await box(page, 2)];
  // Pendant le geste, le bloc et ses liens suivent ; Échap le remet, sans rien envoyer.
  const wire = page.locator('.liens [data-de="4"]');
  const before = await wire.getAttribute("d");
  await drag(page, 4, [30, 100], false);
  await expect(page.locator("#bloc-4")).toHaveAttribute("data-tire", "");
  expect(await wire.getAttribute("d")).not.toBe(before);
  await page.keyboard.press("Escape");
  await page.mouse.up();
  expect(await box(page, 4)).toEqual(start);
  expect(sql("SELECT count(*) FROM bot_layout")).toBe("0");
  // Posé : gardé, au même endroit de l'écran, sur une grille de 8 ; le bot n'a pas changé, et la fiche ne s'ouvre pas.
  await drag(page, 4, [30, 100]);
  await expect(state(page)).toHaveText("Enregistré");
  const [dx, dy] = offset(4).split(",").map(Number);
  expect([dx % 8, dy % 8, Math.abs(dx - 30 / zoom) <= 4, Math.abs(dy - 100 / zoom) <= 4]).toEqual([0, 0, true, true]);
  const moved = await box(page, 4);
  expect(Math.abs(moved.x - start.x - dx * zoom) + Math.abs(moved.y - start.y - dy * zoom)).toBeLessThan(3);
  expect(Math.abs((await box(page, 2)).x - still.x)).toBeLessThan(3);
  expect(gestures()).toBe("0");
  await expect(page.locator("#reglage")).toBeHidden();
  await look(page, info, "deplacer");
  // Plus haut que tout le reste, puis rechargé : la même place.
  await drag(page, 4, [0, -260]);
  await expect(state(page)).toHaveText("Enregistré");
  const high = offset(4);
  await page.reload();
  expect(Number(high.split(",")[1])).toBeLessThan(-100);
  expect((await box(page, 4)).y).toBeLessThan((await box(page, 3)).y);
  // « Annuler » rend les places une à une, sans toucher au bot ; ensuite, le bot lui-même.
  await drag(page, 4, [0, 60]);
  await expect(state(page)).toHaveText("Enregistré");
  await page.locator("#bloc-3").focus();
  await page.keyboard.press("Control+z");
  await expect(state(page)).toHaveText("Annulé");
  expect(offset(4)).toBe(high);
  await expect(page.locator("#annuler")).toBeDisabled();
  // Un clic ouvre toujours la fiche ; relié autrement, le bloc garde son écart.
  await page.locator("#bloc-4").click();
  await expect(page.locator("#fiche-4")).toBeVisible();
  await link(page, 4, 0, "");
  await expect(state(page)).toHaveText("Enregistré");
  expect(offset(4)).toBe(high);
  // « Ranger », puis « Annuler ».
  await page.locator("#ranger").click();
  await expect(page.locator("#ranger")).toBeHidden();
  expect(offset(4)).toBe("");
  await page.locator("#annuler").click();
  await expect(page.locator("#ranger")).toBeVisible();
  expect(offset(4)).toBe(high);
  await page.locator("#annuler").click();
  await expect.poll(() => kept(4).next).toBe(5);
  // Une réponse arrive pendant que l'on tient un autre bloc, et une touche est enfoncée : il est lâché, rien n'est inventé.
  await page.goto("/bot");
  const release = await held(page);
  await page.locator("#bloc-4").focus();
  await page.keyboard.press("Alt+ArrowDown");
  await page.waitForTimeout(700);
  await drag(page, 2, [0, 90], false);
  await page.keyboard.press("Shift");
  release();
  await expect(state(page)).toHaveText("Enregistré");
  await page.mouse.up();
  await page.waitForTimeout(100);
  expect(offset(2)).toBe("");
  await expect(page.locator("#bloc-2")).toHaveAttribute("data-dy", "0");
  const natural = await page.locator("#bloc-2").getAttribute("data-y");
  expect(await page.locator("#bloc-2").evaluate((block) => block.style.top)).toBe(`${natural}px`);
  await page.locator("#annuler").click();
  await expect.poll(() => offset(4)).toBe(high);
  // En arabe, le même écart, retourné.
  await speak(context, "ar");
  await page.goto("/bot");
  const right = await box(page, 4);
  await drag(page, 4, [-48, 0]);
  await expect(state(page)).toHaveText("تم الحفظ");
  expect(Number(offset(4).split(",")[0])).toBeGreaterThan(Number(high.split(",")[0]));
  expect(Math.abs((await box(page, 4)).x - right.x + 48)).toBeLessThan(6);
  await look(page, info, "deplacer-ar");
  expect(problems).toEqual([]);
});

test("ac_p5_t7_link_dragged_to_a_block_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const pull = async (from: number, rank: number, to: [number, number]) => {
    await page.locator(`#bloc-${from}`).hover();
    const plus = (await page.locator(`#bloc-${from} [data-ajoute][data-rang="${rank}"]`).boundingBox())!;
    await page.mouse.move(plus.x + 8, plus.y + 8);
    await page.mouse.down();
    await page.mouse.move(plus.x + 20, plus.y + 20);
    await page.mouse.move(...to, { steps: 5 });
  };
  const middle = async (id: number): Promise<[number, number]> => {
    const { x, y, width, height } = await box(page, id);
    return [x + width / 2, y + height / 2];
  };
  await page.goto("/bot");
  await page.locator("#zoom-fit").click();
  // Le lien suit la souris ; ce qui tournerait en rond s'efface, et le bloc visé se montre.
  await pull(3, 0, await middle(5));
  await expect(page.locator(".liens [data-neuf]")).toHaveCount(1);
  await expect(page.locator("#bloc-5")).toHaveAttribute("data-vise", "");
  await expect(page.locator(".bloc[data-refuse]")).toHaveCount(2);
  const drawn = (await page.locator(".liens [data-neuf]").boundingBox())!;
  expect(drawn.y).toBeGreaterThan((await box(page, 3)).y);
  await look(page, info, "glisser-lien");
  await page.mouse.up();
  await expect(state(page)).toHaveText("Enregistré");
  expect(gestures()).toBe("1");
  await expect(page.locator("#suite-3-0")).toHaveValue("5");
  await expect(page.locator("#ajouter")).toBeHidden();
  await expect(page.locator("#reglage")).toBeHidden();
  // Lâché dans le vide, sur un bloc d'où l'on vient, ou abandonné par Échap : rien.
  await pull(3, 0, [(await middle(3))[0], (await box(page, 3)).y - 60]);
  await page.mouse.up();
  await pull(3, 0, await middle(2));
  await page.mouse.up();
  await pull(3, 0, await middle(4));
  await page.keyboard.press("Escape");
  await page.mouse.up();
  await expect(page.locator(".liens [data-neuf], .bloc[data-refuse], .bloc[data-vise]")).toHaveCount(0);
  expect(gestures()).toBe("1");
  // Un simple clic ouvre toujours la palette.
  await page.locator("#bloc-3").hover();
  await page.locator('#bloc-3 [data-ajoute][data-rang="0"]').click();
  await expect(page.locator("#ajouter")).toBeVisible();
  await page.keyboard.press("Escape");
  await page.locator("#annuler").click();
  await expect(page.locator("#suite-3-0")).toHaveValue("4");
  // Un clic qui tremble reste un clic.
  await page.locator("#bloc-3").hover();
  const plus = (await page.locator('#bloc-3 [data-ajoute][data-rang="0"]').boundingBox())!;
  await page.mouse.move(plus.x + 3, plus.y + 3);
  await page.mouse.down();
  await page.mouse.move(plus.x + 9, plus.y + 8, { steps: 3 });
  await page.mouse.up();
  await expect(page.locator("#ajouter")).toBeVisible();
  await page.keyboard.press("Escape");
  // Refusé par le serveur, panneau fermé : le lien reste où il était, et l'état dit où lire pourquoi.
  await page.route("**/bot", (route) => (route.request().method() === "POST" ? route.fulfill({ status: 422, contentType: "text/plain; charset=utf-8", body: "Chemin trop long." }) : route.continue()));
  await pull(3, 0, await middle(5));
  await page.mouse.up();
  await expect(page.locator("#etat-voir")).toBeVisible();
  await expect(page.locator("#suite-3-0")).toHaveValue("4");
  await page.unroute("**/bot");
  await page.goto("/bot");
  // Une réponse arrive pendant que l'on tire un lien : il est lâché, sans rien relier.
  const release = await held(page);
  await page.locator("#bloc-4").focus();
  await page.keyboard.press("Alt+ArrowDown");
  await page.waitForTimeout(700);
  await pull(3, 1, await middle(4));
  await page.keyboard.press("Shift");
  release();
  await expect(state(page)).toHaveText("Enregistré");
  await page.mouse.up();
  await expect(page.locator(".liens [data-neuf], .bloc[data-refuse], .bloc[data-vise], .toile[data-tire]")).toHaveCount(0);
  await expect(page.locator("#suite-3-1")).toHaveValue("5");
  await page.locator("#annuler").click();
  await expect.poll(() => offset(4)).toBe("");
  // En arabe, de droite à gauche ; près du bord, le dessin défile.
  await speak(context, "ar");
  await page.goto("/bot");
  await page.locator("#zoom-in").click();
  await page.locator("#zoom-in").click();
  await page.locator("#zoom-in").click();
  await page.locator("#bloc-3").scrollIntoViewIfNeeded();
  const stage = (await page.locator("#toile").boundingBox())!;
  const scrolled = () => page.locator("#toile").evaluate((toile) => toile.scrollLeft);
  const from = await scrolled();
  await pull(3, 0, [stage.x + 10, (await middle(3))[1]]);
  await expect.poll(scrolled).toBeLessThan(from - 100);
  // Échap arrête tout, défilement compris.
  await page.keyboard.press("Escape");
  await page.mouse.up();
  const still = await scrolled();
  await page.waitForTimeout(200);
  expect(await scrolled()).toBe(still);
  await page.locator("#bloc-3").scrollIntoViewIfNeeded();
  await page.locator("#toile").evaluate((toile, left) => { toile.scrollLeft = left; }, from);
  await pull(3, 0, [stage.x + 10, (await middle(3))[1]]);
  await expect.poll(async () => (await box(page, 5)).x).toBeGreaterThan(stage.x + 30);
  await page.mouse.move(stage.x + stage.width / 2, stage.y + stage.height / 2);
  await page.mouse.move(...(await middle(5)), { steps: 3 });
  await page.mouse.up();
  await expect(state(page)).toHaveText("تم الحفظ");
  await expect(page.locator("#suite-3-0")).toHaveValue("5");
  expect(problems.filter((problem) => !problem.includes("status of 422"))).toEqual([]);
});

test("ac_p5_t7_move_without_dragging_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").focus();
  // Alt et les flèches, plusieurs fois : un seul envoi, le clavier reste sur le bloc ; un seul « Annuler » le remet.
  const release = await held(page);
  for (const key of ["ArrowDown", "ArrowDown", "ArrowRight"]) await page.keyboard.press(`Alt+${key}`);
  const shown = await box(page, 4);
  await page.keyboard.press("Control+z");
  await page.keyboard.press("Alt+ArrowUp");
  release();
  await expect.poll(() => offset(4)).toBe("0,-40");
  await expect(page.locator("#bloc-4")).toBeFocused();
  expect((await box(page, 4)).y).toBeLessThan(shown.y);
  // Deux blocs déplacés coup sur coup, deux « Annuler » : chacun revient, et le bot n'est pas touché.
  await page.locator("#bloc-4").click();
  await link(page, 4, 0, "");
  await expect(state(page)).toHaveText("Enregistré");
  const again = await held(page);
  await page.locator("#bloc-4").focus();
  await page.keyboard.press("Alt+ArrowDown");
  await page.locator("#bloc-2").focus();
  await page.keyboard.press("Alt+ArrowUp");
  await page.keyboard.press("Control+z");
  await page.keyboard.press("Control+z");
  again();
  await expect(state(page)).toHaveText("Annulé");
  await expect.poll(() => [offset(4), offset(2), gestures()]).toEqual(["0,-40", "", "1"]);
  await page.keyboard.press("Control+z");
  await expect(page.locator("#suite-4-0")).toHaveValue("5");
  await page.locator("#bloc-4").focus();
  // Sans Alt, les flèches suivent toujours les liens.
  await page.keyboard.press("ArrowRight");
  await expect(page.locator("#bloc-5")).toBeFocused();
  // Retiré par une autre personne pendant qu'on le déplace : dit, et l'écran se met à jour.
  await page.locator("#bloc-4").focus();
  sql(`UPDATE bot_draft SET plan = regexp_replace(plan, '"(id|next)": ?4\\M', '"\\1": 40', 'g'), next_id = 41, revision = revision + 1;`);
  await page.keyboard.press("Alt+ArrowUp");
  await expect(page.locator("#bloc-4")).toHaveCount(0);
  await expect(page.locator(".reculer")).toContainText("Le bot a changé entre-temps");
});

test("ac_p5_t7_start_from_nothing_e2e", async ({ page }, info) => {
  const problems = listen(page);
  // Un bot déjà en ligne un jour ne se recommence pas ; les versions des essais d'avant s'effacent sans leurs contrôles.
  sql("DELETE FROM bot_draft_ops; DELETE FROM bot_draft; SET session_replication_role = replica; DELETE FROM bot_versions;");
  await page.goto("/bot");
  await look(page, info, "bot-vide");
  await page.getByRole("button", { name: "Commencer un bot" }).click();
  // Un Début seul ; le premier bloc se pose sur sa sortie.
  await expect(page.locator(".bloc")).toHaveCount(1);
  await page.locator("#bloc-1").hover();
  await page.locator("#bloc-1 [data-ajoute]").click();
  await expect(page.locator('[data-sorte="call"], [data-sorte="end"]')).toHaveCount(0);
  await page.locator('[data-sorte="message"]').click();
  await expect(page.locator(".bloc")).toHaveCount(2);
  await expect(page.locator("#fiche-2 [data-champ]").first()).toBeFocused();
  await page.keyboard.type("Bonjour.");
  await page.locator("h1").click();
  await expect(state(page)).toHaveText("Enregistré");
  await look(page, info, "bot-commence");
  expect(problems).toEqual([]);
});

test("ac_p5_t7_call_a_sub_flow_e2e", async ({ page }, info) => {
  const sub = { id: 2, name: "Connexion", kind: "sub", exits: ["Réglé", "Pas réglé"], blocks: [{ id: 20, type: "start", next: null }] };
  sql(`UPDATE bot_draft SET next_flow = 3, plan = jsonb_insert(plan::jsonb, '{flows,1}', $sub$${JSON.stringify(sub)}$sub$)::text;`);
  const problems = listen(page);
  const add = async (from: number, rank: number, kind: string, name: string) => {
    await page.locator(`#bloc-${from}`).click();
    await page.locator(`#ajoute-${from}-${rank}`).click();
    await page.locator(`[data-sorte="${kind}"]`).click();
    await page.locator("#ajouter-options").selectOption({ label: name });
    await page.locator("#ajouter-parmi button").click();
    await expect(page.locator("#ajouter")).toBeHidden();
    await expect(state(page)).toHaveText("Enregistré");
  };
  await page.goto("/bot?flow=2");
  await add(20, 0, "end", "Réglé");
  // La fin se change après coup.
  await page.locator('[data-autre="end"]').click();
  await expect(page.locator("#ajouter-options option:checked")).toHaveText("Réglé");
  await page.locator("#ajouter-options").selectOption({ label: "Pas réglé" });
  await page.locator("#ajouter-parmi button").click();
  await expect(page.locator(".bloc").last()).toContainText("Pas réglé");
  await page.goto("/bot");
  await add(3, 0, "call", "Connexion");
  const card = page.locator('#bloc-201');
  await expect(card).toContainText("Connexion");
  await expect(card.locator("li")).toHaveCount(2);
  await look(page, info, "sous-parcours");
  // Un bloc se pose sur une de ses sorties comme sur celle d'un autre bloc.
  const way = page.locator("#suite-201-1");
  await card.click();
  await page.locator("#ajoute-201-1").click();
  await page.locator('[data-sorte="message"]').click();
  await expect(state(page)).toHaveText("Enregistré");
  await expect(way).not.toHaveValue("");
  await page.locator("#annuler").click();
  await expect(way).toHaveValue("");
  // La première devient une autre sortie pendant que l'on choisit quoi poser : rien ne se pose sur celle qui a pris ce rang.
  await page.locator("#ajoute-201-0").click();
  await page.locator('[data-sorte="link"]').click();
  await page.locator("#ajouter-adresse").fill("https://site.example.org/fr");
  sql(`UPDATE bot_draft SET revision = revision + 1, plan = replace(plan, '"Réglé"', '"Tard"');`);
  await page.locator("#ajouter-lien button").click();
  await expect(page.locator("#ajouter")).toBeHidden();
  await expect(page.locator("#suite-201-0")).toHaveValue("4");
  await expect(page.locator("#suite-201-0")).toHaveAttribute("data-nom", "Tard");
  // Annuler ramène dans le sous-parcours, et la palette suit : on y finit, on n'y appelle rien.
  await page.locator("#annuler").click();
  await expect(card).toHaveCount(0);
  await page.locator("#annuler").click();
  await expect(page.locator(".bloc").last()).toContainText("Réglé");
  await page.locator("#annuler").click();
  await expect(page.locator(".bloc")).toHaveCount(1);
  await page.locator("#bloc-20").hover();
  await page.locator("#bloc-20 [data-ajoute]").click();
  await expect(page.locator('[data-sorte="end"]')).toBeVisible();
  await expect(page.locator('[data-sorte="call"]')).toHaveCount(0);
  // Le refus voulu, et rien d'autre.
  expect(problems).toEqual([expect.stringContaining("409 (Conflict)")]);
});

test("ac_p5_t7_typing_right_after_undo_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await field(page, 4, "text-fr").fill("Premier essai");
  await field(page, 4, "text-fr").blur();
  await expect(state(page)).toHaveText("Enregistré");
  // Tapé avant la réponse à « Annuler », quitté avant ou après elle : ce n'est pas un conflit avec une autre personne.
  for (const [text, early] of [["Deuxième", true], ["Troisième", false]] as const) {
    const release = await held(page);
    await page.locator("#annuler").click();
    await field(page, 4, "text-fr").fill(text);
    if (early) await field(page, 4, "text-fr").blur();
    release();
    if (early) await expect(state(page)).toHaveText("Enregistré");
    else await expect(page.locator("#retablir")).toBeEnabled();
    await expect(field(page, 4, "text-fr")).toHaveValue(text);
    await field(page, 4, "text-fr").blur();
    await expect(state(page)).toHaveText("Enregistré");
    await expect(page.locator(".champ-refus")).toHaveCount(0);
    expect(kept(4).text).toEqual({ fr: text });
    await page.unrouteAll();
  }
  // Une autre personne a changé ce texte-là pendant ce temps : l'écraser se décide toujours.
  await field(page, 4, "text-en").fill("Mine.");
  await field(page, 4, "text-en").blur();
  await expect(state(page)).toHaveText("Enregistré");
  const release = await held(page);
  await field(page, 4, "text-en").fill("Mine again.");
  await field(page, 4, "text-en").blur();
  sql("UPDATE bot_draft SET plan = replace(plan, 'Troisième', 'Le sien'), revision = revision + 1;");
  await page.locator("#annuler").click();
  await field(page, 4, "text-fr").fill("Le mien");
  await field(page, 4, "text-fr").blur();
  release();
  await expect(page.locator("#champ-4-text-fr-refus")).toContainText("Le sien");
  await expect(field(page, 4, "text-fr")).toHaveValue("Le mien");
  expect(kept(4).text).toEqual({ fr: "Le sien", en: "Mine." });
});

// AC-BOT-13 : chaque geste sans souris, en n'arrivant à chaque bouton que par Tab ou les touches annoncées.
test("ac_p5_t7_every_gesture_has_keyboard_path", async ({ page }) => {
  const problems = listen(page);
  await page.goto("/bot");
  const { press, type } = { press: (key: string) => page.keyboard.press(key), type: (text: string) => page.keyboard.type(text) };
  const tab = async (to: string, key = "Tab") => {
    for (let step = 0; step < 80; step += 1) {
      if (await page.locator(to).first().evaluate((element) => element === document.activeElement)) return;
      await press(key);
    }
    throw new Error(`${to} hors d'atteinte au clavier`);
  };
  const saved = (word = "Enregistré") => expect(state(page)).toHaveText(word);
  // Aller à un bloc par ses liens, l'ouvrir.
  await tab("#bloc-1");
  for (const next of [2, 3, 4]) {
    await press("ArrowRight");
    await expect(page.locator(`#bloc-${next}`)).toBeFocused();
  }
  // Le déplacer, le ranger.
  await press("Alt+ArrowDown");
  await expect.poll(() => offset(4)).toBe("0,40");
  await tab("#ranger", "Shift+Tab");
  await press("Enter");
  await expect.poll(() => offset(4)).toBe("");
  // Les flèches du panneau, puis Ctrl Z aussitôt : c'est ce déplacement qui s'annule, et rien d'autre.
  await press("Shift+Tab");
  await tab("#bloc-4");
  await press("Enter");
  await tab("#pousse-4-down");
  await press("Enter");
  await expect.poll(() => offset(4)).toBe("0,40");
  await press("Enter");
  await press("Control+z");
  await saved("Annulé");
  expect([offset(4), gestures()]).toEqual(["0,40", "0"]);
  await press("Control+z");
  await expect.poll(() => offset(4)).toBe("");
  // Voir de plus près, puis tout voir.
  const wide = (await box(page, 4)).width;
  await tab("#zoom-in");
  await press("Enter");
  expect((await box(page, 4)).width).toBeGreaterThan(wide);
  await tab("#zoom-fit");
  await press("Enter");
  // Corriger un texte.
  await tab("#bloc-4");
  await press("Enter");
  await expect(page.locator("#fiche-4")).toBeVisible();
  await tab("#champ-4-text-fr");
  await press("Control+a");
  await type("Regardez votre profil.");
  // Changer ce qui suit, puis relier de nouveau.
  await tab("#suite-4-0");
  await saved();
  expect(kept(4).text).toEqual({ fr: "Regardez votre profil." });
  await press("Home");
  await tab("#ajoute-4-0");
  await saved();
  expect(kept(4).next ?? null).toBeNull();
  await tab("#suite-4-0", "Shift+Tab");
  await press("End");
  await tab("#ajoute-4-0");
  await saved();
  expect(kept(4).next).toBe(5);
  // Ajouter un bloc, puis le retirer.
  await press("Enter");
  await tab("#ajouter [data-sorte=message]");
  await press("Enter");
  await expect(page.locator("#fiche-200")).toBeVisible();
  await saved();
  await tab("#retire-200");
  await press("Enter");
  await expect(page.locator("#bloc-200")).toHaveCount(0);
  await saved();
  // Annuler et rétablir, par les touches puis par les boutons.
  await press("Control+z");
  await expect(page.locator("#bloc-200")).toHaveCount(1);
  await press("Control+Shift+z");
  await expect(page.locator("#bloc-200")).toHaveCount(0);
  await saved("Rétabli");
  await tab("#annuler", "Shift+Tab");
  await press("Enter");
  await expect(page.locator("#bloc-200")).toHaveCount(1);
  await tab("#retablir");
  await press("Enter");
  await expect(page.locator("#bloc-200")).toHaveCount(0);
  // Les boutons d'un bloc : ajouter, monter, retirer.
  await tab("[role=option][tabindex='0']");
  await press("Home");
  for (let step = 0; step < 2; step += 1) await press("ArrowRight");
  await expect(page.locator("#bloc-3")).toBeFocused();
  await press("Enter");
  await tab("#bouton-plus-3");
  await press("Enter");
  await expect(page.locator("#ote-3-2")).toBeAttached();
  await tab("#monte-3-1", "Shift+Tab");
  await press("Enter");
  await expect(field(page, 3, "button-0-fr")).toHaveValue("Autre");
  await tab("#descend-3-0", "Shift+Tab");
  await press("Enter");
  await expect(field(page, 3, "button-0-fr")).toHaveValue("Compte");
  await tab("#ote-3-2");
  await press("Enter");
  await expect(page.locator("#ote-3-2")).toHaveCount(0);
  await saved();
  expect(problems).toEqual([]);
});

const note = (id: number) => sql(`SELECT text FROM bot_notes WHERE block = ${id}`);

test("ac_p5_t7_team_note_on_a_block_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  await field(page, 4, "note").fill("  Texte à relire avec Aïcha.  ");
  await field(page, 4, "note").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  expect([note(4), gestures()]).toEqual(["Texte à relire avec Aïcha.", "0"]);
  const line = page.locator("#bloc-4 .bloc-note");
  await expect(line).toBeVisible();
  // La ligne est dans le bloc, dont la hauteur calculée ici est celle de l'écran.
  const [inside, whole] = [(await line.boundingBox())!, await box(page, 4)];
  expect(inside.y + inside.height).toBeLessThanOrEqual(whole.y + whole.height + 1);
  await look(page, info, "note");
  // « Annuler » rend la note d'avant sans toucher au bot, une par une, puis le bot lui-même.
  await field(page, 4, "text-fr").fill("Un.");
  await field(page, 4, "text-fr").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  for (const text of ["Deux", "Trois"]) {
    await field(page, 4, "note").fill(text);
    await field(page, 4, "note").press("Control+Enter");
    await expect.poll(() => note(4)).toBe(text);
    await expect(state(page)).toHaveText("Enregistré");
  }
  await page.locator("#annuler").click();
  await expect.poll(() => note(4)).toBe("Deux");
  await expect(state(page)).toHaveText("Annulé");
  await expect(field(page, 4, "note")).toHaveValue("Deux");
  await page.locator("#annuler").click();
  await expect.poll(() => note(4)).toBe("Texte à relire avec Aïcha.");
  await expect(state(page)).toHaveText("Annulé");
  expect(kept(4).text).toEqual({ fr: "Un." });
  await page.locator("#annuler").click();
  await expect.poll(() => kept(4).text).toEqual({ fr: "Ouvrez votre profil." });
  expect(note(4)).toBe("Texte à relire avec Aïcha.");
  // Écrite et annulée d'un seul élan, puis retapée aussitôt : aucun conflit avec soi-même.
  await expect(state(page)).toHaveText("Annulé");
  await field(page, 4, "note").fill("Un instant");
  await field(page, 4, "note").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await field(page, 4, "note").fill("Vite");
  await page.locator("#annuler").click();
  await field(page, 4, "note").fill("Encore");
  await field(page, 4, "note").press("Control+Enter");
  await expect.poll(() => note(4)).toBe("Encore");
  await expect(page.locator("#champ-4-note-refus")).toHaveCount(0);
  // Une autre personne l'a changée : rien n'est écrasé sans le dire.
  sql("UPDATE bot_notes SET text = 'De Samira' WHERE block = 4");
  await field(page, 4, "note").fill("De moi");
  await field(page, 4, "note").press("Control+Enter");
  await expect(page.locator("#champ-4-note-refus")).toContainText("De Samira");
  expect(note(4)).toBe("De Samira");
  await page.getByRole("button", { name: "Garder l’autre texte" }).click();
  await expect(field(page, 4, "note")).toHaveValue("De Samira");
  // Deux « Annuler » pendant une réponse lente, le premier refusé : l'autre part quand même, et le bot ne bouge pas.
  for (const id of [2, 5]) {
    await page.locator(`#bloc-${id}`).click();
    await field(page, id, "note").fill(`Note ${id}`);
    await field(page, id, "note").press("Control+Enter");
    await expect.poll(() => note(id)).toBe(`Note ${id}`);
    await expect(state(page)).toHaveText("Enregistré");
  }
  sql("UPDATE bot_notes SET text = 'De Samira' WHERE block = 5");
  const before = gestures();
  const release = await held(page);
  await page.locator("#annuler").click();
  await page.locator("#annuler").click();
  release();
  await expect.poll(() => note(2)).toBe("");
  expect([note(5), gestures()]).toEqual(["De Samira", before]);
  await page.locator("#bloc-4").click();
  // Trop longue : dite sous le champ, la saisie reste.
  await field(page, 4, "note").fill("a".repeat(501));
  await field(page, 4, "note").press("Control+Enter");
  await expect(page.locator("#champ-4-note-refus")).toContainText("500 caractères");
  await field(page, 4, "note").fill("");
  await field(page, 4, "note").press("Control+Enter");
  await expect(line).toHaveCount(0);
  expect(note(4)).toBe("");
  // En arabe, au téléphone, en sombre.
  sql("INSERT INTO bot_notes (block, text) VALUES (3, 'راجعوا هذا النص مع عائشة قبل النشر من فضلكم'), (4, 'Voir avec Aïcha')");
  await speak(context, "ar");
  await page.emulateMedia({ colorScheme: "dark" });
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await expect(field(page, 3, "note")).toHaveValue(/عائشة/);
  await look(page, info, "note-ar-sombre");
  await page.emulateMedia({ colorScheme: "light" });
  await look(page, info, "note-ar");
  await page.setViewportSize({ width: 390, height: 800 });
  await page.goto("/bot");
  await look(page, info, "note-ar-390");
  expect(problems.filter((said) => !/ (409|422) /.test(said))).toEqual([]);
});

test("ac_p5_t7_dragged_block_aligns_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  for (const lang of ["fr", "ar"]) {
    sql("DELETE FROM bot_layout;");
    await speak(context, lang);
    await page.goto("/bot");
    if (lang === "fr") await page.locator("#apercu-ferme").click();
    await page.locator("#zoom-in").click();
    const guide = page.locator(".liens [data-guide]");
    // Le bord de départ : à gauche, à droite en arabe.
    const edge = async (id: number) => {
      const { x, width } = await box(page, id);
      return lang === "ar" ? x + width : x;
    };
    const top = async (id: number) => (await box(page, id)).y;
    // À quelques pixels du haut du bloc 3, pas pile : le bloc 4 s'y met, et le trait le montre.
    const off = (await top(3)) - (await top(4));
    await drag(page, 4, [0, off + 4], false);
    await expect(guide).toHaveAttribute("d", /^M-?[\d.]+ [\d.]+H/);
    expect(Math.abs((await top(4)) - (await top(3)))).toBeLessThan(1);
    await look(page, info, `aligner-${lang}`);
    // Échap : tout revient, sans trait ni envoi.
    await page.keyboard.press("Escape");
    await expect(guide).toHaveCount(0);
    await page.mouse.up();
    expect(sql("SELECT count(*) FROM bot_layout")).toBe("0");
    await drag(page, 4, [0, off + 4]);
    await expect.poll(() => offset(4)).not.toBe("");
    await expect(guide).toHaveCount(0);
    await page.reload();
    expect(Math.abs((await top(4)) - (await top(3)))).toBeLessThan(1);
    // De côté : sous le bloc 3, au même bord, quel que soit son écart de hauteur.
    const across = (await edge(3)) - (await edge(4));
    await drag(page, 4, [across - 5, 190], false);
    await expect(guide).toHaveAttribute("d", /^M-?[\d.]+ -?[\d.]+V/);
    expect(Math.abs((await edge(4)) - (await edge(3)))).toBeLessThan(1);
    await page.mouse.up();
    // Loin de tout bord : aucun trait.
    await expect(page.locator("#etat")).toHaveText(lang === "ar" ? "تم الحفظ" : "Enregistré");
    await drag(page, 4, [across / 4, 33], false);
    await expect(guide).toHaveAttribute("d", "");
    await page.keyboard.press("Escape");
    await page.mouse.up();
  }
  expect(problems).toEqual([]);
});

// À un seul pointeur, sans glisser : le même pas que le clavier ; deux clics font un seul geste, « Annuler » aussitôt après le reprend.
test("ac_p5_t7_move_by_clicks_e2e", async ({ page }, info) => {
  await page.goto("/bot");
  await page.locator("#bloc-4").click();
  const from = await box(page, 4);
  const move = page.locator("#fiche-4").getByRole("group", { name: "Place dans le dessin" });
  await move.getByRole("button", { name: "Déplacer vers le bas" }).dblclick();
  await move.getByRole("button", { name: "Déplacer vers la droite" }).click();
  await expect.poll(async () => (await box(page, 4)).y).toBeGreaterThan(from.y);
  await expect.poll(() => offset(4)).toBe("40,80");
  await expect(move.getByRole("button", { name: "Déplacer vers la droite" })).toBeFocused();
  await look(page, info, "place");
  await move.getByRole("button", { name: "Déplacer vers le haut" }).click();
  await page.locator("#annuler").click();
  await expect(state(page)).toHaveText("Annulé");
  expect([offset(4), gestures()]).toEqual(["40,80", "0"]);
  // Le Début aussi.
  await page.locator("#bloc-1").click();
  await page.locator("#pousse-1-up").click();
  await expect.poll(() => offset(1)).toBe("0,-40");
  await page.locator("#bloc-4").click();
  // La vue Plan ne montre pas de places.
  await page.locator('[data-vue="plan"]').click();
  await expect(move).toBeHidden();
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

// Un bot de la taille d'un vrai : 75 blocs, dont une colonne de 64. « Tout voir » ne rend pas le dessin illisible.
const large = () => {
  const text = (fr: string) => ({ fr, ar: `نص ${fr}`, en: fr });
  const themes = Array.from({ length: 8 }, (_, n) => n + 3);
  const button = (label: string, next: number) => ({ label: text(label), next });
  return [
    { id: 1, type: "start", next: 2 },
    { id: 2, type: "buttons", text: text("Bienvenue. Quel est votre sujet ?"), buttons: themes.map((id) => button(`Sujet ${id - 2}`, id)) },
    ...themes.map((id) => ({ id, type: "buttons", text: text(`Que voulez-vous faire pour le sujet ${id - 2} ?`), buttons: Array.from({ length: 8 }, (_, n) => button(`Choix ${n + 1}`, id * 10 + n)) })),
    ...themes.flatMap((id) => Array.from({ length: 8 }, (_, n) => ({ id: id * 10 + n, type: "message", text: text(`Voici comment régler le point ${n + 1} du sujet ${id - 2}.`), next: 199 }))),
    { id: 199, type: "team" },
  ];
};
const draw = (blocks: object[]) => sql(`UPDATE bot_draft SET plan = '${JSON.stringify({ format: 3, flows: [{ id: 1, name: "Grand", kind: "default", blocks }], responses: [] })}', next_id = 300;`);

test("ac_p5_t11_large_bot_stays_readable_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  draw(large());
  for (const [lang, wide] of [["fr", "Vue large"], ["ar", "عرض واسع"]] as const) {
    await speak(context, lang);
    await page.goto("/bot");
    await expect(page.locator(".bloc")).toHaveCount(75);
    await page.getByRole("button", { name: wide, exact: true }).click();
    // Le début reste sous les yeux, et ce qu'un bloc montre s'y lit : au moins 10 px à l'écran.
    await expect(page.locator("#bloc-1")).toBeInViewport({ ratio: 1 });
    const size = await page.locator("#bloc-2 .bloc-texte").evaluate((text: HTMLElement) => parseFloat(getComputedStyle(text).fontSize) * text.getBoundingClientRect().width / text.offsetWidth);
    expect(size).toBeGreaterThanOrEqual(10);
    await expect(page.locator("#mini-carte")).toBeVisible();
    await look(page, info, `large-${lang}`);
  }
  // Un petit bot se montre toujours en entier, et le bouton le dit.
  await speak(context, "fr");
  draw([{ id: 1, type: "start", next: 2 }, { id: 2, type: "team" }]);
  await page.goto("/bot");
  await page.getByRole("button", { name: "Tout voir", exact: true }).click();
  for (const id of [1, 2]) await expect(page.locator(`#bloc-${id}`)).toBeInViewport({ ratio: 1 });
  expect(problems).toEqual([]);
});

test("ac_p5_t7_one_language_at_a_time_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.evaluate(() => localStorage.setItem("waqf.bot-langue", "fr"));
  await page.reload();
  await page.locator("#bloc-3").click();
  const tongue = (name: string) => page.locator("#langue-textes button", { hasText: name });
  await expect(field(page, 3, "text-fr")).toBeVisible();
  await expect(field(page, 3, "text-ar")).toBeHidden();
  // Ce qui manque se voit sur sa langue ; le français est complet.
  await expect(tongue("Arabe")).toHaveAttribute("data-manque", "");
  await expect(tongue("Français")).not.toHaveAttribute("data-manque", "");
  await tongue("Arabe").click();
  await expect(tongue("Arabe")).toBeFocused();
  await expect(tongue("Arabe")).toHaveAttribute("aria-pressed", "true");
  await expect(field(page, 3, "text-fr")).toBeHidden();
  await field(page, 3, "text-ar").fill("ما المشكلة؟");
  await field(page, 3, "text-ar").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  // Gardée après l'enregistrement, d'un bloc à l'autre, puis d'une page à l'autre.
  await expect(field(page, 3, "text-ar")).toBeVisible();
  await expect(field(page, 3, "text-fr")).toBeHidden();
  await page.locator("#bloc-2").click();
  await expect(field(page, 2, "text-ar")).toBeVisible();
  await expect(field(page, 2, "text-fr")).toBeHidden();
  await page.reload();
  await page.locator("#bloc-2").click();
  await expect(field(page, 2, "text-ar")).toBeVisible();
  await tongue("Toutes").click();
  for (const code of ["fr", "ar", "en"]) await expect(field(page, 2, `text-${code}`)).toBeVisible();
  // Un bloc sans texte n'a pas de langue à choisir.
  await page.locator("#bloc-1").click();
  await expect(page.locator("#langue-textes")).toBeHidden();
});

test("ac_p5_t7_refusal_in_a_hidden_language_e2e", async ({ page }) => {
  await page.goto("/bot");
  await page.evaluate(() => localStorage.setItem("waqf.bot-langue", "fr"));
  await page.reload();
  await page.locator("#bloc-4").click();
  const tongue = (name: string) => page.locator("#langue-textes button", { hasText: name });
  await field(page, 4, "text-fr").fill("Voir www.exemple.org");
  await tongue("Arabe").click();
  // Refusé pendant qu'une autre langue est montrée : la sienne le dit, et « Voir » y ramène.
  await expect(tongue("Français")).toHaveAttribute("aria-label", "Français (À corriger)");
  await expect(tongue("Arabe")).toBeFocused();
  await expect(field(page, 4, "text-fr")).toBeHidden();
  await page.getByRole("button", { name: "Voir le texte à corriger" }).click();
  await expect(field(page, 4, "text-fr")).toBeFocused();
  await expect(tongue("Français")).toHaveAttribute("aria-pressed", "true");
  await field(page, 4, "text-fr").fill("Voir le site.");
  await field(page, 4, "text-fr").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await expect(tongue("Français")).toHaveAttribute("aria-label", "Français");
});

test("ac_p5_t7_preview_keeps_its_screen_e2e", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/bot");
  const shown = page.frameLocator('iframe[name="apercu"]').locator(".ecran:visible");
  await page.locator("#bloc-4").click();
  await page.locator("#cote-apercu").click();
  await expect(shown).toHaveAttribute("data-blocs", /(^| )4 /);
  await page.locator("#cote-bloc").click();
  await field(page, 4, "text-fr").fill("Ouvrez vos réglages.");
  await field(page, 4, "text-fr").press("Control+Enter");
  await expect(state(page)).toHaveText("Enregistré");
  await page.locator("#cote-apercu").click();
  await expect(shown).toContainText("Ouvrez vos réglages.");
  // Annulé puis rétabli : le bloc touché s'ouvre, et l'aperçu montre toujours son écran.
  await page.locator("#annuler").click();
  await page.locator("#retablir").click();
  await expect(state(page)).toHaveText("Rétabli");
  await page.locator("#cote-apercu").click();
  await expect(shown).toContainText("Ouvrez vos réglages.");
  // Une langue qui manque de texte : elle est marquée quand même, et le dessin ne suit plus rien.
  await page.locator('.visiteur a[lang="ar"]').click();
  await expect(page.locator('.visiteur a[lang="ar"]')).toHaveAttribute("aria-current", "true");
  await expect(page.locator('.visiteur a[lang="fr"]')).toHaveAttribute("aria-current", "false");
  await expect(page.locator(".bloc[data-vu]")).toHaveCount(0);
});

test("ac_p5_t7_phone_panel_keeps_the_keyboard_e2e", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await page.goto("/bot");
  const row = page.locator('#plan [role="treeitem"][data-bloc="4"]').first();
  await row.click();
  await expect(page.locator("#fiche-4")).toBeFocused();
  await page.locator("#reglage-ferme").click();
  await expect(row).toBeFocused();
  // La vue du visiteur : son titre, et la vue se choisit dans la barre d'outils seulement.
  await page.locator("button[data-vue=visiteur]").click();
  await expect(page.locator(".visiteur h2")).toBeVisible();
  await expect(page.locator("#cote-bloc")).toBeHidden();
});

// Écrire là où on lit (P5-T18b) : un double clic ouvre le texte sur le bloc, Tab passe au suivant, le tout s'enregistre comme au panneau.
test("ac_p5_t18_write_on_the_block_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const area = page.locator(".ecrire textarea");
  for (const [lang, code, saved, name] of [["fr", "fr", "Enregistré", "Français"], ["ar", "ar", "تم الحفظ", "العربية"]] as const) {
    await speak(context, lang);
    await page.goto("/bot");
    await page.locator("#bloc-2 [data-ecrit]").dblclick();
    await expect(area).toBeFocused();
    await expect(area).toHaveValue((kept(2).text as Record<string, string>)[code]);
    await expect(page.locator("#ecrire-langue")).toHaveText(name);
    await look(page, info, `ecrire-${lang}`);
    // Échap ne garde rien, et rend le clavier au bloc.
    await area.fill("Faux départ");
    await page.keyboard.press("Escape");
    await expect(area).toBeHidden();
    await expect(page.locator("#bloc-2")).toBeFocused();
    // Au clavier : F2, puis ailleurs.
    await page.keyboard.press("F2");
    await area.fill(`Prénom ${lang}`);
    await page.locator("#bloc-1").click();
    await expect(state(page)).toHaveText(saved);
    expect((kept(2).text as Record<string, string>)[code]).toBe(`Prénom ${lang}`);
    await expect(page.locator("#bloc-2 .bloc-texte")).toContainText(`Prénom ${lang}`);
  }
  // Du texte à ses boutons, sans quitter le bloc ; la page qui arrive entre-temps ne ferme rien et ne perd rien.
  await speak(context, "fr");
  await page.goto("/bot");
  await page.locator("#bloc-3").click();
  await page.keyboard.press("F2");
  await area.fill("Quel est le souci ?");
  await page.keyboard.press("Tab");
  await expect(area).toHaveValue("Compte");
  await expect(page.locator("#bloc-3 .bloc-texte")).toContainText("Quel est le souci ?");
  await expect(area).toBeFocused();
  await area.fill("Mon\ncompte");
  await expect(area, "un bouton tient sur une ligne").toHaveValue("Mon compte");
  await page.keyboard.press("Enter");
  await expect(page.locator("#bloc-3")).toBeFocused();
  await expect(page.locator("#bloc-3 li").first()).toContainText("Mon compte");
  expect((kept(3).buttons as { label: object }[])[0].label).toEqual({ fr: "Mon compte" });
  // Un refus garde le texte : la raison est au panneau, et le double clic y mène.
  await page.locator("#bloc-3 [data-ecrit]").first().dblclick();
  await area.fill("Écrivez à aide@example.org");
  await area.press("Control+Enter");
  const refusal = page.locator("#champ-3-text-fr-refus");
  await expect(refusal).toContainText("Pas d’adresse email");
  await page.locator("#bloc-3 [data-ecrit]").first().dblclick();
  await expect(field(page, 3, "text-fr")).toBeFocused();
  // Rien à écrire sur le bloc de l'équipe : F2 ouvre son panneau.
  await page.locator("#bloc-5").click();
  await page.keyboard.press("F2");
  await expect(page.locator("#fiche-5")).toBeFocused();
  expect(problems.filter((said) => !said.includes("422"))).toEqual([]);
});

test("ac_p5_t18_block_actions_at_hand_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const menu = page.getByRole("menu");
  for (const [lang, write, remove, said] of [["fr", "Écrire le texte", "Retirer ce bloc", "Bloc retiré."], ["ar", "كتابة النص", "إزالة هذا المربع", "أُزيل المربع."]] as const) {
    await speak(context, lang);
    await page.goto("/bot");
    await page.locator("#bloc-4").click({ button: "right" });
    await expect(menu.getByRole("menuitem", { name: write })).toBeFocused();
    await look(page, info, `menu-${lang}`);
    await page.keyboard.press("Escape");
    await expect(menu).toBeHidden();
    await expect(page.locator("#bloc-4")).toBeFocused();
    await page.locator("#bloc-4").click({ button: "right" });
    await menu.getByRole("menuitem", { name: remove }).click();
    await expect(page.locator("#bloc-4")).toHaveCount(0);
    await expect(page.locator("#copie")).toContainText(said);
    await expect(page.locator("#bloc-3"), "on reste dans le dessin, sur le bloc d'avant").toBeFocused();
    await page.keyboard.press("Control+z");
    await expect(page.locator("#bloc-4")).toHaveCount(1);
  }
  await speak(context, "fr");
  await page.goto("/bot");
  // Les mêmes au clavier : Suppr retire, le Début reste, Ctrl Entrée ajoute à la suite.
  await page.locator("#bloc-1").click();
  await page.keyboard.press("Delete");
  await expect(page.locator("#copie")).toHaveText("Le Début ne se retire pas");
  await page.locator("#bloc-3").click();
  await page.keyboard.press("Control+Enter");
  await expect(page.locator("#copie")).toContainText("Toutes ses sorties sont reliées");
  await page.locator("#bloc-4").click();
  await page.keyboard.press("Delete");
  await expect(page.locator("#bloc-4")).toHaveCount(0);
  await expect(page.locator("#bloc-3")).toBeFocused();
  await page.locator("#bloc-1").click();
  await page.keyboard.press("Control+Enter");
  await page.locator("#ajouter [data-sorte='message']").click();
  await expect(page.locator("#fiche-200")).toBeVisible();
  expect(kept(1).next).toBe(200);
  // Dans un texte, les touches écrivent.
  await field(page, 200, "text-fr").fill("a");
  await field(page, 200, "text-fr").press("Backspace");
  await expect(page.locator("#bloc-200")).toHaveCount(1);
  // Plusieurs blocs : la même action pour tous.
  await page.locator("#bloc-3").click();
  await page.locator("#bloc-2").click({ modifiers: ["Shift"] });
  await page.locator("#bloc-2").click({ button: "right" });
  await expect(menu.getByRole("menuitem")).toHaveCount(3);
  await menu.getByRole("menuitem", { name: "Retirer ces blocs" }).click();
  await expect(page.locator("#bloc-2, #bloc-3")).toHaveCount(0);
  expect(problems).toEqual([]);
});

// Sur une flèche (P5-T18c) : le « + » pose un bloc entre les deux qu'elle relie ; un clic propose aussi de la défaire.
test("ac_p5_t18_arrow_inserts_or_unlinks_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const menu = page.getByRole("menu");
  /** Un point de la flèche qui part de cette sortie, à cette part de sa longueur. */
  const onto = (id: number, rank: number, part: number) => page.evaluate(([from, exit, at]) => {
    const grip = document.querySelector<SVGPathElement>(`[data-prise-de="${from}"][data-prise-rang="${exit}"]`)!;
    const { x, y } = grip.getPointAtLength(grip.getTotalLength() * at).matrixTransform(grip.getScreenCTM()!);
    return { x, y };
  }, [id, rank, part]);
  for (const [lang, undo, cut] of [["fr", "Défaire ce lien", "Lien défait."], ["ar", "فكّ هذا الربط", "فُكّ الربط."]] as const) {
    await speak(context, lang);
    await page.goto("/bot");
    const at = await onto(1, 0, 0.4);
    await page.mouse.click(at.x, at.y);
    await expect(menu.getByRole("menuitem")).toHaveCount(2);
    await look(page, info, `fleche-${lang}`);
    await menu.getByRole("menuitem", { name: undo }).click();
    await expect(page.locator("#copie")).toContainText(cut);
    expect(kept(1).next ?? null).toBeNull();
    await page.keyboard.press("Control+z");
    await expect(page.locator('.liens [data-de="1"]')).toHaveCount(1);
    expect(kept(1).next).toBe(2);
  }
  await speak(context, "fr");
  await page.goto("/bot");
  const at = await onto(1, 0, 0.3);
  await page.mouse.move(at.x, at.y + 40);
  await page.mouse.move(at.x, at.y, { steps: 5 });
  await page.locator(".lien-plus").click();
  // Une fin ne se pose pas entre deux blocs, et la fenêtre le dit.
  await expect(page.locator("#ajouter-fins")).toBeVisible();
  await expect(page.locator("#ajouter [data-sorte='team']")).toBeHidden();
  await page.locator("#ajouter [data-sorte='message']").click();
  await expect(page.locator("#fiche-200")).toBeVisible();
  expect([kept(1).next, kept(200).next]).toEqual([200, 2]);
  // Le deuxième bouton du bloc, pas le premier : la flèche sait de quelle sortie elle part.
  await page.reload();
  await page.locator("#zoom-fit").click();
  const other = await onto(3, 1, 0.1);
  await page.mouse.click(other.x, other.y, { button: "right" });
  await menu.getByRole("menuitem", { name: "Défaire ce lien" }).click();
  await expect(page.locator("#copie")).toContainText("Lien défait.");
  expect((kept(3).buttons as { next?: number }[]).map(({ next }) => next ?? null)).toEqual([4, null]);
  expect(problems).toEqual([]);
});

// Sur un téléphone (P5-T18d), l'en-tête laisse la place au bot, et presque toute la place au bloc ouvert.
test("ac_p5_t18_short_header_on_a_phone_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  await page.setViewportSize({ width: 390, height: 844 });
  for (const lang of ["fr", "ar"] as const) {
    await speak(context, lang);
    await page.goto("/bot");
    const tall = () => page.locator(".page-tete").evaluate((head) => (head as HTMLElement).offsetHeight);
    expect(await tall()).toBeLessThan(260);
    await expect(page.locator(".bot-tete a[href='/bot/review']")).toBeVisible();
    await page.locator("#bot-gerer > summary").click();
    await look(page, info, `tete-${lang}`);
    await page.keyboard.press("Escape");
    await page.locator('#plan [data-bloc="3"][data-montre]').first().click();
    await expect(page.locator("#fiche-3")).toBeVisible();
    expect(await tall()).toBeLessThan(70);
    await expect(page.locator("#annuler")).toBeVisible();
    await look(page, info, `bloc-${lang}`);
  }
  expect(problems).toEqual([]);
});

// Sur un téléphone (P1-T31), « Montrer » est rangé dans « Gérer le bot » : la rangée du dessus rend sa place au dessin.
test("ac_p1_t31_layers_are_in_the_bot_menu_on_a_phone_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  for (const [lang, title, width] of [["fr", "Montrer", 390], ["ar", "إظهار", 390], ["fr", "Montrer", 320]] as const) {
    await page.setViewportSize({ width, height: 844 });
    await speak(context, lang);
    await page.goto("/bot");
    const where = `${lang} ${width}`;
    const row = page.locator(".bot-barre > .couches");
    const group = page.locator("#bot-gerer").getByRole("group", { name: title });
    await expect(row, where).toBeHidden();
    // Le dessin prend la place rendue, sans faire défiler la page.
    if (width === 390) {
      await page.locator('[data-vue="dessin"]').click();
      const { bottom, top } = (await page.locator(".canevas").evaluate((e) => e.getBoundingClientRect().toJSON())) as { bottom: number; top: number };
      expect(bottom, where).toBeLessThanOrEqual(844);
      expect(bottom, where).toBeGreaterThan(820);
      expect(top, where).toBeLessThan(260);
    }
    // Au clavier : le menu dit ce qui est montré, et un choix y mène.
    await page.locator("#bot-gerer > summary").press("Enter");
    await expect(group.locator('[aria-current="page"]'), where).toHaveCount(1);
    await expect(group.locator("a"), where).toHaveCount(3);
    for (const box of await group.locator("a").evaluateAll((all) => all.map((e) => e.getBoundingClientRect().height))) expect(box, where).toBeGreaterThanOrEqual(44);
    await look(page, info, `couches-${lang}-${width}`);
    await group.locator('a[href$="layer=translations"]').press("Enter");
    await expect(page).toHaveURL(/layer=translations/);
    await expect(page.locator(".bloc-couche").first(), where).toBeAttached();
    // Menu fermé, la page dit encore ce qu'elle montre.
    await expect(page.locator(".bot-couche"), where).toBeVisible();
    await page.locator("#bot-gerer > summary").click();
    await expect(group.locator('a[href$="layer=translations"]'), where).toHaveCount(0);
    await group.locator('a[href$="layer=texts"]').click();
    await expect(page.locator(".bloc-couche"), where).toHaveCount(0);
  }
  // Sur un grand écran, tout reste en vue, et le menu ne le répète pas.
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/bot");
  await expect(page.locator(".bot-barre > .couches")).toBeVisible();
  await page.locator("#bot-gerer > summary").click();
  await expect(page.locator("#bot-gerer").getByRole("group", { name: "Montrer" })).toBeHidden();
  expect(problems).toEqual([]);
});

// Moins de gestes (P5-T18f) : la palette s'ouvre à côté du « + », quelques lettres mènent à la sorte, et les boutons s'écrivent à la suite.
test("ac_p5_t18_a_block_built_from_the_keyboard_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const labels = () => (kept(3).buttons as { label: Record<string, string> }[]).map(({ label }) => label.fr);
  for (const lang of ["fr", "ar"] as const) {
    await speak(context, lang);
    await page.goto("/bot");
    await page.locator("#bloc-1").click();
    await page.keyboard.press("Control+Enter");
    const [palette, block] = [(await page.locator("#ajouter").boundingBox())!, (await page.locator("#bloc-1").boundingBox())!];
    const gap = Math.max(palette.x - (block.x + block.width), block.x - (palette.x + palette.width));
    expect(gap, `à côté du bloc, sans le couvrir (${lang})`).toBeGreaterThanOrEqual(0);
    expect(gap).toBeLessThan(40);
    expect(palette.x >= 0 && palette.y >= 0 && palette.x + palette.width <= page.viewportSize()!.width && palette.y + palette.height <= page.viewportSize()!.height).toBe(true);
    await look(page, info, `palette-${lang}`);
    await page.keyboard.press("Escape");
  }
  await speak(context, "fr");
  await page.goto("/bot");
  await page.locator("#bloc-1").click();
  await page.keyboard.press("Control+Enter");
  await page.keyboard.type("vid");
  await expect(page.locator("#ajouter [data-sorte='video']")).toBeFocused();
  await page.keyboard.press("Home");
  await page.keyboard.press("ArrowDown");
  await expect(page.locator("#ajouter-choix li:not([hidden]) button").nth(1)).toBeFocused();
  await page.keyboard.press("Escape");
  // Entrée va d'un bouton au suivant, en ajoute un après le dernier, et retire le dernier s'il reste vide.
  await page.locator("#bloc-3").click();
  const names = page.locator("#fiche-3 [data-langue='fr'] > input[data-champ]");
  const before = labels().length;
  await names.first().focus();
  for (let n = 1; n < before; n += 1) await page.keyboard.press("Enter");
  await expect(names.nth(before - 1)).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(names).toHaveCount(before + 1);
  await expect(names.nth(before)).toBeFocused();
  await page.keyboard.type("Autre chose");
  await page.keyboard.press("Enter");
  await expect(names).toHaveCount(before + 2);
  await expect(names.nth(before + 1)).toBeFocused();
  expect(labels()[before]).toBe("Autre chose");
  await page.keyboard.press("Enter");
  await expect(names).toHaveCount(before + 1);
  expect(labels()).toHaveLength(before + 1);
  // Taper sans attendre le serveur : le texte va au nouveau bouton, pas à la fin du précédent.
  await page.route("**/bot", async (route) => {
    if (route.request().method() === "POST") await new Promise((done) => { setTimeout(done, 300); });
    await route.continue();
  });
  await names.nth(before).focus();
  await page.keyboard.press("Enter");
  await page.keyboard.type("Et puis");
  await expect(names).toHaveCount(before + 2);
  await expect(names.nth(before + 1)).toHaveValue("Et puis");
  await expect(names.nth(before)).toHaveValue("Autre chose");
  await page.unroute("**/bot");
  // Vide ici mais écrit dans une autre langue : Entrée ne retire rien.
  await names.nth(before + 1).fill("");
  await page.locator("#fiche-3 [data-langue='en'] > input[data-champ]").nth(before + 1).evaluate((input) => { (input as HTMLInputElement).value = "More"; });
  await page.keyboard.press("Enter");
  await names.nth(before).fill("Une autre chose");
  await page.locator("#fiche-3").focus();
  await expect.poll(() => labels()[before]).toBe("Une autre chose");
  await expect(names).toHaveCount(before + 2);
  // Au clavier, on rencontre d'abord ce que l'on écrit, puis les flèches qui le déplacent.
  const order = await page.locator("#fiche-3 li.suite").first().locator("input[data-champ], select, [data-change]").evaluateAll((all) => all.map((at) => at.tagName));
  expect([order[0], order.indexOf("SELECT") < order.indexOf("BUTTON")]).toEqual(["INPUT", true]);
  expect(problems).toEqual([]);
});
