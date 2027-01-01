// P5-T4a, P5-T15c : le parcours du bot d'exemple dans un vrai navigateur : la feuille de style montre un écran à la fois, le
// bouton Retour revient au précédent, les réponses du visiteur restent dans la page jusqu'à l'envoi. Les textes viennent de docs/bot-exemple.json.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type Page, type TestInfo, expect, test } from "@playwright/test";

const words = {
  fr: { dir: "ltr", title: "Poser une question", hello: "Bonjour et bienvenue.", theme: "Mon compte", asks: "Que voulez-vous faire avec votre compte ?", topic: "Ouvrir un compte", solved: "C’est réglé", done: "Tant mieux ! Nous restons là si besoin.", restart: "Retour au début", write: "Écrire à l’équipe", form: "Écrire au support" },
  ar: { dir: "rtl", title: "طرح سؤال", hello: "أهلًا وسهلًا.", theme: "حسابي", asks: "ماذا تريدون أن تفعلوا بحسابكم؟", topic: "فتح حساب", solved: "حُلَّت المشكلة", done: "الحمد لله! نحن هنا إن احتجتم إلينا.", restart: "العودة إلى البداية", write: "راسلوا الفريق", form: "راسلوا فريق الدعم" },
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
      await page.goto(`/w/v1/bot?lang=${lang}#e0`);
      await expect(page.locator("html")).toHaveAttribute("dir", w.dir);
      await expect(page.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
      const look = async (name: string) => {
        await expect(shown).toHaveCount(1);
        expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
        for (const one of await shown.locator(".choix a").all()) expect((await one.boundingBox())!.height).toBeGreaterThanOrEqual(44);
        // Un choix de l'équipe prend toute la ligne ; un geste fixe est un lien souligné, à la largeur de son texte.
        const looks = await shown.locator(".choix a").evaluateAll((all) => all.map((one) => {
          const own = !one.classList.contains("fixe");
          const whole = Math.abs(one.getBoundingClientRect().width - one.closest("ul")!.getBoundingClientRect().width) < 1;
          return own === whole && own !== getComputedStyle(one).textDecorationLine.includes("underline");
        }));
        expect(looks).not.toContain(false);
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
      await expect(shown.getByRole("heading", { name: w.topic, exact: true })).toBeVisible();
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
  await expect(shown.getByRole("heading", { name: w.form })).toBeVisible();
  await expect(shown.locator("form")).toBeVisible();
  expect(problems).toEqual([]);
}

test("ac_p5_t4_example_journey_fr", async ({ page }, info) => journey(page, info, "fr"));
test("ac_p5_t4_example_journey_ar", async ({ page }, info) => journey(page, info, "ar"));

// P5-T9 : la langue d'abord, dite dans chacune ; la sienne ouvre le parcours sans rien demander, une autre le recharge dedans.
async function choosing(page: Page, info: TestInfo, lang: "fr" | "ar") {
  const [own, other, name, hello] = lang === "fr" ? ["Français", "ar", "العربية", words.ar.hello] as const : ["العربية", "fr", "Français", words.fr.hello] as const;
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const w = words[lang];
  const shown = page.locator(".ecran:visible");
  const menu = page.getByRole("navigation");
  for (const [width, colorScheme] of [[1440, "light"], [390, "dark"], [320, "light"]] as const) {
    await page.setViewportSize({ width, height: 740 });
    await page.emulateMedia({ colorScheme });
    await page.goto(`/w/v1/bot?lang=${lang}`);
    await expect(shown).toHaveCount(1);
    await expect(shown.getByRole("heading")).toHaveText(["Choisissez votre langueاختاروا لغتكمChoose your language"]);
    expect(await shown.getByRole("link").allInnerTexts()).toEqual(["Français", "العربية", "English"]);
    // Les mêmes liens, en petit, au-dessus : seulement une fois la langue choisie.
    await expect(menu).toBeHidden();
    for (const one of await shown.getByRole("link").all()) expect((await one.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => v.id)).toEqual([]);
    await page.screenshot({ path: info.outputPath(`langue-${lang}-${width}-${colorScheme}.png`), fullPage: true });
  }
  let requests = 0;
  page.on("request", () => requests++);
  await shown.getByRole("link", { name: own, exact: true }).press("Enter");
  await expect(shown).toContainText(w.hello);
  await expect(shown).toBeFocused();
  await expect(menu).toBeVisible();
  expect(requests).toBe(0);
  // Revenir au début ne la redemande pas ; le bouton Retour du navigateur, si.
  await shown.getByRole("link", { name: w.theme, exact: true }).click();
  await shown.getByRole("link", { name: w.restart, exact: true }).click();
  await expect(shown).toContainText(w.hello);
  for (let back = 0; back < 3; back++) await page.goBack();
  await expect(shown).toHaveAttribute("id", "langue");
  await shown.getByRole("link", { name, exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("lang", other);
  await expect(shown).toContainText(hello);
  // En cours de route, le menu du haut change de langue, au premier écran.
  await shown.getByRole("link", { name: words[other].theme, exact: true }).click();
  await menu.getByRole("link", { name: own, exact: true }).click();
  await expect(page.locator("html")).toHaveAttribute("lang", lang);
  await expect(shown).toContainText(w.hello);
  expect(problems).toEqual([]);
}

test("ac_p5_t9_language_chosen_first_fr_e2e", ({ page }, info) => choosing(page, info, "fr"));
test("ac_p5_t9_language_chosen_first_ar_e2e", ({ page }, info) => choosing(page, info, "ar"));

test("ac_p5_t4_journey_keyboard_moves_focus_to_the_screen", async ({ page }) => {
  await page.goto("/w/v1/bot?lang=fr#e0");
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
  await page.goto("/w/v1/bot?lang=ar#e0");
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
  await shown.getByRole("link", { name: "راسلوا الفريق", exact: true }).click();
  await expect(shown.getByRole("heading", { name: "راسلوا فريق الدعم" })).toBeVisible();
});

const asked = {
  fr: { other: "Autre chose", idea: "Proposer une idée", first: "Quel est votre prénom ?", hello: (name: string) => `Bienvenue, ${name}. Quelle est votre idée ?`, nobody: "cher visiteur", next: "Continuer", skip: "Passer", write: "Écrire à l’équipe", form: "Écrire au support", joined: "Vos réponses, jointes à la demande", remove: "Retirer", restart: "Retour au début", device: "Appareil connecté", unread: "L'affichage est illisible", number: "Quel numéro est écrit sous l'appareil ?", since: "Depuis quel jour l'affichage est-il illisible ?", look: (n: string) => `Merci. L'équipe regardera l'appareil ${n}.`, none: "sans numéro", email: "Votre adresse email", message: "Votre message", send: "Envoyer", sent: "Votre demande est envoyée" },
  ar: { other: "شيء آخر", idea: "اقتراح فكرة", first: "ما اسمكم الأول؟", hello: (name: string) => `مرحبًا، ${name}. ما فكرتكم؟`, nobody: "ضيفنا الكريم", next: "متابعة", skip: "تخطٍّ", write: "راسلوا الفريق", form: "راسلوا فريق الدعم", joined: "أجوبتكم المرفقة بالطلب", remove: "إزالة", restart: "العودة إلى البداية", device: "جهاز متصل", unread: "العرض غير مقروء", number: "ما الرقم المكتوب أسفل الجهاز؟", since: "منذ أي يوم أصبح العرض غير مقروء؟", look: (n: string) => `شكرًا. سينظر الفريق في الجهاز ${n}.`, none: "بدون رقم", email: "عنوان بريدكم الإلكتروني", message: "رسالتكم", send: "إرسال", sent: "أُرسل طلبك" },
} as const;

// La page, ses requêtes, et le corps de la demande : c'est un `Blob`, que Playwright ne lit pas, donc la page le dit elle-même.
// La réponse du serveur est jouée : la limite d'envois par adresse est prise par formulaire.spec.ts.
async function bot(page: Page, lang: Lang = "fr", query = "") {
  const w = asked[lang];
  const urls: string[] = [];
  const sent: Record<string, unknown>[] = [];
  const problems: string[] = [];
  page.on("request", (request) => urls.push(request.url()));
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await page.exposeFunction("told", (body: string) => sent.push(JSON.parse(body)));
  await page.addInitScript(() => {
    const real = window.fetch;
    window.fetch = async (path, options) => {
      if (options?.body instanceof Blob) await (window as unknown as { told: (body: string) => Promise<void> }).told(await options.body.text());
      return real(path, options);
    };
  });
  // Rien n'arrive au serveur : un défi d'essai suffit, et n'use pas les 30 permis par adresse en 10 minutes.
  await page.route("**/w/v1/challenge", (route) => route.fulfill({ json: { challenge: "essai", bits: 1 } }));
  await page.route("**/w/v1/conversations", (route) => route.fulfill({ status: 202, json: { status: "received", message: "Reçu" } }));
  await page.goto(`/w/v1/bot?lang=${lang}${query}#e0`);
  const shown = page.locator(".ecran:visible");
  return {
    w, urls, sent, problems, shown,
    field: shown.locator("[data-question]"),
    title: shown.locator("h2").first(),
    link: (name: string) => shown.getByRole("link", { name, exact: true }).click(),
    submit: async () => {
      await shown.getByLabel(w.email).fill("nadia@example.net");
      await shown.getByLabel(w.message, { exact: true }).fill("Voir mes réponses");
      await shown.getByRole("button", { name: w.send, exact: true }).click();
      await expect(page.getByRole("heading", { name: w.sent })).toBeVisible();
    },
  };
}

async function answers(page: Page, info: TestInfo, lang: Lang) {
  const { w, urls, sent, problems, shown, field, title, link, submit } = await bot(page, lang);
  const look = async (name: string) => {
    for (const [width, colorScheme] of [[1440, "light"], [390, "dark"]] as const) {
      await page.setViewportSize({ width, height: 800 });
      await page.emulateMedia({ colorScheme });
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
      await page.screenshot({ path: info.outputPath(`question-${lang}-${width}-${name}.png`), fullPage: true });
    }
  };
  await link(w.other);
  await link(w.idea);
  await expect(title).toHaveText(w.first);
  await look("vide");
  await link(w.next);
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(field).toBeFocused();
  await look("refus");
  await field.fill("  Amina ");
  await field.press("Enter");
  await expect(title).toHaveText(w.hello("Amina"));
  await expect(shown).toBeFocused();
  await field.fill("Un rappel\navant la prière");
  await look("texte");
  await link(w.next);
  await expect(title).toHaveText(w.form);
  await expect(shown.getByRole("listitem").filter({ hasText: "Amina" }).first()).toBeVisible();
  await expect(shown.getByRole("heading", { name: w.joined })).toBeVisible();
  await look("formulaire");
  // Rien n'a quitté la page : ni requête, ni adresse, ni mémoire du navigateur.
  expect(urls.filter((url) => !url.includes("/static/"))).toHaveLength(1);
  expect(await page.evaluate(() => [localStorage.length, sessionStorage.length, document.cookie, JSON.stringify(history.state).includes("Amina")])).toEqual([0, 0, "", false]);
  await submit();
  expect(urls.join(" ") + page.url()).not.toContain("Amina");
  expect(sent).toHaveLength(1);
  expect(sent[0]).toMatchObject({ path: "4.1.r.r", answers: [{ question: 20, value: "Amina" }, { question: 21, value: "Un rappel\navant la prière" }] });
  expect(problems).toEqual([]);
}

test("ac_p5_t15_answers_never_leave_before_submit_fr", ({ page }, info) => answers(page, info, "fr"));
test("ac_p5_t15_answers_never_leave_before_submit_ar", ({ page }, info) => answers(page, info, "ar"));

// Le bot d'exemple n'a ni lien ni vidéo : le site d'essai refuserait son import tant que l'adresse n'est pas dans sa liste. La page
// reçoit donc ici les lignes que le gabarit écrit (vérifiées à l'octet près par `ac_p5_t15_link_and_video_name_their_site`).
async function outside(page: Page, info: TestInfo, lang: Lang, words: { read: string; watch: string }) {
  const line = (url: string, text: string, site: string) => `<p><a href="${url}" target="_blank" rel="noopener noreferrer">${text}</a> <small dir="ltr">${site}</small></p>`;
  const lines = line("https://example.org/aide", words.read, "example.org") + line("https://www.youtube.com/watch?v=dQw4w9_Wg-Q&#38;t=90s", words.watch, "YouTube (1:30)")
    // Une carte d'article (P5-T15g), comme l'écrit `ac_p5_t15_article_card_is_plain_text`.
    + `<p><a href="/${lang}/ecran/veille" target="_blank" rel="noopener noreferrer">${words.read}</a><br><small>${words.watch}. ${words.read}.</small></p>`;
  await page.context().route("https://example.org/**", (route) => route.fulfill({ contentType: "text/html", body: "<title>Aide</title>" }));
  await page.route(/\/w\/v1\/bot\?/, async (route) => {
    const response = await route.fetch();
    const body = (await response.text()).replace('<h2 id="t0">', `<div id="s0">${lines}</div><h2 id="t0">`);
    await route.fulfill({ response, body });
  });
  const { w, problems, shown, field, title, link } = await bot(page, lang);
  for (const [width, colorScheme] of [[1440, "light"], [390, "dark"]] as const) {
    await page.setViewportSize({ width, height: 800 });
    await page.emulateMedia({ colorScheme });
    await expect(shown.locator("small").nth(1)).toHaveText("YouTube (1:30)");
    await expect(shown.locator("small").last()).toContainText(words.watch);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
    await page.screenshot({ path: info.outputPath(`lien-${lang}-${width}.png`), fullPage: true });
  }
  await link(w.device);
  await link(w.unread);
  await expect(title).toHaveText(w.number);
  await field.fill("123");
  await link(w.next);
  await page.goBack();
  await page.goBack();
  await page.goBack();
  const [tab] = await Promise.all([page.waitForEvent("popup"), shown.getByRole("link", { name: words.read }).first().click()]);
  await expect(tab).toHaveURL("https://example.org/aide");
  expect(await tab.evaluate(() => [window.opener, document.referrer])).toEqual([null, ""]);
  await link(w.device);
  await link(w.unread);
  await expect(field).toHaveValue("123");
  expect(problems).toEqual([]);
}

test("ac_p5_t15_outside_link_keeps_the_answers_fr", ({ page }, info) => outside(page, info, "fr", { read: "Régler l'heure", watch: "Voir le réglage" }));
test("ac_p5_t15_outside_link_keeps_the_answers_ar", ({ page }, info) => outside(page, info, "ar", { read: "ضبط الساعة", watch: "مشاهدة طريقة الضبط" }));

// P5-T15f : le bot d'exemple n'a pas d'image ; la page reçoit la ligne et la règle CSP que le serveur écrit alors (vérifiées par
// `ac_p5_t15_image_written_lazily_with_its_description` et `ac_p5_t15_image_shown_with_the_running_bot`).
async function images(page: Page, info: TestInfo, lang: Lang, alt: string) {
  const url = (n: number) => `/media/0193b5f0-0000-7000-8000-0000000000e${n}`;
  const line = (n: number) => `<div><p><img src="${url(n)}" alt="${alt}" width="1600" height="900" loading="lazy" decoding="async"></p></div>`;
  // Une vraie image, plus large que le cadre.
  await page.setViewportSize({ width: 1600, height: 900 });
  await page.goto(`/w/v1/home?lang=${lang}`);
  const png = await page.screenshot();
  const asked: string[] = [];
  await page.route("**/media/*", (route) => {
    asked.push(new URL(route.request().url()).pathname);
    return route.fulfill({ contentType: "image/png", body: png });
  });
  await page.route(/\/w\/v1\/bot\?/, async (route) => {
    const response = await route.fetch();
    const body = (await response.text()).replace('<h2 id="t0">', `${line(1)}<h2 id="t0">`).replace(/<h2 id="t[1-9]\d*">/g, (title) => line(2) + title);
    const policy = response.headers()["content-security-policy"].replace("img-src data:", "img-src 'self' data:");
    await route.fulfill({ response, body, headers: { ...response.headers(), "content-security-policy": policy } });
  });
  const { w, problems, shown, link } = await bot(page, lang);
  const image = shown.getByRole("img", { name: alt });
  const drawn = () => image.evaluate((img: HTMLImageElement) => [img.naturalWidth, img.getBoundingClientRect().width - img.parentElement!.getBoundingClientRect().width < 0.1]);
  for (const [width, colorScheme] of [[1440, "light"], [390, "dark"]] as const) {
    await page.setViewportSize({ width, height: 800 });
    await page.emulateMedia({ colorScheme });
    await expect.poll(drawn).toEqual([1600, true]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
    await page.screenshot({ path: info.outputPath(`image-${lang}-${width}.png`), fullPage: true });
  }
  // L'image d'un autre écran ne se charge que quand cet écran se montre.
  expect(new Set(asked)).toEqual(new Set([url(1)]));
  await link(w.device);
  await expect.poll(drawn).toEqual([1600, true]);
  expect(new Set(asked)).toEqual(new Set([url(1), url(2)]));
  expect(problems).toEqual([]);
}

test("ac_p5_t15_image_fits_and_loads_at_its_screen_fr", ({ page }, info) => images(page, info, "fr", "Écran d’accueil de l’horloge"));
test("ac_p5_t15_image_fits_and_loads_at_its_screen_ar", ({ page }, info) => images(page, info, "ar", "الشاشة الرئيسية للساعة"));

// Entrée vaut « Continuer » : une saisie fausse ne passe pas, et rien de ce qui est tapé ne va dans une adresse.
test("ac_p5_t15_enter_key_never_in_address", async ({ page }) => {
  const { w, urls, field, title, link } = await bot(page);
  await link(w.device);
  await link(w.unread);
  const before = page.url();
  await field.fill("12a");
  await field.press("Enter");
  await expect(page.getByRole("alert")).toHaveText("Cette réponse est vide, ou n’a pas la forme demandée sous le champ.");
  await expect(field).toHaveAttribute("aria-invalid", "true");
  expect(page.url()).toBe(before);
  await field.fill("٠٤٢");
  await expect(page.getByRole("alert")).toBeHidden();
  await field.press("Enter");
  await expect(title).toHaveText(w.since);
  expect(page.url()).toMatch(/\/w\/v1\/bot\?lang=fr#e\d+$/);
  expect(urls.filter((url) => !url.includes("/static/"))).toHaveLength(1);
});

// Retour au début, bouton Retour, « Passer » : seules les réponses du chemin suivi se montrent et partent.
test("ac_p5_t15_abandoned_branch_not_sent", async ({ page }) => {
  const { w, sent, shown, field, title, link, submit } = await bot(page);
  await link(w.other);
  await link(w.idea);
  await field.fill("Amina");
  await link(w.next);
  await link(w.restart);
  await link(w.device);
  await link(w.unread);
  await field.fill("42");
  await link(w.next);
  await field.fill("2026-12-01");
  await link(w.next);
  await expect(shown).toContainText(w.look("42"));
  await link(w.write);
  await expect(shown.getByText("2026-12-01")).toBeVisible();
  await expect(shown.getByText("Amina")).toHaveCount(0);
  for (const back of [w.look("42"), w.since, w.number]) {
    await page.goBack();
    await expect(shown).toContainText(back);
  }
  await expect(field).toHaveValue("42");
  // Suivant rend le même chemin ; revenu à la question, la passer en change.
  await page.goForward();
  await expect(title).toHaveText(w.since);
  await page.goBack();
  await link(w.skip);
  await expect(field).toHaveValue("2026-12-01");
  await link(w.next);
  await expect(shown).toContainText(w.look(w.none));
  await link(w.write);
  await expect(shown.getByText("42", { exact: true })).toHaveCount(0);
  await submit();
  expect(sent[0]).toMatchObject({ path: "3.1.p.r", answers: [{ question: 23, value: "2026-12-01" }] });
});

// Une réponse retirée ne part pas, et les textes qui la citaient reprennent leur mot.
test("ac_p5_t15_removed_answer_not_sent", async ({ page }) => {
  const { w, sent, shown, field, title, link, submit } = await bot(page);
  await link(w.other);
  await link(w.idea);
  await field.fill("Amina");
  await link(w.next);
  await field.fill("Une idée");
  await link(w.next);
  await shown.getByRole("button", { name: `${w.remove} : ${w.first}` }).click();
  // L'intitulé suivant ne montre plus la réponse retirée.
  await expect(shown.getByRole("button", { name: `${w.remove} : ${w.hello(w.nobody)}` })).toBeFocused();
  await expect(shown.getByText("Amina")).toHaveCount(0);
  await page.goBack();
  await expect(title).toHaveText(w.hello(w.nobody));
  await page.goForward();
  await shown.getByRole("button", { name: w.remove }).click();
  await expect(shown.getByLabel(w.email)).toBeFocused();
  await expect(shown.getByRole("heading", { name: w.joined })).toBeHidden();
  await submit();
  expect(sent[0].path).toBe("4.1.r.r");
  expect(sent[0]).not.toHaveProperty("answers");
});

// Une réponse n'est que du texte : ni balise, ni citation, ni script.
test("ac_p5_t15_answer_markup_inert", async ({ page }) => {
  const { w, problems, shown, field, title, link } = await bot(page);
  const nasty = `<img src=x onerror=alert(1)>{{21}}&amp;`;
  await link(w.other);
  await link(w.idea);
  await field.fill(nasty);
  await link(w.next);
  await expect(title).toHaveText(w.hello(nasty));
  await field.fill("<script>alert(1)</script>");
  await link(w.next);
  await expect(shown.getByText("<script>alert(1)</script>", { exact: true })).toBeVisible();
  await expect(page.locator("main img, main script")).toHaveCount(0);
  expect(problems).toEqual([]);
});

// Changer de langue ou revenir à l'accueil avec une réponse, même pas encore validée : la page prévient d'abord.
test("ac_p5_t15_typed_answer_not_lost_by_leaving", async ({ page }) => {
  const { w, field, title, link } = await bot(page);
  const [english, notice] = [page.getByRole("link", { name: "English" }), page.getByText("Quitter cette page effacera ce que vous avez écrit.")];
  await link(w.other);
  await link(w.idea);
  await field.fill("Ami");
  await english.click();
  await expect(notice).toBeVisible();
  // Reprendre annule le premier appui.
  await field.fill("Amina");
  await expect(notice).toBeHidden();
  await link(w.next);
  await english.click();
  await expect(notice).toBeVisible();
  await expect(title).toHaveText(w.hello("Amina"));
  await english.click();
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
});

// P5-T9 : revenu jusqu'au choix de la langue avec une réponse, en prendre une autre prévient aussi, sans cacher l'écran.
test("ac_p5_t9_answer_not_lost_by_another_language_e2e", async ({ page }) => {
  const { w, shown, field, link } = await bot(page);
  await page.goto("/w/v1/bot?lang=fr");
  const notice = page.getByText("Quitter cette page effacera ce que vous avez écrit.");
  await link("Français");
  await link(w.other);
  await link(w.idea);
  await field.fill("Amina");
  await link(w.next);
  for (let back = 0; back < 4; back++) await page.goBack();
  await expect(shown).toHaveAttribute("id", "langue");
  await link("English");
  await expect(notice).toBeVisible();
  await expect(shown).toHaveAttribute("id", "langue");
  // Sa propre langue reprend le parcours : rien à perdre, et le premier appui est annulé.
  await link("Français");
  await expect(shown).toContainText("Bonjour et bienvenue.");
  await page.goBack();
  await expect(notice).toBeHidden();
  await link("English");
  await expect(notice).toBeVisible();
  await link("English");
  await expect(page.locator("html")).toHaveAttribute("lang", "en");
});

// Page rechargée, ou adresse d'un écran ouverte telle quelle : le chemin est inconnu, donc retour au début, sans réponse.
test("ac_p5_t15_unknown_path_starts_again", async ({ page }) => {
  const { w, sent, shown, field, link, submit } = await bot(page);
  page.on("dialog", (dialog) => dialog.accept());
  await link(w.other);
  await link(w.idea);
  await field.fill("Amina");
  await link(w.next);
  await page.reload();
  await expect(shown).toContainText("Bonjour et bienvenue.");
  await page.goBack();
  await expect(shown).toContainText("Bonjour et bienvenue.");
  await page.evaluate(() => { location.hash = "#ecrire"; });
  await expect(shown).toContainText("Bonjour et bienvenue.");
  await link(w.write);
  await submit();
  expect(sent[0].path).toBe("w");
  expect(sent[0]).not.toHaveProperty("answers");
});

// Les mêmes saisies que `ac_p5_t15_page_and_server_read_the_same_answers`, jugées par la page.
test("ac_p5_t15_page_reads_like_the_server", async ({ page }) => {
  const cases: Record<string, Record<"oui" | "non", string[]>> = JSON.parse(readFileSync(join(__dirname, "../../crates/web/tests/fixtures/saisies.json"), "utf8"));
  const { w, link, field } = await bot(page);
  await link(w.other);
  await link(w.idea);
  await expect(field).toBeVisible();
  const wrong = await page.evaluate((cases) => {
    const input = document.querySelector<HTMLInputElement>(".ecran:target [data-question]")!;
    const screen = input.closest(".ecran")!;
    const here = location.hash;
    // Un champ de texte brut : la page doit juger ce qu'un navigateur laisserait passer.
    const area = document.createElement("textarea");
    Object.assign(area.dataset, input.dataset);
    area.setAttribute("aria-describedby", input.getAttribute("aria-describedby")!);
    input.replaceWith(area);
    const wrong: string[] = [];
    for (const [sort, verdicts] of Object.entries(cases))
      for (const [verdict, inputs] of Object.entries(verdicts))
        for (const text of inputs) {
          area.dataset.sorte = sort;
          area.value = text;
          screen.querySelector<HTMLElement>("[data-tap=r]")!.click();
          const passed = location.hash !== here;
          if (passed !== (verdict === "oui")) wrong.push(`${sort} ${JSON.stringify(text)}`);
          if (passed) (document.querySelector(".ecran:target [href='#e0']") as HTMLElement).click();
          if (passed) {
            const [other, idea] = [4, 1];
            document.querySelector<HTMLElement>(`#e0 [data-tap='${other}']`)!.click();
            document.querySelector<HTMLElement>(`.ecran:target [data-tap='${idea}']`)!.click();
          }
        }
    return wrong;
  }, cases);
  expect(wrong).toEqual([]);
});

// Sans script, une question se passe, son mot de remplacement s'affiche, et le dernier écran dit où écrire.
test("ac_p5_t15_question_passes_without_script", async ({ browser }, info) => {
  const page = await browser.newPage({ javaScriptEnabled: false });
  await page.goto("http://localhost:8081/w/v1/bot?lang=fr#e0");
  const shown = page.locator(".ecran:visible");
  for (const name of [asked.fr.other, asked.fr.idea]) await shown.getByRole("link", { name, exact: true }).click();
  await expect(shown.getByText("Sans JavaScript, vous ne pouvez pas répondre ici")).toBeVisible();
  await expect(shown.locator("[data-question]")).toBeHidden();
  await page.screenshot({ path: info.outputPath("question-sans-script.png") });
  await shown.getByRole("link", { name: asked.fr.next, exact: true }).click();
  await expect(shown.getByRole("heading")).toHaveText(asked.fr.hello(asked.fr.nobody));
  await shown.getByRole("link", { name: asked.fr.next, exact: true }).click();
  await expect(shown.getByText("Écrivez-nous plutôt à aide@example.org")).toBeVisible();
  await expect(shown.locator("form")).toBeHidden();
  await page.close();
});

// Une autre demande repart du début du parcours, avec la page visitée.
test("ac_p5_t15_another_request_starts_again", async ({ page }) => {
  const { w, sent, shown, link, submit } = await bot(page, "fr", "&page=/aide");
  await link(w.write);
  await submit();
  await page.getByRole("link", { name: "Écrire une autre demande" }).click();
  // Une visite neuve : la langue d'abord.
  await shown.getByRole("link", { name: "Français", exact: true }).click();
  await expect(shown).toContainText("Bonjour et bienvenue.");
  expect(page.url()).toContain("page=%2Faide");
  expect(sent).toHaveLength(1);
});

// Pendant l'envoi, le parcours ne bouge pas ; une fois la demande partie, reprendre le parcours en commence une autre.
test("ac_p5_t15_nothing_new_after_sending", async ({ page }) => {
  const { w, sent, shown, title, link, submit } = await bot(page);
  let answer = () => {};
  const wait = new Promise<void>((resolve) => (answer = resolve));
  await page.route("**/w/v1/conversations", async (route) => {
    await wait;
    await route.fulfill({ status: 202, json: { status: "received", message: "Reçu" } });
  });
  await link(w.write);
  const sending = submit();
  await expect(shown.getByRole("status")).not.toBeEmpty();
  await link(w.restart);
  await expect(title).toHaveText(w.form);
  await page.goBack();
  await expect(title).toHaveText(w.form);
  answer();
  await sending;
  await link(w.restart);
  await link("Français");
  await expect(shown).toContainText("Bonjour et bienvenue.");
  await link(w.write);
  await expect(shown.locator("form")).toBeVisible();
  await expect(page.getByRole("heading", { name: w.sent })).toBeHidden();
  await submit();
  expect(sent).toHaveLength(2);
});

// Une réponse écrite sans « Continuer » ne se perd pas sans un mot : le premier appui prévient, le second passe.
test("ac_p5_t15_unkept_answer_warns_before_going_on", async ({ page }) => {
  const { w, shown, field, title, link } = await bot(page);
  const notice = page.getByText("Votre réponse n’est pas encore gardée.");
  await link(w.other);
  await link(w.idea);
  await field.fill("Amina");
  await link(w.write);
  await expect(notice).toBeVisible();
  await expect(field).toBeFocused();
  await field.fill("Amina B");
  await expect(notice).toBeHidden();
  await link(w.write);
  await expect(notice).toBeVisible();
  await link(w.restart);
  await expect(notice).toBeVisible();
  await expect(field).toHaveValue("Amina B");
  await link(w.write);
  await link(w.write);
  await expect(title).toHaveText(w.form);
  await expect(shown.getByText("Amina")).toHaveCount(0);
});

// Un double clic ne choisit pas aussi dans l'écran suivant.
test("ac_p5_t15_double_click_takes_one_exit", async ({ page }) => {
  const { shown } = await bot(page);
  await shown.getByRole("link", { name: "Mon compte", exact: true }).dblclick();
  await expect(shown.getByRole("heading", { name: "Que voulez-vous faire avec votre compte ?" })).toBeVisible();
});

// Le site qui affiche la page n'apprend qu'un mot, une fois : ni le texte, ni le nombre de frappes.
test("ac_p5_t15_host_cannot_count_keystrokes", async ({ page }) => {
  await page.route("**/hote", (route) => route.fulfill({ contentType: "text/html", body: `<!doctype html><title>Hôte</title><script>window.words = []; addEventListener("message", (e) => words.push(e.data));</script><iframe src="/w/v1/bot?lang=fr#e0" width="400" height="700"></iframe>` }));
  await page.goto("/hote");
  const frame = page.frameLocator("iframe");
  const shown = frame.locator(".ecran:visible");
  for (const name of [asked.fr.other, asked.fr.idea]) await shown.getByRole("link", { name, exact: true }).click();
  await shown.locator("[data-question]").pressSequentially("Amina");
  await shown.getByRole("link", { name: asked.fr.next, exact: true }).click();
  await shown.locator("[data-question]").pressSequentially("Idée");
  expect(await page.evaluate(() => (window as unknown as { words: string[] }).words)).toEqual(["waqf-accueil", "waqf-prete"]);
});

const psql = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
const sql = (input: string) => execFileSync("docker", psql, { cwd: join(__dirname, "../.."), input }).toString().trim();

// AC-BOT-20 : ce que l'agent lit en tête de la demande : réponses vérifiées avec leur question, puis réponses non vérifiées.
test("ac_p5_t15_agent_reads_the_answers", async ({ browser }, info) => {
  const token = Buffer.alloc(32, 0xa5); // jeton de test, empreinte comme en production
  const texts = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Accueil", kind: "default", blocks: [
    { id: 1, type: "start", next: 2 },
    { id: 2, type: "question", text: { ar: "ما اسمكم الأول؟", fr: "Quel est votre prénom ?" }, name: "Prénom", answer: "short_text", fallback: {}, received: 3 },
    { id: 3, type: "question", text: { ar: "مرحبًا، {{2}}. ما فكرتكم؟", fr: "Bienvenue, {{2}}. Quelle est votre idée ?" }, name: "Idée", answer: "long_text", fallback: {}, received: 4 },
    { id: 4, type: "team" }] }], responses: [] });
  const [verified, unverified] = sql(`
    INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, created_at)
      VALUES (1, 'first', '{ar,fr}', $t$${texts}$t$, sha256('contenu'), sha256('version'), to_timestamp(0));
    WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('lecture-bot@example.org', 'Aïcha', 'agent') RETURNING id)
      INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), id, now() + interval '1 day' FROM a;
    WITH p AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
         c AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, bot_version, bot_from, bot_answers_lost)
               SELECT p.id, m.id, 'widget', s.subject, 'open', now(), s.version, s.bot_from, s.lost
               FROM p, mailboxes m, (VALUES ('Lecture bot 1', 1, '1.4.0.b', false), ('Lecture bot 2', NULL, NULL, true)) AS s (subject, version, bot_from, lost)
               RETURNING id, contact_id, bot_version),
         t AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Bonjour, voici mon idée.' FROM c)
      INSERT INTO bot_answers (conversation_id, rank, version, question, verified, value)
        SELECT c.id, v.rank, c.bot_version, v.question, c.bot_version IS NOT NULL, v.value
        FROM c, (VALUES (1, 2, '<b>Amina</b>'), (2, 3, E'Un rappel\\navant la prière')) AS v (rank, question, value);
    SELECT number FROM conversations WHERE subject LIKE 'Lecture bot %' ORDER BY subject`).split("\n");
  for (const [lang, width, colorScheme] of [["fr", 1440, "light"], ["ar", 1440, "light"], ["fr", 1440, "dark"], ["ar", 390, "dark"], ["fr", 390, "light"]] as const) {
    const context = await browser.newContext({ baseURL: info.project.use.baseURL, locale: lang, colorScheme, viewport: { width, height: 900 }, extraHTTPHeaders: { "Accept-Language": lang } });
    await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), domain: "localhost", path: "/", secure: true, httpOnly: true, sameSite: "Lax" }]);
    const page = await context.newPage();
    const answers = page.locator(".trajet");
    for (const [name, number] of [["verifiees", verified], ["non-verifiees", unverified]] as const) {
      await page.goto(`/c/WS-${number}`);
      await expect(answers.getByRole("definition")).toHaveCount(2);
      expect(await answers.getByRole("definition").allInnerTexts()).toEqual(["<b>Amina</b>", "Un rappel\navant la prière"]);
      await expect(answers.locator("dd b")).toHaveCount(0);
      // P1-T22g : deux étapes, au-dessus du premier message ; l'arrivée à l'heure du navigateur.
      await expect(answers.getByRole("listitem")).toHaveCount(2);
      await expect(answers.locator("time")).toHaveText(/\d{4}.*\d{2}:\d{2}$/);
      await expect(answers.locator("time")).not.toContainText("UTC");
      const [path, first] = await Promise.all([answers.boundingBox(), page.locator(".message").first().boundingBox()]);
      expect(path!.y + path!.height).toBeLessThanOrEqual(first!.y);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
      expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
      await page.screenshot({ path: info.outputPath(`agent-${lang}-${width}-${colorScheme}-${name}.png`) });
    }
    await expect(answers).toContainText(lang === "fr" ? "Question effacée ou inconnue" : "الروبوت");
    await context.close();
  }
});

