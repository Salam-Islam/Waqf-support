// P4-T2a : pages publiques du centre d'aide, en français et en arabe, à 1440 et 390 px. Elles n'ont aucun script ; le
// parcours au clavier tourne JavaScript coupé (axe, lui, en a besoin).
import { execFileSync } from "node:child_process";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const root = path.resolve(__dirname, "../..");
const psql = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
const png = "iVBORw0KGgoAAAANSUhEUgAAAoAAAADwAQMAAACqvkeIAAAABlBMVEXGz+omNF/Mbx/wAAAAPUlEQVR42u3MMQ0AAAgDsPk3DR4WDo5WQBMAAAAAAACA16YnFAqFQqFQKBQKhUKhUCgUXoYAAAAAAAAAnQXqcowrtxcxeAAAAABJRU5ErkJggg==";
const author = "0190a8f0-0000-7000-8000-00000000000b";
const image = "0190a8f0-0000-7000-8000-0000000000e1";
const [french, arabic] = ["0190a8f0-0000-7000-8000-0000000000f1", "0190a8f0-0000-7000-8000-0000000000a1"];

// Le premier titre écrit donne h2, qu'il commence par « # » (français) ou « ## » (arabe) : axe, heading-order.
const bodies = {
  fr: `Quand personne ne touche la télévision, elle peut s'éteindre **au bout de quatre heures**. Voici comment l'éviter.

# Régler la mise en veille

1. Ouvrez les *réglages* de la télévision.
2. Choisissez « Économie d'énergie », puis \`Jamais\`.

![Réglage de la mise en veille, sur « Jamais »](/media/${image})

> Sur certains modèles, ce réglage revient après une coupure de courant.

## Si l'écran s'éteint encore

- Vérifiez le minuteur.
- Écrivez-nous avec le [modèle exact](https://example.org/modele).`,
  ar: `عندما لا يلمس أحد التلفاز، قد ينطفئ **بعد أربع ساعات**. إليك كيف تتجنب ذلك.

## ضبط وضع السكون

1. افتح *إعدادات* التلفاز.
2. اختر «توفير الطاقة» ثم \`Never\`.

![إعداد وضع السكون](/media/${image})

> في بعض الطرازات يعود هذا الإعداد بعد انقطاع التيار.

### إذا استمر انطفاء الشاشة

- تحقق من المؤقت.
- راسلنا مع ذكر [الطراز](https://example.org/modele).`,
};

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  const article = (id: string, lang: "fr" | "ar", slug: string, title: string, source: string) => `
    INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, source_version, author_id, updated_at)
      SELECT '${id}', c.id, '${french}', '${lang}', '${slug}', $t$${title}$t$, $t$${bodies[lang]}$t$, ${source}, '${author}', now()
      FROM kb_collections c WHERE c.slug = 'ecran';
    INSERT INTO article_versions (article_id, number, title, body_md, source_version, author_id, created_at, products, app_version_range, authority)
      SELECT id, 1, title, body_md, source_version, author_id, '2026-12-23T10:00:00Z', '{tv}', '>=6.2', 'official' FROM articles WHERE id = '${id}';
    UPDATE articles SET status = 'published', live_version = 1 WHERE id = '${id}';`;
  const input = `BEGIN;
    INSERT INTO agents (id, email, display_name, role) VALUES ('${author}', 'aide@example.org', 'Aide', 'agent');
    INSERT INTO kb_collections (slug, titles) VALUES ('ecran', '{"fr":"Écran et télévision","ar":"الشاشة والتلفاز"}');
    ${article(french, "fr", "veille", "La télévision s'éteint toute seule", "NULL")}
    ${article(arabic, "ar", "sukun", "التلفاز ينطفئ وحده", "1")}
    INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
      SELECT id, 2, title, body_md || ' ', author_id, now() FROM articles WHERE id = '${french}';
    INSERT INTO article_images (id, state, png, width, height, author_id, created_at, settled_at)
      VALUES ('${image}', 'ready', decode('${png}', 'base64'), 640, 240, '${author}', now(), now());
    INSERT INTO article_version_images SELECT article_id, number, '${image}' FROM article_versions;
    COMMIT;`;
  execFileSync("docker", psql, { cwd: root, input });
});

