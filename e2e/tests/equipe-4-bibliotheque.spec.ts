// Les réponses types : bibliothèque, insertion, actions d'une macro, « Demander ».
// L'administrateur est celui qu'a enrôlé enrolment.spec.ts. Les essais se suivent : ils partagent sa page.
import AxeBuilder from "@axe-core/playwright";
import { type Page, expect, test } from "@playwright/test";
import { asAdmin, laptop, page, problems, replyableConversation, signedInTab, sql } from "../equipe";

asAdmin();

test("ac_p1_t12_responses_page_e2e", async ({ browser }, info) => {
  // Bibliothèque de réponses (P1-T12c1) : on y arrive depuis la boîte de réception, on crée une réponse au clavier ; un
  // refus dit le champ et garde la saisie ; aucune violation axe en français et en arabe, thème clair et sombre.
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto("/inbox");
  await tab.getByRole("link", { name: "Réponses types" }).click();
  await tab.getByRole("link", { name: "Nouvelle réponse type" }).press("Enter");
  await expect(tab.getByRole("heading", { level: 1, name: "Nouvelle réponse type" })).toBeVisible();
  await tab.getByLabel("Titre").fill("Changer l'heure de la prière");
  await tab.getByLabel("Texte de l'original").fill("Ouvrez les réglages. Voir [l'aide](https://example.com/aide).");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter");
  await expect(tab.getByRole("alert")).toContainText("Texte : lien");
  await expect(tab.getByLabel("Titre")).toHaveValue("Changer l'heure de la prière");
  await expect(tab.getByRole("alert")).toBeFocused();
  await tab.getByLabel("Texte de l'original").fill("Ouvrez les réglages. Voir [l'aide](https://example.org/aide/heure).");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter");
  await expect(tab.getByRole("heading", { level: 1, name: "Changer l'heure de la prière" })).toBeVisible();
  await context.close();
  for (const language of ["fr", "ar"]) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
      for (const path of ["/responses", "/responses/new"]) {
        expect((await tab.goto(path))?.status()).toBe(200);
        const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
        expect(results.violations.map((v) => `${language} ${colorScheme} ${path} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      }
      await context.close();
    }
  }
});

test("ac_p1_t12_response_edit_e2e", async ({ browser }, info) => {
  // Page d'une réponse (P1-T12c2) : on l'ouvre depuis la liste, on modifie le français puis on ajoute l'arabe au
  // clavier ; aucune violation axe en français et en arabe, thème clair et sombre.
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto("/responses");
  await tab.getByRole("link", { name: "Changer l'heure de la prière" }).click();
  await expect(tab.getByRole("heading", { level: 1, name: "Changer l'heure de la prière" })).toBeVisible();
  const zone = tab.locator("section.corps");
  const text = zone.locator("textarea[name=\"body\"]");
  await zone.getByText("Modifier tout le texte").press("Enter");
  await text.fill("Ouvrez les réglages, puis l'onglet Horaires.");
  await Promise.all([tab.waitForEvent("load"), zone.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter")]);
  await expect(zone.locator(".response-text")).toHaveText("Ouvrez les réglages, puis l'onglet Horaires.");
  await tab.locator("nav.langues summary").press("Enter");
  await tab.locator("nav.langues").getByRole("link", { name: "Arabe" }).press("Enter");
  await text.fill("افتح الإعدادات ثم تبويب المواقيت.");
  await Promise.all([tab.waitForEvent("load"), zone.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter")]);
  await expect(zone.locator(".passage-translation")).toHaveText("افتح الإعدادات ثم تبويب المواقيت.");
  await expect(tab.locator("nav.langues [aria-current=page]")).toHaveText("Arabe à jour");
  const url = tab.url();
  await context.close();
  for (const language of ["fr", "ar"]) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
      expect((await tab.goto(url))?.status()).toBe(200);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await context.close();
    }
  }
});

test("ac_p1_t12_response_manage_e2e", async ({ browser }, info) => {
  // Gestion d'une réponse (P1-T12c3), au clavier : archiver puis restaurer, rendre publique et officielle ;
  // aucune violation axe en français et en arabe, thème clair et sombre.
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto("/responses");
  await tab.getByRole("link", { name: "Changer l'heure de la prière" }).click();
  const header = tab.locator("main .conv-header");
  const gesture = async (name: string) => {
    await header.locator("details.menu > summary").press("Enter");
    await Promise.all([tab.waitForEvent("load"), header.getByRole("button", { name }).press("Enter")]);
  };
  await expect(header).toContainText("Vérifiée le");
  await gesture("Archiver");
  await expect(header.locator(".mark", { hasText: "Archivée" })).toBeVisible();
  await expect(header.locator("button", { hasText: "Marquer vérifiée" })).toHaveCount(0);
  await gesture("Restaurer");
  await expect(header.locator(".mark", { hasText: "Archivée" })).toHaveCount(0);
  const manage = tab.locator("#gestion");
  await manage.locator("> summary").press("Enter");
  await expect(manage.getByLabel("Responsable")).toBeVisible();
  await manage.getByLabel("Publique").press("Space");
  await manage.getByLabel("Procédure officielle").press("Space");
  await Promise.all([tab.waitForEvent("load"), manage.getByRole("button", { name: "Enregistrer la portée" }).press("Enter")]);
  await expect(header.locator(".mark", { hasText: "Publique" })).toBeVisible();
  await expect(header.locator(".mark", { hasText: "Procédure officielle" })).toBeVisible();
  const url = tab.url();
  await context.close();
  for (const language of ["fr", "ar"]) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
      expect((await tab.goto(url))?.status()).toBe(200);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await context.close();
    }
  }
});

test("ac_p1_t22_responses_beside_their_list", async ({ browser }, info) => {
  // P1-T22d : la liste reste à côté de la réponse ouverte, avec la navigation commune ; une langue à la fois ; un seul
  // bouton plein ; menus au clavier ; au téléphone, une zone à la fois et un retour. Suit `ac_p1_t12_response_edit_e2e`.
  const id = sql("SELECT id FROM responses WHERE title = 'Changer l''heure de la prière'");
  for (const language of ["fr", "ar"]) {
    for (const [colorScheme, width, height] of [["light", 1440, 900], ["dark", 1280, 529], ["light", 390, 800]] as const) {
      const where = `${language} ${width}`;
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
      await tab.setViewportSize({ width, height });
      const errors: string[] = [];
      tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
      tab.on("pageerror", (err) => errors.push(err.message));
      const inside = () => tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
      await tab.goto("/responses");
      expect(await inside(), where).toBe(true);
      // Sans réponse ouverte à côté, la liste est la page : `[` ne la replie pas.
      await tab.locator("body").press("[");
      await expect(tab.locator("#liste"), where).toBeVisible();
      await tab.locator(`#liste a[href="/responses/${id}"]`).press("Enter");
      await tab.waitForURL(`**/responses/${id}`);
      const list = tab.locator("#liste");
      const back = tab.locator("main .retour a");
      if (width === 390) {
        await expect(list, where).toBeHidden();
        await expect(back, where).toBeVisible();
      } else {
        await expect(back, where).toBeHidden();
        await expect(list.locator("[aria-current=true]"), where).toHaveCount(1);
        await expect(tab.locator("#volet a[href=\"/responses\"][aria-current]").first(), where).toBeVisible();
        await tab.locator("body").press("[");
        await expect(list, where).toBeHidden();
        await tab.locator("body").press("[");
        await expect(list, where).toBeVisible();
        await tab.locator(".profile-menu > summary").press("Enter");
        await tab.locator("#shortcuts-open").press("Enter");
        await expect(tab.locator("#shortcuts-help"), where).toBeInViewport({ ratio: 1 });
        await tab.keyboard.press("Escape");
        // Couleurs forcées : la langue ouverte se distingue encore des autres.
        await tab.emulateMedia({ forcedColors: "active" });
        const edges = await tab.locator("nav.langues li a").evaluateAll((all) =>
          all.map((a) => [a.hasAttribute("aria-current"), getComputedStyle(a).borderBlockEndColor] as const));
        const chosen = edges.find(([current]) => current)?.[1];
        expect(edges.filter(([, color]) => color === chosen), where).toHaveLength(1);
        await tab.emulateMedia({ forcedColors: "none" });
      }
      await expect(tab.locator("nav.langues [aria-current=page]"), where).toHaveCount(1);
      await expect(tab.locator("section.corps"), where).toHaveCount(1);
      // La page, menus fermés, puis chaque menu ouvert seul : il couvre en partie les boutons du dessous.
      const axe = async (part: string) =>
        (await new AxeBuilder({ page: tab }).include(part).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze()).violations.map(
          (v) => `${v.id} : ${v.nodes.map((n) => n.html.slice(0, 90)).join(" | ")}`,
        );
      expect(await axe("html"), where).toEqual([]);
      for (const menu of [".conv-actions .menu", "nav.langues .menu"]) {
        const summary = tab.locator(`${menu} > summary`);
        await summary.press("Enter");
        await expect(tab.locator(`${menu} > .menu-choix`), `${where} ${menu}`).toBeInViewport({ ratio: 1 });
        expect(await axe(menu), `${where} ${menu}`).toEqual([]);
        await tab.keyboard.press("Escape");
        await expect(tab.locator(`${menu} > .menu-choix`), `${where} ${menu}`).toBeHidden();
        await expect(summary, `${where} ${menu}`).toBeFocused();
      }
      // Tout déplié : rien ne déborde, un seul bouton plein, chaque cible fait au moins 24 px.
      const open = await tab.evaluate(() => {
        for (const fold of document.querySelectorAll<HTMLDetailsElement>("main details:not(.menu)")) fold.open = true;
        const probe = document.createElement("i");
        probe.style.backgroundColor = "var(--action)";
        document.body.append(probe);
        const lapis = getComputedStyle(probe).backgroundColor;
        probe.remove();
        const seen = Array.from(document.querySelectorAll("main :is(button, summary, a, input:not([type=hidden]), select)")).filter((e) => e.checkVisibility());
        return {
          filled: seen.filter((e) => getComputedStyle(e).backgroundColor === lapis && e.matches("button")).length,
          small: seen.filter((e) => Math.min(e.getBoundingClientRect().width, e.getBoundingClientRect().height) < 24).map((e) => e.outerHTML.slice(0, 80)),
        };
      });
      expect(open, where).toEqual({ filled: 1, small: [] });
      expect(await inside(), where).toBe(true);
      if (width === 390) {
        await back.press("Enter");
        await tab.waitForURL("**/responses");
        await expect(list, where).toBeVisible();
      }
      expect(errors, where).toEqual([]);
      await context.close();
    }
  }
});

test("ac_p1_t22_response_text_comes_back", async ({ browser }, info) => {
  // P1-T22d : une langue à la fois, donc un texte commencé quitte l'écran. Il revient après un changement de langue, un
  // autre passage enregistré, un rechargement ; enregistré, il ne revient plus. Suit `ac_p1_t22_responses_beside_their_list`.
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto("/responses/new");
  await tab.getByLabel("Titre").fill("Textes gardés");
  await tab.getByLabel("Texte de l'original").fill("Bonjour.\n\nMerci.");
  await tab.locator("#liste .conv-name").first().click();
  await tab.waitForURL(/responses\/[0-9a-f-]{36}/);
  await tab.goto("/responses/new");
  await expect(tab.getByLabel("Titre")).toHaveValue("Textes gardés");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter");
  await expect(tab.getByRole("heading", { level: 1, name: "Textes gardés" })).toBeVisible();
  const body = tab.locator('textarea[name="body"]');
  const page = new URL(tab.url()).pathname;
  await tab.goto("/responses/new");
  await expect(tab.getByLabel("Titre")).toHaveValue("");
  await tab.goto(`${page}?lang=en`);
  await body.fill("Hello.");
  await tab.locator('nav.langues a[href^="?lang=fr"]').click();
  await expect(tab.locator("#lang-fr")).toBeAttached();
  await tab.goBack();
  await tab.goto(`${page}?lang=en`);
  await expect(body).toHaveValue("Hello.");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter");
  // La traduction a un passage de moins que l'original : le deuxième est à traduire, le premier se corrige.
  const fix = tab.locator(".passage").filter({ hasText: "Bonjour." });
  const missing = tab.locator(".passage-translate textarea");
  await missing.fill("Thank you.");
  await fix.locator("summary").press("Enter");
  await fix.locator("textarea").fill("Hello!");
  await fix.getByRole("button", { name: "Enregistrer ce passage" }).press("Enter");
  await expect(fix.locator(".passage-translation")).toHaveText("Hello!");
  await expect(missing).toHaveValue("Thank you.");
  await missing.locator("xpath=ancestor::form").getByRole("button").press("Enter");
  await expect(tab.locator("nav.langues [aria-current=page]")).toContainText("à jour");
  await expect(tab.locator(".passage-translate")).toHaveCount(0);
  // Un texte entier repris après l'enregistrement d'un collègue : le serveur refuse de l'écraser, la saisie reste.
  await tab.getByText("Modifier tout le texte").press("Enter");
  await body.fill("Hi!\n\nThanks.");
  const other = await context.newPage();
  await other.goto(`${page}?lang=en`);
  await other.getByText("Modifier tout le texte").press("Enter");
  await other.locator('textarea[name="body"]').fill("Hey!\n\nThank you.");
  await other.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter");
  await expect(other.locator(".passage-translation").first()).toHaveText("Hey!");
  await tab.reload();
  await expect(body).toHaveValue("Hi!\n\nThanks.");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter");
  await expect(tab.getByRole("alert")).toContainText("quelqu'un a enregistré");
  await expect(body).toHaveValue("Hi!\n\nThanks.");
  await context.close();
});

test("ac_p1_t22_creation_beside_the_list", async ({ browser }, info) => {
  // P1-T22d : la création s'ouvre à côté de la liste, dans la navigation commune ; un seul bouton plein ; au téléphone, une
  // zone à la fois et un retour ; ni débordement ni erreur en console, en français et en arabe.
  for (const language of ["fr", "ar"]) {
    for (const [colorScheme, width, height] of [["light", 1440, 900], ["dark", 1280, 529], ["light", 390, 800]] as const) {
      const where = `${language} ${width}`;
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
      await tab.setViewportSize({ width, height });
      const errors: string[] = [];
      tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
      tab.on("pageerror", (err) => errors.push(err.message));
      const inside = () => tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth);
      const list = tab.locator("#liste");
      await tab.goto("/responses");
      expect(await inside(), where).toBe(true);
      // Sans rien à côté, la liste est la page : `[` ne la replie pas.
      await tab.locator("body").press("[");
      await expect(list, where).toBeVisible();
      await tab.locator('#liste a[href="/responses/new"]').press("Enter");
      await tab.waitForURL("**/responses/new");
      const back = tab.locator("main .retour a");
      if (width === 390) {
        await expect(list, where).toBeHidden();
        await expect(back, where).toBeVisible();
      } else {
        await expect(back, where).toBeHidden();
        await expect(tab.locator("#volet a[href=\"/responses\"][aria-current]").first(), where).toBeVisible();
        await tab.locator("body").press("[");
        await expect(list, where).toBeHidden();
        await tab.locator("body").press("[");
        await expect(list, where).toBeVisible();
      }
      const filled = await tab.evaluate(() => {
        for (const fold of document.querySelectorAll<HTMLDetailsElement>("main details")) fold.open = true;
        const probe = document.createElement("i");
        probe.style.backgroundColor = "var(--action)";
        document.body.append(probe);
        const lapis = getComputedStyle(probe).backgroundColor;
        probe.remove();
        return [...document.querySelectorAll("main button")].filter((e) => e.checkVisibility() && getComputedStyle(e).backgroundColor === lapis).length;
      });
      expect(filled, where).toBe(1);
      expect(await inside(), where).toBe(true);
      if (width === 390) {
        await back.press("Enter");
        await tab.waitForURL("**/responses");
        await expect(list, where).toBeVisible();
      }
      expect(errors, where).toEqual([]);
      await context.close();
    }
  }
});

test("ac_p1_t12_insert_response_e2e", async ({ browser }, info) => {
  // Insertion d'une réponse (P1-T12d3), au clavier : Ctrl K depuis le champ de réponse, quelques lettres du titre,
  // Entrée. Le texte arrive à la place du curseur, dans la langue de la demande ; un repli de langue ou une valeur
  // manquante est signalé sous le champ. Aucune violation axe, palette ouverte, en français et en arabe.
  const number = replyableConversation("Insérer une réponse");
  sql(`UPDATE conversations SET language = 'ar' WHERE number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto("/responses/new");
  await tab.getByLabel("Titre").fill("Accueil du contact");
  await tab.getByLabel("Texte de l'original").fill("Bonjour, merci pour votre message.");
  await tab.getByLabel("Texte de l'email (facultatif)").fill("Bonjour {{contact.prenom}}, merci pour votre message.");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter");
  await expect(tab.getByRole("heading", { level: 1, name: "Accueil du contact" })).toBeVisible();
  await tab.goto(`/c/WS-${number}`);
  const field = tab.locator("#reply-body");
  const note = tab.locator("#reply-insert-note");
  const palette = tab.locator("#palette");
  await field.pressSequentially("Salam,");
  await field.press("Enter");
  await field.press("Control+k");
  await expect(palette.getByRole("option", { name: "Changer l'heure de la prière" })).toBeVisible();
  await tab.keyboard.type("heure pri");
  await tab.keyboard.press("Enter");
  await expect(palette).toBeHidden();
  await expect(field).toHaveValue("Salam,\nافتح الإعدادات ثم تبويب المواقيت.");
  await expect(field).toBeFocused();
  await expect(note).toHaveText("Réponse proposée : Modifier ou Écarter"); // P1-T21d1 : la proposition est annoncée
  // Ctrl Z retire l'insertion ; un texte choisi dans le champ est remplacé par la réponse.
  await field.press("Control+z");
  await expect(field).toHaveValue("Salam,\n");
  await field.fill("Salam, MOT à remplacer.");
  await field.evaluate((area: HTMLTextAreaElement) => area.setSelectionRange(7, 10));
  await field.press("Control+k");
  await tab.keyboard.type("heure pri");
  await tab.keyboard.press("Enter");
  await expect(field).toHaveValue("Salam, افتح الإعدادات ثم تبويب المواقيت. à remplacer.");
  // Pas de texte arabe : le français est inséré (texte de l'email, prénom rempli) et l'agent en est averti.
  await field.fill("");
  await field.press("Control+k");
  await tab.keyboard.type("accueil");
  await expect(palette.getByRole("option", { name: "Accueil du contact" })).toHaveAttribute("aria-selected", "true");
  await tab.keyboard.press("Enter");
  await expect(field).toHaveValue("Bonjour Hafsa, merci pour votre message.");
  await expect(note).toHaveText("Réponse proposée : Modifier ou Écarter · Pas de traduction dans la langue de la demande. Langue du texte inséré : français");
  // Sans nom du contact, la variable reste vide : l'agent est averti de compléter le texte.
  sql(`UPDATE contacts SET display_name = NULL WHERE id = (SELECT contact_id FROM conversations WHERE number = ${number})`);
  await field.fill("");
  await field.press("Control+k");
  await tab.keyboard.type("accueil");
  await tab.keyboard.press("Enter");
  await expect(field).toHaveValue("Bonjour , merci pour votre message.");
  await expect(note).toContainText("Valeur manquante, complétez le texte : prénom du contact");
  // Une réponse archivée après la lecture de la liste : rien n'est inséré, l'agent en est averti.
  sql(`UPDATE responses SET archived_at = now() WHERE title = 'Accueil du contact'`);
  await field.fill("Salam");
  await field.press("Control+k");
  await tab.keyboard.type("accueil");
  await tab.keyboard.press("Enter");
  await expect(note).toHaveText("Cette réponse vient d'être archivée : rien n'a été inséré.");
  await expect(field).toHaveValue("Salam");
  await context.close();
  for (const language of ["fr", "ar"]) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
      await tab.goto(`/c/WS-${number}`);
      await tab.locator("#reply-body").press("Control+k");
      await expect(tab.locator("#palette").getByRole("option", { name: "Changer l'heure de la prière" })).toBeVisible();
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await context.close();
    }
  }
});

test("ac_p1_t21_insert_language_choice_e2e", async ({ browser }, info) => {
  // Écran 08 (P1-T21f1, CIBLE §8) : chaque réponse de la palette montre ses langues ; celle du contact est choisie
  // d'office (pleine), une traduction à revoir est en pointillé. ← → prend une autre langue (dans le sens de lecture),
  // Entrée insère le texte de cette langue et dit qu'elle est à revoir. Axe vert, FR et AR, clair et sombre.
  const number = replyableConversation("Choisir la langue");
  sql(`UPDATE conversations SET language = 'ar' WHERE number = ${number}`);
  // Traduction anglaise faite sur la première révision du français, qui a changé depuis : à revoir.
  const title = "Changer l''heure de la prière";
  sql(`INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at)
       SELECT id, 'en', 1, 'Open the settings.', 1, owner_id, now() FROM responses WHERE title = '${title}'`);
  try {
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    await tab.goto(`/c/WS-${number}`);
    const field = tab.locator("#reply-body");
    const palette = tab.locator("#palette");
    const option = palette.getByRole("option", { name: /Changer l'heure de la prière/ });
    const marks = option.locator(".lg [data-lang]");
    await field.press("Control+k");
    await tab.keyboard.type("heure pri");
    await expect(option).toHaveAttribute("aria-selected", "true");
    await expect(marks).toHaveText(["FR", "AR choisie", "EN à revoir"]);
    await expect(option.locator(".lg .ici")).toHaveText("AR choisie");
    await expect(option.locator(".lg .prop")).toHaveText("EN à revoir");
    expect(await option.locator(".lg .prop").evaluate((mark) => getComputedStyle(mark).borderBlockStartStyle)).toBe("dashed");
    await expect(palette.locator(".palette-bas")).toContainText("← → langue");
    await tab.keyboard.press("Control+ArrowRight"); // avec un modificateur, la langue ne change pas
    await expect(option.locator(".lg .ici")).toHaveText("AR choisie");
    await tab.keyboard.press("ArrowRight");
    await expect(option.locator(".lg .ici")).toHaveText("EN à revoir choisie");
    // Fermer puis rouvrir : la langue d'office revient.
    await tab.keyboard.press("Escape");
    await field.press("Control+k");
    await tab.keyboard.type("heure pri");
    await expect(option.locator(".lg .ici")).toHaveText("AR choisie");
    // Un clic sur une case prend sa langue sans insérer ; la palette reste ouverte.
    await option.locator('.lg [data-lang="en"]').click();
    await expect(palette).toBeVisible();
    await expect(option.locator(".lg .ici")).toHaveText("EN à revoir choisie");
    await expect(tab.locator("#palette-status")).toHaveText("Langue choisie : anglais · à revoir");
    await expect(tab.locator("#palette-input")).toHaveValue("heure pri"); // ← → ne bougent pas le texte tapé
    await tab.keyboard.press("Enter");
    await expect(field).toHaveValue("Open the settings.");
    await expect(tab.locator("#reply-insert-note")).toContainText("Traduction à revoir, l'original a changé depuis. Langue du texte inséré : anglais");
    // Sans choix, la langue du contact revient à la prochaine ouverture de la page.
    await tab.reload();
    await field.fill("");
    await field.press("Control+k");
    await tab.keyboard.type("heure pri");
    await expect(option).toHaveAttribute("aria-selected", "true");
    await tab.keyboard.press("Enter");
    await expect(field).toHaveValue("افتح الإعدادات ثم تبويب المواقيت.");
    await context.close();
    for (const language of ["fr", "ar"]) {
      for (const colorScheme of ["light", "dark"] as const) {
        const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
        await tab.goto(`/c/WS-${number}`);
        await tab.locator("#reply-body").press("Control+k");
        await tab.keyboard.type("heure pri");
        const option = tab.locator("#palette").getByRole("option", { name: /Changer l'heure de la prière/ });
        await expect(option).toHaveAttribute("aria-selected", "true");
        if (language === "ar") {
          // En arabe, la langue suivante est à gauche : ← passe de AR à EN.
          await tab.keyboard.press("ArrowLeft");
          await expect(option.locator(".lg .ici")).toHaveText(/^EN/);
        }
        const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
        expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
        await context.close();
      }
    }
  } finally {
    sql(`DELETE FROM response_revisions WHERE lang = 'en' AND response_id = (SELECT id FROM responses WHERE title = '${title}')`);
  }
});

test("ac_p1_t21_palette_finds_title_in_any_language_e2e", async ({ browser }, info) => {
  // P1-T21f5 (ADR 0022 point 7) : la traduction arabe a son titre. Interface en français : la palette montre le titre
  // français, mais trouve la réponse quand on tape le titre arabe, et l'insère dans la langue du contact. Interface en
  // arabe : le titre arabe. Axe vert.
  const number = replyableConversation("Titre par langue");
  sql(`UPDATE conversations SET language = 'ar' WHERE number = ${number}`);
  const title = "Changer l''heure de la prière";
  sql(`INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at, title)
       SELECT response_id, lang, revision + 1, body, source_fr_revision, author_id, now(), 'تغيير وقت الصلاة'
       FROM response_revisions WHERE lang = 'ar' AND response_id = (SELECT id FROM responses WHERE title = '${title}')
       ORDER BY revision DESC LIMIT 1`);
  try {
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    await tab.goto(`/c/WS-${number}`);
    const field = tab.locator("#reply-body");
    await field.press("Control+k");
    await tab.keyboard.type("وقت الصلاة");
    const option = tab.locator("#palette").getByRole("option", { name: /Changer l'heure de la prière/ });
    await expect(option).toHaveAttribute("aria-selected", "true");
    await expect(option.locator(".palette-label")).toHaveText("Changer l'heure de la prière");
    await expect(option.locator(".palette-title-lang")).toHaveCount(0); // titre dans la langue de l'interface
    await tab.keyboard.press("Enter");
    await expect(field).toHaveValue("افتح الإعدادات ثم تبويب المواقيت.");
    await context.close();
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language: "ar", colorScheme });
      await tab.goto(`/c/WS-${number}`);
      await tab.locator("#reply-body").press("Control+k");
      await tab.keyboard.type("heure prière");
      const option = tab.locator("#palette").getByRole("option", { name: /تغيير وقت الصلاة/ });
      await expect(option).toHaveAttribute("aria-selected", "true");
      await expect(option.locator(".palette-label")).toHaveAttribute("lang", "ar");
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `ar ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await context.close();
    }
  } finally {
    sql(`DELETE FROM response_revisions WHERE title IS NOT NULL`);
  }
});