// Dans un site, une application ou l'aperçu, rien n'offre le bouton Retour du navigateur : la page a le sien.
async function previous(page: Page, info: TestInfo, lang: Lang, name: string) {
  await page.goto(`/w/v1/bot?lang=${lang}#e0`);
  const w = words[lang];
  const shown = page.locator(".ecran:visible");
  const back = shown.getByRole("link", { name, exact: true });
  await expect(shown).toHaveAttribute("id", "e0");
  await expect(back).toHaveCount(0);
  await shown.getByRole("link", { name: w.theme, exact: true }).click();
  await shown.getByRole("link", { name: w.topic, exact: true }).click();
  await expect(shown.getByRole("heading", { name: w.answer, exact: true })).toBeVisible();
  await page.screenshot({ path: info.outputPath(`parcours-retour-${lang}.png`), fullPage: true });
  // Un double clic ne recule que d'un écran ; au clavier, l'écran rendu a le curseur.
  await back.dblclick();
  await expect(shown.getByRole("heading", { name: w.asks })).toBeVisible();
  await back.press("Enter");
  await expect(shown).toHaveAttribute("id", "e0");
  await expect(shown).toBeFocused();
  await expect(back).toHaveCount(0);
  // Le formulaire a le sien aussi ; « Retour au début » repart de rien.
  await shown.getByRole("link", { name: w.theme, exact: true }).click();
  await shown.getByRole("link", { name: w.topic, exact: true }).click();
  await shown.getByRole("link", { name: w.write, exact: true }).click();
  await expect(shown).toHaveAttribute("id", "ecrire");
  await back.click();
  await expect(shown.getByRole("heading", { name: w.answer, exact: true })).toBeVisible();
  // Avec les boutons du navigateur : ils défont et refont ce pas, comme tout lien.
  await page.goBack();
  await expect(shown).toHaveAttribute("id", "ecrire");
  await page.goForward();
  await expect(shown.getByRole("heading", { name: w.answer, exact: true })).toBeVisible();
  await back.click();
  await expect(shown.getByRole("heading", { name: w.asks })).toBeVisible();
  await shown.getByRole("link", { name: w.restart, exact: true }).click();
  await expect(shown).toHaveAttribute("id", "e0");
  await expect(back).toHaveCount(0);
}
test("ac_p5_t15_previous_screen_fr", ({ page }, info) => previous(page, info, "fr", "Écran précédent"));
test("ac_p5_t15_previous_screen_ar", ({ page }, info) => previous(page, info, "ar", "الشاشة السابقة"));

