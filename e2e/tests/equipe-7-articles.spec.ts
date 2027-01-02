// L'éditeur du centre d'aide, au clavier.
// L'administrateur est celui qu'a enrôlé enrolment.spec.ts. Les essais se suivent : ils partagent sa page.
import AxeBuilder from "@axe-core/playwright";
import { type Page, expect, test } from "@playwright/test";
import { asAdmin, page, signedInTab, sql } from "../equipe";

asAdmin();

test("ac_p4_t1f_help_center_editor_with_keyboard_e2e", async ({ browser }, info) => {
  // P4-T1f1 : créer, écrire, voir l'aperçu, enregistrer, être prévenu d'un conflit, tout au clavier, en français puis en
  // arabe ; aucune violation axe, aucun débordement au téléphone, aucune erreur en console. Suit la connexion de l'admin.
  for (const { language, choice, dir, title, typed, shown, saved, conflict, note } of [
    { language: "fr", choice: 1, dir: "ltr", title: "Régler l'heure", typed: "# Étapes", shown: "Étapes", saved: "Enregistré.", conflict: "quelqu'un a enregistré", note: "n'enregistre rien" },
    { language: "ar", choice: 2, dir: "rtl", title: "ضبط الساعة", typed: "# الخطوات", shown: "الخطوات", saved: "تم الحفظ.", conflict: "حفظ شخص آخر", note: "لا تحفظ شيئًا" },
  ]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const accessible = async (step: string) => {
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${step} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    };
    const { keyboard } = tab;
    await tab.goto("/inbox");
    // Page rangée sous « Plus » (P1-T26) : ouverte au clavier, comme le menu.
    await tab.locator(".rail-autres > summary").press("Enter");
    await tab.locator('#volet a[href="/kb"]').press("Enter");
    await tab.waitForURL("**/kb");
    await accessible("liste");
    await tab.locator('main a[href="/kb/new"]').press("Enter");
    await tab.waitForURL("**/kb/new");
    if (language === "fr") {
      // Aucune collection au départ : la première se crée ici.
      await tab.locator('main a[href="/kb/collections"]').press("Enter");
      await tab.waitForURL("**/kb/collections");
      await accessible("première collection");
      await tab.locator('input[name="title"]').focus();
      await keyboard.type("Premiers pas");
      await keyboard.press("Tab");
      await keyboard.type("premiers-pas");
      await keyboard.press("Enter");
      await expect(tab.locator('main > p[role="status"]')).toBeFocused();
      await tab.locator('main > p[role="status"] a').press("Enter");
      await tab.waitForURL("**/kb/new");
    }
    const body = tab.locator('textarea[name="body"]');
    const heading = tab.locator('input[name="title"]');
    await expect(body).toBeVisible();
    // Une seule collection : déjà choisie. La langue choisie donne son sens d'écriture aux champs.
    await tab.locator('select[name="collection"]').focus();
    await keyboard.press("Tab");
    for (let step = 0; step < choice; step++) await keyboard.press("ArrowDown");
    await expect(tab.locator('select[name="lang"]')).toHaveValue(language);
    await expect(body).toHaveAttribute("dir", dir);
    await expect(heading).toHaveAttribute("lang", language);
    await keyboard.press("Tab");
    await keyboard.type("regler-l-heure");
    await keyboard.press("Tab");
    await keyboard.type(title);
    await keyboard.press("Tab");
    await keyboard.type(typed);
    // L'aperçu s'annonce sans prendre le focus : il reste sur le bouton.
    await keyboard.press("Tab");
    await keyboard.press("Tab");
    await keyboard.press("Enter");
    const preview = tab.locator("#kb-preview");
    await expect(preview.locator("h2")).toHaveText(shown);
    await expect(preview.locator("div[lang]")).toHaveCSS("direction", dir);
    await expect(tab.locator("#kb-preview-status")).toContainText(note);
    const previewButton = tab.locator('button[hx-post="/kb/preview"]');
    await expect(previewButton).toBeFocused();
    await accessible("nouvel article");
    // L'aperçu n'enregistre rien : quitter la page ne perd pas le texte.
    await tab.reload();
    await expect(body).toHaveValue(typed);
    await expect(heading).toHaveValue(title);
    await expect(tab.locator('select[name="lang"]')).toHaveValue(language);
    await expect(body).toHaveAttribute("dir", dir);
    await expect(heading).toHaveAttribute("lang", language);
    // Un refus marque le champ en cause et le relie au message ; l'adresse gardée est corrigée puis passe.
    const slug = tab.locator('input[name="slug"]');
    await expect(slug).toHaveValue("regler-l-heure");
    await slug.fill("Non !");
    await slug.press("Enter");
    await expect(slug).toHaveAttribute("aria-invalid", "true");
    await expect(slug).toHaveAttribute("aria-describedby", "slug-help kb-problem");
    await expect(body).not.toHaveAttribute("aria-invalid");
    await accessible("refusé");
    // Le navigateur note lui-même le refus demandé ici, et rien d'autre.
    expect(errors.splice(0), language).toEqual([expect.stringContaining("422")]);
    await slug.fill("regler-l-heure");
    await slug.press("Enter");
    await tab.waitForURL(/\/kb\/[0-9a-f-]{36}$/);
    await expect(tab.getByRole("heading", { level: 1 })).toHaveText(title);
    await expect(body).toHaveAttribute("dir", dir);

    const other = await context.newPage();
    await other.goto(tab.url());
    await body.focus();
    await keyboard.press("Control+End");
    await keyboard.type(" (1)");
    await keyboard.press("Tab");
    await keyboard.press("Enter");
    const message = tab.locator("#kb-message");
    await expect(message).toHaveText(saved);
    await expect(tab.locator('main form button:not([type])').first()).toBeFocused();
    await accessible("enregistré");
    expect(errors, language).toEqual([]);

    // L'autre onglet part de l'ancienne version : refusé, sa saisie reste, le texte en vigueur est montré.
    await other.locator('textarea[name="body"]').focus();
    await other.keyboard.press("Control+End");
    await other.keyboard.type(" (2)");
    await other.keyboard.press("Tab");
    await other.keyboard.press("Enter");
    await expect(other.locator("#kb-message")).toContainText(conflict);
    await expect(other.locator('main form button:not([type])').first()).toBeFocused();
    await expect(other.locator('textarea[name="body"]')).toHaveValue(`${typed} (2)`);
    await expect(other.locator(".response-text")).toHaveText(`${typed} (1)`);
    await other.keyboard.press("Shift+Tab");
    await other.keyboard.type(" (3)");
    // Rouvrir la page après le conflit rend le texte commencé, et le conflit est de nouveau dit, jamais écrasé en silence.
    await other.reload();
    const theirs = other.locator('textarea[name="body"]');
    await expect(theirs).toHaveValue(/\(3\)/);
    await other.locator('main form button:not([type])').first().press("Enter");
    await expect(other.locator("#kb-message")).toContainText(conflict);
    // Un champ vide n'efface pas de l'écran le texte de l'autre, et le refus marque le champ.
    await theirs.fill(" ");
    await other.locator('main form button:not([type])').first().press("Enter");
    await expect(theirs).toHaveAttribute("aria-invalid", "true");
    await expect(other.locator(".response-text")).toHaveText(`${typed} (1)`);
    await tab.reload();
    await expect(body).toHaveValue(`${typed} (1)`);

    // Long texte, curseur au milieu : enregistrer garde la place, le défilement, l'aperçu et l'annulation.
    const long = Array.from({ length: 200 }, (_, at) => `${typed} ${at}`).join("\n\n");
    await body.fill(long);
    const middle = long.indexOf("\n", 1500);
    await body.evaluate((area: HTMLTextAreaElement, at) => { area.focus(); area.setSelectionRange(at, at); area.scrollTop = 900; }, middle);
    await keyboard.type("zz");
    await tab.locator('button[hx-post="/kb/preview"]').press("Enter");
    await expect(preview.locator("h2")).toHaveCount(200);
    const place = () => body.evaluate((area: HTMLTextAreaElement) => [area.selectionStart, area.scrollTop]);
    await body.focus();
    const before = await place();
    expect(before[0]).toBe(middle + 2);
    expect(before[1]).toBeGreaterThan(0);
    await tab.locator('main form button:not([type])').first().click();
    await expect(message).toHaveText(saved);
    await expect(tab.locator('main form button:not([type])').first()).toBeFocused();
    expect(await place()).toEqual(before);
    await expect(preview.locator("h2")).toHaveCount(200);
    // Entrée dans le titre enregistre aussi : le focus et le curseur y restent.
    await heading.focus();
    await heading.evaluate((field: HTMLInputElement) => field.setSelectionRange(2, 2));
    await keyboard.type("x");
    await keyboard.press("Enter");
    await expect(tab.locator("#kb-head h1")).toHaveText(`${title.slice(0, 2)}x${title.slice(2)}`);
    await expect(heading).toBeFocused();
    expect(await heading.evaluate((field: HTMLInputElement) => field.selectionStart)).toBe(3);
    await body.focus();
    await keyboard.press("Control+z");
    await keyboard.press("Control+z");
    await expect(body).not.toHaveValue(/zz/);
    // Ce retour en arrière n'est pas enregistré : il est gardé dans l'onglet.
    await tab.reload();
    await expect(body).not.toHaveValue(/zz/);
    await tab.locator('main form button:not([type])').first().press("Enter");
    await expect(message).toHaveText(saved);

    await tab.setViewportSize({ width: 390, height: 800 });
    for (const place of [tab.url(), "/kb", "/kb/new"]) {
      await tab.goto(place);
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${language} ${place}`).toBe(true);
    }
    expect(errors, language).toEqual([]);
    await context.close();
  }
  sql("DELETE FROM articles; DELETE FROM kb_collections");
});

test("ac_p4_t1f_review_and_publish_with_keyboard_e2e", async ({ browser }, info) => {
  // P4-T1f2 : proposer, publier malgré un lien écarté, dépublier après confirmation, tout au clavier, en français puis en arabe.
  sql(`INSERT INTO kb_collections (slug, titles, position) VALUES ('debuter', '{"fr": "Débuter", "ar": "البداية"}', 1)`);
  for (const { language, title, draft, submitted, asks, published, unsaved, publicAsk, withdrawn, archivedNote, restored } of [
    { language: "fr", title: "Régler l’heure", draft: "Brouillon", submitted: "Proposé à la relecture", asks: "Lien refusé", published: "Publié", unsaved: "Enregistrez-le d'abord", publicAsk: "Le public ne verra plus", withdrawn: "Dépublié", archivedNote: "article est archivé", restored: "Restauré" },
    { language: "ar", title: "ضبط الساعة", draft: "مسودة", submitted: "أُرسل للمراجعة", asks: "رابط مرفوض", published: "نُشر", unsaved: "احفظه أولًا", publicAsk: "لن يرى الجمهور", withdrawn: "أُلغي النشر", archivedNote: "هذا المقال مؤرشف", restored: "استُعيد" },
  ]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const accessible = async (step: string) => {
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${step} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    };
    sql(`WITH n AS (SELECT uuidv7() AS id) INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT n.id, c.id, n.id, '${language}', 'heure', '${title}', '[x](http://example.org)', (SELECT id FROM agents ORDER BY created_at LIMIT 1), now() FROM n, kb_collections c`);
    await tab.goto("/kb");
    await tab.getByRole("link", { name: title }).press("Enter");
    await tab.waitForURL(/\/kb\/[0-9a-f-]{36}$/);
    const state = tab.locator("#kb-head .mark-status");
    const steps = tab.locator("#kb-steps");
    const said = tab.locator('main > p[role="status"]');
    const message = tab.locator("#kb-message");
    await expect(state).toHaveText(draft);
    await accessible("brouillon");

    // Texte pas enregistré : refusé, la saisie et le focus restent.
    const body = tab.locator('textarea[name="body"]');
    await body.focus();
    await tab.keyboard.press("Control+End");
    await tab.keyboard.type(" z");
    await steps.locator(".btn").press("Enter");
    await expect(message).toContainText(unsaved);
    await expect(body).toHaveValue("[x](http://example.org) z");
    await expect(steps.locator(".btn")).toBeFocused();
    expect(errors.splice(0), language).toEqual([expect.stringContaining("409")]);
    await tab.locator("main form button:not([type])").first().press("Enter");
    await expect(message).not.toContainText(unsaved);
    await steps.locator(".btn").press("Enter");
    await expect(said).toContainText(submitted);
    await expect(said).toBeFocused();
    await expect(tab.locator("main .btn")).toHaveCount(1);
    await accessible("en relecture");

    // Un lien écarté : la liste reçoit le focus, le bouton suit.
    await steps.locator(".btn").press("Enter");
    await expect(message).toContainText(asks);
    await expect(message.locator("[role=group]")).toBeFocused();
    await accessible("confirmation");
    await tab.keyboard.press("Tab");
    await tab.keyboard.press("Enter");
    await expect(said).toContainText(published);
    await expect(said).toBeFocused();

    await steps.locator("summary").press("Enter");
    await accessible("menu");
    for (const width of [1440, 390]) {
      await tab.setViewportSize({ width, height: 800 });
      const box = await steps.locator(".menu-choix").boundingBox();
      expect(box && box.x >= 0 && box.x + box.width <= width, `${language} ${width}`).toBe(true);
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${language} ${width}`).toBe(true);
    }
    await steps.locator('button[hx-post$="/unpublish"]').press("Enter");
    await expect(message).toContainText(publicAsk);
    await tab.keyboard.press("Tab");
    await tab.keyboard.press("Enter");
    await expect(said).toContainText(withdrawn);
    await expect(state).toHaveText(draft);

    // Archiver puis restaurer : la page archivée n'a plus de champ, la confirmation refusée ou acceptée garde le focus.
    await steps.locator("summary").press("Enter");
    await steps.locator('button[hx-post$="/archive"]').press("Enter");
    await expect(message.locator("[role=group]")).toBeFocused();
    await tab.keyboard.press("Tab");
    await tab.keyboard.press("Enter");
    await expect(tab.locator("main")).toContainText(archivedNote);
    await steps.locator('button[hx-post$="/restore"]').press("Enter");
    await expect(message.locator("[role=group]")).toBeFocused();
    await accessible("archivé");
    await tab.keyboard.press("Tab");
    sql("UPDATE articles SET revision = revision + 1");
    await tab.keyboard.press("Enter");
    await expect(message.locator("#kb-problem")).toBeFocused();
    expect(errors.splice(0), language).toEqual([expect.stringContaining("409")]);
    await message.locator("a").press("Enter");
    await steps.locator('button[hx-post$="/restore"]').press("Enter");
    await expect(message.locator("[role=group]")).toBeFocused();
    await tab.keyboard.press("Tab");
    await tab.keyboard.press("Enter");
    await expect(said).toContainText(restored);
    await expect(state).toHaveText(draft);
    expect(errors, language).toEqual([]);
    await context.close();
  }
  sql("SET session_replication_role = replica; DELETE FROM article_versions; DELETE FROM articles; DELETE FROM kb_collections");
});