async function reads({ page, context }: { page: Page; context: BrowserContext }, info: TestInfo, lang: string, dir: string, address: string, title: string) {
  const problems: string[] = [];
  // Refus de la CSP compris (données structurées, styles, image) : Chromium les écrit dans la console.
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  for (const width of [1440, 390]) {
    for (const colorScheme of ["light", "dark"] as const) {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme });
      expect((await page.goto(address))?.status()).toBe(200);
      await expect(page.locator("html")).toHaveAttribute("dir", dir);
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(title);
      await page.locator("article img").scrollIntoViewIfNeeded();
      await expect(page.locator("article img")).toHaveJSProperty("naturalWidth", 640);
      const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
      expect(overflow, `${width} px : rien ne déborde`).toBeLessThanOrEqual(0);
      const small = await page.evaluate(() =>
        [...document.querySelectorAll("body *")].filter((e) => parseFloat(getComputedStyle(e).fontSize) < 16).map((e) => e.tagName),
      );
      expect(small).toEqual([]);
      const axe = await new AxeBuilder({ page }).analyze();
      expect(axe.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
      await page.evaluate(() => window.scrollTo(0, 0));
      await page.screenshot({ path: info.outputPath(`article-${lang}-${width}-${colorScheme}.png`), fullPage: true });
    }
  }
  expect(problems).toEqual([]);
  expect(await context.cookies()).toEqual([]);
}

test("ac_p4_t2_public_article_fr", ({ page, context }, info) =>
  reads({ page, context }, info, "fr", "ltr", "/fr/ecran/veille", "La télévision s'éteint toute seule"));

test("ac_p4_t2_public_article_ar", ({ page, context }, info) =>
  reads({ page, context }, info, "ar", "rtl", "/ar/ecran/sukun", "التلفاز ينطفئ وحده"));

