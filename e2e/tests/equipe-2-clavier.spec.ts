// Au clavier : raccourcis et palette ; et la lecture d'une demande, du premier au dernier message.
// L'administrateur est celui qu'a enrôlé enrolment.spec.ts. Les essais se suivent : ils partagent sa page.
import { expect, test } from "@playwright/test";
import { asAdmin, page, seedInbox, signedInTab, sql, urgentConversation } from "../equipe";

asAdmin();

/** `href` du lien qui a le focus, ou « - » si le focus n'est pas sur un lien. */
const focusedHref = () => page.evaluate(() => document.activeElement?.getAttribute("href") ?? "-");

test("ac_p1_t8d_shortcuts_move_and_act", async () => {
  // F-INBOX-4 : j/k déplacent le focus entre les lignes, Entrée ouvre, r va dans la réponse (sans y écrire « r »),
  // a va au choix de l'agent, e résout la conversation.
  seedInbox();
  const number = urgentConversation("Raccourcis : à résoudre");
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/inbox?view=open");
  const hrefs = await page.locator(".conversation a").evaluateAll((links) => links.map((a) => a.getAttribute("href") ?? ""));
  expect(hrefs.length).toBeGreaterThanOrEqual(3);
  expect(hrefs[0]).toBe(`/c/WS-${number}?view=open`);
  await page.keyboard.press("j");
  expect(await focusedHref(), "j sans focus : première ligne").toBe(hrefs[0]);
  await page.keyboard.press("j");
  expect(await focusedHref()).toBe(hrefs[1]);
  await page.keyboard.press("k");
  expect(await focusedHref()).toBe(hrefs[0]);
  await page.keyboard.press("Enter");
  await page.waitForURL(new RegExp(`/c/WS-${number}(\\?|$)`));
  await page.keyboard.press("r");
  await expect(page.locator("#reply-body")).toBeFocused();
  await expect(page.locator("#reply-body")).toHaveValue("");
  await page.getByRole("heading", { level: 1 }).click();
  await page.keyboard.press("a");
  await expect(page.locator("#triage-assignee")).toBeFocused();
  await page.getByRole("heading", { level: 1 }).click();
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("open");
  await page.keyboard.press("e");
  // Personne n'a répondu : la page demande confirmation (P1-T22f), le bouton a le focus. Résolue, elle le dit et propose la
  // demande suivante de la liste : Entrée y va.
  await expect(page.getByRole("button", { name: "Résoudre sans répondre" })).toBeFocused();
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("open");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("link", { name: "Demande suivante" })).toBeFocused();
  await page.keyboard.press("Enter");
  await page.waitForURL((url) => url.pathname + url.search === hrefs[1]);
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("resolved");
  // Sur la liste : k sans focus prend la dernière ligne.
  await page.goto("/inbox?view=open");
  const last = await page.locator(".conversation a").last().getAttribute("href");
  await page.keyboard.press("k");
  expect(await focusedHref()).toBe(last);
});

test("ac_p1_t8d_shortcuts_do_not_fire_in_inputs", async () => {
  // Une touche tapée dans un champ reste du texte ; Ctrl, Alt ou Méta ne déclenchent rien.
  const number = urgentConversation("Raccourcis : champs de saisie");
  await page.goto(`/c/WS-${number}`);
  // Sans réponse, « Résoudre » demande d'abord une confirmation : l'état en base ne change pas, même si la touche agit. On compte donc
  // les clics que le raccourci donne au bouton.
  await page.locator('button[data-shortcut="e"]').evaluate((button) =>
    button.addEventListener("click", () => (document.body.dataset.clics = String(Number(document.body.dataset.clics ?? 0) + 1))),
  );
  const pressed = () => page.evaluate(() => Number(document.body.dataset.clics ?? 0));
  await page.locator("#reply-body").click();
  await page.keyboard.type("jerk? a");
  await expect(page.locator("#reply-body")).toHaveValue("jerk? a");
  await expect(page.locator("#shortcuts-help[open]")).toHaveCount(0);
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("open");
  await page.getByRole("heading", { level: 1 }).click();
  await page.keyboard.press("Control+e");
  await page.keyboard.press("Alt+r");
  await page.keyboard.press("Control+?");
  await expect(page.locator("#reply-body")).not.toBeFocused();
  await expect(page.locator("#shortcuts-help[open]")).toHaveCount(0);
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("open");
  // Dans un menu déroulant : « e » choisit une option, il ne résout pas.
  await page.locator("#triage-priority").focus();
  await page.keyboard.press("e");
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("open");
  expect(await pressed(), "ni dans un champ, ni avec Ctrl, ni dans un menu déroulant").toBe(0);
  // Hors d'un champ, elle agit, une seule fois même si elle reste enfoncée.
  await page.getByRole("heading", { level: 1 }).click();
  await page.keyboard.down("e");
  await page.keyboard.down("e");
  await page.keyboard.up("e");
  expect(await pressed()).toBe(1);
  await expect(page.getByRole("button", { name: "Résoudre sans répondre" })).toBeFocused();
});

