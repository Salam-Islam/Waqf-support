// P3-T2a : la page du formulaire du site, sur un serveur où il est allumé (e2e/formulaire.toml), seule et dans le cadre d'un
// site admis. La preuve de travail est la vraie, à sa difficulté normale. Au plus 10 envois : la limite du serveur par IP.
import { execFileSync } from "node:child_process";
import { createServer } from "node:http";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type FrameLocator, type Page, type TestInfo, expect, test } from "@playwright/test";

const root = path.resolve(__dirname, "../..");
const psql = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
const sql = (input: string) => execFileSync("docker", psql, { cwd: root, input }).toString().trim();
const requests = (text: string) => Number(sql(`SELECT count(*) FROM messages WHERE body_text = '${text}'`));
const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==", "base64");
const [allowed, stranger] = [8099, 8098];

const words = {
  fr: { dir: "ltr", title: "Écrire au support", email: "Votre adresse email", message: "Votre message", files: "Fichiers (facultatif)", product: "Produit concerné (facultatif)", tv: "Télé de la mosquée", send: "Envoyer", done: "Demande envoyée" },
  ar: { dir: "rtl", title: "راسل فريق الدعم", email: "عنوان بريدك الإلكتروني", message: "رسالتك", files: "ملفات (اختياري)", product: "المنتج المعني (اختياري)", tv: "تلفاز المسجد", send: "إرسال", done: "أُرسل طلبك" },
  en: { dir: "ltr", title: "Write to support", email: "Your email address", message: "Your message", files: "Files (optional)", product: "Product concerned (optional)", tv: "Mosque TV", send: "Send", done: "Request sent" },
} as const;
type Lang = keyof typeof words;

async function fill(at: Page | FrameLocator, lang: Lang, message: string) {
  await at.getByLabel(words[lang].email).fill("nadia@example.net");
  await at.getByLabel(words[lang].message, { exact: true }).fill(message);
}

// Un vrai site hôte, sur une autre origine, qui montre la page dans un cadre.
async function host(page: Page, port: number) {
  const body = `<!doctype html><title>Site</title><iframe src="http://localhost:8081/w/v1/form?lang=fr" width="380" height="700"></iframe>`;
  const server = createServer((_, answer) => answer.setHeader("content-type", "text/html").end(body)).listen(port, "127.0.0.1");
  await page.goto(`http://localhost:${port}/`);
  server.close();
  return page.frameLocator("iframe");
}

// Un produit au catalogue : la page, gardée quelques secondes, montre alors le champ, dans chaque langue.
test.beforeAll(async ({ request }) => {
  sql(`INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position)
       VALUES ('product', 'tv', '${words.fr.tv}', '${words.ar.tv}', '${words.en.tv}', 1) ON CONFLICT DO NOTHING`);
  for (const lang of ["fr", "ar", "en"] as const) {
    const shown = async () => (await request.get(`/w/v1/form?lang=${lang}`)).text();
    await expect.poll(shown, { timeout: 20_000 }).toContain(words[lang].tv);
  }
});

async function looks(page: Page, info: TestInfo, lang: keyof typeof words) {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const checked = async (shot: string) => {
    const axe = await new AxeBuilder({ page }).analyze();
    expect(axe.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow, `${shot} : rien ne déborde`).toBeLessThanOrEqual(0);
    await page.screenshot({ path: info.outputPath(`formulaire-${shot}.png`), fullPage: true });
  };
  const w = words[lang];
  for (const width of [1440, 360]) {
    for (const colorScheme of ["light", "dark"] as const) {
      await page.setViewportSize({ width, height: 800 });
      await page.emulateMedia({ colorScheme });
      await page.goto(`/w/v1/form?lang=${lang}`);
      await expect(page.locator("html")).toHaveAttribute("dir", w.dir);
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(w.title);
      await checked(`${lang}-${width}-${colorScheme}`);
      await page.getByRole("button", { name: w.send }).click();
      await expect(page.getByLabel(w.email)).toBeFocused();
      await expect(page.getByRole("alert")).toBeVisible();
      await checked(`${lang}-${width}-${colorScheme}-refus`);
    }
  }
  const message = `Demande inventée ${lang}`;
  await fill(page, lang, message);
  await page.getByLabel(w.product).selectOption({ label: w.tv });
  await page.getByLabel(w.files).setInputFiles({ name: "écran.png", mimeType: "image/png", buffer: png });
  await checked(`${lang}-rempli`);
  await page.getByRole("button", { name: w.send }).click();
  await expect(page.getByRole("region", { name: w.done })).toBeFocused();
  await expect(page.locator("form")).toBeHidden();
  await checked(`${lang}-envoye`);
  expect(sql(`SELECT c.channel, c.product, a.filename FROM messages m JOIN conversations c ON c.id = m.conversation_id
              JOIN attachments a ON a.message_id = m.id WHERE m.body_text = '${message}'`)).toBe("widget|tv|écran.png");
  expect(problems).toEqual([]);
  expect(await page.context().cookies()).toEqual([]);
}