test("ac_p4_t2_public_lists", async ({ page }, info) => {
  for (const [lang, title] of [["fr", "La télévision s'éteint toute seule"], ["ar", "التلفاز ينطفئ وحده"]]) {
    for (const width of [1440, 390]) {
      await page.setViewportSize({ width, height: 900 });
      for (const [name, address] of [["accueil", `/${lang}`], ["collection", `/${lang}/ecran`]]) {
        expect((await page.goto(address))?.status()).toBe(200);
        const axe = await new AxeBuilder({ page }).analyze();
        expect(axe.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
        const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(overflow, `${address}, ${width} px : rien ne déborde`).toBeLessThanOrEqual(0);
        await page.screenshot({ path: info.outputPath(`${name}-${lang}-${width}.png`), fullPage: true });
      }
      await page.getByRole("link", { name: title }).click();
      await expect(page.getByRole("heading", { level: 1 })).toHaveText(title);
    }
  }
});

test("ac_p4_t2_public_languages_by_keyboard", async ({ browser, baseURL }) => {
  const page = await browser.newPage({ baseURL, javaScriptEnabled: false });
  await page.goto("/fr/ecran/veille");
  await page.keyboard.press("Tab");
  await expect(page.getByRole("link", { name: "Aller au contenu" })).toBeFocused();
  await page.keyboard.press("Tab");
  await page.keyboard.press("Tab");
  await expect(page.getByRole("link", { name: "العربية" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/ar\/ecran\/sukun$/);
  await page.close();
});

// P4-T2b : chercher depuis l'accueil, JavaScript coupé, au clavier ; la page passe axe, sans débordement.
test("ac_p4_t2b_public_search", async ({ browser, baseURL }, info) => {
  for (const [lang, typed, title, none] of [
    ["fr", "ECRAN minuteur", "La télévision s'éteint toute seule", "Aucune réponse"],
    ["ar", "اعدادات التلفاز", "التلفاز ينطفئ وحده", "لا توجد إجابة"],
  ]) {
    for (const width of [1440, 390]) {
      for (const colorScheme of ["light", "dark"] as const) {
        const context = await browser.newContext({ baseURL, javaScriptEnabled: false, viewport: { width, height: 900 }, colorScheme });
        const page = await context.newPage();
        await page.goto(`/${lang}`);
        await page.screenshot({ path: info.outputPath(`accueil-${lang}-${width}-${colorScheme}.png`), fullPage: true });
        await page.getByRole("searchbox").fill(typed);
        await page.keyboard.press("Enter");
        await expect(page).toHaveURL(new RegExp(`/${lang}/search\\?q=`));
        await expect(page.getByRole("searchbox")).toHaveValue(typed);
        await expect(page.getByRole("link", { name: title })).toBeVisible();
        const found = page.url();
        await page.screenshot({ path: info.outputPath(`recherche-${lang}-${width}-${colorScheme}.png`), fullPage: true });
        await page.getByRole("searchbox").fill("zzz");
        await page.getByRole("search").getByRole("button").click();
        await expect(page.getByText(none)).toBeVisible();
        expect(await context.cookies()).toEqual([]);
        await context.close();
        // axe a besoin de JavaScript.
        const scripted = await browser.newContext({ baseURL, viewport: { width, height: 900 }, colorScheme });
        const checked = await scripted.newPage();
        for (const address of [found, `/${lang}/search?q=zzz`]) {
          expect((await checked.goto(address))?.status()).toBe(200);
          const axe = await new AxeBuilder({ page: checked }).analyze();
          expect(axe.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
          const overflow = await checked.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
          expect(overflow, `${address}, ${width} px : rien ne déborde`).toBeLessThanOrEqual(0);
        }
        await scripted.close();
      }
    }
  }
});

// P4-T2c : donner son avis, JavaScript coupé, au clavier ; la page de remerciement passe axe, sans débordement.
test("ac_p4_t2c_public_feedback", async ({ browser, baseURL }, info) => {
  for (const [lang, address, yes, thanks] of [
    ["fr", "/fr/ecran/veille", "Oui", "Merci pour votre avis"],
    ["ar", "/ar/ecran/sukun", "نعم", "شكرًا على رأيكم"],
  ]) {
    for (const width of [1440, 390]) {
      for (const colorScheme of ["light", "dark"] as const) {
        const options = { baseURL, viewport: { width, height: 900 }, colorScheme };
        const context = await browser.newContext({ ...options, javaScriptEnabled: false });
        const page = await context.newPage();
        await page.goto(address);
        // Le commentaire est replié : le déplier au clavier, sans script.
        await page.locator("form.avis summary").focus();
        await page.keyboard.press("Enter");
        await page.getByRole("textbox").fill("Commentaire inventé");
        await page.locator("form.avis").screenshot({ path: info.outputPath(`avis-${lang}-${width}-${colorScheme}.png`) });
        await page.getByRole("textbox").press("Tab");
        await expect(page.getByRole("button", { name: yes, exact: true })).toBeFocused();
        await page.keyboard.press("Enter");
        await expect(page).toHaveURL(new RegExp(`${address}/avis$`));
        await expect(page.getByRole("heading", { level: 1 })).toHaveText(thanks);
        expect(await context.cookies()).toEqual([]);
        await context.close();
        // axe a besoin de JavaScript.
        const scripted = await browser.newContext(options);
        const checked = await scripted.newPage();
        expect((await checked.goto(`${address}/avis`))?.status()).toBe(200);
        const axe = await new AxeBuilder({ page: checked }).analyze();
        expect(axe.violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
        const overflow = await checked.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
        expect(overflow, `${address}, ${width} px : rien ne déborde`).toBeLessThanOrEqual(0);
        await scripted.close();
      }
    }
  }
});