test("ac_p1_t8d_shortcuts_can_be_turned_off", async () => {
  // WCAG 2.1.4 : un bouton nommé, sous le profil (P1-T29), ouvre l'aide, qui permet de tout désactiver ; le choix survit au rechargement.
  seedInbox();
  await page.goto("/inbox?view=open");
  const open = page.getByRole("button", { name: "Raccourcis clavier" });
  const dialog = page.locator("#shortcuts-help");
  const toggle = page.getByLabel("Activer les raccourcis clavier");
  const profile = page.locator(".profile-menu > summary");
  await profile.click();
  await expect(open).toBeVisible();
  await open.click();
  await expect(dialog).toBeVisible();
  await expect(toggle).toBeChecked();
  await toggle.uncheck();
  await page.getByRole("button", { name: "Fermer" }).click();
  await expect(dialog).toBeHidden();
  for (const reload of [false, true]) {
    if (reload) await page.reload();
    await page.keyboard.press("j");
    expect(await focusedHref(), "j n'agit plus").toBe("-");
    await page.keyboard.press("?");
    await expect(dialog, "? n'agit plus").toBeHidden();
  }
  await profile.click();
  await open.click();
  await expect(toggle).not.toBeChecked();
  await toggle.check();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await page.keyboard.press("j");
  expect(await focusedHref()).not.toBe("-");
  await page.locator("main").click();
  await page.keyboard.press("?");
  await expect(dialog).toBeVisible();
  await page.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
});

test("ac_p1_t8d_thread_opens_at_latest_message", async ({ browser }, info) => {
  // À l'ouverture d'une conversation longue, le fil défile jusqu'au dernier message (sans animation) et la ligne
  // courante de la liste est dans la zone visible, même si elle est loin dans la liste.
  const number = urgentConversation("Fil long : dernier message");
  sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
       SELECT v.id, 'inbound', v.contact_id, 'Message ' || g || E' du fil.\nLigne deux.\nLigne trois.\nLigne quatre.'
       FROM conversations v, generate_series(1, 30) g WHERE v.number = ${number}`);
  sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
       SELECT v.id, 'inbound', v.contact_id, 'DERNIER-MESSAGE-DU-FIL' FROM conversations v WHERE v.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr", width: 1440 });
  await tab.setViewportSize({ width: 1440, height: 700 });
  await tab.goto(`/c/WS-${number}?view=open`);
  const last = tab.locator(".thread .message").last();
  await expect(last).toContainText("DERNIER-MESSAGE-DU-FIL");
  const inside = (selector: string, container: string) =>
    tab.evaluate(
      ([item, box]) => {
        const a = (document.querySelector(item) as HTMLElement).getBoundingClientRect();
        const b = (document.querySelector(box) as HTMLElement).getBoundingClientRect();
        return a.top >= b.top - 1 && a.bottom <= b.bottom + 1;
      },
      [selector, container],
    );
  expect(await inside(".thread .message:last-child", "#fil")).toBe(true);
  expect(await tab.evaluate(() => document.querySelectorAll(".thread .message").length)).toBeGreaterThan(30);
  // P1-T22b : seule la conversation défile ; l'en-tête et le champ restent en place.
  expect(await tab.evaluate(() => (document.querySelector("#fil") as HTMLElement).scrollTop)).toBeGreaterThan(0);
  const list = await tab.evaluate(() => {
    const row = document.querySelector('.conversation[aria-current="true"]') as HTMLElement;
    const zone = document.querySelector(".file") as HTMLElement;
    const a = row.getBoundingClientRect();
    const b = zone.getBoundingClientRect();
    return a.top >= b.top - 1 && a.bottom <= b.bottom + 1;
  });
  expect(list).toBe(true);
  await context.close();
});

test("ac_p1_t19_local_time_and_long_message_e2e", async ({ browser }, info) => {
  // P1-T19b : les heures et les séparateurs de jour suivent le fuseau du navigateur (le serveur écrit l'heure UTC) ;
  // un long message est raccourci et se déplie au clavier ; le texte cité s'ouvre par un seul bouton.
  const number = urgentConversation("Mise en forme du fil");
  // 23 h 30 UTC le 10 janvier : 00 h 30 le 11 janvier à Paris.
  sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, created_at)
       SELECT v.id, 'inbound', v.contact_id, repeat(E'Une ligne du long message.\n', 40) || E'\n> message cité',
              repeat(E'Une ligne du long message.\n', 40), '2026-01-10 23:30:00+00'
       FROM conversations v WHERE v.number = ${number}`);
  // Même auteur, même jour UTC (22 h 50), mais la veille à Paris : le serveur groupe, le navigateur sépare.
  sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
       SELECT v.id, 'inbound', v.contact_id, 'Message de la veille.', '2026-01-10 22:50:00+00'
       FROM conversations v WHERE v.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr", width: 1440, timezoneId: "Europe/Paris" });
  await tab.goto(`/c/WS-${number}?view=open`);
  const long = tab.locator(".thread .message").nth(1);
  await expect(long.locator(".message-meta time")).toHaveText("00:30");
  await expect(tab.locator(".thread .day").first()).toHaveText("10 janvier 2026");
  await expect(tab.locator(".thread .day").nth(1)).toHaveText("11 janvier 2026");
  await expect(tab.locator(".thread .day")).toHaveCount(3);
  // Premier message de son jour local : il montre son auteur, bien que le serveur l'ait groupé.
  await expect(long).not.toHaveClass(/message-grouped/);
  await expect(long.locator(".message-meta > bdi")).toBeVisible();
  await expect(tab.locator(".thread .day").last()).toHaveText("Aujourd'hui");
  await expect(tab.locator(".thread .message-meta").filter({ hasText: "UTC" })).toHaveCount(0);
  const height = () => long.locator(".rich").evaluate((el) => el.getBoundingClientRect().height);
  const folded = await height();
  expect(folded).toBeLessThanOrEqual(241);
  const toggle = long.getByRole("checkbox", { name: "Afficher la suite" });
  await toggle.focus();
  await tab.keyboard.press("Space");
  expect(await height()).toBeGreaterThan(folded * 2);
  await expect(long.getByRole("checkbox", { name: "Réduire" })).toBeFocused();
  const more = long.locator("details.more > summary");
  await expect(more).toHaveText("Signature et message cité");
  await more.focus();
  await tab.keyboard.press("Enter");
  await expect(long.locator("details.more pre")).toHaveText("> message cité");
  await context.close();
});

