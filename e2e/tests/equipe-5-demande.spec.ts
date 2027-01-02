// Une demande et sa liste : notes, recherche, gestes groupés, passer à un collègue.
// L'administrateur est celui qu'a enrôlé enrolment.spec.ts. Les essais se suivent : ils partagent sa page.
import AxeBuilder from "@axe-core/playwright";
import { type Page, expect, test } from "@playwright/test";
import { asAdmin, laptop, liveRead, openRailMenu, page, replyableConversation, signedInTab, sql } from "../equipe";

asAdmin();

test("ac_p1_t13a_note_kept_when_going_away_e2e", async ({ browser }, info) => {
  // Se mettre en absence recharge la page : une note en cours de saisie revient dans son champ.
  const number = replyableConversation("Note gardée");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const note = tab.locator("#note-body");
  await tab.locator("#onglet-note").click();
  await note.fill("à rappeler demain");
  for (const away of [1, 0]) {
    await tab.locator(".profile-menu > summary").press("Enter");
    await Promise.all([tab.waitForEvent("load"), tab.locator(".profile-presence button").press("Enter")]);
    await expect(tab.locator(".rail-absent")).toHaveCount(away);
    await expect(note).toHaveValue("à rappeler demain");
  }
  await context.close();
});

test("ac_p1_t20_delivery_badge_updates_without_reload", async ({ browser }, info) => {
  // Retest du 16 déc. : la pastille restait « en file d'envoi » tant qu'on ne rechargeait pas la page. Elle se relit seule,
  // sans recharger la page ni toucher au texte en cours de saisie.
  const number = replyableConversation("Pastille relue");
  sql(`INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
       SELECT c.id, 'public_reply', (SELECT id FROM agents ORDER BY created_at LIMIT 1), 'Réponse en file', 'queued'
       FROM conversations c WHERE c.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  // Relecture de fond : elle ne prolonge pas la session et ne marque aucune mention lue (audit du 22 déc. 2026).
  const reread = tab.waitForRequest((r) => r.url().endsWith(`/c/WS-${number}`) && r.headers()["hx-request"] === "true");
  const badge = tab.locator(".message-outbound .badge-delivery").last();
  await expect(badge).toHaveText("en file d'envoi");
  await tab.getByLabel("Répondre au contact").fill("brouillon gardé");
  await tab.evaluate(() => ((window as unknown as { kept: boolean }).kept = true));
  sql(`UPDATE messages SET delivery = 'sent' FROM conversations c
       WHERE messages.conversation_id = c.id AND c.number = ${number} AND messages.kind = 'public_reply'`);
  await expect(badge).toHaveText("envoyée", { timeout: 15000 });
  expect((await reread).headers()["x-waqf-background"]).toBe("1");
  await expect(tab.locator("#delivery-news[role=status]")).toHaveText("envoyée");
  expect(await tab.evaluate(() => (window as unknown as { kept?: boolean }).kept)).toBe(true);
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("brouillon gardé");
  await expect(tab.locator("[id^=delivery-][hx-get]")).toHaveCount(0);
  await context.close();
});

test("ac_p1_t20_delivery_badge_kept_when_answer_lacks_it", async ({ browser }, info) => {
  // Réponse relue sans la pastille (session expirée, erreur, message déplacé) : la pastille garde son dernier état au
  // lieu de disparaître, le titre de l'onglet ne change pas, et la relecture s'arrête.
  const number = replyableConversation("Pastille absente");
  const other = replyableConversation("Autre demande");
  sql(`INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, delivery)
       SELECT c.id, 'public_reply', (SELECT id FROM agents ORDER BY created_at LIMIT 1), 'Réponse en file', 'queued'
       FROM conversations c WHERE c.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const badge = tab.locator(".message-outbound .badge-delivery").last();
  await expect(badge).toHaveText("en file d'envoi");
  const title = await tab.title();
  const asked: string[] = [];
  tab.on("requestfinished", (r) => asked.push(new URL(r.url()).pathname));
  sql(`UPDATE messages SET conversation_id = (SELECT id FROM conversations WHERE number = ${other})
       WHERE kind = 'public_reply' AND conversation_id = (SELECT id FROM conversations WHERE number = ${number})`);
  sql(`UPDATE conversations SET subject = 'Objet changé' WHERE number = ${number}`);
  await expect.poll(() => asked.includes(`/c/WS-${number}`), { timeout: 12000 }).toBe(true);
  await tab.waitForTimeout(500);
  await expect(badge).toHaveText("en file d'envoi");
  expect(await tab.title()).toBe(title);
  await tab.waitForTimeout(6000);
  expect(asked.filter((p) => p === `/c/WS-${number}`)).toHaveLength(1);
  await context.close();
});

test("ac_p1_t20_profile_stays_visible_on_a_laptop", async ({ browser }, info) => {
  // Retest du 16 déc. : sur un portable (529 px utiles), le nom de l'agent en bas de la colonne des vues était coupé
  // depuis l'ajout de « Réponses ». Le pied de la colonne (agent, aide) reste visible ; seules les vues défilent.
  // Dans les trois langues : les libellés sur deux lignes ne sont pas les mêmes.
  for (const language of ["ar", "en", "fr"]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    await tab.setViewportSize(laptop);
    await tab.goto("/inbox");
    await expect(tab.locator(".profile-menu > summary"), language).toBeInViewport({ ratio: 1 });
    await context.close();
  }
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.setViewportSize(laptop);
  await tab.goto("/inbox");
  const summary = tab.locator(".profile-menu > summary");
  const box = await summary.boundingBox();
  const column = await tab.locator("#volet").boundingBox();
  expect(box && column && box.y >= column.y && box.y + box.height <= column.y + column.height + 0.5).toBeTruthy();
  await expect(summary).toBeInViewport({ ratio: 1 });
  await summary.click();
  await expect(tab.getByRole("button", { name: "Se déconnecter" })).toBeInViewport({ ratio: 1 });
  await summary.click();
  // La dernière demande reste accessible en faisant défiler la file seule (P1-T21b).
  const last = tab.locator(".file .conversation a").last();
  await last.scrollIntoViewIfNeeded();
  await expect(last).toBeInViewport({ ratio: 1 });
  await expect(summary).toBeInViewport({ ratio: 1 });
  await context.close();
});