// Reculer, corriger, avancer : une seule sortie et une seule réponse partent, la dernière.
test("ac_p5_t15_previous_screen_corrects_the_answer", async ({ page }) => {
  const { w, sent, problems, field, title, link, submit } = await bot(page, "fr");
  await link(w.other);
  await link(w.idea);
  await field.fill("Amin");
  await link(w.next);
  await expect(title).toHaveText(w.hello("Amin"));
  await field.fill("Un rappel");
  await link("Écran précédent");
  await expect(title).toHaveText(w.first);
  await expect(field).toHaveValue("Amin");
  await field.fill("Amina");
  await link(w.next);
  await expect(title).toHaveText(w.hello("Amina"));
  await expect(field).toHaveValue("Un rappel");
  await link(w.next);
  await expect(title).toHaveText(w.form);
  // Une réponse gardée, changée sans « Continuer » : reculer prévient d'abord.
  await link("Écran précédent");
  await field.fill("Un autre rappel");
  await link("Écran précédent");
  await expect(page.getByRole("alert")).toBeVisible();
  await expect(field).toHaveValue("Un autre rappel");
  await link(w.next);
  await expect(title).toHaveText(w.form);
  await submit();
  // Partie : plus rien à reprendre.
  await expect(page.getByRole("heading", { name: w.sent })).toBeVisible();
  await expect(page.getByRole("link", { name: "Écran précédent" })).toHaveCount(0);
  expect(sent).toHaveLength(1);
  expect(sent[0]).toMatchObject({ path: "4.1.r.r", answers: [{ question: 20, value: "Amina" }, { question: 21, value: "Un autre rappel" }] });
  expect(problems).toEqual([]);
});