test("ac_p1_t23_messages_read_like_a_chat_e2e", async ({ browser }, info) => {
  // P1-T23 : contact au début de la ligne, équipe et notes à la fin (miroir en arabe), chaque bulle à la largeur de son
  // texte ; « ••• » est à côté de la bulle sans prendre de ligne, et un seul clic montre l'email d'origine.
  const number = urgentConversation("Lecture en fil");
  sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, body_html_clean, created_at)
       SELECT v.id, 'inbound', v.contact_id, E'Merci.\n\n> cité', 'Merci.', '<p>Merci, en gras</p>', now() - interval '3 minutes'
       FROM conversations v WHERE v.number = ${number}`);
  for (const [kind, text] of [["public_reply", "Avec plaisir."], ["internal_note", "Rien à faire."]])
    sql(`INSERT INTO messages (conversation_id, kind, author_agent_id, body_text, created_at${kind === "public_reply" ? ", delivery" : ""})
         SELECT v.id, '${kind}', (SELECT id FROM agents ORDER BY created_at LIMIT 1), '${text}', now() - interval '2 minutes'${kind === "public_reply" ? ", 'sent'" : ""}
         FROM conversations v WHERE v.number = ${number}`);
  for (const [language, width] of [["fr", 1440], ["ar", 1440], ["fr", 390], ["ar", 390]] as const) {
    const label = `${language} ${width}`;
    const { context, tab } = await signedInTab(browser, info, { language, width });
    await tab.goto(`/c/WS-${number}?view=open`);
    const thread = (await tab.locator(".thread").boundingBox())!;
    const bubble = async (text: string) => (await tab.locator(".bubble", { hasText: text }).boundingBox())!;
    const [them, us, note] = [await bubble("Merci."), await bubble("Avec plaisir."), await bubble("Rien à faire.")];
    const middle = thread.x + thread.width / 2;
    const atStart = (box: typeof them) => (language === "ar" ? box.x > middle : box.x + box.width < middle);
    const atEnd = (box: typeof them) => (language === "ar" ? box.x + box.width < middle : box.x > middle);
    expect(atStart(them), label).toBe(true);
    expect(atEnd(us) && atEnd(note), label).toBe(true);
    const message = tab.locator("article.message", { hasText: "Merci." });
    const summary = message.locator("details.more > summary");
    const dots = (await summary.boundingBox())!;
    expect(dots.y >= them.y && dots.y + dots.height <= them.y + them.height, label).toBe(true);
    expect(language === "ar" ? dots.x + dots.width <= them.x : dots.x >= them.x + them.width, label).toBe(true);
    expect(dots.width >= 24 && dots.height >= 24, label).toBe(true);
    await summary.focus();
    await tab.keyboard.press("Enter");
    await expect(tab.frameLocator("article iframe").locator("p").first()).toHaveText("Merci, en gras");
    await expect(message.locator("details.more pre")).toBeHidden();
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), label).toBe(true);
    await context.close();
  }
});

test("ac_p1_t23_letter_reads_in_the_bubble_e2e", async ({ browser }, info) => {
  // P1-T23c : une lettre d'information se lit sans clic, sans adresse de suivi ; seul le site d'un lien est cliquable. L'original
  // isolé reste à un clic et tient dans la largeur du téléphone, même en tableaux emboîtés de largeur fixe (P1-T23d).
  const number = urgentConversation("Lettre d''information");
  const link = "https://suivi.lettre.example/c?u=8f2c0b7d6e5a49318f2c0b7d6e5a4931";
  sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_html_clean)
       SELECT id, 'inbound', contact_id, 'LES COURS REPRENNENT ( ${link} )',
              '<table width="100%"><tbody><tr><td align="center"><table width="600" style="width:600px;max-width:100%"><tbody><tr><td width="600"><h1>Les cours reprennent</h1><ul><li>Samedi</li></ul><p><a href="${link}">Inscription</a></p></td></tr></tbody></table></td></tr></tbody></table><table width="100%"><tbody><tr><td width="120"><i>Montant</i></td><td width="480">Une ligne assez longue pour prendre toute la place qui reste</td></tr><tr><td colspan="2" align="right" dir="rtl">مرحبا</td></tr></tbody></table>'
       FROM conversations WHERE number = ${number}`);
  for (const [language, width] of [["fr", 1440], ["ar", 1440], ["fr", 390], ["ar", 390]] as const) {
    const label = `${language} ${width}`;
    const { context, tab } = await signedInTab(browser, info, { language, width });
    await tab.goto(`/c/WS-${number}?view=open`);
    const message = tab.locator("article.message", { hasText: "Inscription" });
    const bubble = message.locator(".bubble");
    await expect(bubble.locator("strong")).toHaveText("Les cours reprennent");
    await expect(bubble.locator("li")).toHaveText("Samedi");
    await expect(bubble.getByRole("link")).toHaveText("suivi.lettre.example");
    await expect(bubble.getByRole("link")).toHaveAttribute("href", link);
    await expect(bubble).not.toContainText("https://");
    await message.locator("details.more > summary").click();
    const frame = message.frameLocator("iframe");
    await expect(frame.locator("h1")).toHaveText("Les cours reprennent");
    const [shown, inside] = [(await message.locator("iframe").boundingBox())!, (await frame.locator("table table").boundingBox())!];
    expect(inside.x >= shown.x && inside.x + inside.width <= shown.x + shown.width, label).toBe(true);
    // Une colonne étroite ne se lit pas lettre par lettre ; un texte arabe aligné à droite se voit, au bord droit du cadre.
    expect((await frame.getByText("Montant").boundingBox())!.height, label).toBeLessThan(30);
    const arabic = (await frame.getByText("مرحبا").boundingBox())!;
    expect(arabic.x + arabic.width > shown.x + shown.width * 0.9 && arabic.x + arabic.width <= shown.x + shown.width, label).toBe(true);
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), label).toBe(true);
    await context.close();
  }
});