test("ac_p1_t21_search_keyboard_and_preview", async ({ browser }, info) => {
  // P1-T21e1 (CIBLE écran 09) : « / » depuis la file ouvre la page « Demandes » ; le champ cherche, ↓ passe aux lignes,
  // l'aperçu suit la ligne choisie, Entrée ouvre la demande, Échap revient à ma file. Axe vert, FR et AR, clair et sombre.
  const word = `lampe${Date.now()}`;
  const first = replyableConversation(`Première ${word}`);
  const second = replyableConversation(`Seconde ${word}`);
  sql(`UPDATE messages SET body_text = 'La ${word} du minbar clignote' FROM conversations c
       WHERE c.id = messages.conversation_id AND c.number = ${second}`);
  sql(`UPDATE conversations SET updated_at = now() - interval '1 minute' WHERE number = ${first}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto("/inbox?view=mine");
  await tab.keyboard.press("/");
  await expect(tab).toHaveURL(/\/search$/);
  const field = tab.getByRole("searchbox", { name: "Chercher dans les demandes" });
  await field.fill(word);
  await field.press("Enter");
  await expect(tab).toHaveURL(new RegExp(`q=${word}`));
  await expect(tab.locator("#search-summary")).toContainText("Trouvées : 2");
  // Sans regroupement d'étiquette, les deux sont « sans étiquette » ; la plus récente d'abord, et dans l'aperçu.
  const rows = tab.locator("a.res");
  await expect(rows).toHaveCount(2);
  await expect(tab.locator("#apercu-open")).toHaveAttribute("href", `/c/WS-${second}`);
  await expect(tab.locator("#apercu-body")).toContainText(`La ${word} du minbar clignote`);
  // ↓ depuis le champ, puis ↓ : l'aperçu suit ; ↑ revient.
  await tab.locator("#search-q").focus();
  await tab.keyboard.press("ArrowDown");
  await expect(rows.nth(0)).toBeFocused();
  await tab.keyboard.press("ArrowDown");
  await expect(rows.nth(1)).toBeFocused();
  await expect(tab.locator("#apercu-open")).toHaveAttribute("href", `/c/WS-${first}`);
  await expect(tab.locator("#apercu-body")).toContainText("l'écran ne montre plus");
  await expect(rows.nth(1)).toHaveClass(/ici/);
  await tab.keyboard.press("ArrowUp");
  await expect(tab.locator("#apercu-open")).toHaveAttribute("href", `/c/WS-${second}`);
  // Regrouper par assignation garde les mots.
  await tab.getByRole("link", { name: "assignation" }).click();
  await expect(tab).toHaveURL(new RegExp(`q=${word}.*by=person`));
  await expect(field).toHaveValue(word);
  // Entrée ouvre la ligne choisie ; Échap sur la page revient à ma file.
  await rows.nth(0).focus();
  await tab.keyboard.press("Enter");
  await expect(tab).toHaveURL(new RegExp(`/c/WS-${second}$`));
  await tab.goBack();
  await tab.locator("h1").click();
  await tab.keyboard.press("Escape");
  await expect(tab).toHaveURL(/\/inbox\?view=mine$/);
  // Touches seules coupées (WCAG 2.1.4) : j et / ne font rien, les flèches marchent encore.
  await tab.goto(`/search?q=${word}`);
  // « / » mène au champ, sans recharger la page ni perdre les mots.
  await tab.keyboard.press("/");
  await expect(field).toBeFocused();
  await expect(field).toHaveValue(word);
  await tab.evaluate(() => window.localStorage.setItem("waqf.shortcuts", "off"));
  await tab.locator("h1").click();
  await tab.keyboard.press("j");
  await tab.keyboard.press("/");
  await expect(tab.locator("a.res:focus, #search-q:focus")).toHaveCount(0);
  await tab.keyboard.press("ArrowDown");
  await expect(tab.locator("a.res").first()).toBeFocused();
  // Échap dans le champ rempli le vide, sans quitter la page.
  await field.focus();
  await tab.keyboard.press("Escape");
  await expect(field).toHaveValue("");
  await expect(tab).toHaveURL(/\/search/);
  await tab.evaluate(() => window.localStorage.removeItem("waqf.shortcuts"));
  await context.close();
  for (const [language, colorScheme] of [["fr", "light"], ["ar", "dark"]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
    await tab.goto(`/search?q=${word}`);
    await expect(tab.locator("a.res")).toHaveCount(2);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await context.close();
  }
});

test("ac_p2_t5_search_normalized_and_filter_error", async ({ browser }, info) => {
  // P2-T5a (AC-SEARCH-1-1, AC-SEARCH-1-2) : dans un navigateur, en arabe, une recherche avec harakat trouve un texte
  // sans harakat (« مَسْجِد » trouve « المسجد ») ; un filtre mal formé est dit, le texte reste, rien n'est cherché. Axe vert.
  const word = `qindil${Date.now()}`;
  const number = replyableConversation(`المسجد ${word}`);
  const { context, tab } = await signedInTab(browser, info, { language: "ar", colorScheme: "dark" });
  await tab.goto("/search");
  const field = tab.locator("#search-q");
  await field.fill(`مَسْجِد ${word}`);
  await field.press("Enter");
  await expect(tab.locator("a.res")).toHaveCount(1);
  await expect(tab.locator("a.res").first()).toHaveAttribute("href", `/c/WS-${number}`);
  await expect(tab.getByRole("alert")).toHaveCount(0);
  await field.fill(`${word} lang:arabe`);
  await field.press("Enter");
  await expect(tab.getByRole("alert")).toContainText("المرشح \u2066lang:\u2069 غير صحيح");
  await expect(field).toHaveValue(`${word} lang:arabe`);
  await expect(field).toHaveAttribute("aria-invalid", "true");
  await expect(tab.locator("a.res")).toHaveCount(0);
  const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations.map((v) => `${v.id} (${v.nodes.length})`)).toEqual([]);
  await context.close();
});

test("ac_p1_t21_bulk_keyboard_and_mouse", async ({ browser }, info) => {
  // P1-T21e2 (CIBLE écran 09) : cocher une ligne à la souris et une autre avec « x » fait paraître les gestes et leur
  // nombre ; une demande de deux groupes est cochée dans les deux ; « Étiqueter » revient sur la même recherche avec le
  // compte rendu, et les demandes sont dans le groupe de l'étiquette. Axe vert, FR clair et AR sombre, gestes visibles.
  const word = `veilleuse${Date.now()}`;
  const tags = sql(`INSERT INTO tags (slug, label, color) VALUES
      ('lot-a-${word}', '{"fr":"lot A ${word}","ar":"دفعة أ","en":"batch A"}', '#2e7d32'),
      ('lot-b-${word}', '{"fr":"lot B ${word}","ar":"دفعة ب","en":"batch B"}', '#2e7d32') RETURNING id`)
    .trim()
    .split("\n");
  const first = replyableConversation(`Première ${word}`);
  const second = replyableConversation(`Seconde ${word}`);
  const third = replyableConversation(`Troisième ${word}`);
  sql(`UPDATE conversations SET updated_at = now() - (number - ${first}) * interval '-1 minute'
       WHERE number IN (${first}, ${second}, ${third})`);
  // La troisième est dans les deux groupes.
  sql(`INSERT INTO conversation_tags (conversation_id, tag_id)
       SELECT c.id, t::uuid FROM conversations c, unnest(ARRAY['${tags[0]}', '${tags[1]}']) AS t WHERE c.number = ${third}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/search?q=${word}&period=all`);
  const bar = tab.locator("section.lot");
  await expect(bar).toBeHidden();
  const boxes = tab.locator(`input.pick[value^="WS-${third}:"]`);
  await expect(boxes).toHaveCount(2);
  // Souris : cocher la troisième dans son premier groupe la coche aussi dans l'autre.
  await boxes.first().check();
  await expect(boxes.nth(1)).toBeChecked();
  await expect(bar).toBeVisible();
  await expect(tab.locator("#lot-compte")).toHaveText("1");
  // Clavier : « x » sur la ligne choisie, puis encore « x » pour décocher, puis « x » de nouveau.
  const row = tab.locator(`a.res[href="/c/WS-${first}"]`);
  await row.focus();
  await tab.keyboard.press("x");
  await expect(tab.locator(`input[name="pick"][value^="WS-${first}:"]`)).toBeChecked();
  await expect(tab.locator("#lot-compte")).toHaveText("2");
  await tab.keyboard.press("x");
  await expect(tab.locator("#lot-compte")).toHaveText("1");
  await tab.keyboard.press("x");
  await expect(tab.locator("#lot-compte")).toHaveText("2");
  // Les flèches marchent encore depuis une case.
  await tab.locator(`input[name="pick"][value^="WS-${first}:"]`).focus();
  await tab.keyboard.press("ArrowDown");
  await expect(tab.locator("a.res:focus")).toHaveCount(1);
  await tab.getByLabel("Étiquette à poser").selectOption({ label: `lot A ${word}` });
  await tab.getByRole("button", { name: "Étiqueter" }).click();
  await expect(tab.locator("#bulk-result")).toHaveText("Demandes étiquetées : 1 · restées telles quelles : 1");
  await expect(tab).toHaveURL(new RegExp(`q=${word}&by=tag&period=all&did=tag&changed=1&same=1`));
  const group = tab.locator("section.groupe", { hasText: `lot A ${word}` });
  await expect(group.locator(`a.res[href="/c/WS-${first}"]`)).toHaveCount(1);
  await expect(group.locator(`a.res[href="/c/WS-${second}"]`)).toHaveCount(0);
  // Aucune case cochée après le retour : les gestes disparaissent.
  await expect(bar).toBeHidden();
  await context.close();
  for (const [language, colorScheme] of [["fr", "light"], ["ar", "dark"]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
    await tab.goto(`/search?q=${word}&period=all&did=assign&changed=2&same=0`);
    await tab.locator('input[name="pick"]').first().check();
    await expect(tab.locator("section.lot")).toBeVisible();
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t10_note_keyboard_e2e", async ({ browser }, info) => {
  // P1-T10 (F-COLLAB-2) : au clavier, N place le curseur dans le champ de note ; Tab puis Entrée l'ajoute. La note paraît
  // dans le fil, marquée « Note interne » ; la réponse en cours de saisie est gardée ; rien ne part. Français et arabe.
  const number = replyableConversation("Note au clavier");
  for (const [language, word] of [["fr", "Note interne"], ["ar", "ملاحظة داخلية"]]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.setViewportSize(laptop);
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").fill(`Réponse en cours ${language}`);
    await tab.locator("h1").click();
    await tab.keyboard.press("n");
    await expect(tab.locator("#note-body")).toBeFocused();
    await tab.keyboard.type(`Vu avec **Karim** (${language})`);
    // Les trois boutons de mise en forme, puis « Ajouter la note » (P1-T31).
    for (let i = 0; i < 4; i++) await tab.keyboard.press("Tab");
    await expect(tab.locator(".note-form .note-bas > button")).toBeFocused();
    await tab.keyboard.press("Enter");
    const note = tab.locator("article.note").filter({ hasText: `(${language})` });
    await expect(note).toContainText(word);
    await expect(note.locator("strong")).toHaveText("Karim");
    await expect(tab.locator("#reply-body")).toHaveValue(`Réponse en cours ${language}`);
    expect(errors).toEqual([]);
    await context.close();
  }
  const queued = sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id
                      JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number}`);
  expect(queued).toBe("0");
});