test("ac_p4_t1f_article_info_with_keyboard_e2e", async ({ browser }, info) => {
  // P4-T1f2b : les métadonnées puis l'adresse d'un article dont le texte est en cours d'écriture, en français puis en arabe.
  for (const { language, saved, wrong, unsavedInfo, submitted, other } of [
    { language: "fr", saved: "Enregistré.", wrong: "10 codes", unsavedInfo: "sans être enregistrées", submitted: "Proposé à la relecture", other: "ont changé aussi" },
    { language: "ar", saved: "تم الحفظ.", wrong: "10 رموز", unsavedInfo: "ولم تُحفظ", submitted: "أُرسل للمراجعة", other: "تغيرت معلومات المقال" },
  ]) {
    sql(`INSERT INTO kb_collections (slug, titles, position) VALUES ('son', '{"fr": "Son", "ar": "الصوت"}', 1)`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const accessible = async (step: string) => {
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${step} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${language} ${step}`).toBe(true);
    };
    sql(`WITH n AS (SELECT uuidv7() AS id) INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT n.id, c.id, n.id, '${language}', 'heure', 'T', 'x', (SELECT id FROM agents ORDER BY created_at LIMIT 1), now() FROM n, kb_collections c WHERE c.slug = 'son'`);
    await tab.goto(`/kb/${sql("SELECT id FROM articles")}`);
    const body = tab.locator('textarea[name="body"]');
    await body.fill("x, en cours");
    await tab.locator("#kb-info > summary").press("Enter");
    const products = tab.locator('input[name="products"]');
    const message = tab.locator("#kb-info-message");
    await products.fill("Télé");
    await products.press("Enter");
    await expect(message).toContainText(wrong);
    await expect(products).toHaveAttribute("aria-invalid", "true");
    await accessible("informations refusées");
    expect(errors.splice(0), language).toEqual([expect.stringContaining("422")]);
    await products.fill("tv");
    await tab.locator('input[name="valid_to"]').fill("2027-01-31");
    await products.press("Enter");
    await expect(message).toHaveText(saved);
    await expect(products).not.toHaveAttribute("aria-invalid");
    // Le texte commencé reste, même après un rechargement, et s'enregistre ensuite sans faux conflit ; l'adresse suit.
    await expect(body).toHaveValue("x, en cours");
    await tab.reload();
    await expect(body).toHaveValue("x, en cours");
    await expect(products).toHaveValue("tv");
    await tab.locator('main form button:not([type])').first().press("Enter");
    await expect(tab.locator("#kb-message")).toHaveText(saved);
    await tab.locator("#kb-info > summary").press("Enter");
    await tab.locator('input[name="slug"]').fill("a-l-heure");
    await tab.locator('input[name="slug"]').press("Enter");
    await expect(tab.locator("#kb-head")).toContainText("a-l-heure");
    await tab.setViewportSize({ width: 390, height: 800 });
    await accessible("informations au téléphone");
    expect(sql("SELECT body_md, slug, products, valid_until AT TIME ZONE 'UTC' FROM articles")).toBe("x, en cours|a-l-heure|{tv}|2027-02-01 00:00:00");

    // Des informations changées et pas enregistrées arrêtent le geste ; la saisie reste.
    const submit = tab.locator('#kb-steps button[hx-post$="/submit"]');
    await products.fill("tv, radio");
    await submit.press("Enter");
    await expect(tab.locator("#kb-message")).toContainText(unsavedInfo);
    await expect(products).toHaveValue("tv, radio");
    await products.fill("tv");

    // Un collègue change les informations pendant que j'écris : dit, panneau à jour, texte gardé.
    await body.fill("y");
    sql("UPDATE articles SET products = '{radio}', revision = revision + 1");
    await tab.locator('main form button:not([type])').first().press("Enter");
    await expect(tab.locator("#kb-message")).toContainText(other);
    await expect(products).toHaveValue("radio");
    await expect(body).toHaveValue("y");
    // Rechargée, la page rend ce vieux texte : le geste demande de l'enregistrer, son conflit est redit, puis il part.
    await tab.reload();
    await expect(body).toHaveValue("y");
    await submit.press("Enter");
    await expect(tab.locator("#kb-message a")).toHaveCount(0);
    await expect(tab.locator("#kb-problem")).toBeVisible();
    await tab.locator('main form button:not([type])').first().press("Enter");
    await expect(tab.locator("#kb-other section")).toBeVisible();
    await tab.locator('main form button:not([type])').first().press("Enter");
    await expect(tab.locator("#kb-message")).toHaveText(saved);
    await submit.press("Enter");
    await expect(tab.locator('main > p[role="status"]')).toContainText(submitted);
    expect(sql("SELECT body_md, products, status FROM articles")).toBe("y|{radio}|review");
    expect(errors.splice(0), language).toEqual(Array(4).fill(expect.stringContaining("409")));
    expect(errors, language).toEqual([]);
    await context.close();
    sql("DELETE FROM articles; DELETE FROM kb_collections");
  }
});

test("ac_p4_t1f_collections_with_keyboard_e2e", async ({ browser }, info) => {
  // P4-T1f2c : ranger les collections au clavier (le bouton garde le focus), puis renommer, en français puis en arabe.
  for (const { language, renamed } of [
    { language: "fr", renamed: "Titres enregistrés" },
    { language: "ar", renamed: "حُفظت العناوين" },
  ]) {
    sql(`INSERT INTO kb_collections (slug, titles, position) VALUES ('debuter', '{"fr": "Débuter", "ar": "البداية"}', 1), ('ecrans', '{"fr": "Écrans", "ar": "الشاشات"}', 2), ('son', '{"fr": "Son", "ar": "الصوت"}', 3)`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const accessible = async (step: string) => {
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${step} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${language} ${step}`).toBe(true);
    };
    const order = () => tab.locator("main ol > li .hint[dir]").allTextContents();
    await tab.goto("/kb/collections");
    await accessible("collections");
    await tab.locator("main ol > li").nth(2).locator('button[id^="up-"]').focus();
    await tab.keyboard.press("Enter");
    await expect.poll(order).toEqual(["debuter", "son", "ecrans"]);
    await expect(tab.locator("main ol > li").nth(1).locator('button[id^="up-"]')).toBeFocused();
    await tab.keyboard.press("Enter");
    await expect.poll(order).toEqual(["son", "debuter", "ecrans"]);
    await expect(tab.locator("main ol > li").nth(0).locator('button[id^="down-"]')).toBeFocused();
    const first = tab.locator("main ol > li").first();
    await first.locator("summary").press("Enter");
    await accessible("renommer");
    await first.locator('input[name="title-en"]').fill("Sound");
    await first.locator('input[name="title-en"]').press("Enter");
    await expect(tab.locator('main > p[role="status"]')).toContainText(renamed);
    await tab.setViewportSize({ width: 390, height: 800 });
    await accessible("collections au téléphone");
    expect(errors, language).toEqual([]);
    await context.close();
    sql("DELETE FROM kb_collections");
  }
});