test("ac_p1_t23_original_opens_in_view_e2e", async ({ browser }, info) => {
  // P1-T23e : « ••• » ouvre l'original à la place de la bulle, entier dans la zone de lecture, le bouton toujours en vue pour
  // le refermer ; ni une longue adresse dans une cellule, ni une ligne de code ne le coupent à droite.
  // Quatre relectures en direct : le délai par défaut de 30 s ne suffit pas toujours.
  test.setTimeout(90_000);
  const number = urgentConversation("Original en vue");
  const link = `https://commande.example.org/${"facturation/8f2c0b7d6e5a4931/".repeat(4)}`;
  const mail = (text: string, html: string) =>
    sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_new_text, body_html_clean, created_at)
         SELECT id, 'inbound', contact_id, ${text}, NULLIF('${html}', ''), clock_timestamp() FROM conversations WHERE number = ${number}`);
  for (let i = 0; i < 8; i++) mail(`'Message ancien ${i}', NULL`, "");
  mail("'Commande confirmée', NULL", `<table width="600"><tbody><tr><td style="padding:40px 50px"><h1>Commande confirmée</h1><p>${"Le détail de la commande. ".repeat(20)}</p><p><a href="${link}">${link}</a></p></td></tr><tr><td style="padding:0"><i>Total</i></td></tr></tbody></table><pre>${"une ligne de code sans fin ".repeat(6)}</pre>`);
  for (const [language, width] of [["fr", 1440], ["ar", 1440], ["fr", 390], ["ar", 390]] as const) {
    const label = `${language} ${width}`;
    const { context, tab } = await signedInTab(browser, info, { language, width });
    await tab.goto(`/c/WS-${number}?view=open`);
    const message = tab.locator("article.message", { hasText: "Commande confirmée" });
    const summary = message.locator("details.more > summary");
    await summary.press("Enter");
    const frame = message.locator("iframe");
    await expect(message.frameLocator("iframe").locator("h1")).toHaveText("Commande confirmée");
    await expect(message.locator(".bubble"), label).toBeHidden();
    await expect(frame, label).toBeInViewport({ ratio: 0.99 });
    await expect(summary, label).toBeInViewport({ ratio: 0.99 });
    const inside = await (await (await frame.elementHandle())!.contentFrame())!.evaluate(() => [document.documentElement.scrollWidth, innerWidth]);
    expect(inside[0], label).toBeLessThanOrEqual(inside[1]);
    // Une cellule sans marge n'en gagne pas au téléphone.
    expect(await message.frameLocator("iframe").locator("td", { hasText: /^Total$/ }).evaluate((cell) => getComputedStyle(cell).paddingInlineStart), label).toBe("0px");
    // Un nouveau message relit la page : l'original reste ouvert.
    const news = `Nouveau message ${label}`;
    mail(`'${news}', NULL`, "");
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await expect(tab.locator(".bubble", { hasText: news })).toBeVisible({ timeout: 15_000 });
    await expect(frame, label).toBeVisible();
    await summary.press("Enter");
    await expect(message.locator(".bubble"), label).toBeVisible();
    await context.close();
  }
  // Sans HTML, le message cité se déplie sous la bulle, qui reste, et dans l'écran lui aussi.
  mail(`E'Merci.\n\nLe 4 déc. 2026, Support a écrit :\n${"> Bonjour\\n".repeat(12)}', 'Merci.'`, "");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}?view=open`);
  const quoted = tab.locator("article.message", { hasText: "Merci." });
  await quoted.locator("details.more > summary").click();
  await expect(quoted.locator(".bubble")).toBeVisible();
  await expect(quoted.locator("pre")).toBeInViewport({ ratio: 0.99 });
  await context.close();
});

