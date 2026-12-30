// P2-T29b (F-CONV-2, F-INBOX-2) : l'agent choisit le produit et le thème d'une demande au clavier, le fil le dit, la liste se
// filtre dessus et la demande ouverte garde ce filtre.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type Page, type TestInfo, expect, test } from "@playwright/test";

const id = "0190a8f0-0000-7000-8000-0000000000e1";
const token = randomBytes(32);
const url = "https://localhost:8080";

function sql(input: string): string {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${id}', 'classement@example.org', 'Classement', 'agent') ON CONFLICT DO NOTHING;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id}', now() + interval '1 day');
    INSERT INTO catalogue_items (kind, slug, label_fr, label_ar, label_en, position) VALUES
      ('product', 'ecran-essai', 'Écran de la mosquée, avec un nom assez long', 'شاشة المسجد باسم طويل بعض الشيء', 'Mosque screen', 900),
      ('theme', 'son-essai', 'Le son', 'الصوت', 'Sound', 900) ON CONFLICT DO NOTHING;`);
});

const words = {
  fr: { product: "Écran de la mosquée, avec un nom assez long", theme: "Le son", said: "Produit :", none: "Non précisé", save: "Enregistrer" },
  ar: { product: "شاشة المسجد باسم طويل بعض الشيء", theme: "الصوت", said: "المنتج:", none: "غير محدد", save: "حفظ" },
} as const;

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`classement-${name}.png`) });
}

for (const lang of ["fr", "ar"] as const) {
  test(`ac_p2_t29_choose_then_filter_e2e (${lang})`, async ({ page, context }, info) => {
    const w = words[lang];
    const number = `WS-${sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
        n AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since) SELECT id, 'email', 'Essai de classement', 'open', now() FROM c RETURNING id, number, contact_id),
        m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Bonjour' FROM n)
      SELECT number FROM n`)}`;
    await context.addCookies([
      { name: "__Host-sid", value: token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
      { name: "__Host-waqf-lang", value: lang, url, secure: true },
    ]);
    const problems: string[] = [];
    page.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) problems.push(`${msg.type()}: ${msg.text()}`); });
    page.on("pageerror", (error) => problems.push(String(error)));
    await page.goto(`/c/${number}`);
    for (const [field, name] of [["product", w.product], ["theme", w.theme]] as const) {
      const select = page.locator(`#triage-${field}`);
      await expect(select.locator("option:checked")).toHaveText(w.none);
      // Le bouton ne paraît qu'une fois le choix changé ; tout se fait au clavier.
      const save = page.locator("form", { has: select }).getByRole("button", { name: w.save });
      await expect(save).toBeHidden();
      await select.focus();
      await page.keyboard.press("End");
      await expect(select.locator("option:checked")).toHaveText(name);
      await page.keyboard.press("Tab");
      await expect(save).toBeFocused();
      await page.keyboard.press("Enter");
      await expect(page.locator(".change").filter({ hasText: name })).toBeVisible();
      await expect(select.locator("option:checked")).toHaveText(name);
      await expect(save).toBeHidden();
    }
    await expect(page.locator(".change").filter({ hasText: w.said })).toBeVisible();
    for (const [name, width, scheme] of [["1440", 1440, "light"], ["1440-sombre", 1440, "dark"], ["390", 390, "light"]] as const) {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme: scheme });
      await look(page, info, `${lang}-${name}`);
    }
    await page.setViewportSize({ width: 1440, height: 900 });

    await page.goto("/inbox?view=open");
    await page.locator(".tri > summary").click();
    await page.locator("#product-filter").selectOption({ label: w.product });
    await page.locator("#theme-filter").selectOption({ label: w.theme });
    await look(page, info, `${lang}-filtres`);
    await page.locator(".list-filter button").click();
    await expect(page).toHaveURL(/product=ecran-essai&theme=son-essai/);
    const row = page.locator(`a[href^="/c/${number}?"]`);
    await expect(row).toBeVisible();
    await row.click();
    await expect(page).toHaveURL(new RegExp(`/c/${number}\\?.*product=ecran-essai&theme=son-essai`));
    await look(page, info, `${lang}-liste`);
    expect(problems).toEqual([]);
  });
}