// P1-T22b : un seul champ, deux onglets. Les flèches passent de l'un à l'autre (miroir en arabe), chaque texte est gardé,
// et le retour sur la demande après une note ajoutée laisse la réponse en cours intacte.
test("ac_p1_t22_tabs_keep_both_texts", async ({ browser }, info) => {
  const number = replyableConversation("Deux onglets");
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    await tab.goto(`/c/WS-${number}`);
    const reply = tab.locator("#onglet-reponse");
    const note = tab.locator("#onglet-note");
    const next = language === "ar" ? "ArrowLeft" : "ArrowRight";
    const back = language === "ar" ? "ArrowRight" : "ArrowLeft";
    await expect(tab.locator("#note-body")).toBeHidden();
    await tab.locator("#reply-body").fill(`Réponse ${language}`);
    await reply.focus();
    await tab.keyboard.press(next);
    await expect(note).toBeFocused();
    await expect(note).toHaveAttribute("aria-selected", "true");
    await expect(reply).toHaveAttribute("aria-selected", "false");
    await expect(tab.locator("#reply-body")).toBeHidden();
    await tab.locator("#note-body").fill(`Note ${language}`);
    await note.focus();
    await tab.keyboard.press(back);
    await expect(reply).toBeFocused();
    await expect(tab.locator("#reply-body")).toHaveValue(`Réponse ${language}`);
    await tab.locator("h1").click();
    await tab.keyboard.press("n");
    await expect(tab.locator("#note-body")).toBeFocused();
    await expect(tab.locator("#note-body")).toHaveValue(`Note ${language}`);
    await tab.locator(".note-form .note-bas > button").click();
    await expect(tab.locator("article.note", { hasText: `Note ${language}` })).toBeVisible();
    // La page relue après la note, puis après un message reçu en direct, garde l'onglet choisi.
    await expect(note).toHaveAttribute("aria-selected", "true");
    await expect(tab.locator("#note-body")).toBeVisible();
    sql(`WITH v AS (UPDATE conversations SET version = version + 1, updated_at = now() WHERE number = ${number} RETURNING id, contact_id)
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'En direct ${language}' FROM v`);
    await expect(tab.locator("article.message-inbound", { hasText: `En direct ${language}` })).toBeVisible({ timeout: 20000 });
    await expect(note).toHaveAttribute("aria-selected", "true");
    await expect(tab.locator("#reply-body")).toBeHidden();
    await reply.click();
    await expect(tab.locator("#reply-body")).toHaveValue(`Réponse ${language}`);
    await context.close();
  }
});