test("ac_p1_t23_previous_exchanges_in_the_same_thread_e2e", async ({ browser }, info) => {
  // P1-T23b : l'échange précédent arrive au-dessus sans quitter la demande ; le focus va à son titre, ses heures sont
  // celles du navigateur, et une relecture de la page le garde.
  const number = urgentConversation("Échange ouvert");
  sql(`INSERT INTO conversations (contact_id, channel, subject, status, status_since, status_by_kind, created_at)
       SELECT contact_id, 'email', 'Échange d''avant', 'resolved', now(), 'system', now() - interval '9 days'
       FROM conversations WHERE number = ${number}`);
  sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
       SELECT p.id, 'inbound', p.contact_id, 'Déjà vu la semaine dernière', p.created_at FROM conversations p
       JOIN conversations v ON v.contact_id = p.contact_id AND v.number = ${number} WHERE p.subject = 'Échange d''avant'`);
  for (const [language, width] of [["fr", 1440], ["ar", 390]] as const) {
    const label = `${language} ${width}`;
    const { context, tab } = await signedInTab(browser, info, { language, width });
    await tab.goto(`/c/WS-${number}?view=open`);
    await expect(tab.getByText("Déjà vu la semaine dernière")).toHaveCount(0);
    await tab.locator(".avant-plus button").focus();
    await tab.keyboard.press("Enter");
    const before = tab.locator(".avant-demande");
    await expect(before.locator(".bubble")).toHaveText("Déjà vu la semaine dernière");
    await expect(before.locator("h2")).toBeFocused();
    await expect(before.locator("h2")).toBeInViewport();
    await expect(before.locator(".message-meta time")).not.toContainText("UTC");
    await expect(before.locator(".day")).toHaveCount(1);
    await expect(tab.locator(".avant-ici")).toBeVisible();
    await expect(tab.locator(".avant-plus")).toHaveCount(0);
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), label).toBe(true);
    // Un nouveau message relit la page : l'échange chargé reste.
    const news = `Nouveau message ${language}`;
    sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, '${news}'
         FROM conversations WHERE number = ${number}`);
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await expect(tab.locator(".bubble", { hasText: news })).toBeVisible({ timeout: 15_000 });
    await expect(before.locator(".bubble")).toHaveCount(1);
    await context.close();
  }
});

