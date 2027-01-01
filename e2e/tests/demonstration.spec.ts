// P3-T4 : la page de démonstration du dépôt, telle quelle, servie depuis une autre origine. Aucune demande n'est envoyée.
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { expect, type Page, test, type TestInfo } from "@playwright/test";

const demo = readFileSync(join(__dirname, "../../docs/demo/formulaire.html"));

test("ac_p3_t4_demo_page_opens_the_form", async ({ page }) => {
  const problems: string[] = [];
  page.on("pageerror", (error) => problems.push(String(error)));
  const server = createServer((_, answer) => answer.setHeader("content-type", "text/html; charset=utf-8").end(demo)).listen(8095, "127.0.0.1");
  await page.goto("http://localhost:8095/formulaire.html");
  server.close();
  await page.getByRole("button", { name: "Aide" }).click();
  await page.frameLocator("iframe").getByRole("link", { name: "Écrire à l’équipe" }).click();
  await expect(page.frameLocator("iframe").getByRole("heading", { name: "Écrire au support" })).toBeVisible();
  await expect(page.frameLocator("iframe").getByLabel("Votre message", { exact: true })).toBeVisible();
  expect(problems).toEqual([]);
});

// P5-T4d : le site fictif de l'outil, son bouton, le bot d'exemple, puis une page sans envoi à la place du formulaire.
const words = {
  fr: { dir: "ltr", site: "Mosquée d’exemple", open: "Aide", bot: "Poser une question", write: "Écrire à l’équipe", end: "Rien n’est envoyé" },
  ar: { dir: "rtl", site: "مسجد تجريبي", open: "المساعدة", bot: "طرح سؤال", write: "راسلوا الفريق", end: "لا يُرسَل أي شيء" },
} as const;

async function visit(page: Page, info: TestInfo, lang: keyof typeof words) {
  const w = words[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  page.on("request", (request) => request.method() !== "GET" && problems.push(request.url()));
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 800 });
    await page.goto(`/demo?lang=${lang}`);
    await expect(page.locator("html")).toHaveAttribute("dir", w.dir);
    await expect(page.getByText(w.site, { exact: true })).toBeVisible();
    expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => v.id)).toEqual([]);
    await page.screenshot({ path: info.outputPath(`demo-${lang}-${width}.png`) });
    await page.getByRole("button", { name: w.open, exact: true }).click();
    const frame = page.frameLocator("iframe");
    await frame.getByRole("link", { name: new RegExp(`^${w.bot}`) }).click();
    const shown = frame.locator(".ecran:visible");
    await expect(shown).toHaveCount(1);
    await page.screenshot({ path: info.outputPath(`demo-${lang}-${width}-bot.png`) });
    await shown.locator(`a[lang=${lang}]`).click();
    await shown.getByRole("link", { name: w.write, exact: true }).click();
    await expect(frame.getByText(w.end)).toBeVisible();
    await expect(frame.locator("form")).toHaveCount(0);
    await page.keyboard.press("Escape");
    await expect(page.getByRole("dialog")).toBeHidden();
  }
  expect(problems).toEqual([]);
}

test("ac_p5_t4_demo_opens_the_example_bot_fr", ({ page }, info) => visit(page, info, "fr"));
test("ac_p5_t4_demo_opens_the_example_bot_ar", ({ page }, info) => visit(page, info, "ar"));