/** Rectangle entier dans la fenêtre (un débordement au début de ligne n'agrandit pas `scrollWidth`). */
async function fits(tab: Page, selector: string) {
  return tab.locator(selector).evaluate((e) => {
    const r = e.getBoundingClientRect();
    return r.width > 0 && r.height > 0 && r.left >= 0 && r.right <= innerWidth && r.top >= 0 && r.bottom <= innerHeight;
  });
}

test("ac_p1_t22_send_stays_in_reach", async ({ browser }, info) => {
  // Relecture du 23 déc. : proposition, fichiers et confirmation ensemble poussaient « Envoyer » sous une fenêtre basse, sans
  // défilement possible. Les blocs sont montrés par le test ; leur contenu a le sien.
  const number = replyableConversation("Champ très plein");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  for (const size of [laptop, { width: 960, height: 480 }, { width: 1366, height: 650 }]) {
    await tab.setViewportSize(size);
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").fill(Array.from({ length: 60 }, (_, i) => `ligne ${i + 1}`).join("\n"));
    await tab.evaluate(() => {
      document.getElementById("prop-gestes")?.removeAttribute("hidden");
      const say = (id: string, lines: number) => {
        const text = Array.from({ length: lines }, () => Object.assign(document.createElement("p"), { textContent: "Une ligne." }));
        document.getElementById(id)?.replaceChildren(...text);
      };
      say("reply-status", 5);
      say("reply-attach-status", 3);
    });
    const label = `${size.width}×${size.height}`;
    expect(await fits(tab, ".reply .gestes .btn"), `« Envoyer » visible, ${label}`).toBe(true);
    expect((await tab.locator("#fil").boundingBox())?.height ?? 0, `le fil reste lisible, ${label}`).toBeGreaterThanOrEqual(90);
    // Ce qui ne tient pas s'atteint à la molette.
    await tab.locator("#reply-recipient").scrollIntoViewIfNeeded();
    await expect(tab.locator("#onglet-reponse")).toBeInViewport();
  }
  await context.close();
});

test("ac_p1_t22_menus_stay_on_a_phone_screen", async ({ browser }, info) => {
  // Au téléphone, le menu « Passer à » d'une demande assignée sortait de l'écran : noms illisibles.
  const free = replyableConversation("Menus au téléphone, libre");
  const taken = replyableConversation("Menus au téléphone, prise");
  sql(`INSERT INTO agents (email, display_name, role) VALUES ('khadija.t22@example.org', 'Khadija Benabdallah', 'agent')
       ON CONFLICT DO NOTHING`);
  sql(`UPDATE conversations SET assignee_id = (SELECT id FROM agents WHERE email = 'khadija.t22@example.org') WHERE number = ${taken}`);
  for (const language of ["fr", "ar"]) {
    for (const width of [390, 320]) {
      const { context, tab } = await signedInTab(browser, info, { language, width });
      for (const number of [free, taken]) {
        await tab.goto(`/c/WS-${number}`);
        // « Passer à » et « Mettre en pause » s'ouvrent depuis « … » (P1-T29).
        for (const menu of ["menu-autres", "menu-passer", "menu-pause"]) {
          await tab.locator("#menu-autres > summary").click();
          if (menu !== "menu-autres") await tab.locator(`[data-menu-ouvre="${menu}"]`).click();
          await expect(tab.locator(".conv-actions .menu[open]"), "un seul menu ouvert").toHaveCount(1);
          expect(await fits(tab, `#${menu}[open] .menu-choix`), `${language} ${width} ${menu}`).toBe(true);
          await tab.keyboard.press("Escape");
        }
      }
      await context.close();
    }
  }
});