// Un appel écrit en toutes lettres par langue : la traçabilité cherche ces noms dans le code.
test("ac_p3_t2_rtl_snapshot_fr", async ({ page }, info) => looks(page, info, "fr"));
test("ac_p3_t2_rtl_snapshot_ar", async ({ page }, info) => looks(page, info, "ar"));
test("ac_p3_t2_rtl_snapshot_en", async ({ page }, info) => looks(page, info, "en"));

// AC-WIDGET-5 : rien n'est gardé, ni chez le site hôte, ni dans la page ; un site qui n'est pas admis ne peut pas la montrer.
test("ac_p3_t1_no_host_storage_e2e", async ({ page, context }) => {
  const form = await host(page, allowed);
  await fill(form, "fr", "Depuis un cadre");
  const kept = () => [localStorage.length, sessionStorage.length, document.cookie];
  const inside = page.frames()[1];
  expect(await inside?.evaluate(kept)).toEqual([0, 0, ""]);
  await form.getByRole("button", { name: "Envoyer" }).click();
  await expect(form.getByRole("heading", { name: "Demande envoyée" })).toBeVisible();
  expect(requests("Depuis un cadre")).toBe(1);
  expect(await page.evaluate(kept)).toEqual([0, 0, ""]);
  expect(await inside?.evaluate(kept)).toEqual([0, 0, ""]);
  expect(await context.cookies()).toEqual([]);

  const refused = page.waitForEvent("console", (msg) => msg.text().includes("frame-ancestors"));
  const other = await host(page, stranger);
  await refused;
  await expect(other.locator("form")).toHaveCount(0);
});

// Une réponse perdue après l'envoi : le message reste, et le renvoyer ne crée pas de seconde demande. Changé, il part à part.
test("ac_p3_t2_lost_answer_keeps_the_message_and_sends_once", async ({ page }) => {
  await page.goto("/w/v1/form?lang=fr");
  await fill(page, "fr", "Réponse perdue");
  await page.route("**/w/v1/conversations", async (route) => {
    await route.fetch();
    await route.abort();
  }, { times: 1 });
  const send = page.getByRole("button", { name: "Envoyer" });
  await send.click();
  await expect(page.getByRole("alert")).toContainText("Vérifiez votre connexion");
  await expect(page.getByLabel("Votre message", { exact: true })).toHaveValue("Réponse perdue");
  expect(requests("Réponse perdue")).toBe(1);
  await page.getByLabel("Votre message", { exact: true }).fill("Réponse perdue, complétée");
  await send.click();
  await expect(page.getByRole("alert")).toContainText("a changé depuis son premier envoi");
  await page.getByLabel("Votre message", { exact: true }).fill("Réponse perdue");
  await page.getByLabel("Votre message", { exact: true }).fill("Réponse perdue, complétée");
  await send.click();
  await expect(page.getByRole("heading", { name: "Demande envoyée" })).toBeVisible();
  expect([requests("Réponse perdue"), requests("Réponse perdue, complétée")]).toEqual([1, 1]);
});

