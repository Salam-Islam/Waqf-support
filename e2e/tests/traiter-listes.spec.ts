// P5-T16c : l'écran « Listes » (`/bot/lists`) dans un vrai navigateur : lire, changer un état au clavier, noter, regrouper, en
// français et en arabe, clair et sombre, téléphone compris. Textes et adresses inventés.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type Page, type TestInfo, expect, test } from "@playwright/test";

const id = (end: string) => `0190a8f0-0000-7000-8000-0000000005${end}`;
const token = randomBytes(32);

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input });
}

const texts = `{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[{"id":1,"type":"start","next":2},
  {"id":2,"type":"question","text":{"fr":"Quelle est votre idée ?","ar":"ما فكرتك؟"},"name":"Idée","answer":"long_text","fallback":{},"received":3},
  {"id":3,"type":"question","text":{"fr":"Votre adresse, si vous voulez une réponse","ar":"بريدك إن أردت ردا"},"name":"Adresse","answer":"email","fallback":{},"received":4,"skipped":4},
  {"id":4,"type":"team"}]}],"responses":[]}`.replaceAll("'", "''");

const sent = (end: string, locale: string, minute: number, said: string, email: string) => `
  INSERT INTO bot_list_entries (id, list_id, bot_version, bot_at, locale, created_at, status_since)
    VALUES ('${id(end)}', '${id("01")}', 51, '1.4.0', '${locale}', '2026-12-20 10:0${minute}Z', now());
  INSERT INTO bot_list_answers VALUES ('${id(end)}', 1, 2, false, '${said.replaceAll("'", "''")}')${email ? `, ('${id(end)}', 2, 3, true, '${email}')` : ""};`;

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${id("00")}', 'lecture-listes@example.org', 'Khadija Listes', 'admin');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id("00")}', now() + interval '1 day');
    INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
      VALUES (51, 'publish', '{fr,ar}', '${texts}', sha256('contenu-51'), sha256('version-51'), '${id("00")}', '2026-12-19 10:00Z');
    INSERT INTO bot_lists (id, name, created_at) VALUES ('${id("01")}', 'Idées reçues', now()), ('${id("02")}', 'Traductions à corriger', now());
    ${sent("11", "fr", 1, "Un thème sombre pour l'écran de la mosquée, plus reposant la nuit pendant tarawih.", "samira@example.net")}
    ${sent("12", "ar", 2, "أقترح إضافة وضع ليلي للشاشة\nلأن الضوء قوي بعد العشاء.", "")}
    ${sent("13", "fr", 3, "Afficher le nom de l'imam du jour", "yusuf@example.net")}`);
});

async function open(page: Page, lang: string) {
  await page.context().addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true },
  ]);
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  return problems;
}

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`listes-${name}.png`), fullPage: true });
}

async function read(page: Page, info: TestInfo, lang: string) {
  const problems = await open(page, lang);
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [320, 640, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await page.goto("/bot");
    await page.locator("#bot-gerer summary").click();
    await page.locator('a[href="/bot/lists"]').click();
    await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
    await page.locator(`.segments a[href="/bot/lists?list=${id("01")}"]`).click();
    await expect(page.locator(".entree")).toHaveCount(3);
    await page.locator("details.repli > summary").click();
    await look(page, info, `${lang}-${width}-${colorScheme}`);
    await page.goto(`/bot/lists/entries/${id("11")}?q=${encodeURIComponent("ليلي")}`);
    await expect(page.locator('input[name="kept"]')).toHaveCount(1);
    await look(page, info, `entree-${lang}-${width}-${colorScheme}`);
  }
  expect(problems).toEqual([]);
}

test("ac_p5_t16_lists_screen_fr_e2e", ({ page }, info) => read(page, info, "fr"));
test("ac_p5_t16_lists_screen_ar_e2e", ({ page }, info) => read(page, info, "ar"));

test("ac_p5_t16_entries_handled_by_keyboard_e2e", async ({ page }) => {
  const problems = await open(page, "fr");
  await page.goto("/bot/lists?status=new");
  const row = page.locator(`#entree-${id("13")}`);
  const button = (name: string) => row.getByRole("button", { name, exact: true });
  // L'état change sur place, le clavier reste sur le bouton, et le geste se défait au même endroit.
  await button("Retenue").focus();
  await page.keyboard.press("Enter");
  await expect(button("Retenue")).toHaveAttribute("aria-pressed", "true");
  await expect(button("Retenue")).toBeFocused();
  await button("Nouvelle").click();
  await expect(button("Nouvelle")).toHaveAttribute("aria-pressed", "true");
  await expect(row.locator("time")).not.toContainText("UTC");
  // Noter, puis ranger l'entrée arabe sous l'entrée française.
  await page.goto(`/bot/lists/entries/${id("12")}`);
  const note = page.getByRole("textbox", { name: "Note de l’équipe" });
  await note.fill("Même idée que Samira.");
  // Un autre geste ne la jette pas : le navigateur demande d'abord, et refuser garde le texte.
  const asked = page.waitForEvent("dialog");
  await page.getByRole("button", { name: "Retenue", exact: true }).click();
  const dialog = await asked;
  expect(dialog.type()).toBe("beforeunload");
  await dialog.dismiss();
  await expect(note).toHaveValue("Même idée que Samira.");
  // La page est périmée depuis ce geste : le refus remontre la note, qui s'enregistre alors.
  await page.getByRole("button", { name: "Enregistrer la note" }).click();
  await expect(page.locator(".form-error")).toBeVisible();
  await expect(note).toHaveValue("Même idée que Samira.");
  // Refusée puis remontrée, elle n'est toujours pas enregistrée : un autre geste demande encore.
  const again = page.waitForEvent("dialog");
  await page.getByRole("button", { name: "Faite", exact: true }).click();
  await (await again).dismiss();
  await expect(note).toHaveValue("Même idée que Samira.");
  // Le refus précédent est encore affiché : attendre que la réponse le remplace avant de cliquer encore.
  const before = await page.locator(".form-error").elementHandle();
  await page.getByRole("button", { name: "Enregistrer la note" }).click();
  await before?.waitForElementState("hidden");
  await expect(page.locator(".form-error")).toBeVisible();
  await page.getByRole("button", { name: "Enregistrer la note" }).click();
  await expect(page.locator(".form-error")).toHaveCount(0);
  await page.getByLabel("Chercher dans la même liste").fill("theme");
  await page.keyboard.press("Enter");
  await page.getByRole("button", { name: "Ranger sous celle-ci" }).click();
  await expect(page).toHaveURL(new RegExp(`${id("11")}$`));
  await expect(page.getByText("envoyée 2 fois")).toBeVisible();
  await page.getByRole("button", { name: "Sortir des doublons" }).click();
  await expect(page.getByText("envoyée 2 fois")).toHaveCount(0);
  // En faire une demande : elle s'ouvre avec son texte, et l'entrée y mène ensuite.
  await page.getByRole("button", { name: "En faire une demande" }).click();
  await expect(page).toHaveURL(/\/c\/WS-\d+$/);
  await expect(page.getByText("Un thème sombre pour l'écran").first()).toBeVisible();
  await page.goto(`/bot/lists/entries/${id("11")}`);
  await expect(page.getByRole("link", { name: /^Voir la demande WS-/ })).toBeVisible();
  await expect(page.getByRole("button", { name: "En faire une demande" })).toHaveCount(0);
  // L'export suit la recherche affichée, et demande la clé d'accès (la vraie : `ac_p5_t16_export_with_the_key_e2e`).
  await page.goto("/bot/lists?q=imam");
  await page.getByRole("link", { name: "Exporter en CSV" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Exporter les listes" })).toBeVisible();
  await expect(page.locator(".facts")).toContainText("imam");
  await expect(page.locator("#export-lists button")).toBeHidden();
  // Créer une liste, puis supprimer une entrée.
  await page.goto("/bot/lists");
  await page.locator("details.repli > summary").click();
  await page.getByLabel("Nom de la nouvelle liste").fill("Bénévoles");
  await page.keyboard.press("Enter");
  await expect(page.locator(".segments .ici")).toHaveText("Bénévoles");
  await page.goto(`/bot/lists/entries/${id("13")}`);
  await page.getByText("Supprimer cette entrée").click();
  await page.getByRole("button", { name: "Supprimer pour de bon" }).click();
  await expect(page.locator(`#entree-${id("11")}`)).toBeVisible();
  await expect(page.locator(`#entree-${id("13")}`)).toHaveCount(0);
  await expect(page.getByRole("status").filter({ hasText: "Entrée supprimée." })).toBeFocused();
  // Les refus voulus plus haut, et rien d'autre.
  expect(problems.filter((said) => !said.startsWith("info:"))).toEqual(Array(2).fill("error: Failed to load resource: the server responded with a status of 409 (Conflict)"));
});