test("ac_p1_t22_other_pages_share_the_navigation_e2e", async ({ browser }, info) => {
  test.setTimeout(60_000); // une douzaine de pages, dans quatre rendus chacune
  // P1-T22e : les pages hors des demandes gardent la navigation, au même endroit que sur les demandes ; rien ne déborde, un
  // seul bouton plein, axe sans violation, menus, palette, aide et Échap au clavier. Français et arabe, clair et sombre.
  const member = sql(`INSERT INTO agents (email, display_name, role) VALUES ('idriss.t22@example.org', 'Idriss Benabdallah', 'agent')
       ON CONFLICT (email) DO UPDATE SET role = 'agent' RETURNING id`).split("\n")[0];
  const person = `WS-${sql(`WITH c AS (INSERT INTO contacts (unverified_email) VALUES ('amina-t22@example.net') RETURNING id)
    INSERT INTO conversations (contact_id, channel, subject, status, status_since)
    SELECT id, 'email', 'Demande de T22', 'closed', now() FROM c RETURNING number`)}`;
  const pages = [`/c/${person}/export`, "/search?period=all", "/admin/team", `/admin/team/${member}`, "/admin/team/invite", "/admin/tags", "/admin/catalogue", "/admin/audit", "/admin/gaps", "/admin/emails",
    "/admin/routing", "/admin/routing/rules/new", "/passkeys", "/passkeys/new", "/recovery-codes"];
  for (const [language, colorScheme, width, height] of [
    ["fr", "light", 1440, 900], ["ar", "dark", 1280, 529], ["fr", "dark", 390, 844], ["ar", "light", 390, 844],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    await tab.setViewportSize({ width, height });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const place = () => tab.locator("#view-mine").boundingBox();
    await tab.goto("/inbox?view=mine");
    const before = await place();
    for (const path of pages) {
      const where = `${language} ${width} ${path}`;
      await tab.goto(path);
      expect(await place(), `${where} : la navigation ne bouge pas`).toEqual(before);
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${where} : rien ne déborde`).toBe(true);
      const solid = await tab.locator("#main").evaluate((main) => {
        const probe = document.createElement("button");
        main.append(probe);
        const filled = getComputedStyle(probe).backgroundColor;
        probe.remove();
        return [...main.querySelectorAll("button, a")].filter((el) => el.checkVisibility() && getComputedStyle(el).backgroundColor === filled).length;
      });
      expect(solid, `${where} : boutons pleins`).toBeLessThanOrEqual(1);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${where} : ${v.id}`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`page-${language}-${width}-${pages.indexOf(path)}.png`) });
    }
    // Menu du profil : il mène au compte, et Échap le ferme sans quitter la page.
    await tab.goto("/search?period=all");
    const profile = tab.locator(".profile-menu > summary");
    await openRailMenu(tab);
    await profile.press("Enter");
    await expect(tab.locator(".profile-choices")).toBeInViewport({ ratio: 1 });
    await tab.keyboard.press("Escape");
    await expect(tab.locator(".profile-choices")).toBeHidden();
    await expect(tab).toHaveURL(/\/search/);
    await profile.press("Enter");
    await tab.locator(".profile-lien a").press("Enter");
    await tab.waitForURL("**/passkeys");
    // « / » mène à la recherche, comme depuis la liste.
    await tab.keyboard.press("/");
    await tab.waitForURL("**/search");
    await tab.goto("/passkeys");
    // Aide des raccourcis, puis palette : une vue d'ici, sans passer par la liste.
    await tab.keyboard.press("?");
    await expect(tab.locator("#shortcuts-help")).toBeVisible();
    await tab.keyboard.press("Escape");
    await expect(tab.locator("#shortcuts-help")).toBeHidden();
    await tab.keyboard.press("Control+k");
    await tab.locator("#palette-view-search").click();
    await tab.waitForURL("**/search");
    // Échap garde son sens dans la recherche : retour à ma file.
    await tab.locator("h1").click();
    await tab.keyboard.press("Escape");
    await tab.waitForURL(/\/inbox\?view=mine/);
    expect(errors, language).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t22_pass_to_from_palette_and_mouse", async ({ browser }, info) => {
  // « Assigner » choisi à la souris dans la palette : le menu s'ouvre et reste ouvert ; un collègue cliqué reçoit la demande.
  sql(`INSERT INTO agents (email, display_name, role) VALUES ('khadija.t22@example.org', 'Khadija Benabdallah', 'agent')
       ON CONFLICT DO NOTHING`);
  const number = replyableConversation("Passer à la souris");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const menu = tab.locator(".menu", { has: tab.locator("#triage-assignee") });
  await tab.keyboard.press("Control+k");
  await tab.locator('#palette [data-target="#triage-assignee"]').click();
  await expect(menu).toHaveAttribute("open", "");
  await expect(tab.locator("#triage-assignee")).toBeFocused();
  // Une autre touche ouvre un autre menu : celui-ci se ferme. La palette ouverte par-dessus se ferme la première.
  await tab.locator(".snooze-menu > summary").click();
  await expect(menu).not.toHaveAttribute("open", "");
  await tab.keyboard.press("Control+k");
  await tab.keyboard.press("Escape");
  await expect(tab.locator("#palette")).toBeHidden();
  await expect(tab.locator(".snooze-menu")).toHaveAttribute("open", "");
  await tab.keyboard.press("Escape");
  await expect(tab.locator(".snooze-menu")).not.toHaveAttribute("open", "");
  // Refusé (la demande a changé) : le menu se ferme, le focus revient à son bouton, la raison est écrite.
  await tab.locator("#triage-assignee").click();
  sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}`);
  const colleague = menu.getByRole("button", { name: "Khadija Benabdallah" });
  await colleague.focus();
  await tab.keyboard.press("Enter");
  await expect(tab.locator("#triage-status")).not.toBeEmpty();
  await expect(tab.locator("#triage-assignee")).toBeFocused();
  await tab.reload();
  await tab.locator("#triage-assignee").click();
  await colleague.click();
  await expect(tab.locator(".statut")).toContainText("Khadija Benabdallah");
  await context.close();
});

test("ac_p1_t22_reply_news_reach_the_note_tab", async ({ browser }, info) => {
  // « Annuler l'envoi » pendant qu'on écrit une note : le texte revient sous les yeux, dans l'onglet « Répondre ».
  // Un message pour la réponse arrivé pendant la note : l'onglet « Répondre » le signale, et il est annoncé.
  const number = replyableConversation("Annuler depuis la note");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-body").fill("Réponse à reprendre");
  await tab.locator(".reply .gestes .btn").click();
  const cancel = tab.locator("form[data-hide-after-ms] button");
  await expect(cancel).toBeVisible();
  await tab.locator("#onglet-note").click();
  await tab.locator("#note-body").fill("Note gardée");
  await cancel.click();
  await expect(tab.locator("#onglet-reponse")).toHaveAttribute("aria-selected", "true");
  await expect(tab.locator("#reply-body")).toBeVisible();
  await expect(tab.locator("#reply-body")).toHaveValue("Réponse à reprendre");
  await expect(tab.locator("#reply-body")).toBeFocused();
  await expect(tab.locator("#note-body")).toHaveValue("Note gardée");
  // Réponse refusée après le passage à la note : la réponse du serveur est retenue jusque-là.
  let release = () => {};
  const held = new Promise<void>((resolve) => (release = resolve));
  await tab.route("**/reply", async (route) => {
    await held;
    await route.continue();
  });
  sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}`);
  await tab.locator(".reply .gestes .btn").click();
  await tab.locator("#onglet-note").click();
  release();
  await expect(tab.locator("#onglet-reponse")).toHaveAttribute("data-attention", "");
  await expect(tab.locator("#delivery-news")).toContainText("La demande a changé");
  await expect(tab.locator("#note-body")).toBeFocused();
  await tab.locator("#onglet-reponse").click();
  await expect(tab.locator("#onglet-reponse")).not.toHaveAttribute("data-attention", "");
  await expect(tab.locator("#reply-status")).toContainText("La demande a changé");
  await context.close();
});