// Un défi périmé pendant que la personne écrivait : le script en demande un neuf, sans rien lui dire.
test("ac_p3_t2_stale_challenge_is_replaced", async ({ page }) => {
  await page.goto("/w/v1/form?lang=fr");
  const seen: string[] = [];
  page.on("request", (request) => { if (request.method() === "POST") seen.push(request.headers()["idempotency-key"] ?? ""); });
  await page.route("**/w/v1/conversations", (route) => route.fulfill({ status: 400, json: { error: "challenge", message: "périmé" } }), { times: 1 });
  await fill(page, "fr", "Défi périmé");
  // Le produit, les fichiers, la politique de confidentialité, puis l'envoi.
  await page.keyboard.press("Tab");
  await expect(page.getByLabel(words.fr.product)).toBeFocused();
  await page.keyboard.press("Tab");
  await page.keyboard.press("Tab");
  await page.keyboard.press("Tab");
  await expect(page.getByRole("button", { name: "Envoyer" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { name: "Demande envoyée" })).toBeVisible();
  expect(seen).toHaveLength(2);
  expect(seen[0]).toMatch(/^[0-9a-f]{32}$/);
  expect(seen[1]).toBe(seen[0]);
});

// Refusé avant d'envoyer : message trop long, compté comme le serveur, et fichiers trop nombreux, qui se retirent.
test("ac_p3_t2_limits_told_before_sending", async ({ page }) => {
  await page.goto("/w/v1/form?lang=fr");
  let sent = 0;
  await page.route("**/w/v1/conversations", (route) => { sent += 1; return route.abort(); });
  const [message, files, send, alert] = [page.getByLabel("Votre message", { exact: true }), page.getByLabel("Fichiers (facultatif)"), page.getByRole("button", { name: "Envoyer" }), page.getByRole("alert")];
  // Un émoji est un caractère, pas deux.
  await fill(page, "fr", "🕌".repeat(5000));
  await expect(page.locator("#compte")).toHaveText("5000 / 5000");
  await message.press("End");
  await message.pressSequentially("é");
  await expect(page.locator("#compte")).toHaveText("5001 / 5000");
  await send.click();
  await expect(alert).toHaveText("Votre message est trop long : 5 000 caractères au plus.");
  await expect(message).toBeFocused();
  await expect(message).toHaveAttribute("aria-invalid", "true");
  await expect(message).toHaveAccessibleDescription(/trop long.*5001/);
  await message.fill("Quatre fichiers");
  // Le refus s'efface dès que le champ en cause change.
  await expect(alert).toBeHidden();
  await expect(message).not.toHaveAttribute("aria-invalid");
  await files.setInputFiles([1, 2, 3, 4].map((n) => ({ name: `${n}.png`, mimeType: "image/png", buffer: png })));
  await send.click();
  await expect(alert).toHaveText("Trois fichiers au plus, et 10 Mo en tout.");
  expect(sent).toBe(0);
  await page.getByRole("button", { name: "Retirer les fichiers" }).click();
  await expect(files).toBeFocused();
  await expect(page.getByRole("button", { name: "Retirer les fichiers" })).toBeHidden();
  await expect(alert).toBeHidden();
  await send.click();
  await expect(alert).toContainText("Vérifiez votre connexion");
  expect(sent).toBe(1);
});

// Changer de langue effacerait le message : la page prévient d'abord ; fermer ou recharger, le navigateur demande.
test("ac_p3_t2_typed_message_not_lost_by_leaving", async ({ page }) => {
  await page.goto("/w/v1/form?lang=fr");
  await fill(page, "fr", "Ne pas perdre");
  const asked = page.waitForEvent("dialog");
  const reload = page.reload({ timeout: 2000 }).catch(() => null);
  const dialog = await asked;
  expect(dialog.type()).toBe("beforeunload");
  await dialog.dismiss();
  await reload;
  const [arabic, alert, message] = [page.getByRole("link", { name: "العربية" }), page.getByRole("alert"), page.getByLabel("Votre message", { exact: true })];
  await arabic.click();
  await expect(alert).toContainText("effacera votre message");
  await message.press("End");
  await message.pressSequentially(" !");
  await expect(alert).toBeHidden();
  await arabic.click();
  await expect(alert).toBeVisible();
  await expect(message).toHaveValue("Ne pas perdre !");
  await arabic.click();
  await expect(page.locator("html")).toHaveAttribute("lang", "ar");
});

// Le défi demandé à la première frappe a échoué : un seul clic, une fois le réseau revenu, suffit.
test("ac_p3_t2_failed_challenge_is_asked_again", async ({ page }) => {
  await page.goto("/w/v1/form?lang=fr");
  await page.route("**/w/v1/challenge", (route) => route.abort(), { times: 1 });
  const lost = page.waitForEvent("requestfailed");
  await fill(page, "fr", "Défi coupé");
  await lost;
  await page.route("**/w/v1/conversations", (route) => route.fulfill({ status: 202, json: { status: "received", message: "Reçu" } }));
  await page.getByRole("button", { name: "Envoyer" }).click();
  await expect(page.getByRole("heading", { name: "Demande envoyée" })).toBeVisible();
});

test("ac_p3_t2_without_script_says_where_to_write", async ({ browser }, info) => {
  const page = await browser.newPage({ javaScriptEnabled: false, baseURL: "http://localhost:8081", viewport: { width: 390, height: 600 } });
  await page.goto("/w/v1/form?lang=fr");
  await expect(page.getByText("Écrivez-nous plutôt à aide@example.org")).toBeVisible();
  await expect(page.locator("form")).toBeHidden();
  await page.screenshot({ path: info.outputPath("sans-script.png") });
  await page.close();
});