test("ac_p4_t1f_translation_beside_the_original_e2e", async ({ browser }, info) => {
  // P4-T1f3a : traduire un article publié face à l'original, puis le dire à jour quand l'original a changé, au clavier ;
  // l'écran en français écrit de l'arabe, l'écran en arabe écrit du français.
  const author = sql("SELECT id::text FROM agents WHERE email = 'admin@example.org'");
  for (const { language, from, to, dirs, title, body, next, typed, heading, changed, moved, done } of [
    { language: "fr", from: "fr", to: "ar", dirs: ["ltr", "rtl"], title: "Régler l’heure", body: "Ouvrez le menu.", next: "Ouvrez les réglages.", typed: "افتح القائمة.", heading: "ضبط الساعة", changed: "a changé depuis cette traduction", moved: "a encore changé", done: "suit la dernière version" },
    { language: "ar", from: "ar", to: "fr", dirs: ["rtl", "ltr"], title: "ضبط الساعة", body: "افتح القائمة.", next: "افتح الإعدادات.", typed: "Ouvrez le menu.", heading: "Régler l’heure", changed: "تغيّر الأصل منذ", moved: "مرة أخرى", done: "آخر نسخة من الأصل" },
  ]) {
    sql(`INSERT INTO kb_collections (slug, titles, position) VALUES ('son', '{"fr": "Son", "ar": "الصوت"}', 1)`);
    const id = sql("SELECT uuidv7()::text");
    const publish = (number: number, text: string) =>
      sql(`INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at) VALUES ('${id}', ${number}, '${title}', '${text}', '${author}', now());
           UPDATE articles SET status = 'published', live_version = ${number}, body_md = '${text}' WHERE id = '${id}'`);
    sql(`INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT '${id}', id, '${id}', '${from}', 'heure', '${title}', 'x', '${author}', now() FROM kb_collections`);
    publish(1, body);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const main = tab.locator("main");
    const field = tab.locator('textarea[name="body"]');
    const original = tab.locator("#kb-original .response-text");
    const checked = async (step: string) => {
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${step} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      for (const width of [390, 1440]) {
        await tab.setViewportSize({ width, height: 900 });
        expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${language} ${step} ${width}`).toBe(true);
        // Côte à côte quand la place le permet, l'un sous l'autre au téléphone.
        if ((await original.count()) > 0) {
          const [mine, theirs] = [(await field.boundingBox())!, (await original.boundingBox())!];
          expect(theirs.y >= mine.y + mine.height, `${language} ${step} ${width} : dessous`).toBe(width === 390);
        }
        if (process.env.WAQF_SHOTS) {
          await tab.screenshot({ path: `${process.env.WAQF_SHOTS}/${step}-${language}-${width}.png`, fullPage: true });
          // La capture laisse `style=""` sur les champs ; htmx le recopierait, et la CSP s'en plaindrait.
          await tab.evaluate(() => document.querySelectorAll('[style=""]').forEach((field) => field.removeAttribute("style")));
        }
      }
    };
    await tab.goto(`/kb/${id}`);
    await checked("article");
    await tab.locator('#kb-languages select[name="lang"]').focus();
    await tab.keyboard.press("Tab");
    await tab.keyboard.press("Enter");
    await tab.waitForURL("**/translate?lang=*");
    await tab.goto(`/kb/${id}/translate?lang=${to}`);
    await expect(original).toHaveText(body);
    await expect(original).toHaveCSS("direction", dirs[0]);
    await expect(field).toHaveCSS("direction", dirs[1]);
    await expect(field).toHaveAttribute("lang", to);
    await tab.locator('input[name="title"]').focus();
    await tab.keyboard.type(heading);
    await tab.keyboard.press("Tab");
    await tab.keyboard.type(typed);
    await checked("nouvelle-traduction");
    // L'original est publié de nouveau pendant l'écriture : dit, la saisie reste, le nouveau texte est montré.
    // Même page rechargée : le brouillon rendu suit encore la version lue en l'écrivant, jamais la nouvelle.
    publish(2, `${body} 2`);
    await tab.reload();
    await expect(field).toHaveValue(typed);
    await expect(original).toHaveText(`${body} 2`);
    await tab.locator("main form button:not([type])").first().press("Enter");
    await expect(tab.locator("#kb-problem")).toBeFocused();
    await expect(original).toHaveText(`${body} 2`);
    await expect(field).toHaveValue(typed);
    await expect(tab.locator("#kb-original a")).toHaveAttribute("href", `/kb/${id}/history/2?with=1`);
    await checked("original-change");
    expect(errors.splice(0), language).toEqual([expect.stringContaining("409")]);
    await tab.locator("main form button:not([type])").first().press("Enter");
    await tab.waitForURL((url) => /^\/kb\/[0-9a-f-]{36}$/.test(url.pathname) && !url.pathname.endsWith(id));
    await expect(tab.getByRole("heading", { level: 1 })).toHaveText(heading);
    await expect(original).toHaveText(`${body} 2`);
    await expect(main).not.toContainText(changed);

    // L'original change : ce qui a changé se lit sur l'écran de comparaison, et la saisie commencée reste.
    publish(3, next);
    await tab.reload();
    await expect(tab.locator("#kb-original")).toContainText(changed);
    await field.fill(`${typed} 3`);
    await checked("a-mettre-a-jour");
    await tab.locator("#kb-original a").press("Enter");
    await tab.waitForURL("**/history/3?with=2");
    await expect(tab.locator("main ins")).toContainText(next);
    await tab.goBack();
    await expect(field).toHaveValue(`${typed} 3`);
    await tab.locator("main form button:not([type])").first().press("Enter");
    await expect(tab.locator("#kb-message")).not.toBeEmpty();
    // Enregistrer ne la dit pas à jour ; une version plus récente que celle qu'on a vue l'empêche.
    await expect(tab.locator("#kb-head .mark-warn")).toHaveCount(1);
    publish(4, `${next} 4`);
    const upToDate = tab.locator('button[hx-post$="/step/up-to-date"]');
    await upToDate.press("Enter");
    await expect(tab.locator("#kb-problem")).toContainText(moved);
    expect(errors.splice(0), language).toEqual([expect.stringContaining("409")]);
    await tab.locator("#kb-problem a").press("Enter");
    await expect(original).toHaveText(`${next} 4`);
    await upToDate.press("Enter");
    await expect(tab.locator('main > p[role="status"]')).toContainText(done);
    await expect(tab.locator('main > p[role="status"]')).toBeFocused();
    await expect(upToDate).toHaveCount(0);
    await expect(tab.locator("#kb-head .mark-warn")).toHaveCount(0);
    expect(sql(`SELECT body_md, source_version FROM articles WHERE locale = '${to}'`)).toBe(`${typed} 3|4`);
    expect(errors, language).toEqual([]);
    await context.close();
    sql("SET session_replication_role = replica; DELETE FROM article_versions; DELETE FROM articles; DELETE FROM kb_collections");
  }
});

test("ac_p4_t1f_image_added_with_keyboard_e2e", async ({ browser }, info) => {
  // P4-T1f3b : ajouter une image au curseur, au clavier, suivre sa copie jusqu'au bout, et ne rien perdre quand l'envoi est
  // refusé, en français puis en arabe. Aucun service de copie ici : la base joue son rôle.
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  const alt = String.raw`Menu [1] *x* _y_ <b> \ &amp; ` + "`z`";
  const settle = (what: string) => sql(`UPDATE article_images SET source = NULL, settled_at = now(), ${what} WHERE state = 'pending'`);
  for (const { language, before, after, words } of [
    { language: "fr", before: "Avant.", after: "Après.", words: { pending: "en préparation", ready: "prête.", heavy: "trop lourde une fois", later: "toujours en préparation", format: "n'est pas une image", big: "plus de 10 Mio", full: "le nombre ou le poids", failed: "n'a pas abouti", noFile: "choisissez un fichier", noText: "écrivez ce que montre", blocked: "ne peut pas être publié" } },
    { language: "ar", before: "قبل.", after: "بعد.", words: { pending: "قيد التحضير", ready: "جاهزة.", heavy: "ثقيلة جدًا", later: "ما زالت", format: "ليس صورة", big: "أكثر من 10", full: "أقصى عدد أو حجم", failed: "لم يكتمل الإرسال", noFile: "اختر ملفًا", noText: "اكتب ما تُظهره", blocked: "لا يمكن نشر" } },
  ]) {
    sql(`INSERT INTO kb_collections (slug, titles, position) VALUES ('son', '{"fr": "Son", "ar": "الصوت"}', 1)`);
    const id = sql("SELECT uuidv7()::text");
    sql(`INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT '${id}', c.id, '${id}', '${language}', 'heure', 'T', E'${before}\\n\\n${after}', (SELECT id FROM agents ORDER BY created_at LIMIT 1), now() FROM kb_collections c`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const checked = async (step: string) => {
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${step} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      for (const width of [390, 1440]) {
        await tab.setViewportSize({ width, height: 900 });
        expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${language} ${step} ${width}`).toBe(true);
        if (process.env.WAQF_SHOTS) {
          await tab.screenshot({ path: `${process.env.WAQF_SHOTS}/${step}-${language}-${width}.png`, fullPage: true });
          // La capture laisse `style=""` sur les champs ; htmx le recopierait, et la CSP s'en plaindrait.
          await tab.evaluate(() => document.querySelectorAll('[style=""]').forEach((field) => field.removeAttribute("style")));
        }
      }
    };
    // L'image elle-même est servie par le centre d'aide public (P4-T2a), absent ici.
    await tab.route("**/media/*", (route) => route.fulfill({ contentType: "image/png", body: png }));
    await tab.clock.install();
    await tab.goto(`/kb/${id}`);
    const { keyboard } = tab;
    const body = tab.locator('textarea[name="body"]');
    const status = tab.locator("#kb-image-status");
    const file = tab.locator("#kb-image-file");
    const text = tab.locator("#kb-image-text");
    const send = tab.locator("#kb-image-send");
    await expect(status).toHaveAttribute("role", "status");

    // Du texte au panneau, au choix du fichier, puis Entrée dans le texte de remplacement : tout au clavier.
    await body.focus();
    await keyboard.press("Control+Home");
    await keyboard.press("End");
    for (let step = 0; step < 3; step++) await keyboard.press("Tab");
    await expect(tab.locator("#kb-image > summary")).toBeFocused();
    await keyboard.press("Enter");
    await keyboard.press("Tab");
    await expect(file).toBeFocused();
    // Machine chargée : Chromium ignore parfois la première touche sur un champ qui vient d'apparaître.
    await expect(async () => {
      const [chooser] = await Promise.all([tab.waitForEvent("filechooser", { timeout: 2_000 }), keyboard.press("Space")]);
      await chooser.setFiles({ name: "nom-du-fichier.png", mimeType: "image/png", buffer: png });
    }).toPass({ timeout: 15_000 });
    await text.focus();
    await keyboard.type(alt);
    await checked("image-a-envoyer");
    const [sent] = await Promise.all([tab.waitForRequest("**/kb/images"), keyboard.press("Enter")]);
    expect(JSON.stringify(await sent.allHeaders()) + (sent.postData() ?? "")).not.toContain("nom-du-fichier");
    await expect(status).toContainText(words.pending);
    await expect(status.locator("bdi")).toHaveText(alt);
    await expect(body).toBeFocused();
    const address = `/media/${sql("SELECT id FROM article_images")}`;
    const first = String.raw`![Menu \[1\] \*x\* \_y\_ \<b\> \\ \&amp; ` + "\\`z\\`" + `](${address})`;
    await expect(body).toHaveValue(`${before}${first}\n\n${after}`);
    await expect(text).toHaveValue("");
    // L'aperçu rend le texte de remplacement tel qu'il a été tapé, et dit que l'image n'est pas prête.
    const preview = tab.locator('button[hx-post="/kb/preview"]');
    await preview.press("Enter");
    await expect(tab.locator("#kb-preview img")).toHaveAttribute("alt", alt);
    await expect(tab.locator("#kb-preview-status")).toContainText(words.blocked);
    settle("state = 'ready', png = '\\x01', width = 1, height = 1");
    await tab.clock.runFor(5_000);
    await expect(status).toContainText(words.ready);
    await preview.press("Enter");
    await expect(tab.locator("#kb-preview-status")).not.toContainText(words.blocked);
    await checked("image-prete");

    // Rechargée sans enregistrer : le texte et son image sont encore là.
    await tab.reload();
    await expect(body).toHaveValue(`${before}${first}\n\n${after}`);

    // Refus : dits, le champ, le fichier et le texte de remplacement restent.
    const unchanged = async (said: string) => {
      await expect(status).toContainText(said);
      await expect(status.locator("p")).toHaveCount(1);
      await expect(body).toHaveValue(`${before}${first}\n\n${after}`);
    };
    await tab.locator("#kb-image > summary").press("Enter");
    await send.press("Enter");
    await unchanged(words.noFile);
    await expect(file).toBeFocused();
    await file.setInputFiles({ name: "a.png", mimeType: "image/png", buffer: Buffer.from("pas une image") });
    await text.fill("…");
    await send.press("Enter");
    await unchanged(words.noText);
    await expect(text).toBeFocused();
    await expect(text).toHaveAttribute("aria-invalid", "true");
    await text.fill("Photo");
    await send.press("Enter");
    await unchanged(words.format);
    await expect(text).toHaveValue("Photo");
    await expect(text).not.toHaveAttribute("aria-invalid");
    await checked("image-refusee");
    await file.setInputFiles({ name: "a.png", mimeType: "image/png", buffer: Buffer.concat([png, Buffer.alloc(10 * 1024 * 1024)]) });
    await send.press("Enter");
    await unchanged(words.big);
    await file.setInputFiles({ name: "a.png", mimeType: "image/png", buffer: png });
    await tab.route("**/kb/images", (route) => route.fulfill({ status: 409 }));
    await send.press("Enter");
    await unchanged(words.full);
    await tab.unroute("**/kb/images");
    await tab.route("**/kb/images", (route) => route.abort());
    await send.press("Enter");
    await unchanged(words.failed);
    await tab.unroute("**/kb/images");
    expect(errors.splice(0), language).toEqual([expect.stringContaining("415"), expect.stringContaining("409"), expect.stringContaining("ERR_FAILED")]);

    // Champ jamais touché depuis l'ouverture : l'image va à la fin. Sa copie est refusée, et c'est dit.
    await send.press("Enter");
    await expect(status).toContainText(words.pending);
    await expect(body).toHaveValue(/\n\n.+!\[Photo\]\(\/media\/[0-9a-f-]{36}\)$/);
    settle("state = 'refused', refusal = 'too_heavy'");
    await tab.clock.runFor(5_000);
    await expect(status).toContainText(words.heavy);

    // Jamais prête : la relecture s'arrête d'elle-même, et l'écran le dit.
    let looks = 0;
    await tab.route("**/kb/images/*", (route) => { looks += 1; return route.fulfill({ body: "pending" }); });
    // Chaque pause demandée par la page est comptée : l'heure n'avance qu'une fois la réponse d'avant lue et la pause suivante posée.
    await tab.evaluate(() => {
      const page = window as unknown as { pauses: number };
      const later = window.setTimeout.bind(window);
      page.pauses = 0;
      window.setTimeout = ((run: TimerHandler, ms?: number, ...rest: unknown[]) => {
        if (ms === 5_000) page.pauses += 1;
        return later(run, ms, ...rest);
      }) as typeof window.setTimeout;
    });
    const pauses = () => tab.evaluate(() => (window as unknown as { pauses: number }).pauses);
    await tab.locator("#kb-image-file").setInputFiles({ name: "a.png", mimeType: "image/png", buffer: png });
    await text.fill("Écran");
    await send.press("Enter");
    await expect(status).toContainText(words.pending);
    for (let look = 1; look <= 24; look++) {
      await expect.poll(pauses, { intervals: [20] }).toBe(look);
      await tab.clock.runFor(5_000);
      await expect.poll(() => looks, { intervals: [20] }).toBe(look);
    }
    await expect(status).toContainText(words.later);
    await tab.clock.runFor(60_000);
    expect(looks).toBe(24);
    await tab.locator("main form button:not([type])").first().press("Enter");
    await expect(tab.locator("#kb-message")).not.toBeEmpty();
    expect(sql(`SELECT (length(body_md) - length(replace(body_md, '/media/', ''))) / 7 FROM articles`)).toBe("3");
    expect(errors, language).toEqual([]);
    await context.close();
    sql("DELETE FROM article_images; DELETE FROM articles; DELETE FROM kb_collections");
  }
});