test("ac_p1_t22_small_defects_before_the_demo_e2e", async ({ browser }, info) => {
  // P1-T22j : ce que seul un navigateur montre. Une note enregistrée ne s'affiche pas en rouge, un refus si ; la palette des
  // réponses types le dit dans son champ ; langue inconnue annoncée comme telle.
  const number = replyableConversation("Petits défauts");
  // La réponse de la bibliothèque, sauf si un autre fichier l'a déjà créée : ce fichier se joue aussi seul.
  sql(`WITH r AS (INSERT INTO responses (title, scope, owner_id, source_lang, verified_at, created_at)
                  SELECT 'Changer l''heure de la prière', 'public', id, 'fr', now(), now() FROM agents WHERE email = 'admin@example.org'
                    AND NOT EXISTS (SELECT 1 FROM responses WHERE title = 'Changer l''heure de la prière') RETURNING id, owner_id)
       INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at)
       SELECT id, 'fr', 1, 'Ouvrez les réglages de la mosquée.', owner_id, now() FROM r`);
  const long = "Abdelkader Benmohammed El Hadj Association des amis de la mosquée";
  sql(`UPDATE contacts SET display_name = '${long}' WHERE id = (SELECT contact_id FROM conversations WHERE number = ${number})`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const token = (name: string) =>
    tab.evaluate((name) => {
      const probe = document.body.appendChild(document.createElement("i"));
      probe.style.setProperty("color", `var(${name})`);
      const color = getComputedStyle(probe).color;
      probe.remove();
      return color;
    }, name);
  await tab.locator("#onglet-note").click();
  await tab.locator("#note-body").fill("Mosquée rappelée.");
  await tab.locator(".note-form .note-bas > button").click();
  const status = tab.locator("#note-status");
  await expect(status).toHaveText("Note ajoutée.");
  await expect(status.locator("span")).toHaveCSS("color", await token("--fait"));
  await expect(status).toHaveCSS("color", await token("--alerte"));
  await tab.locator("#onglet-reponse").click();
  await tab.locator("#reply-responses").click();
  const search = tab.locator("#palette-input");
  await expect(search).toHaveAttribute("placeholder", "Chercher une réponse type…");
  await expect(search).toHaveAccessibleName("Chercher une réponse type");
  await tab.keyboard.type("heure pri");
  // Entrée seulement une fois la réponse choisie : la liste des réponses arrive après l'ouverture de la palette.
  await expect(tab.locator("#palette").getByRole("option", { name: "Changer l'heure de la prière" })).toHaveAttribute("aria-selected", "true");
  await tab.keyboard.press("Enter");
  // La page relue en fond (une note, un collègue) n'efface pas cet avertissement.
  const inserted = tab.locator("#reply-insert-note");
  const said = "Réponse proposée : Modifier ou Écarter · Langue de la demande inconnue. Langue du texte inséré : français";
  await expect(inserted).toContainText(said);
  await tab.evaluate(() => {
    document.addEventListener("htmx:after:swap", (event) => {
      const ctx = (event as CustomEvent).detail?.ctx;
      if (ctx?.live && ctx.target?.id === "main") document.body.dataset.relue = "oui";
    });
  });
  sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
  await expect(tab.locator("body")).toHaveAttribute("data-relue", "oui", { timeout: 15000 });
  await expect(inserted).toContainText(said);
  await tab.locator("#reply-body").press("Control+k");
  await expect(search).toHaveAttribute("placeholder", "Rechercher une action…");
  await tab.keyboard.press("Escape");
  await context.close();

  // En arabe, un nom latin trop long perd sa fin, jamais son début : son bloc tient dans la ligne.
  const arabic = await signedInTab(browser, info, { language: "ar", width: 390 });
  for (const [uri, name] of [["/inbox?view=open&sort=recent", ".conv-name bdi"], ["/search?q=Petits+d%C3%A9fauts", ".res b bdi"]] as const) {
    await arabic.tab.goto(uri);
    const shown = arabic.tab.locator(name).filter({ hasText: long }).first();
    await expect(shown, uri).toBeVisible();
    const kept = await shown.evaluate((bdi) => {
      const line = (bdi.parentElement as HTMLElement).getBoundingClientRect();
      const box = bdi.getBoundingClientRect();
      return { cut: bdi.scrollWidth > bdi.clientWidth, inside: box.left >= line.left - 1 && box.right <= line.right + 1 };
    });
    expect(kept, uri).toEqual({ cut: true, inside: true });
    // La page tient dans le téléphone : trop large, elle s'ouvrait en arabe sur un écran vide.
    expect(await arabic.tab.evaluate(() => document.documentElement.scrollWidth - innerWidth), uri).toBeLessThanOrEqual(0);
  }
  await arabic.context.close();

  // Sur un écran large, le nom de l'agent assigné a sa colonne étroite : même règle.
  const colleague = sql(`INSERT INTO agents (email, display_name, role) VALUES ('nom-long@example.org', 'Abdelkader Benmohammed', 'agent') RETURNING id`);
  sql(`UPDATE conversations SET assignee_id = '${colleague}' WHERE number = ${number}`);
  const wide = await signedInTab(browser, info, { language: "ar" });
  await wide.tab.goto("/search?q=Petits+d%C3%A9fauts");
  const assigned = wide.tab.locator(".res .q bdi").first();
  await expect(assigned).toHaveText("Abdelkader Benmohammed");
  expect(
    await assigned.evaluate((bdi) => {
      const [line, box] = [(bdi.parentElement as HTMLElement).getBoundingClientRect(), bdi.getBoundingClientRect()];
      return box.left >= line.left - 1 && box.right <= line.right + 1;
    }),
  ).toBe(true);
  await wide.context.close();
  sql(`UPDATE conversations SET assignee_id = NULL WHERE number = ${number}`);
  sql(`DELETE FROM agents WHERE id = '${colleague}'`);

  // Un lien qui a la forme d'un bouton n'est pas souligné ; les champs d'une langue, dans une annonce, sont l'un sous
  // l'autre ; chaque `pattern` est compris du navigateur, sinon il ne contrôle rien.
  const pages = await signedInTab(browser, info, { language: "fr" });
  await pages.tab.goto("/kb");
  await expect(pages.tab.locator("#main a.btn-2").first()).toHaveCSS("text-decoration-line", "none");
  await pages.tab.goto("/kb/bulletins");
  const fields = pages.tab.locator("form.response-form fieldset").first().locator("input, textarea");
  const boxes = await fields.evaluateAll((all) => all.map((field) => field.getBoundingClientRect()).map(({ left, top, bottom }) => ({ left, top, bottom })));
  expect(boxes.length).toBe(3);
  for (const [at, box] of boxes.entries()) {
    expect(Math.abs(box.left - boxes[0].left)).toBeLessThan(1);
    if (at > 0) expect(box.top).toBeGreaterThan(boxes[at - 1].bottom);
  }
  for (const uri of ["/admin/tags", "/admin/catalogue"]) {
    await pages.tab.goto(uri);
    const patterns = await pages.tab.locator("input[pattern]").evaluateAll((all) => all.map((field) => (field as HTMLInputElement).pattern));
    expect(patterns.length, uri).toBeGreaterThan(0);
    for (const pattern of patterns) expect(() => new RegExp(pattern, "v"), `${uri} : ${pattern}`).not.toThrow();
  }
  await pages.context.close();
});

test("ac_p1_t22_overlaid_panel_tells_and_closes", async ({ browser }, info) => {
  // Panneau par-dessus la page : Échap le ferme et rend le focus ; au téléphone, un refus s'y lit quand même.
  const number = replyableConversation("Panneau par-dessus");
  for (const width of [1100, 390]) {
    const { context, tab } = await signedInTab(browser, info, { language: "fr", width });
    await tab.goto(`/c/WS-${number}`);
    const panel = tab.locator("#fiche");
    await expect(panel).not.toHaveAttribute("open", "");
    await panel.locator("> summary").click();
    await expect(panel).toHaveAttribute("open", "");
    if (width === 390) {
      sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}`);
      await tab.locator("#triage-priority").selectOption("high");
      await tab.locator("form[data-save-when-changed]", { has: tab.locator("#triage-priority") }).getByRole("button").click();
      await expect(tab.locator("#triage-status")).not.toBeEmpty();
      const seen = await tab.locator("#triage-status").evaluate((e) => {
        const r = e.getBoundingClientRect();
        return e.contains(document.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2));
      });
      expect(seen, "le refus est au-dessus du panneau").toBe(true);
    }
    await tab.keyboard.press("Escape");
    await expect(panel).not.toHaveAttribute("open", "");
    await expect(panel.locator("> summary")).toBeFocused();
    await context.close();
  }
});

test("ac_p1_t22_long_recipient_read_in_full", async ({ browser }, info) => {
  // L'adresse dit à qui l'on écrit : longue, elle garde sa ligne et se lit en entier, domaine compris.
  const number = replyableConversation("Adresse longue");
  const long = `${"prenom.nom.compose".repeat(2)}.${number}@association-des-fideles.example.net`;
  // Moyenne : à côté des onglets sur un champ large, sur sa ligne sur un champ étroit (la liste ouverte, P1-T22c).
  const middle = `prenom.nom.compose.${number}@association.example.net`;
  for (const [address, language, width] of [
    [long, "fr", 1280], [long, "ar", 1280], [long, "fr", 390], [middle, "fr", 1280], [middle, "ar", 1280], [middle, "fr", 1000],
  ] as const) {
    sql(`UPDATE contact_emails SET email = '${address}' WHERE contact_id = (SELECT contact_id FROM conversations WHERE number = ${number})`);
    const { context, tab } = await signedInTab(browser, info, { language, width });
    await tab.goto(`/c/WS-${number}`);
    const line = tab.locator("#reply-recipient");
    await expect(line).toContainText(address);
    expect(await line.evaluate((e) => e.scrollWidth <= e.clientWidth), `${language} ${width} ${address}`).toBe(true);
    await context.close();
  }
});

test("ac_p1_t22_banner_after_each_gesture", async ({ browser }, info) => {
  // P1-T22f : après un geste, la page reste sur la demande (marque posée dans `window` gardée) ; le bandeau prend la place du
  // champ, avec le geste inverse et la suivante. « Continuer ici » rend le champ et son texte. Tout au clavier, sans erreur.
  const words = {
    fr: { resolved: "Demande résolue.", paused: "Demande en pause.", anyway: "Résoudre sans répondre" },
    ar: { resolved: "تم إنهاء الطلب.", paused: "تم تأجيل الطلب.", anyway: "إنهاء دون رد" },
  };
  for (const language of ["fr", "ar"] as const) {
    const number = replyableConversation(`Bandeau ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language, width: 390 });
    const errors: string[] = [];
    tab.on("console", (msg) => {
      // 409 : la confirmation demandée, écrite en rouge par le navigateur.
      if (["error", "warning"].includes(msg.type()) && !msg.text().includes("409")) errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    const status = () => sql(`SELECT status FROM conversations WHERE number = ${number}`);
    await tab.goto(`/c/WS-${number}?view=open`);
    await tab.evaluate(() => Object.assign(window, { waqfMarque: "même page" }));
    await tab.locator("#reply-body").fill(`Texte gardé ${language}`);
    await tab.locator("h1").click();
    await tab.keyboard.press("e");
    const anyway = tab.locator("#triage-status button");
    await expect(anyway).toBeFocused();
    await expect(anyway).toHaveText(words[language].anyway);
    await tab.keyboard.press("Enter");
    const banner = tab.locator("#fait");
    await expect(banner).toBeVisible();
    await expect(banner).toContainText(words[language].resolved);
    await expect(tab.locator("#fait-suivante")).toBeFocused();
    await expect(tab.locator("#triage-status")).toBeEmpty();
    await expect(tab.locator(".composer")).toBeHidden();
    await expect(tab.locator("#status-reopen")).toBeHidden();
    expect(status()).toBe("resolved");
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => v.id)).toEqual([]);
    // Une étiquette ou un message lu en direct garde le bandeau ; « Continuer ici » le retire pour de bon.
    const live = tab.waitForResponse((r) => r.url().includes("fait=resolve") && r.request().headers()["x-waqf-background"] === "1");
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await live;
    await expect(banner).toBeVisible();
    await tab.locator("#fait-rester").focus();
    await tab.keyboard.press("Enter");
    await expect(banner).toHaveCount(0);
    await expect(tab.locator("#reply-body")).toHaveValue(`Texte gardé ${language}`);
    await expect(tab.locator("#reply-body")).toBeFocused();
    expect(new URL(tab.url()).search).toBe("?view=open");
    await tab.locator("#status-reopen").press("Enter");
    await expect.poll(status).toBe("open");
    // Mise en pause, puis reprise depuis le bandeau : le champ revient avec son texte.
    await tab.locator("h1").click();
    await tab.keyboard.press("z");
    await expect(banner).toContainText(words[language].paused);
    await tab.locator("#fait-annuler").press("Enter");
    await expect(banner).toHaveCount(0);
    await expect(tab.locator("#reply-body")).toBeVisible();
    await expect(tab.locator("#reply-body")).toHaveValue(`Texte gardé ${language}`);
    await expect.poll(status).toBe("open");
    // `r` pendant le bandeau : le champ revient, prêt à écrire.
    await tab.locator("h1").click();
    await tab.keyboard.press("z");
    await expect(banner).toBeVisible();
    await tab.locator("h1").click();
    await tab.keyboard.press("r");
    await expect(tab.locator("#reply-body")).toBeFocused();
    await expect(banner).toHaveCount(0);
    expect(await tab.evaluate(() => (window as unknown as { waqfMarque?: string }).waqfMarque)).toBe("même page");
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t22_live_reread_keeps_what_is_true", async ({ browser }, info) => {
  // P1-T22f (relecture) : une relecture en direct ne casse pas la confirmation (même version : elle marche encore et garde
  // le focus ; version dépassée : elle part), retire un bandeau devenu faux sans perdre le focus, et ne le remet jamais
  // pendant que l'agent écrit. La palette suit l'état de la demande et rend le champ caché par le bandeau.
  const number = replyableConversation("Relecture en direct");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const errors: string[] = [];
  tab.on("pageerror", (err) => errors.push(err.message));
  const row = (column: string) => sql(`SELECT ${column} FROM conversations WHERE number = ${number}`);
  const reread = async (change = "") => {
    const live = await liveRead(tab, "main");
    if (change) sql(`UPDATE conversations SET ${change}, version = version + 1 WHERE number = ${number}`);
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await live();
  };
  const resolved = "status = 'resolved', status_by_agent = NULL, status_by_kind = 'system'";
  const reopened = "status = 'open', status_by_agent = NULL, status_by_kind = NULL";
  const inMain = () => tab.evaluate(() => document.activeElement?.closest("#main") !== null);
  await tab.goto(`/c/WS-${number}?view=open`);
  await tab.locator("h1").click();
  const anyway = tab.locator("#triage-status button");
  // Même version : le bouton marche toujours, au clavier, sans recharger la page.
  await tab.keyboard.press("e");
  await expect(anyway).toBeFocused();
  await reread();
  await expect(anyway).toBeFocused();
  // Version dépassée : la phrase et son bouton s'en vont, le focus reste dans la demande.
  await reread("priority = 'high'");
  await expect(anyway).toHaveCount(0);
  expect(await inMain()).toBe(true);
  await tab.locator("h1").click();
  await tab.keyboard.press("e");
  await expect(anyway).toBeFocused();
  await reread();
  await tab.keyboard.press("Enter");
  const banner = tab.locator("#fait");
  await expect(banner).toContainText("Demande résolue.");
  expect(row("status")).toBe("resolved");
  // La palette suit l'état : « Rouvrir » est offert, « Résoudre » ne l'est plus.
  await expect(tab.locator('#palette [data-target="#status-reopen"]')).toHaveCount(1);
  await expect(tab.locator('#palette [data-target="#status-resolve"]')).toHaveCount(0);
  // Rouverte ailleurs : le bandeau part, l'adresse l'oublie, le focus reste dans la demande.
  await reread(reopened);
  await expect(banner).toHaveCount(0);
  expect(new URL(tab.url()).search).toBe("?view=open");
  expect(await inMain()).toBe(true);
  // Résolue par un collègue pendant la frappe : le champ reste, avec son texte et le focus.
  await tab.locator("#reply-body").fill("Je tape");
  await reread(resolved);
  await expect(banner).toHaveCount(0);
  await expect(tab.locator("#reply-body")).toBeFocused();
  await reread(reopened);
  // Bandeau affiché, onglet « Note interne » actif : « Continuer ici » rend la note ; la palette rend la réponse.
  await tab.locator("#onglet-note").click();
  await tab.locator("h1").click();
  await tab.keyboard.press("z");
  await expect(banner).toBeVisible();
  await tab.locator("#fait-rester").press("Enter");
  await expect(tab.locator("#note-body")).toBeFocused();
  await tab.locator("#status-unsnooze").click();
  await expect.poll(() => row("status")).toBe("open");
  await tab.locator("h1").click();
  await tab.keyboard.press("z");
  await expect(banner).toBeVisible();
  await tab.keyboard.press("Control+k");
  await tab.locator("#palette-input").fill("Répondre");
  await tab.keyboard.press("Enter");
  await expect(tab.locator("#reply-body")).toBeFocused();
  await expect(tab.locator("#reply-body")).toHaveValue("Je tape");
  await expect(banner).toHaveCount(0);
  expect(errors).toEqual([]);
  await context.close();
});

