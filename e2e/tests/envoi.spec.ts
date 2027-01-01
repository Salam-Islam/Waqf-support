// P2-T37b (F-ADMIN-1) : la page « Envoi des emails », au clavier, en français et en arabe. Éteindre ferme aussi le formulaire du
// site, tout de suite ; à la fin, l'envoi est rallumé pour les autres fichiers. La boîte est inventée : aucun email ne part.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { expect, test } from "@playwright/test";

const owner = "0190a8f0-0000-7000-8000-0000000000ec";
const token = randomBytes(32);

test.beforeAll(() => {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  const input = `INSERT INTO agents (id, email, display_name, role) VALUES ('${owner}', 'envoi@example.org', 'Envoi', 'owner');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${owner}', now() + interval '1 day');`;
  execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input });
});

test("ac_p2_t37_sending_page_e2e", async ({ context, page }, info) => {
  const words = {
    fr: { title: "Envoi des emails", saved: "Réglages enregistrés." },
    ar: { title: "إرسال البريد", saved: "حُفظت الإعدادات." },
  } as const;
  const errors: string[] = [];
  page.on("pageerror", (error) => errors.push(String(error)));
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
  const mode = (value: string) => page.locator(`input[name="sending"][value="${value}"]`);
  const save = page.locator("#envoi form button");
  for (const [language, colorScheme, width] of [["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390]] as const) {
    const [w, name] = [words[language], `p2-t37b-${language}-${colorScheme}-${width}`];
    const look = async (screen: string) => {
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const { violations } = await new AxeBuilder({ page }).analyze();
      expect(violations.map((v) => `${name} ${screen} : ${v.id}`)).toEqual([]);
      await page.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await context.addCookies([{ name: "__Host-waqf-lang", value: language, url: "https://localhost:8081", secure: true }]);
    await page.setViewportSize({ width, height: 900 });
    await page.emulateMedia({ colorScheme });
    await page.goto("/admin");
    await page.locator('main a[href="/admin/sending"]').first().press("Enter");
    await expect(page.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await expect(mode("replies_acks")).toBeChecked();
    await look("allume");
    await mode("replies_acks").press("ArrowUp");
    await mode("replies").press("ArrowUp");
    await expect(mode("off")).toBeChecked();
    await save.press("Enter");
    await expect(page.locator("#envoi").getByRole("status")).toHaveText(w.saved);
    await expect(page.locator("#attente")).toBeVisible();
    await look("eteint");
    expect((await page.request.get("/w/v1/form")).status(), "sans accusés, le formulaire est fermé").toBe(404);
    await mode("replies_acks").check();
    await save.press("Enter");
    await expect(page.locator("#attente")).toHaveCount(0);
    expect((await page.request.get("/w/v1/form")).status()).toBe(200);
  }
  expect(errors).toEqual([]);
});