/** Libellés des options visibles de la palette, dans l'ordre. */
const visibleOptions = () =>
  page.locator('#palette [role="option"]:not([hidden]) .palette-label').allTextContents();

test("ac_p1_t8d_palette_opens_filters_and_runs", async () => {
  // Ctrl K depuis le champ de réponse ouvre la palette (sans y écrire), la saisie filtre sans tenir compte des accents,
  // Entrée exécute l'option active : « reso » trouve « Résoudre » et la conversation est résolue en base.
  const number = urgentConversation("Palette : à résoudre");
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto(`/c/WS-${number}`);
  const dialog = page.locator("#palette");
  const input = page.locator("#palette-input");
  await expect(dialog).toBeHidden();
  await page.locator("#reply-body").click();
  await page.keyboard.press("Control+k");
  await expect(dialog).toBeVisible();
  await expect(input).toBeFocused();
  await expect(input).toHaveValue("");
  await expect(page.locator("#reply-body")).toHaveValue("");
  const all = await visibleOptions();
  expect(all).toContain("Résoudre");
  expect(all).toContain("À moi");
  expect(all.length).toBeGreaterThanOrEqual(10);
  const selected = page.locator('#palette [role="option"][aria-selected="true"]');
  await expect(selected).toHaveCount(1);
  await expect(selected.locator(".palette-label")).toHaveText("Répondre");
  await page.keyboard.type("reso");
  expect(await visibleOptions()).toEqual(["Résoudre", "Résolues"]);
  // Masquées pour de bon (et pas seulement marquées `hidden`) : la feuille de style ne les réaffiche pas.
  await expect(page.locator("#palette-action-reply")).not.toBeVisible();
  await expect(page.locator("#palette-action-resolve")).toBeVisible();
  await expect(page.locator("#palette-status")).toHaveText("");
  await input.fill("RÉSOU");
  expect(await visibleOptions()).toEqual(["Résoudre"]);
  await input.fill("zzz");
  expect(await visibleOptions()).toEqual([]);
  await expect(page.locator("#palette-status")).toHaveText("Aucun résultat");
  await expect(page.locator('#palette [role="group"]:not([hidden])')).toHaveCount(0);
  await input.fill("reso");
  await expect(page.locator("#palette-status")).toHaveText("");
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("open");
  await page.keyboard.press("Enter");
  await expect(dialog).toBeHidden();
  await page.getByRole("button", { name: "Résoudre sans répondre" }).press("Enter");
  await expect(page.locator("#fait")).toContainText("Demande résolue.");
  expect(sql(`SELECT status FROM conversations WHERE number = ${number}`)).toBe("resolved");
  // Un clic exécute aussi : « Toutes ouvertes » mène à la vue.
  await page.keyboard.press("Control+k");
  await page.locator("#palette-input").fill("toutes");
  await page.locator('#palette [role="option"]:not([hidden])').click();
  await page.waitForURL(/\/inbox\?view=open/);
});

test("ac_p1_t14_palette_opens_filter_panel", async () => {
  // « Filtrer par priorité » ouvre « Trier et filtrer » et pose le focus sur son champ ; « Retirer les filtres » n'existe
  // dans la palette que lorsqu'un filtre est posé, et le retire.
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/inbox?view=open");
  const panel = page.locator("details.tri");
  await expect(panel).not.toHaveAttribute("open", "");
  await page.keyboard.press("Control+k");
  await page.locator("#palette-input").fill("retirer");
  expect(await visibleOptions()).toEqual([]);
  await page.locator("#palette-input").fill("priorit");
  expect(await visibleOptions()).toEqual(["Filtrer par priorité"]);
  await page.keyboard.press("Enter");
  await expect(page.locator("#palette")).toBeHidden();
  await expect(panel).toHaveAttribute("open", "");
  await expect(page.locator("#priority-filter")).toBeFocused();
  await page.locator("#priority-filter").selectOption("urgent");
  await page.locator("#sort-filter").selectOption("recent");
  await page.locator(".list-filter button").click();
  await page.waitForURL(/priority=urgent.*sort=recent/);
  await expect(page.locator("a.chip")).toHaveCount(2);
  await page.keyboard.press("Control+k");
  await page.locator("#palette-input").fill("retirer");
  expect(await visibleOptions()).toEqual(["Retirer les filtres"]);
  await page.keyboard.press("Enter");
  await page.waitForURL(/\/inbox\?view=open$/);
  await expect(page.locator("a.chip")).toHaveCount(0);
});