test("ac_p4_t1f_image_upload_never_cut_e2e", async ({ browser }, info) => {
  // P4-T1f3b, relecture : « Enregistrer » ou un geste ne coupe pas une image en route, quitter la page se confirme ; session
  // finie, page périmée et image introuvable ont leurs mots ; une page rendue de nouveau garde la ligne et le suivi.
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  for (const { language, words } of [
    { language: "fr", words: { waiting: "se fera juste après", notDone: "n'a pas été fait", pending: "en préparation", ready: "prête.", session: "session est terminée", stale: "dernière connexion", denied: "plus le droit", missing: "introuvable", unsaved: "Enregistrez-le d'abord" } },
    { language: "ar", words: { waiting: "بعده مباشرة", notDone: "لم يُنفَّذ", pending: "قيد التحضير", ready: "جاهزة.", session: "انتهت جلستك", stale: "آخر تسجيل دخول", denied: "لم يعد يحق لك", missing: "غير موجودة", unsaved: "احفظه أولًا" } },
  ]) {
    sql(`INSERT INTO kb_collections (slug, titles, position) VALUES ('son', '{"fr": "Son", "ar": "الصوت"}', 1)`);
    const id = sql("SELECT uuidv7()::text");
    sql(`INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         SELECT '${id}', c.id, '${id}', '${language}', 'heure', 'T', 'x', (SELECT id FROM agents ORDER BY created_at LIMIT 1), now() FROM kb_collections c`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.route("**/media/*", (route) => route.fulfill({ contentType: "image/png", body: png }));
    await tab.clock.install();
    await tab.goto(`/kb/${id}`);
    const body = tab.locator('textarea[name="body"]');
    const last = tab.locator("#kb-image-status p").last();
    const save = tab.locator("main form button:not([type])").first();
    const submit = tab.locator('button[hx-post$="/step/submit"]');
    const said = tab.locator("#kb-message");
    const writes: string[] = [];
    tab.on("request", (r) => { if (r.method() === "POST" && !r.url().endsWith("/kb/images")) writes.push(new URL(r.url()).pathname); });
    const choose = async () => {
      await tab.evaluate(() => document.querySelector("#kb-image")!.setAttribute("open", ""));
      await tab.locator("#kb-image-file").setInputFiles({ name: "a.png", mimeType: "image/png", buffer: png });
      await tab.locator("#kb-image-text").fill("Photo");
      await tab.locator("#kb-image-send").press("Enter");
    };
    // Un envoi qui attend `go`, puis finit comme demandé.
    const slow = async (end: "continue" | "abort") => {
      let go = () => {};
      const gate = new Promise<void>((resolve) => { go = resolve; });
      await tab.route("**/kb/images", async (route) => { await gate; await (end === "abort" ? route.abort() : route.continue()); });
      await choose();
      return async () => { go(); await expect(last).not.toContainText(words.waiting); await tab.unroute("**/kb/images"); };
    };

    let release = await slow("continue");
    writes.length = 0;
    await save.press("Enter");
    await expect(last).toContainText(words.waiting);
    const asked = new Promise<string>((resolve) => tab.once("dialog", (d) => { resolve(d.type()); void d.dismiss(); }));
    await tab.close({ runBeforeUnload: true });
    expect(await asked).toBe("beforeunload");
    await expect(said).toBeEmpty();
    expect(writes).toEqual([]);
    if (process.env.WAQF_SHOTS) await tab.screenshot({ path: `${process.env.WAQF_SHOTS}/image-retenue-${language}.png`, fullPage: true });
    await release();
    await expect(said).not.toBeEmpty();
    await expect(last).toContainText(words.pending);
    expect(writes).toEqual([`/kb/${id}`]);
    expect(sql("SELECT body_md FROM articles")).toMatch(/^x!\[Photo\]\(\/media\/|^x\n+!\[Photo\]\(\/media\//);

    // Un geste retenu : refait après l'envoi, il dit que le texte a changé. L'envoi perdu : rien n'est fait, et c'est dit.
    release = await slow("continue");
    await submit.press("Enter");
    await expect(last).toContainText(words.waiting);
    await release();
    await expect(said).toContainText(words.unsaved);
    await save.press("Enter");
    await expect(said).not.toContainText(words.unsaved);
    release = await slow("abort");
    writes.length = 0;
    await submit.press("Enter");
    await release();
    await expect(last).toContainText(words.notDone);
    expect(writes).toEqual([]);
    expect(sql("SELECT status FROM articles")).toBe("draft");

    // La page rendue de nouveau par un geste reprend les deux lignes, et leur suivi va jusqu'au bout.
    await submit.press("Enter");
    await expect(tab.locator('button[hx-post$="/step/send-back"]')).toBeVisible();
    await expect(tab.locator("#kb-image-status p")).toHaveCount(2);
    sql("UPDATE article_images SET source = NULL, settled_at = now(), state = 'ready', png = '\\x01', width = 1, height = 1");
    await tab.clock.runFor(5_000);
    await expect(tab.locator("#kb-image-status p").first()).toContainText(words.ready);
    await expect(last).toContainText(words.ready);

    // Envoi, puis relecture refusés pour une raison que réessayer ne change pas.
    const stale = { "X-Waqf-Refused": "csrf" };
    for (const [refusal, message] of [
      [{ status: 401 }, words.session], [{ status: 403, headers: stale }, words.stale], [{ status: 404 }, words.denied],
    ] as const) {
      await tab.route("**/kb/images", (route) => route.fulfill(refusal));
      await choose();
      await expect(last).toContainText(message);
      await tab.unroute("**/kb/images");
    }
    for (const [status, message] of [[401, words.session], [404, words.missing]] as const) {
      let looks = 0;
      await tab.route("**/kb/images/*", (route) => { looks += 1; return route.fulfill({ status }); });
      await choose();
      await expect(last).toContainText(words.pending);
      await tab.clock.runFor(5_000);
      await expect(last).toContainText(message);
      await tab.clock.runFor(30_000);
      expect(looks).toBe(1);
      await tab.unroute("**/kb/images/*");
    }
    expect(errors, language).toEqual([]);
    await context.close();
    sql("DELETE FROM article_images; DELETE FROM articles; DELETE FROM kb_collections");
  }
});

test("ac_p4_t1g_history_with_keyboard_e2e", async ({ browser }, info) => {
  // P4-T1g2 : de l'article à son historique puis à la comparaison, au clavier, en français et en arabe, au téléphone.
  const author = sql("SELECT id::text FROM agents WHERE email = 'admin@example.org'");
  const collection = sql("INSERT INTO kb_collections (slug, titles, position) VALUES ('h', '{\"fr\": \"Démarrer\"}', 9) RETURNING id::text");
  const long = "x".repeat(400);
  for (const { language, dir, title, before, after, added, removed, compare } of [
    { language: "fr", dir: "ltr", title: "Régler l'heure", before: "Ouvrez le menu.", after: "Ouvrez les réglages.", added: "Ajouté :", removed: "Retiré :", compare: "Comparer" },
    { language: "ar", dir: "rtl", title: "ضبط الساعة", before: "افتح القائمة.", after: "افتح الإعدادات.", added: "مضاف:", removed: "محذوف:", compare: "قارن" },
  ]) {
    const id = sql("SELECT uuidv7()::text");
    const [t, a, b] = [title, before, after].map((s) => s.replaceAll("'", "''"));
    const text = (middle: string) => `un\ndeux\ntrois\nquatre\ncinq\n${middle}\n${long}`;
    sql(`INSERT INTO articles (id, collection_id, translation_group, locale, slug, title, body_md, author_id, updated_at)
         VALUES ('${id}', '${collection}', '${id}', '${language}', 'historique', '${t}', '${text(b)}', '${author}', now())`);
    for (const [number, body] of [[1, a], [2, b]] as const) {
      sql(`INSERT INTO article_versions (article_id, number, title, body_md, author_id, created_at)
           VALUES ('${id}', ${number}, '${t}', '${text(body)}', '${author}', now())`);
    }
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const checked = async (step: string) => {
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${step} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      for (const width of [390, 1440]) {
        await tab.setViewportSize({ width, height: 900 });
        expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth && document.querySelector("main")!.scrollWidth <= document.querySelector("main")!.clientWidth), `${language} ${step} ${width}`).toBe(true);
        if (process.env.WAQF_SHOTS) await tab.screenshot({ path: `${process.env.WAQF_SHOTS}/${step}-${language}-${width}.png`, fullPage: true });
      }
    };
    await tab.goto(`/kb/${id}`);
    await tab.locator(`main a[href="/kb/${id}/history"]`).press("Enter");
    await tab.waitForURL("**/history");
    await checked("liste");
    await tab.locator(`main a[href="/kb/${id}/history/2"]`).press("Enter");
    await tab.waitForURL("**/history/2");
    await expect(tab.locator("main ins")).toContainText(`${added} ${after}`);
    await expect(tab.locator("main del")).toContainText(`${removed} ${before}`);
    await expect(tab.locator("main .response-text")).toHaveCSS("direction", dir);
    await checked("comparaison");
    // Choisir « la copie de travail » puis comparer, au clavier, sans JavaScript à soi.
    await tab.locator('select[name="with"]').focus();
    await tab.keyboard.press("ArrowDown");
    await tab.keyboard.press("Tab");
    await expect(tab.getByRole("button", { name: compare })).toBeFocused();
    await tab.keyboard.press("Enter");
    await tab.waitForURL("**/history/2?with=draft");
    await expect(tab.locator('select[name="with"]')).toHaveValue("draft");
    await checked("copie-de-travail");
    expect(errors, language).toEqual([]);
    await context.close();
  }
  sql("DELETE FROM article_versions; DELETE FROM articles; DELETE FROM kb_collections");
});