test("ac_p1_t21_inserted_response_is_proposed", async ({ browser }, info) => {
  // P1-T21d (CIBLE §7) : une réponse type insérée et pas encore retouchée est une proposition : le champ passe en
  // pointillé lapis et « Modifier », « Écarter » apparaissent juste dessous. Écarter remet le texte d'avant ; taper ou
  // Modifier l'adopte (trait plein). Envoyer reste le seul bouton plein. Axe vert en proposition, FR et AR.
  const number = replyableConversation("Proposition en pointillé");
  sql(`UPDATE conversations SET language = 'ar' WHERE number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.locator("#reply-body");
  const reply = tab.locator("form.reply");
  const gestures = tab.locator("#prop-gestes");
  const pick = async (page: Page) => {
    await page.keyboard.type("heure pri");
    await expect(page.locator("#palette").getByRole("option", { name: "Changer l'heure de la prière" })).toHaveAttribute("aria-selected", "true");
    await page.keyboard.press("Enter");
  };
  const insert = async () => {
    await field.press("Control+k");
    await pick(tab);
    await expect(field).toHaveValue(/المواقيت/);
  };
  const style = () => tab.locator(".composer").evaluate((box) => getComputedStyle(box).borderBlockStartStyle);
  await expect(gestures).toBeHidden();
  await field.fill("Salam,\n");
  await insert();
  await expect(reply).toHaveClass(/\bprop\b/);
  expect(await style()).toBe("dashed");
  await expect(gestures.getByRole("button", { name: "Modifier" })).toBeVisible();
  await expect(gestures.getByRole("button", { name: "Écarter" })).toBeVisible();
  await expect(tab.locator("#reply-insert-note")).toContainText("Réponse proposée : Modifier ou Écarter");
  // Écarter : le texte d'avant revient, la proposition disparaît, le focus revient au champ.
  await gestures.getByRole("button", { name: "Écarter" }).click();
  await expect(field).toHaveValue("Salam,\n");
  await expect(field).toBeFocused();
  await expect(gestures).toBeHidden();
  expect(await style()).not.toBe("dashed");
  // Taper adopte la proposition.
  await insert();
  await expect(gestures).toBeVisible();
  await field.press("End");
  await field.pressSequentially(" !");
  await expect(gestures).toBeHidden();
  await expect(reply).not.toHaveClass(/\bprop\b/);
  // Une frappe pendant la lecture d'une seconde réponse adopte la première : Écarter ne l'efface jamais.
  await field.fill("Salam,\n");
  await insert();
  await tab.route(/\/responses\/[^/?]+$/, async (route) => {
    await new Promise((done) => setTimeout(done, 800));
    await route.continue();
  });
  await field.press("Control+k");
  await pick(tab);
  await expect(field).toBeFocused();
  await tab.keyboard.type("merci");
  await expect(field).toHaveValue(/merci/);
  await expect(field).toHaveValue(/المواقيت[\s\S]*المواقيت/);
  await tab.unroute(/\/responses\/[^/?]+$/);
  await expect(gestures).toBeVisible();
  await gestures.getByRole("button", { name: "Écarter" }).click();
  await expect(field).toHaveValue(/merci/);
  // Ctrl Z jusqu'au texte d'avant défait la proposition.
  await field.fill("Salam,\n");
  await insert();
  await field.press("Control+z");
  await expect(field).toHaveValue("Salam,\n");
  await expect(gestures).toBeHidden();
  // Modifier aussi, au clavier, et le curseur part à la fin du texte.
  await field.fill("");
  await insert();
  await tab.keyboard.press("Tab");
  await expect(gestures.getByRole("button", { name: "Modifier" })).toBeFocused();
  await tab.keyboard.press("Enter");
  await expect(field).toBeFocused();
  await expect(gestures).toBeHidden();
  expect(await field.evaluate((area: HTMLTextAreaElement) => area.selectionStart === area.value.length)).toBe(true);
  await context.close();
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").press("Control+k");
    await pick(tab);
    await expect(tab.locator("#prop-gestes")).toBeVisible();
    const filled = await tab.evaluate(() => {
      const probe = document.createElement("span");
      probe.style.backgroundColor = "var(--action)";
      document.body.append(probe);
      const action = getComputedStyle(probe).backgroundColor;
      probe.remove();
      return [...document.querySelectorAll("button")].filter((b) => b.checkVisibility() && getComputedStyle(b).backgroundColor === action).length;
    });
    expect(filled, language).toBe(1);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await context.close();
  }
});

// P1-T22b : le champ d'ordre est caché tant que la voix n'existe pas ; la palette le montre.
const openOrder = async (tab: Page) => {
  await expect(tab.locator("#parole")).toBeHidden();
  await tab.keyboard.press("Control+k");
  await tab.locator("#palette-action-parole").click();
  await expect(tab.locator("#parole-texte")).toBeFocused();
};

test("ac_p1_t21_parole_bar_e2e", async ({ browser }, info) => {
  // P1-T21d2 (CIBLE §9) : la barre de parole tapée. Aller se fait tout de suite ; un geste qui change la demande attend
  // « Valider » (Annuler ou Échap n'y touchent pas) ; une réponse type nommée arrive en proposition ; envoyer est refusé.
  // Axe vert avec « Compris », FR et AR.
  const number = replyableConversation("Barre de parole");
  sql(`UPDATE conversations SET language = 'ar' WHERE number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const said = tab.getByRole("textbox", { name: "Dire un ordre" });
  const heard = tab.locator("#parole-etat");
  const confirm = tab.locator("#parole-gestes");
  await openOrder(tab);
  const say = async (text: string) => {
    await said.fill(text);
    await said.press("Enter");
  };
  await expect(said).toBeVisible();
  // Préparer : la réponse nommée est insérée en pointillé, rien n'est envoyé.
  await tab.locator("#reply-body").fill("Salam,");
  await say("réponse type heure prière");
  await expect(tab.locator("#reply-body")).toHaveValue(/^Salam,\n\S[\s\S]*المواقيت/);
  await expect(tab.locator("#prop-gestes")).toBeVisible();
  await expect(heard).toHaveText("Réponse proposée : Changer l'heure de la prière");
  // Envoyer : refusé, le texte reste dans le champ.
  await say("envoie la réponse");
  await expect(heard).toContainText("Envoyer ne se fait pas à la parole");
  await expect(tab.locator("#reply-body")).toHaveValue(/المواقيت/);
  expect(sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number} AND m.kind = 'public_reply'`)).toBe("0");
  await say("bonjour");
  await expect(heard).toContainText("Pas compris");
  await expect(said).toHaveValue("bonjour"); // à reformuler, pas à retaper
  // Un geste qui change la demande : « Compris », Valider a le focus ; Annuler et Échap ne font rien.
  await say("résoudre");
  await expect(heard).toHaveText("Compris : Résoudre");
  await expect(confirm.getByRole("button", { name: "Valider" })).toBeFocused();
  await confirm.getByRole("button", { name: "Annuler" }).click();
  await expect(confirm).toBeHidden();
  await expect(said).toBeFocused();
  await say("resolve");
  await expect(confirm).toBeVisible();
  await tab.keyboard.press("Escape");
  await expect(confirm).toBeHidden();
  // Réponse lente : l'agent est retourné au champ de réponse ; Valider ne lui vole pas le focus.
  await tab.route("**/parole", async (route) => {
    await new Promise((done) => setTimeout(done, 800));
    await route.continue();
  });
  await say("résoudre");
  await tab.locator("#reply-body").focus();
  await expect(confirm).toBeVisible();
  await expect(tab.locator("#reply-body")).toBeFocused();
  await tab.unroute("**/parole");
  await confirm.getByRole("button", { name: "Annuler" }).click();
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("open");
  // Valider fait le geste.
  await say("je prends");
  await expect(heard).toHaveText("Compris : Me l'assigner");
  await tab.keyboard.press("Enter");
  await expect.poll(() => sql(`SELECT assignee_id IS NOT NULL FROM conversations WHERE number = ${number}`)).toBe("t");
  // La page n'est plus rechargée après l'assignation (P1-T20c) : « Demandé » reste lu dans la barre ; la page dit si c'est fait.
  await expect(heard).toHaveText("Demandé : Me l'assigner");
  // Aller : la vue s'ouvre tout de suite.
  await say("libres");
  await expect(tab).toHaveURL(/view=unassigned/);
  await context.close();
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    await tab.goto(`/c/WS-${number}`);
    await openOrder(tab);
    await tab.locator("#parole-texte").fill(language === "ar" ? "حل" : "résoudre");
    await tab.locator("#parole-texte").press("Enter");
    await expect(tab.locator("#parole-gestes")).toBeVisible();
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t12_macro_actions_e2e", async ({ browser }, info) => {
  // Actions d'une macro (P1-T12e1) : réglées au clavier sur la page d'une réponse, relues après l'enregistrement ;
  // aucune violation axe en français et en arabe, thème clair et sombre.
  sql(`INSERT INTO tags (slug, label, color) VALUES ('horaires-e2e',
       '{"fr":"Horaires","ar":"المواقيت","en":"Times"}', '#2f6b4f') ON CONFLICT (slug) DO NOTHING`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.setViewportSize(laptop);
  await tab.goto("/responses");
  await tab.getByRole("link", { name: "Changer l'heure de la prière" }).click();
  const section = tab.locator("#macro-actions");
  await tab.locator("#gestion > summary").press("Enter");
  await expect(section.getByRole("heading", { name: "Actions à l'envoi" })).toBeVisible();
  await section.getByRole("checkbox", { name: "Horaires" }).check();
  await section.getByLabel("Assigner à").selectOption({ label: "L'agent qui envoie" });
  await section.getByLabel("Après l'envoi").selectOption({ label: "Résoudre" });
  // L'enregistrement puis la page rechargée sont attendus : sans cela, les contrôles suivants sont déjà vrais avant lui,
  // et fermer la page l'annulerait (le test suivant ne trouverait aucune action).
  const saved = tab.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith("/manage"));
  const reloaded = tab.waitForEvent("load");
  await section.getByRole("button", { name: "Enregistrer les actions" }).press("Enter");
  expect((await saved).status()).toBe(200);
  await reloaded;
  await tab.locator("#gestion > summary").press("Enter");
  await expect(tab.locator("#macro-actions").getByRole("checkbox", { name: "Horaires" })).toBeChecked();
  await expect(tab.locator("#macro-actions").getByLabel("Après l'envoi")).toHaveValue("resolve");
  await expect(tab.locator("#macro-actions").getByLabel("Assigner à")).toHaveValue("me");
  await context.close();
  for (const language of ["fr", "ar"]) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
      await tab.setViewportSize(laptop);
      await tab.goto("/responses");
      await tab.getByRole("link", { name: "Changer l'heure de la prière" }).click();
      await tab.locator("#gestion > summary").press("Enter");
      await expect(tab.locator("#macro-actions")).toBeVisible();
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await context.close();
    }
  }
});

test("ac_p1_t12_macro_actions_queued_under_field_e2e", async ({ browser }, info) => {
  // Actions d'une macro insérée (P1-T12e4) : montrées sous le champ, une puce par action, retirables au clavier ;
  // une seconde insertion ne les double pas ; elles partent avec la réponse (sans l'action retirée) et la file est
  // vidée. Aucune violation axe en français et en arabe, thème clair et sombre. Suit `ac_p1_t12_macro_actions_e2e`.
  const number = replyableConversation("Actions sous le champ");
  const queued = (tab: Page) => tab.locator("#reply-actions");
  // Entrée seulement une fois la réponse choisie : la liste des réponses arrive après l'ouverture de la palette.
  const insert = async (tab: Page) => {
    await tab.locator("#reply-body").press("Control+k");
    await tab.keyboard.type("heure pri");
    const option = tab.locator("#palette").getByRole("option", { name: "Changer l'heure de la prière" });
    await expect(option).toHaveAttribute("aria-selected", "true");
    await tab.keyboard.press("Enter");
    await expect(tab.locator("#palette")).toBeHidden();
  };
  for (const language of ["fr", "ar"]) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
      await tab.setViewportSize(laptop);
      await tab.goto(`/c/WS-${number}`);
      await expect(queued(tab)).toBeHidden();
      await insert(tab);
      await expect(queued(tab).getByRole("listitem")).toHaveCount(3);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      if (colorScheme === "light") await tab.screenshot({ path: info.outputPath(`macro-actions-${language}.png`) });
      await context.close();
    }
  }
  // Une autre demande : sur une machine lente, le brouillon des écrans ci-dessus est enregistré et reviendrait ici.
  const fresh = replyableConversation("Actions sous le champ, suite");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.setViewportSize(laptop);
  const problems: string[] = [];
  tab.on("pageerror", (err) => problems.push(err.message));
  tab.on("console", (msg) => {
    if (msg.type() === "error") problems.push(msg.text());
  });
  await tab.goto(`/c/WS-${fresh}`);
  const field = tab.locator("#reply-body");
  // P2-T6c : le script note chaque insertion (identifiant et langue) ; sans lui, les chiffres resteraient vides.
  // Attendre la note de l'une avant la suivante : la palette ignore une insertion demandée pendant qu'une autre se lit.
  const noted = `SELECT count(*) FROM conversation_events e JOIN conversations c ON c.id = e.conversation_id WHERE c.number = ${fresh} AND e.type = 'ResponseInserted'`;
  for (let i = 0; i < 2; i++) {
    await insert(tab);
    await expect(field).toBeFocused();
    await expect.poll(() => sql(noted)).toBe(String(i + 1));
  }
  const chips = queued(tab).getByRole("listitem");
  await expect(queued(tab).getByText("Après l'envoi")).toBeVisible();
  await expect(chips).toHaveText(["Étiquette Horaires×", "Assigner à moi×", "Résoudre×"]);
  await expect(tab.locator("#reply-insert-note")).toContainText("Actions après l'envoi : 3");
  // P1-T21d1 : Écarter, après deux insertions, rend le champ et la file d'avant la première (vides) ; Ctrl Z aussi.
  await tab.locator("#prop-discard").click();
  await expect(field).toHaveValue("");
  await expect(queued(tab)).toBeHidden();
  await insert(tab);
  await expect(chips).toHaveCount(3);
  await field.press("Control+z");
  await expect(field).toHaveValue("");
  await expect(queued(tab)).toBeHidden();
  await insert(tab);
  await expect(chips).toHaveCount(3);
  await expect(tab.locator("#reply-insert-note")).toContainText("Actions après l'envoi : 3");
  const remove = queued(tab).getByRole("button", { name: "Retirer Résoudre" });
  await remove.focus();
  await remove.press("Enter");
  await expect(chips).toHaveCount(2);
  await expect(field).toBeFocused();
  const posted = tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await posted).status()).toBe(200);
  await expect(tab.getByText("en file d'envoi", { exact: true })).toBeVisible();
  await expect(queued(tab)).toBeHidden();
  const row = sql(`SELECT cardinality(r.tags) || ' ' || r.assign || ' ' || coalesce(r.status, '-') FROM reply_actions r
                   JOIN messages m ON m.id = r.message_id JOIN conversations c ON c.id = m.conversation_id
                   WHERE c.number = ${fresh}`);
  expect(row).toBe("1 me -");
  expect(problems).toEqual([]);
  await context.close();
});

test("ac_p1_t12_macro_actions_stay_with_the_draft_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E9) : les actions d'une macro suivent le texte. Elles reviennent après F5 et après « Annuler
  // l'envoi », partent avec la réponse renvoyée, et ne reviennent plus ensuite. Suit `ac_p1_t12_macro_actions_e2e`.
  const number = replyableConversation("Actions gardées");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.locator("#reply-body");
  const chips = tab.locator("#reply-actions").getByRole("listitem");
  await field.press("Control+k");
  await tab.keyboard.type("heure pri");
  await expect(tab.locator("#palette").getByRole("option", { name: "Changer l'heure de la prière" })).toHaveAttribute("aria-selected", "true");
  await tab.keyboard.press("Enter");
  await expect(chips).toHaveCount(3);
  await tab.locator("#reply-actions").getByRole("button", { name: "Retirer Résoudre" }).click();
  const kept = ["Étiquette Horaires×", "Assigner à moi×"];
  await expect(chips).toHaveText(kept);
  await tab.reload();
  await expect(field).not.toHaveValue("");
  await expect(chips).toHaveText(kept);
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  const cancel = tab.locator("form[data-hide-after-ms]").getByRole("button");
  await expect(cancel).toBeVisible();
  await expect(chips).toHaveCount(0);
  await cancel.click();
  await expect(field).not.toHaveValue("");
  await expect(chips).toHaveText(kept);
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(cancel).toBeVisible();
  const queued = () => sql(`SELECT cardinality(r.tags) || ' ' || r.assign || ' ' || coalesce(r.status, '-') FROM reply_actions r
                   JOIN messages m ON m.id = r.message_id JOIN conversations c ON c.id = m.conversation_id
                   WHERE c.number = ${number} AND m.delivery = 'queued'`);
  await expect.poll(queued).toBe("1 me -");
  await tab.reload();
  await expect(field).toHaveValue("");
  await expect(chips).toHaveCount(0);
  await context.close();
});

test("ac_p1_t20_profile_menu_with_keyboard", async ({ browser }, info) => {
  // Menu du profil au clavier, en arabe (RTL) : Entrée l'ouvre, Échap le ferme et rend le focus ; une langue choisie
  // recharge la page dans cette langue.
  const { context, tab } = await signedInTab(browser, info, { language: "ar" });
  await tab.setViewportSize(laptop);
  await tab.goto("/inbox?view=open");
  await expect(tab.locator("html")).toHaveAttribute("dir", "rtl");
  const summary = tab.locator(".profile-menu > summary");
  await summary.focus();
  await tab.keyboard.press("Enter");
  const english = tab.getByRole("button", { name: "English" });
  await expect(english).toBeVisible();
  const box = await tab.locator(".profile-choices").boundingBox();
  expect(box && box.x >= 0 && box.x + box.width <= laptop.width).toBeTruthy();
  await tab.keyboard.press("Escape");
  await expect(english).toBeHidden();
  await expect(summary).toBeFocused();
  await tab.keyboard.press("Enter");
  // P1-T13a : le premier choix met en absence, et la bande le dit ; le même endroit en fait revenir.
  await tab.keyboard.press("Tab");
  await Promise.all([tab.waitForEvent("load"), tab.keyboard.press("Enter")]);
  const away = tab.locator(".rail-absent");
  await expect(away).toBeInViewport({ ratio: 1 });
  await summary.press("Enter");
  await Promise.all([tab.waitForEvent("load"), tab.locator(".profile-presence button").press("Enter")]);
  await expect(away).toHaveCount(0);
  await summary.press("Enter");
  for (let i = 0; i < 4; i++) await tab.keyboard.press("Tab");
  await expect(english).toBeFocused();
  await Promise.all([tab.waitForEvent("load"), tab.keyboard.press("Enter")]);
  await expect(tab.locator("html")).toHaveAttribute("lang", "en");
  expect(new URL(tab.url()).pathname + new URL(tab.url()).search).toBe("/inbox?view=open");
  await context.close();
});

test("ac_p1_t21_captures_travel_with_the_response_e2e", async ({ browser }, info) => {
  // P1-T21f6 (F-MACRO-7) : deux captures ajoutées depuis la page de la réponse type, jointes quand on l'insère ; « Écarter » et Ctrl Z les
  // retirent, pas le fichier de l'agent ; l'envoi attend qu'elles soient jointes. Aucun service de copie ici : la base joue son rôle.
  const since = sql("SELECT now()");
  const title = "Trouver le bouton de réglage";
  const copies = [
    "iVBORw0KGgoAAAANSUhEUgAAAAgAAAAICAIAAABLbSncAAAAEUlEQVR4nGNQd36CFTEMLQkA2XxNwe5yRSEAAAAASUVORK5CYII=",
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  ];
  const file = (name: string, content = copies[0]) => ({ name, mimeType: "image/png", buffer: Buffer.from(content, "base64") });
  const waiting = "SELECT count(*) FROM article_images WHERE state = 'pending'";
  const settle = async (how: string) => {
    await expect.poll(() => sql(waiting)).toBe("1");
    sql(`UPDATE article_images SET source = NULL, settled_at = now(), ${how} WHERE state = 'pending'`);
  };
  const ready = (png: string) => settle(`state = 'ready', png = decode('${png}', 'base64'), width = 8, height = 8`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const problems: string[] = [];
  tab.on("pageerror", (err) => problems.push(err.message));
  // Un refus (415, 422, 404) s'écrit de lui-même dans la console.
  tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type()) && !/ 4(04|09|15|22) /.test(msg.text())) problems.push(msg.text()); });
  await tab.goto("/responses/new");
  await tab.getByLabel("Titre").fill(title);
  await tab.getByLabel("Texte de l'original").fill("Touchez le bouton en bas de l'écran.");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).press("Enter");
  await expect(tab.getByRole("heading", { level: 1, name: title })).toBeVisible();
  const library = tab.url();
  const captures = tab.locator(".captures");
  const input = captures.locator("input[type=file]");
  const told = captures.locator("[role=status]");
  await input.setInputFiles(file("texte.png", "bm9u"));
  await expect(told).toContainText("n'est pas une image");
  await input.setInputFiles(file("abîmée.png"));
  await expect(told).toContainText("préparation");
  await settle("state = 'refused', refusal = 'unreadable'");
  await expect(told).toContainText("n'a pas pu être lue");
  for (const [i, name] of ["étape 1.png", "étape 2.png"].entries()) {
    await input.setInputFiles(file(name, copies[i]));
    // Enregistrer autre chose pendant la préparation perdrait la capture : on fait attendre.
    await tab.locator("#main form[action$='/manage']:not(#capture-envoi)").first().evaluate((form: HTMLFormElement) => form.dispatchEvent(new SubmitEvent("submit", { bubbles: true, cancelable: true })));
    await expect(told).toContainText("Patientez");
    await ready(copies[i]);
    await expect(captures.locator("img")).toHaveCount(i + 1);
  }
  await expect(captures.locator("li bdi")).toHaveText(["étape 1.png", "étape 2.png"]);
  await expect.poll(() => captures.locator("img").evaluateAll((all) => all.map((img) => (img as HTMLImageElement).naturalWidth))).toEqual([8, 1]);

  const number = replyableConversation("Où est le bouton");
  await tab.goto(`/c/WS-${number}`);
  const field = tab.locator("#reply-body");
  const files = tab.locator("#reply-files li bdi");
  const insert = async () => {
    await field.press("Control+k");
    await tab.keyboard.type("bouton de régl");
    await expect(tab.locator("#palette").getByRole("option", { name: title })).toHaveAttribute("aria-selected", "true");
    await tab.keyboard.press("Enter");
    await expect(tab.locator("#palette")).toBeHidden();
  };
  await tab.locator("#reply-attach-input").setInputFiles({ name: "à moi.png", mimeType: "image/png", buffer: Buffer.concat([Buffer.from(copies[0], "base64"), Buffer.from("x")]) });
  await expect(files).toHaveText(["à moi.png"]);
  await insert();
  await expect(files).toHaveText(["à moi.png", "étape 1.png", "étape 2.png"]);
  await expect(field).toHaveValue("Touchez le bouton en bas de l'écran.");
  await tab.screenshot({ path: info.outputPath("captures-demande-fr.png") });
  await tab.locator("#prop-discard").click();
  await expect(files).toHaveText(["à moi.png"]);
  await insert();
  await expect(files).toHaveCount(3);
  await field.press("Control+z");
  await expect(field).toHaveValue("");
  await expect(files).toHaveText(["à moi.png"]);
  // Insérée, retouchée, puis annulée jusqu'au bout : les captures suivent le texte. Ctrl Z après « Écarter » rend les deux.
  const undo = async (wanted: string) => {
    for (let i = 0; i < 9 && (await field.inputValue()) !== wanted; i += 1) await field.press("Control+z");
    await expect(field).toHaveValue(wanted);
  };
  const text = "Touchez le bouton en bas de l'écran.";
  await insert();
  await expect(files).toHaveCount(3);
  await tab.keyboard.type(" Merci");
  await undo("");
  await expect(files).toHaveText(["à moi.png"]);
  await insert();
  await expect(field).toHaveValue(text);
  await insert();
  await expect(tab.locator("#reply-attach-status")).toContainText("joint");
  await expect(files, "insérée deux fois, jointes une fois").toHaveCount(3);
  await tab.locator("#prop-discard").click();
  await expect(files).toHaveText(["à moi.png"]);
  await undo(text + text);
  await expect(files).toHaveCount(3);
  await undo("");
  await expect(files).toHaveText(["à moi.png"]);
  // Plus de place pour la seconde, et « Écarter » pressé pendant qu'elle arrive : la première repart quand même.
  sql(`INSERT INTO reply_files (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
       SELECT f.conversation_id, f.agent_id, sha256(('plein' || i)::bytea), 'plein ' || i || '.png', 'image/png', 1, now()
       FROM reply_files f JOIN conversations c ON c.id = f.conversation_id, generate_series(1, 3) i WHERE c.number = ${number} AND f.message_id IS NULL`);
  let asked = 0;
  await tab.route("**/images/*", async (route) => {
    asked += 1;
    if (asked === 2) await tab.locator("#prop-discard").click();
    await route.continue();
  });
  await insert();
  await expect(tab.locator("#reply-attach-status")).toContainText("étape 2.png");
  await expect(files).toHaveText(["à moi.png", "plein 1.png", "plein 2.png", "plein 3.png"]);
  await tab.unroute("**/images/*");
  sql("DELETE FROM reply_files WHERE filename LIKE 'plein %'");
  // « Envoyer » pendant qu'une capture est en route : la réponse part seule, avec elles.
  await tab.route("**/images/*", async (route) => {
    await new Promise((done) => setTimeout(done, 600));
    await route.continue();
  });
  await insert();
  await expect(field).toHaveValue("Touchez le bouton en bas de l'écran.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("#reply-status")).toContainText("dès que les fichiers seront joints");
  const sent = `SELECT string_agg(f.filename, ', ' ORDER BY f.filename COLLATE "C") FROM reply_files f JOIN messages m ON m.id = f.message_id
                JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number}`;
  await expect.poll(() => sql(sent)).toBe("à moi.png, étape 1.png, étape 2.png");
  await tab.unroute("**/images/*");

  for (const [language, colorScheme, width] of [["fr", "light", 1440], ["ar", "dark", 390], ["ar", "light", 1440], ["fr", "dark", 390]] as const) {
    const other = await signedInTab(browser, info, { language, colorScheme, width });
    await other.tab.goto(library);
    await expect(other.tab.locator(".captures img")).toHaveCount(2);
    const results = await new AxeBuilder({ page: other.tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    expect(await other.tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "rien ne déborde").toBe(true);
    await other.tab.locator(".captures").scrollIntoViewIfNeeded();
    await other.tab.screenshot({ path: info.outputPath(`captures-page-${language}-${colorScheme}-${width}.png`) });
    await other.context.close();
  }
  await tab.goto(library);
  await captures.getByRole("button", { name: "Retirer étape 1.png" }).press("Enter");
  await expect(captures.locator("li bdi")).toHaveText(["étape 2.png"]);
  sql(`UPDATE responses SET archived_at = now() WHERE title = '${title}'`);
  // Les tests suivants (articles, logo) comptent sur une bibliothèque d'images sans celles-ci.
  sql(`DELETE FROM response_images; DELETE FROM article_images WHERE created_at >= '${since}'`);
  expect(problems).toEqual([]);
  await context.close();
});