test("ac_p1_t8d_palette_keyboard_and_escape", async () => {
  // Flèches (avec bouclage), aria-activedescendant à jour, Échap ferme et rend le focus au champ d'origine.
  const number = urgentConversation("Palette : clavier");
  await page.goto(`/c/WS-${number}`);
  const input = page.locator("#palette-input");
  const options = page.locator('#palette [role="option"]');
  const count = await options.count();
  const check = async (index: number) => {
    const id = await options.nth(index).getAttribute("id");
    await expect(options.nth(index)).toHaveAttribute("aria-selected", "true");
    await expect(page.locator('#palette [aria-selected="true"]')).toHaveCount(1);
    await expect(input).toHaveAttribute("aria-activedescendant", id ?? "-");
  };
  await page.locator("#reply-body").click();
  await page.keyboard.press("Control+k");
  await expect(page.locator("#palette")).toBeVisible();
  await check(0);
  await page.keyboard.press("ArrowDown");
  await check(1);
  await page.keyboard.press("ArrowDown");
  await check(2);
  await page.keyboard.press("ArrowUp");
  await check(1);
  await page.keyboard.press("ArrowUp");
  await page.keyboard.press("ArrowUp");
  await check(count - 1);
  await page.keyboard.press("ArrowDown");
  await check(0);
  // Les options masquées par le filtre sont sautées.
  await page.keyboard.type("prio");
  expect(await visibleOptions()).toEqual(["Priorité"]);
  await page.keyboard.press("ArrowDown");
  await expect(page.locator('#palette [aria-selected="true"] .palette-label')).toHaveText("Priorité");
  await page.keyboard.press("Escape");
  await expect(page.locator("#palette")).toBeHidden();
  await expect(page.locator("#reply-body")).toBeFocused();
  // Entrée sur « Priorité » met le focus sur le choix de la priorité.
  await page.keyboard.press("Control+k");
  await page.keyboard.type("prio");
  await page.keyboard.press("Enter");
  await expect(page.locator("#palette")).toBeHidden();
  await expect(page.locator("#triage-priority")).toBeFocused();
  // Cmd K (Méta) ouvre aussi, depuis un élément quelconque ; le bouton visible de la zone des vues aussi.
  await page.getByRole("heading", { level: 1 }).click();
  await page.keyboard.press("Meta+k");
  await expect(page.locator("#palette")).toBeVisible();
  await page.keyboard.press("Escape");
  await page.locator(".profile-menu > summary").click();
  await page.getByRole("button", { name: /^Commandes/ }).click();
  await expect(page.locator("#palette")).toBeVisible();
  await page.keyboard.press("Escape");
});

test("ac_p1_t8d_palette_closes_on_a_click_outside_e2e", async () => {
  const number = urgentConversation("Palette : clic à côté");
  await page.goto(`/c/WS-${number}`);
  await page.locator("#reply-body").click();
  await page.keyboard.press("Control+k");
  await expect(page.locator("#palette")).toBeVisible();
  await page.mouse.click(5, 5);
  await expect(page.locator("#palette")).toBeHidden();
  await expect(page.locator("#reply-body")).toBeFocused();
});

test("ac_p1_t12_palette_arrow_choice_kept_while_loading", async () => {
  // La liste des réponses arrive après un choix fait aux flèches : ce choix reste sélectionné.
  const number = urgentConversation("Palette : liste lente");
  let release: () => void = () => {};
  const held = new Promise<void>((resolve) => {
    release = resolve;
  });
  await page.route(`**/c/WS-${number}/responses`, async (route) => {
    await held;
    await route.continue();
  });
  await page.goto(`/c/WS-${number}`);
  const input = page.locator("#palette-input");
  const options = page.locator('#palette [role="option"]');
  await page.locator("#reply-body").click();
  await page.keyboard.press("Control+k");
  await expect(page.locator("#palette")).toBeVisible();
  await page.keyboard.press("ArrowDown");
  const chosen = (await options.nth(1).getAttribute("id")) ?? "-";
  await expect(input).toHaveAttribute("aria-activedescendant", chosen);
  const answered = page.waitForResponse(`**/c/WS-${number}/responses`);
  release();
  await answered;
  await page.waitForTimeout(200);
  await expect(input).toHaveAttribute("aria-activedescendant", chosen);
  await page.keyboard.press("Escape");
  await page.unroute(`**/c/WS-${number}/responses`);
});

