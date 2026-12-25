// P5-T4a : le parcours du bot d'exemple dans un vrai navigateur, sans aucun script qui le suit : la feuille de style montre un
// écran à la fois, le bouton Retour revient au précédent. Les textes viennent de docs/bot-exemple.json.
import AxeBuilder from "@axe-core/playwright";
import { type Page, type TestInfo, expect, test } from "@playwright/test";

const words = {
  fr: { dir: "ltr", title: "Poser une question", hello: "Bonjour et bienvenue.", theme: "Mon compte", asks: "Que voulez-vous faire avec votre compte ?", topic: "Ouvrir un compte", answer: "Réponse", solved: "C’est réglé", done: "Tant mieux ! Nous restons là si besoin.", restart: "Retour au début", write: "Écrire à l’équipe", form: "Écrire au support" },
  ar: { dir: "rtl", title: "طرح سؤال", hello: "أهلًا وسهلًا.", theme: "حسابي", asks: "ماذا تريدون أن تفعلوا بحسابكم؟", topic: "فتح حساب", answer: "الجواب", solved: "حُلَّت المشكلة", done: "الحمد لله! نحن هنا إن احتجت إلينا.", restart: "العودة إلى البداية", write: "راسل الفريق", form: "راسل فريق الدعم" },
} as const;
type Lang = keyof typeof words;

async function journey(page: Page, info: TestInfo, lang: Lang) {
  const w = words[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  let requests = 0;
  const shown = page.locator(".ecran:visible");
  const link = (name: string) => shown.getByRole("link", { name, exact: true });
  for (const [width, height] of [[1440, 900], [390, 740]] as const) {
    for (const colorScheme of ["light", "dark"] as const) {
      await page.setViewportSize({ width, height });
      await page.emulateMedia({ colorScheme });
      await page.goto(`/w/v1/bot?lang=${lang}`);
      await expect(page.locator("html")).toHaveAttribute("dir", w.dir);
      await expect(page.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
      const look = async (name: string) => {
        await expect(shown).toHaveCount(1);
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
        for (const one of await shown.locator(".choix a").all()) expect((await one.boundingBox())!.height).toBeGreaterThanOrEqual(44);
        expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
        await page.screenshot({ path: info.outputPath(`parcours-${lang}-${width}-${colorScheme}-${name}.png`), fullPage: true });
      };
      await expect(shown).toContainText(w.hello);
      await look("accueil");
      page.on("request", () => requests++);
      await link(w.theme).click();
      await expect(shown.getByRole("heading", { name: w.asks })).toBeVisible();
      await look("theme");
      await link(w.topic).click();
      await expect(shown.getByRole("heading", { name: w.answer, exact: true })).toBeVisible();
      await look("reponse");
      await page.goBack();
      await expect(shown.getByRole("heading", { name: w.asks })).toBeVisible();
      await page.goForward();
      await link(w.solved).click();
      await expect(shown.getByRole("heading", { name: w.done })).toBeVisible();
      await look("fin");
      await link(w.restart).click();
      await expect(shown).toContainText(w.hello);
      expect(requests, "aucune requête pendant le parcours").toBe(0);
      page.removeAllListeners("request");
    }
  }
  await link(w.theme).click();
  await link(w.topic).click();
  await link(w.write).click();
  await expect(page.getByRole("heading", { level: 1, name: w.form })).toBeVisible();
  expect(problems).toEqual([]);
}

test("ac_p5_t4_example_journey_fr", async ({ page }, info) => journey(page, info, "fr"));
test("ac_p5_t4_example_journey_ar", async ({ page }, info) => journey(page, info, "ar"));

test("ac_p5_t4_journey_keyboard_moves_focus_to_the_screen", async ({ page }) => {
  await page.goto("/w/v1/bot?lang=fr");
  await page.locator(".ecran:visible").getByRole("link", { name: "Mon compte", exact: true }).focus();
  await page.keyboard.press("Enter");
  await expect(page.locator(".ecran:visible")).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(page.getByRole("link", { name: "Ouvrir un compte", exact: true })).toBeFocused();
  // Une adresse qui ne désigne aucun écran montre le premier.
  await page.goto("/w/v1/bot?lang=fr#e999");
  await expect(page.locator(".ecran:visible")).toContainText("Bonjour et bienvenue.");
});

// Un texte arabe qui contient un mot latin : la phrase se lit de droite à gauche, le mot de gauche à droite, le point à la fin.
test("ac_p5_t4_rtl_mixed_text_journey", async ({ page }, info) => {
  await page.setViewportSize({ width: 390, height: 740 });
  await page.goto("/w/v1/bot?lang=ar");
  const shown = page.locator(".ecran:visible");
  await shown.getByRole("link", { name: "جهاز متصل", exact: true }).click();
  await shown.getByRole("link", { name: "الجهاز لا يستجيب", exact: true }).click();
  const answer = shown.locator("p").filter({ hasText: "Wi-Fi" });
  const at = await answer.evaluate((paragraph) => {
    const node = [...paragraph.childNodes].find((n) => n.textContent!.includes("Wi-Fi"))!;
    const from = node.textContent!.indexOf("Wi-Fi");
    const box = (start: number, length: number) => {
      const range = document.createRange();
      range.setStart(node, start);
      range.setEnd(node, start + length);
      const { left, right, top } = range.getBoundingClientRect();
      return { left, right, top };
    };
    return { first: box(from, 1), last: box(from + 4, 1), dot: box(from + 5, 1) };
  });
  expect(at.first.right).toBeLessThanOrEqual(at.last.left);
  expect(at.dot.right).toBeLessThanOrEqual(at.first.left + 1);
  expect(at.dot.top).toBeCloseTo(at.first.top, 0);
  await page.screenshot({ path: info.outputPath("parcours-ar-mixte.png"), fullPage: true });
  await shown.getByRole("link", { name: "راسل الفريق", exact: true }).click();
  await expect(page.getByRole("heading", { level: 1, name: "راسل فريق الدعم" })).toBeVisible();
});