test("ac_p1_t10_mention_keyboard_e2e", async ({ browser }, info) => {
  // P1-T10b : après « @ », les collègues dont le nom commence ainsi sont proposés sous le champ de note ; Échap ferme la
  // liste sans toucher au texte ; ↓ puis Entrée écrivent le nom choisi ; la note enregistrée dit « Pour : » ce collègue.
  sql(`INSERT INTO agents (email, display_name, role) VALUES ('youssef.amrani@example.org', 'Youssef Amrani', 'agent'),
                                                          ('youssra@example.org', 'Youssra Kaci', 'agent')`);
  const number = replyableConversation("Mention au clavier");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const errors: string[] = [];
  tab.on("console", (msg) => {
    if (msg.type() === "error" || msg.type() === "warning") errors.push(msg.text());
  });
  tab.on("pageerror", (err) => errors.push(err.message));
  await tab.setViewportSize(laptop);
  await tab.goto(`/c/WS-${number}`);
  const field = tab.locator("#note-body");
  const list = tab.locator("#note-mention-list");
  await tab.locator("#onglet-note").click();
  await field.focus();
  await tab.keyboard.type("Merci @You");
  await expect(list.getByRole("option")).toHaveText(["@Youssef Amrani", "@Youssra Kaci"]);
  await tab.keyboard.press("Escape");
  await expect(list).toBeHidden();
  await expect(field).toHaveValue("Merci @You");
  await tab.keyboard.type("s");
  await expect(list.getByRole("option", { name: "@Youssef Amrani" })).toHaveAttribute("aria-selected", "true");
  await tab.keyboard.press("ArrowDown");
  await expect(list.getByRole("option", { name: "@Youssra Kaci" })).toHaveAttribute("aria-selected", "true");
  await tab.keyboard.press("ArrowUp");
  await tab.keyboard.press("Enter");
  await expect(list).toBeHidden();
  await expect(field).toHaveValue("Merci @Youssef Amrani ");
  await tab.keyboard.type("pour l'appel.");
  await tab.keyboard.press("Tab");
  await tab.keyboard.press("Enter");
  const note = tab.locator("article.note").filter({ hasText: "pour l'appel." });
  await expect(note.locator(".note-pour")).toHaveText("Pour : Youssef Amrani");
  // Le curseur bouge (flèche gauche) : la liste se ferme, Entrée n'écrit aucun nom. Maj Tab garde son rôle (focus).
  const again = tab.locator("#note-body");
  await again.focus();
  await tab.keyboard.type("@You");
  await expect(list.getByRole("option")).toHaveCount(2);
  await tab.keyboard.press("ArrowLeft");
  await expect(list).toBeHidden();
  await tab.keyboard.press("End");
  await tab.keyboard.type("sse");
  await expect(list.getByRole("option")).toHaveCount(1);
  await tab.keyboard.press("Shift+Tab");
  await expect(again).not.toBeFocused();
  await expect(again).toHaveValue("@Yousse");
  expect(errors).toEqual([]);
  await context.close();
  // En arabe (RTL) : un nom arabe proposé et écrit, sans violation axe pendant que la liste est ouverte.
  sql(`INSERT INTO agents (email, display_name, role) VALUES ('khadija@example.org', 'خديجة', 'agent')`);
  const ar = await signedInTab(browser, info, { language: "ar" });
  await ar.tab.setViewportSize(laptop);
  await ar.tab.goto(`/c/WS-${number}`);
  await expect(ar.tab.locator("html")).toHaveAttribute("dir", "rtl");
  await ar.tab.locator("#onglet-note").click();
  await ar.tab.locator("#note-body").focus();
  await ar.tab.keyboard.type("شكرًا @خد");
  await expect(ar.tab.locator("#note-mention-list").getByRole("option")).toHaveText(["@خديجة"]);
  const results = await new AxeBuilder({ page: ar.tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(results.violations.map((v) => `ar : ${v.id} (${v.nodes.length})`)).toEqual([]);
  await ar.tab.screenshot({ path: info.outputPath("mention-ar.png") });
  await ar.tab.keyboard.press("Tab");
  await expect(ar.tab.locator("#note-body")).toHaveValue("شكرًا @خديجة ");
  await ar.context.close();
});
