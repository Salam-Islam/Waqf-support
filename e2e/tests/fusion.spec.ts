// P1-T16b (F-CONTACT-3) : ranger une fiche contact dans une autre, au clavier, en français et en arabe, sur un grand écran et
// sur un téléphone. Personnes et adresses inventées.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000fd";
const token = randomBytes(32);
const runs = [
  ["fr", "light", 1280],
  ["ar", "dark", 390],
] as const;
/// Numéro de la demande écrite depuis chaque adresse.
const numbers = new Map<string, string>();

test.beforeAll(() => {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  const card = (name: string, email: string, subject: string) => `
    WITH k AS (INSERT INTO contacts (display_name) VALUES ('${name}') RETURNING id),
         e AS (INSERT INTO contact_emails (email, contact_id) SELECT '${email}', id FROM k),
         c AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
               SELECT id, 'email', '${subject}', 'open', now() FROM k RETURNING id, contact_id, number),
         m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
               SELECT id, 'inbound', contact_id, 'Salam, une question sur la page de la mosquée.' FROM c)
    SELECT '${email} ' || number FROM c;`;
  const cards = runs.flatMap(([lang]) => [
    card("Nadia Benali", `nadia-${lang}@example.org`, "Heure du vendredi"),
    card("Nadia B.", `nadia-maison-${lang}@example.net`, "Photo de la mosquée"),
  ]);
  const input = `INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'fusion@example.org', 'Fusion', 'agent');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');
    ${cards.join("\n")}`;
  const out = execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString();
  for (const line of out.trim().split("\n")) {
    const [email, number] = line.split(" ");
    numbers.set(email, `WS-${number}`);
  }
});

test("ac_p1_t16_merge_two_cards_e2e", async ({ context, page }, info) => {
  const words = {
    fr: { link: "Fusionner avec une autre fiche", none: "Aucune fiche ne correspond", find: "Chercher la fiche", confirm: "Fusionner définitivement", others: "Autres adresses" },
    ar: { link: "دمج مع سجل آخر", none: "لا يوجد سجل مطابق", find: "البحث عن السجل", confirm: "دمج نهائي", others: "عناوين أخرى" },
  } as const;
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
  for (const [lang, colorScheme, width] of runs) {
    const w = words[lang];
    const other = `nadia-maison-${lang}@example.net`;
    const number = numbers.get(`nadia-${lang}@example.org`);
    const look = async (screen: string) => {
      const name = `fusion-${lang}-${screen}`;
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} : rien ne déborde`).toBe(true);
      const { violations } = await new AxeBuilder({ page }).analyze();
      expect(violations.map((v) => `${name} : ${v.id}`)).toEqual([]);
      await page.screenshot({ path: info.outputPath(`${name}.png`), fullPage: true });
    };
    await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.emulateMedia({ colorScheme });
    await page.goto(`/c/${number}`);
    await page.locator("#gerer-personne").press("Enter");
    await page.getByRole("link", { name: w.link }).press("Enter");
    await page.setViewportSize({ width, height: 900 });
    const field = page.locator('input[name="with"]');
    const find = page.getByRole("button", { name: w.find });
    await field.fill("personne@example.net");
    await find.press("Enter");
    await expect(page.getByRole("alert")).toContainText(w.none);
    await expect(field).toHaveValue("personne@example.net");
    await look("refus");

    await field.fill(other);
    await field.press("Enter");
    await expect(page.locator(".fiches-fusion section")).toHaveCount(2);
    await expect(page.locator(".fiches-fusion")).toContainText(other);
    expect(page.url(), "l'adresse n'est jamais dans l'URL").not.toContain("example.net");
    await look("comparaison");
    await page.getByRole("button", { name: w.confirm }).press("Enter");

    await page.waitForURL((url) => url.pathname === `/c/${number}`);
    await page.setViewportSize({ width: 1440, height: 900 });
    const card = page.locator('section[aria-labelledby="contact-title"]');
    await expect(card).toContainText(w.others);
    await expect(card).toContainText(other);
    await expect(card).toContainText("Photo de la mosquée");
    await look("fiche");
  }
  expect(errors).toEqual([]);
});