test("ac_p1_t8d_palette_layout_and_empty_filter", async () => {
  // Ctrl K : la lettre produite prime sur la position physique (Dvorak : la touche K physique porte une autre lettre) ;
  // une lettre non latine (clavier arabe) retombe sur la position. Sans résultat, `aria-activedescendant` est retiré.
  const number = urgentConversation("Palette : dispositions de clavier");
  await page.goto(`/c/WS-${number}`);
  const press = (key: string) =>
    page.evaluate((k) => document.dispatchEvent(new KeyboardEvent("keydown", { key: k, code: "KeyK", ctrlKey: true, cancelable: true })), key);
  await press("j");
  await expect(page.locator("#palette")).toBeHidden();
  await press("ك");
  await expect(page.locator("#palette")).toBeVisible();
  await expect(page.locator("#palette-input")).toHaveAttribute("aria-activedescendant", /.+/);
  await page.keyboard.type("zzzzzz");
  await expect(page.locator("#palette-input")).not.toHaveAttribute("aria-activedescendant", /.*/);
  await page.keyboard.press("Escape");
  await expect(page.locator("#palette")).toBeHidden();
});

test("ac_p1_t8d_shortcuts_z_and_p", async () => {
  // z reporte (puis réveille) la conversation, p va au choix de la priorité ; jamais dans un champ de saisie.
  const number = urgentConversation("Raccourcis : reporter");
  await page.goto(`/c/WS-${number}`);
  const status = () => sql(`SELECT status FROM conversations WHERE number = ${number}`);
  await page.locator("#reply-body").click();
  await page.keyboard.type("zp");
  await expect(page.locator("#reply-body")).toHaveValue("zp");
  expect(status()).toBe("open");
  await page.getByRole("heading", { level: 1 }).click();
  await page.keyboard.press("p");
  await expect(page.locator("#triage-priority")).toBeFocused();
  await page.getByRole("heading", { level: 1 }).click();
  await page.keyboard.press("z");
  await expect(page.locator(".statut")).toContainText("En pause");
  expect(status()).toBe("snoozed");
  await page.getByRole("heading", { level: 1 }).click();
  await page.keyboard.press("z");
  await expect(page.locator(".statut")).toContainText("Ouverte");
  expect(status()).toBe("open");
});

test("ac_p1_t8d_select_does_not_submit_on_arrow", async () => {
  // WCAG 3.2.2 : changer la valeur d'une liste au clavier n'envoie rien ; « Enregistrer » apparaît, Tab puis Entrée envoient.
  const number = urgentConversation("Priorité au clavier");
  const priority = () => sql(`SELECT priority FROM conversations WHERE number = ${number}`);
  await page.goto(`/c/WS-${number}`);
  const save = page.locator("form[data-save-when-changed]", { has: page.locator("#triage-priority") }).getByRole("button", { name: "Enregistrer" });
  await expect(save).toBeHidden();
  await page.locator("#triage-priority").focus();
  await page.keyboard.press("ArrowUp");
  await page.waitForTimeout(800);
  expect(priority()).toBe("urgent");
  await expect(save).toBeVisible();
  await expect(page.locator("#triage-priority")).toBeFocused();
  await page.keyboard.press("Tab");
  await expect(save).toBeFocused();
  await page.keyboard.press("Enter");
  await expect.poll(priority).not.toBe("urgent");
});

test("ac_p1_t8d_save_button_follows_server_value", async ({ browser }, info) => {
  // Un navigateur peut remettre une valeur non enregistrée dans une liste avant le chargement des scripts (rechargement
  // dans Firefox, retour arrière). On le simule : la liste reçoit « basse » avant DOMContentLoaded. La valeur d'origine
  // est celle que le serveur a marquée, donc « Enregistrer » est visible ; revenir à la valeur du serveur le masque.
  const number = urgentConversation("Priorité remise par le navigateur");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.addInitScript(() => {
    document.addEventListener("readystatechange", () => {
      const select = document.getElementById("triage-priority");
      if (document.readyState === "interactive" && select instanceof HTMLSelectElement) select.value = "low";
    });
  });
  await tab.goto(`/c/WS-${number}`);
  const select = tab.locator("#triage-priority");
  const save = tab.locator("form[data-save-when-changed]", { has: select }).getByRole("button", { name: "Enregistrer" });
  await expect(select).toHaveValue("low");
  await expect(save).toBeVisible();
  await select.selectOption("urgent");
  await expect(save).toBeHidden();
  expect(sql(`SELECT priority FROM conversations WHERE number = ${number}`)).toBe("urgent");
  await context.close();
});
