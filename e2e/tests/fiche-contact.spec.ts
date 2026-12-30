// P1-T16d (F-CONTACT-1) : corriger une fiche contact, au clavier, en français et en arabe, sur un grand écran et sur un
// téléphone. Personnes et adresses inventées.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000fc";
const token = randomBytes(32);
const runs = [
  ["fr", "light", 1280],
  ["ar", "dark", 390],
] as const;
const numbers = new Map<string, string>();

test.beforeAll(() => {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  const card = (lang: string) => `
    WITH k AS (INSERT INTO contacts (display_name) VALUES ('Samia') RETURNING id),
         e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'samia-${lang}@example.org', id FROM k),
         c AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
               SELECT id, 'email', 'Horaires de la mosquée', 'open', now() FROM k RETURNING id, contact_id, number),
         m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
               SELECT id, 'inbound', contact_id, 'Salam, une question sur la page de la mosquée.' FROM c)
    SELECT '${lang} ' || number FROM c;`;
  const input = `INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'fiche@example.org', 'Fiche', 'agent');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');
    ${runs.map(([lang]) => card(lang)).join("\n")}`;
  const out = execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString();
  for (const line of out.trim().split("\n")) {
    const [lang, number] = line.split(" ");
    numbers.set(lang, `WS-${number}`);
  }
});

test("ac_p1_t16_edit_contact_card_e2e", async ({ context, page }, info) => {
  const words = {
    fr: { link: "Modifier la fiche", bad: "Ce nom ne convient pas", save: "Enregistrer", name: "Samia Haddad", mosque: "Mosquée des Lilas", notes: "Imam de la mosquée.\nPréfère le soir." },
    ar: { link: "تعديل السجل", bad: "هذا الاسم غير مقبول", save: "حفظ", name: "سامية حداد", mosque: "مسجد النور", notes: "إمام المسجد.\nيفضّل المساء." },
  } as const;
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
  for (const [lang, colorScheme, width] of runs) {
    const w = words[lang];
    const number = numbers.get(lang);
    const look = async (screen: string) => {
      const name = `fiche-${lang}-${screen}`;
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} : rien ne déborde`).toBe(true);
      const { violations } = await new AxeBuilder({ page }).analyze();
      expect(violations.map((v) => `${name} : ${v.id}`)).toEqual([]);
      await page.screenshot({ path: info.outputPath(`${name}.png`), fullPage: true });
    };
    await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
    await page.setViewportSize({ width: 1440, height: 900 });
    await page.emulateMedia({ colorScheme });
    await page.goto(`/c/${number}`);
    await page.getByRole("link", { name: w.link }).press("Enter");
    await page.setViewportSize({ width, height: 900 });
    const name = page.locator('input[name="name"]');
    await expect(name).toHaveValue("Samia");
    await name.fill("x".repeat(81));
    await page.locator('select[name="language"]').selectOption("ar");
    await page.locator('input[name="mosque"]').fill(w.mosque);
    await page.locator('textarea[name="notes"]').fill(w.notes);
    await name.press("Enter");
    await expect(page.getByRole("alert")).toContainText(w.bad);
    await expect(page.locator('textarea[name="notes"]')).toHaveValue(w.notes);
    await expect(page.locator('select[name="language"]')).toHaveValue("ar");
    await look("refus");

    await name.fill(w.name);
    await page.getByRole("button", { name: w.save }).press("Enter");
    await page.waitForURL((url) => url.pathname === `/c/${number}`);
    await page.setViewportSize({ width: 1440, height: 900 });
    const card = page.locator('section[aria-labelledby="contact-title"]');
    await expect(card).toContainText(w.mosque);
    await expect(card.locator(".fiche-notes")).toHaveText(w.notes, { useInnerText: true });
    await expect(page.locator("h1, h2").filter({ hasText: w.name }).or(page.getByText(w.name).first()).first()).toBeVisible();
    await look("panneau");
  }
  expect(errors).toEqual([]);
});
