// Les écrans de l'équipe : zones, navigation, téléphone, polices, icônes, accessibilité.
// L'administrateur est celui qu'a enrôlé enrolment.spec.ts. Les essais se suivent : ils partagent sa page.
import AxeBuilder from "@axe-core/playwright";
import { type Page, expect, test } from "@playwright/test";
import { asAdmin, liveRead, openRailMenu, page, problems, root, seedInbox, signedInTab, sql } from "../equipe";

asAdmin();

test("ac_p1_t8b_axe_main_screens", async ({ browser }, info) => {
  // AC-INBOX-2 : aucune violation axe-core (WCAG 2.2 AA : étiquettes wcag2a, wcag2aa, wcag21a, wcag21aa, wcag22aa) sur
  // l'inbox et la page d'une conversation, en français et en arabe (RTL), thème clair et sombre, avec les bandeaux
  // d'avertissement affichés. Données inventées, domaines example.*.
  seedInbox();
  sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia@example.net', id FROM c),
             v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
                   SELECT id, 'email', 'لا يظهر الأذان على الشاشة', 'open', now() FROM c RETURNING id, contact_id),
             m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                   SELECT id, 'inbound', contact_id, E'السلام عليكم\nla prière du vendredi est décalée.' FROM v RETURNING id),
             n AS (INSERT INTO messages (conversation_id, kind, author_agent_id, body_text)
                   SELECT v.id, 'internal_note', a.id, E'Vu au téléphone : **ne pas** relancer.\nراسلتُ العنوان المسجّل.'
                   FROM v, (SELECT id FROM agents ORDER BY created_at, id LIMIT 1) a)
        INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion,
                                sender_mismatch, category, from_junk)
        SELECT id, sha256('a11y-key'), sha256('a11y-raw'), 'inconnu@example.net', '{}', '{dmarc_not_pass}', true, 'human', true
        FROM m`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'لا يظهر الأذان على الشاشة' ORDER BY number DESC LIMIT 1");
  for (const language of ["fr", "ar"]) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
      // Avec un filtre posé (P1-T14) : la pastille, et les champs du menu « Trier et filtrer » une fois ouvert, sont analysés aussi.
      for (const path of ["/inbox?view=open", "/inbox?view=open&priority=normal", `/c/WS-${number}`]) {
        const response = await tab.goto(path);
        expect(response?.status(), path).toBe(200);
        if (path.includes("priority=")) {
          await expect(tab.locator(".chip")).toHaveCount(1);
          await tab.locator(".tri > summary").click();
          await expect(tab.locator("#priority-filter")).toBeVisible();
        }
        const results = await new AxeBuilder({ page: tab })
          .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
          .analyze();
        expect(results.violations.map((v) => `${language} ${colorScheme} ${path} : ${v.id} (${v.nodes.length})`)).toEqual([]);
        expect(results.passes.length, "axe a bien analysé la page").toBeGreaterThan(10);
      }
      await context.close();
    }
  }
  // Aide des raccourcis ouverte (dialogue modal) : une langue et un thème suffisent.
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto("/inbox?view=open");
  await tab.locator(".profile-menu > summary").click();
  await tab.getByRole("button", { name: "Raccourcis clavier" }).click();
  await expect(tab.locator("#shortcuts-help")).toBeVisible();
  const open = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(open.violations.map((v) => `aide ouverte : ${v.id} (${v.nodes.length})`)).toEqual([]);
  await context.close();
  // Palette de commandes ouverte (Ctrl K), puis filtrée : français et arabe, thème clair et sombre.
  for (const language of ["fr", "ar"]) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme });
      await tab.goto(`/c/WS-${number}`);
      await tab.keyboard.press("Control+k");
      await expect(tab.locator("#palette")).toBeVisible();
      for (const typed of ["", "p"]) {
        if (typed) await tab.locator("#palette-input").fill(typed);
        const palette = await new AxeBuilder({ page: tab })
          .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"])
          .analyze();
        expect(palette.violations.map((v) => `palette ${language} ${colorScheme} « ${typed} » : ${v.id} (${v.nodes.length})`)).toEqual([]);
      }
      await context.close();
    }
  }
});

test("ac_p1_t8d_four_zones_side_by_side", async ({ browser }, info) => {
  // Écran en quatre zones à 1440 px, sur la page d'une conversation : vues, liste, conversation, détails côte à côte
  // dans cet ordre (inversé en arabe, RTL), sans défilement horizontal ; la page ne défile pas, chaque zone défile seule.
  seedInbox();
  const number = sql("SELECT number FROM conversations WHERE subject = 'Horaires du vendredi décalés'");
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language, width: 1440 });
    await tab.goto(`/c/WS-${number}?view=open`);
    const boxes = await tab.evaluate(() => {
      const box = (selector: string) => {
        const r = (document.querySelector(selector) as HTMLElement).getBoundingClientRect();
        return { start: r.x, end: r.x + r.width, top: r.y, height: r.height };
      };
      const root = document.documentElement;
      return {
        volet: box("#volet"),
        main: box("main#main"),
        entete: box("main#main .conv-header"),
        fil: box("#fil"),
        saisie: box("main#main .saisie"),
        fiche: box("#fiche"),
        scrollWidth: root.scrollWidth,
        clientWidth: root.clientWidth,
        scrollHeight: root.scrollHeight,
        innerHeight: window.innerHeight,
      };
    });
    // P1-T22b : la liste, la demande en un seul flux, puis le panneau.
    const zones = [boxes.volet, boxes.entete, boxes.fiche];
    for (const [a, b] of [[0, 1], [1, 2]]) {
      const [first, second] = language === "ar" ? [zones[b], zones[a]] : [zones[a], zones[b]];
      expect(first.end, `${language} : zone ${a} avant zone ${b}`).toBeLessThanOrEqual(second.start + 1);
    }
    // Les zones partent du haut de la fenêtre, sans marge (P1-T21b).
    for (const zone of zones) expect(Math.abs(zone.top), `${language} : même hauteur de départ`).toBeLessThanOrEqual(1);
    // Le flux : en-tête, conversation, champ, l'un sous l'autre dans la même colonne ; le champ est au bas de la fenêtre.
    const flux = [boxes.entete, boxes.fil, boxes.saisie];
    for (const [i, part] of flux.entries()) {
      expect(Math.abs(part.start - boxes.entete.start) + Math.abs(part.end - boxes.entete.end), language).toBeLessThanOrEqual(2);
      const above = flux[i - 1];
      if (above) expect(Math.abs(part.top - (above.top + above.height)), `${language} : partie ${i}`).toBeLessThanOrEqual(1);
    }
    expect(Math.abs(boxes.saisie.top + boxes.saisie.height - boxes.innerHeight), language).toBeLessThanOrEqual(1);
    expect(boxes.scrollWidth, language).toBeLessThanOrEqual(boxes.clientWidth);
    expect(boxes.scrollHeight, `${language} : la page ne défile pas, les zones oui`).toBeLessThanOrEqual(boxes.innerHeight);
    await expect(tab.locator("main#main h1")).toHaveText("Horaires du vendredi décalés");
    await expect(tab.locator(".conv-contact")).toHaveText("Imam Youssef");
    await expect(tab.locator(".conversation[aria-current=true]")).toHaveCount(1);
    await context.close();
  }
});

// P1-T22b (DIRECTION §2) : une seule police pour toute la demande ; un seul bouton plein ; le panneau est ouvert sur un
// grand écran, se replie et s'en souvient, et la touche « p » le rouvre ; à 390 px il est replié et rien ne déborde.
test("ac_p1_t22_one_filled_button_and_remembered_panel", async ({ browser }, info) => {
  seedInbox();
  const number = sql("SELECT number FROM conversations WHERE subject = 'Horaires du vendredi décalés'");
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language, width: 1440 });
    await tab.goto(`/c/WS-${number}?view=open`);
    const look = await tab.evaluate(() => {
      const font = (selector: string) => getComputedStyle(document.querySelector(selector) as Element).fontFamily;
      // Plein = fond de la couleur d'action (lapis), jeton lu sur un élément témoin.
      const probe = document.createElement("i");
      probe.style.backgroundColor = "var(--action)";
      document.body.append(probe);
      const lapis = getComputedStyle(probe).backgroundColor;
      probe.remove();
      const filled = Array.from(document.querySelectorAll("main#main :is(button, summary, a)")).filter(
        (b) => b.checkVisibility() && getComputedStyle(b).backgroundColor === lapis,
      );
      return {
        contact: font("#fil .message-inbound .bubble"),
        us: font(".saisie .reply textarea"),
        filled: filled.map((b) => b.textContent?.trim()),
      };
    });
    expect(look.contact, language).toMatch(/^"?Readex Pro/);
    expect(look.us, language).toMatch(/^"?Readex Pro/);
    expect(look.filled, `${language} : un seul bouton plein`).toHaveLength(1);
    expect(look.filled[0], language).toBe(language === "ar" ? "إرسال" : "Envoyer");
    const panel = tab.locator("#fiche");
    await expect(panel).toHaveAttribute("open", "");
    await panel.locator("> summary").click();
    await expect(panel).not.toHaveAttribute("open", "");
    await tab.reload();
    await expect(panel).not.toHaveAttribute("open", "");
    await tab.locator("body").press("p");
    await expect(tab.locator("#triage-priority")).toBeFocused();
    await expect(tab.locator("#fiche")).toHaveAttribute("open", "");
    await context.close();
  }
  const { context, tab } = await signedInTab(browser, info, { language: "fr", width: 390 });
  await tab.goto(`/c/WS-${number}?view=open`);
  const stack = await tab.evaluate(() => {
    const r = (s: string) => (document.querySelector(s) as Element).getBoundingClientRect();
    return { fil: r("#fil"), saisie: r(".saisie"), scroll: document.documentElement.scrollWidth, width: innerWidth };
  });
  await expect(tab.locator("#fiche")).not.toHaveAttribute("open", "");
  expect(stack.fil.bottom).toBeLessThanOrEqual(stack.saisie.top + 1);
  expect(stack.scroll).toBeLessThanOrEqual(stack.width);
  await context.close();
});

test("ac_p1_t8d_row_fully_clickable", async () => {
  // Lien étiré : un clic près du bord de fin de la ligne, loin du texte du lien, ouvre la conversation.
  seedInbox();
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.goto("/inbox?view=open");
  const row = page.locator("li.conversation", { hasText: "Horaires du vendredi décalés" });
  const box = await row.boundingBox();
  expect(box).not.toBeNull();
  const link = row.getByRole("link");
  await expect(link).toHaveCount(1);
  const linkBox = await link.boundingBox();
  const x = (box?.x ?? 0) + (box?.width ?? 0) - 6;
  const y = (box?.y ?? 0) + (box?.height ?? 0) / 2;
  expect(x, "le clic tombe hors du texte du lien").toBeGreaterThan((linkBox?.x ?? 0) + (linkBox?.width ?? 0));
  await page.mouse.click(x, y);
  await page.waitForURL(/\/c\/WS-\d+(\?|$)/);
  await expect(page.getByRole("heading", { level: 1 })).toHaveText("Horaires du vendredi décalés");
  await expect(page.locator("main#main")).toContainText("Horaires du vendredi décalés");
});

test("ac_p1_t8d_no_overflow_at_390px", async ({ browser }, info) => {
  // Fenêtre de 390 px : les zones s'empilent et rien ne déborde (pas de défilement horizontal), en français et en arabe.
  seedInbox();
  const number = sql("SELECT number FROM conversations WHERE subject = 'Horaires du vendredi décalés'");
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language, width: 390 });
    for (const path of ["/inbox?view=open", `/c/WS-${number}`]) {
      await tab.goto(path);
      const widths = await tab.evaluate(() => ({ scroll: document.documentElement.scrollWidth, client: document.documentElement.clientWidth }));
      expect(widths.scroll, `${language} ${path}`).toBeLessThanOrEqual(widths.client);
    }
    // P1-T21b : au téléphone, l'inbox montre la file en plein écran, la navigation au-dessus de la liste.
    await tab.goto("/inbox?view=open");
    const stacked = await tab.evaluate(() => {
      const [views, list] = [".rail", ".conversations"].map((name) => (document.querySelector(name) as HTMLElement).getBoundingClientRect());
      return list.top >= views.bottom - 1 && list.width >= 370;
    });
    expect(stacked, "la liste passe sous la navigation, sur toute la largeur").toBe(true);
    await context.close();
  }
});

test("ac_p2_t12_nothing_read_is_kept_on_the_phone_e2e", async ({ browser }, info) => {
  // AC-INBOX-17 : après la file et une demande lues avec le service worker actif, l'appareil n'a gardé aucune des deux.
  seedInbox();
  const number = sql("SELECT number FROM conversations WHERE subject = 'Horaires du vendredi décalés'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr", width: 390 });
  await tab.goto("/inbox?view=open");
  await tab.evaluate(() => navigator.serviceWorker.ready.then(() => undefined));
  for (const path of ["/inbox?view=open", `/c/WS-${number}`]) {
    expect((await tab.goto(path))?.fromServiceWorker(), path).toBe(true);
  }
  await expect(tab.getByRole("heading", { level: 1 })).toHaveText("Horaires du vendredi décalés");
  const kept = await tab.evaluate(async () => {
    const names = await caches.keys();
    const requests = await Promise.all(names.map(async (name) => (await caches.open(name)).keys()));
    return requests.flat().map((request) => new URL(request.url).pathname).sort();
  });
  expect(kept).toEqual(["/offline", "/static/waqf-fonts.css", "/static/waqf.css"]);
  await context.close();
});

// P2-T12b : au téléphone, la navigation tient sur une ligne (elle en prenait trois) ; le reste est derrière « Menu », au
// clavier comme au doigt, en français, en arabe et en anglais, de 320 à 390 px.
test("ac_p2_t12_phone_navigation_is_one_row", async ({ browser }, info) => {
  test.setTimeout(90_000); // sept écrans, chacun sur quatre pages
  seedInbox();
  const number = sql("SELECT number FROM conversations WHERE subject = 'Horaires du vendredi décalés'");
  for (const [language, colorScheme, width] of [
    ["fr", "light", 360], ["ar", "light", 360], ["fr", "dark", 390], ["ar", "dark", 390], ["en", "light", 320], ["fr", "light", 320], ["ar", "light", 320],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    for (const path of ["/inbox?view=open", `/c/WS-${number}?view=open`, "/admin", "/responses"]) {
      const where = `${language} ${width} ${path}`;
      await tab.goto(path);
      const bar = await tab.evaluate(() => {
        const box = (e: Element) => e.getBoundingClientRect();
        const seen = [...document.querySelectorAll(".rail :is(a, button, summary)")].filter((e) => e.checkVisibility());
        return {
          high: box(document.querySelector(".rail")!).height,
          rows: new Set(seen.map((e) => Math.round(box(e).top + box(e).height / 2))).size,
          outside: seen.filter((e) => box(e).left < 0 || box(e).right > innerWidth || e.scrollWidth > e.clientWidth + 4).map((e) => e.id),
          small: seen.filter((e) => box(e).width < 40 || box(e).height < 44).map((e) => e.id),
          page: document.documentElement.scrollWidth <= innerWidth,
        };
      });
      expect(bar.high, where).toBeLessThanOrEqual(60);
      expect(bar, where).toMatchObject({ rows: 1, outside: [], small: [], page: true });
      // « Menu » porte la marque de l'endroit quand la page ouverte y est rangée.
      const button = tab.locator("#rail-menu");
      const marked = await button.evaluate((e) => getComputedStyle(e).backgroundColor !== "rgba(0, 0, 0, 0)");
      expect(marked, `${where} : marque`).toBe(["/admin", "/responses"].includes(path));
      if (marked) continue; // le même menu : ouvert une fois sur la file, une fois sur une demande
      const menu = tab.locator("#rail-plus");
      await expect(menu, where).toBeHidden();
      await button.press("Enter");
      await expect(menu, where).toBeInViewport({ ratio: 1 });
      await expect(menu.locator("a[href='/responses']"), where).toBeVisible();
      await expect(menu.locator("#reglages"), where).toBeVisible();
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${where} : ${v.id}`)).toEqual([]);
      // Le profil s'ouvre dans le menu ; Échap ferme l'un, puis l'autre, et le focus revient au bouton.
      const profile = menu.locator(".profile-menu > summary");
      await profile.press("Enter");
      await expect(menu.locator(".profile-choices button").last(), where).toBeVisible();
      await tab.keyboard.press("Escape");
      await expect(menu.locator(".profile-choices"), where).toBeHidden();
      await expect(menu, where).toBeVisible();
      await tab.keyboard.press("Escape");
      await expect(menu, where).toBeHidden();
      await expect(button, where).toBeFocused();
    }
    // Un clic à côté ferme.
    await tab.goto("/inbox?view=open");
    await tab.locator("#rail-menu").click();
    await tab.mouse.click(width / 2, 880);
    await expect(tab.locator("#rail-plus")).toBeHidden();
    // La relecture en arrière-plan de la file ne ferme pas le menu ouvert.
    await tab.locator("#rail-menu").click();
    const reread = await liveRead(tab, "volet");
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await reread();
    await expect(tab.locator("#rail-plus")).toBeVisible();
    // La palette ouverte au clavier depuis le menu rend le focus à « Menu », profil replié.
    await tab.locator(".profile-menu > summary").press("Enter");
    await tab.keyboard.press("Control+k");
    await expect(tab.locator("#palette")).toBeVisible();
    await tab.keyboard.press("Escape");
    await expect(tab.locator("#rail-menu")).toBeFocused();
    await expect(tab.locator(".profile-menu")).not.toHaveAttribute("open", "");
    // En absence, la marque tient sur la même ligne, liste dépliée comprise.
    sql("UPDATE agents SET available = false");
    await tab.goto(`/c/WS-${number}?view=open`);
    await tab.locator("#volet-fold").click();
    sql("UPDATE agents SET available = true");
    await expect(tab.locator(".rail-menu-absent")).toBeInViewport({ ratio: 1 });
    expect((await tab.locator(".rail").boundingBox())!.height).toBeLessThanOrEqual(60);
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await tab.locator("#rail-menu").click();
    await tab.locator("#rail-plus a[href='/responses']").click();
    await tab.waitForURL("**/responses");
    // Fenêtre élargie menu ouvert (téléphone tourné) : il se ferme, la navigation complète revient.
    await tab.locator("#rail-menu").click();
    await tab.setViewportSize({ width: 900, height: 500 });
    await expect(tab.locator("#rail-menu")).toBeHidden();
    await expect.poll(() => tab.locator("#rail-plus").evaluate((e) => e.matches(":popover-open"))).toBe(false);
    await expect(tab.locator("#reglages")).toBeVisible();
    expect(errors, language).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t8d_stylesheet_applies_under_csp", async ({ browser }, info) => {
  // La feuille de style est réellement appliquée sous la CSP stricte (pas de style en ligne) : aucune violation.
  seedInbox();
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const problems: string[] = [];
  tab.on("console", (msg) => {
    if (msg.type() === "error" || msg.type() === "warning") problems.push(`${msg.type()}: ${msg.text()}`);
  });
  await tab.addInitScript(() => {
    document.addEventListener("securitypolicyviolation", (e) => console.error(`violation CSP : ${e.violatedDirective} (${e.blockedURI})`));
  });
  const sheet = tab.waitForResponse((r) => r.url().endsWith("/static/waqf.css"));
  await tab.goto("/inbox?view=open");
  expect((await sheet).status()).toBe(200);
  const computed = await tab.evaluate(() => {
    const row = document.querySelector("li.conversation") as HTMLElement;
    const link = row.querySelector("a") as HTMLElement;
    return {
      position: getComputedStyle(row).position,
      stretched: getComputedStyle(link, "::after").position,
      screen: getComputedStyle(document.querySelector(".screen") as HTMLElement).display,
      font: getComputedStyle(document.body).fontFamily,
    };
  });
  expect(computed).toMatchObject({ position: "relative", stretched: "absolute", screen: "grid" });
  expect(computed.font).toContain("Readex Pro");
  expect(computed.font).toContain("system-ui");
  expect(problems).toEqual([]);
  await context.close();
});

test("ac_p1_t21_volet_folds_and_remembers", async ({ browser }, info) => {
  // P1-T22c : la liste est ouverte dès 992 px, se replie derrière la navigation de 88 px, qui garde ses comptes (bouton ou
  // touche « [ », aussi tapée AltGr+5 en AZERTY), garde ce choix au rechargement, et passe derrière un bouton au téléphone.
  seedInbox();
  const number = sql("SELECT number FROM conversations WHERE subject = 'Horaires du vendredi décalés'");
  const width = (tab: Page) => async () => (await tab.locator("#volet").boundingBox())?.width;
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language, width: 1440 });
    await tab.goto(`/c/WS-${number}?view=open`);
    const fold = tab.locator("#volet-fold");
    await expect.poll(width(tab), `${language} : ouvert`).toBe(404);
    await expect(tab.locator(".conversation[aria-current=true]")).toBeVisible();
    await fold.click();
    await expect(fold).toHaveAttribute("aria-expanded", "false");
    await expect.poll(width(tab), `${language} : replié`).toBe(88);
    await expect(tab.locator("#view-mine .count")).toBeVisible();
    await expect(tab.locator(".conversation").first()).toBeHidden();
    await tab.reload();
    await expect.poll(width(tab), `${language} : choix gardé`).toBe(88);
    await tab.locator("body").press("[");
    await expect.poll(width(tab), `${language} : touche [`).toBe(404);
    await expect(tab.locator("#volet-fold")).toBeFocused();
    await tab.locator("main#main").click({ position: { x: 5, y: 5 } });
    await tab.keyboard.press("Control+Alt+[");
    await expect.poll(width(tab), `${language} : [ tapé avec AltGr`).toBe(88);
    const widths = await tab.evaluate(() => ({ scroll: document.documentElement.scrollWidth, client: document.documentElement.clientWidth }));
    expect(widths.scroll).toBeLessThanOrEqual(widths.client);
    await context.close();
  }
  const { context, tab } = await signedInTab(browser, info, { language: "fr", width: 1100 });
  await tab.goto(`/c/WS-${number}?view=open`);
  await expect.poll(width(tab), "1100 px : ouvert par défaut").toBe(404);
  await tab.setViewportSize({ width: 800, height: 800 });
  await tab.reload();
  await expect.poll(width(tab), "800 px : replié par défaut").toBe(88);
  // Rouverte à la main, rien ne déborde du champ ; sans demande ouverte, la liste est toujours là, même ce choix fait.
  await tab.setViewportSize({ width: 770, height: 800 });
  await tab.keyboard.press("[");
  await expect.poll(width(tab)).toBe(404);
  expect(await tab.locator(".saisie").evaluate((e) => e.scrollWidth <= e.clientWidth), "champ à 770 px").toBe(true);
  await tab.locator("#volet-fold").click();
  await tab.goto("/inbox?view=open");
  await expect(tab.locator(".conversation").first()).toBeVisible();
  // L'aide des raccourcis s'ouvre aussi sur une fenêtre étroite (un dialogue dans une zone cachée figeait la page).
  await tab.setViewportSize({ width: 700, height: 800 });
  await tab.keyboard.press("?");
  await expect(tab.locator("#shortcuts-help")).toBeVisible();
  await tab.keyboard.press("Escape");
  await expect(tab.locator("#rail-menu")).toBeVisible();
  // Fenêtre large et basse (portable zoomé) : la navigation tient, la page ne défile pas.
  await tab.setViewportSize({ width: 910, height: 433 });
  expect(await tab.evaluate(() => document.documentElement.scrollHeight <= innerHeight)).toBe(true);
  await expect(tab.locator(".profile-menu > summary")).toBeInViewport({ ratio: 1 });
  await tab.goto(`/c/WS-${number}?view=open`);
  await tab.setViewportSize({ width: 390, height: 800 });
  await tab.reload();
  await expect(tab.locator(".conversation").first()).toBeHidden();
  await expect(tab.locator("main#main h1")).toBeInViewport();
  await tab.locator("#volet-fold").click();
  await expect(tab.locator(".conversation").first()).toBeVisible();
  await expect.poll(width(tab), "390 px : plein écran").toBe(390);
  await context.close();
});

test("ac_p1_t22_navigation_tabs_and_menus", async ({ browser }, info) => {
  // P1-T22c : navigation, onglets, « Trier et filtrer » et profil, au clavier, en français et en arabe, clair et
  // sombre : chaque menu tient dans la fenêtre, se ferme avec Échap et rend le focus ; la palette ouvre un onglet rangé.
  seedInbox();
  for (const language of ["fr", "ar"]) {
    for (const [colorScheme, width, height] of [["light", 1440, 900], ["dark", 1280, 529], ["light", 390, 800]] as const) {
      const where = `${language} ${width}`;
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
      await tab.setViewportSize({ width, height });
      const errors: string[] = [];
      tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
      tab.on("pageerror", (err) => errors.push(err.message));
      await tab.goto("/inbox?view=mine");
      await tab.locator("#view-open").press("Enter");
      await tab.waitForURL(/view=open/);
      await tab.locator("#tab-pending").press("Enter");
      await tab.waitForURL(/view=pending/);
      await expect(tab.locator("#tab-pending")).toHaveAttribute("aria-current", "page");
      await expect(tab.locator("#view-open")).toHaveAttribute("aria-current", "true");
      for (const menu of [".tri", ".profile-menu"]) {
        if (menu === ".profile-menu") await openRailMenu(tab);
        const summary = tab.locator(`${menu} > summary`);
        await summary.focus();
        await tab.keyboard.press("Enter");
        const body = tab.locator(`${menu} > :not(summary)`);
        await expect(body, `${where} ${menu}`).toBeInViewport({ ratio: 1 });
        const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
        expect(results.violations.map((v) => `${where} ${menu} : ${v.id}`)).toEqual([]);
        await tab.keyboard.press("Escape");
        await expect(body, `${where} ${menu}`).toBeHidden();
        await expect(summary, `${where} ${menu}`).toBeFocused();
      }
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), where).toBe(true);
      await tab.keyboard.press("Control+k");
      await tab.locator('#palette-view-mine-snoozed').click();
      await tab.waitForURL(/view=mine-snoozed/);
      await expect(tab.locator("#tab-mine-snoozed")).toHaveAttribute("aria-current", "page");
      expect(errors, where).toEqual([]);
      await context.close();
    }
  }
});

test("ac_p1_t21_fonts_applied_without_external_request", async ({ browser }, info) => {
  // P1-T21a : Readex Pro (l'outil) est réellement chargée, en latin et en arabe, depuis l'application et sous la CSP stricte ;
  // Plex Mono (les touches) se charge aussi ; la page ne demande rien à un autre site.
  seedInbox();
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    const origin = new URL(info.project.use.baseURL as string).origin;
    const foreign: string[] = [];
    const problems: string[] = [];
    tab.on("request", (r) => {
      if (!r.url().startsWith(origin) && !r.url().startsWith("data:")) foreign.push(r.url());
    });
    tab.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") problems.push(`${msg.type()}: ${msg.text()}`);
    });
    await tab.goto("/inbox?view=open");
    const loaded = await tab.evaluate(async (language) => {
      await document.fonts.ready;
      const keys = await document.fonts.load('400 11px "Plex Mono"', "Ctrl K");
      return {
        family: getComputedStyle(document.body).fontFamily,
        weight: getComputedStyle(document.body).fontWeight,
        tool: document.fonts.check(`350 14px "Readex Pro"`, language === "ar" ? "الطلبات" : "Boîte"),
        keys: keys.length,
        faces: [...document.fonts].filter((f) => f.status === "loaded").map((f) => f.family.replaceAll('"', "")),
      };
    }, language);
    expect(loaded.family, language).toContain("Readex Pro");
    expect(loaded.weight, language).toBe("400");
    expect(loaded.tool, language).toBe(true);
    expect(loaded.faces, language).toEqual(expect.arrayContaining(["Readex Pro", "Plex Mono"]));
    expect(loaded.keys, language).toBe(1);
    expect(foreign, language).toEqual([]);
    expect(problems, language).toEqual([]);
    await context.close();
  }
});

/** Une conversation ouverte et urgente (donc en tête de l'inbox) ; renvoie son numéro. Données inventées. */
test("ac_p1_t8e_icon_buttons_have_names", async ({ browser }, info) => {
  // P1-T8e : un bouton réduit à une icône garde un nom lisible par un lecteur d'écran et une infobulle ; chaque
  // icône de la page est réellement dessinée (le fichier d'icônes est chargé, le symbole existe).
  seedInbox();
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    const sprite = tab.waitForResponse((r) => r.url().endsWith("/static/waqf-icons.svg"));
    await tab.goto("/inbox?view=open");
    expect((await sprite).status(), language).toBe(200);
    await tab.locator("li.conversation a").first().click();
    await tab.locator(".conv-header h1").waitFor();
    const found = await tab.evaluate(async () => {
      const text = await (await fetch("/static/waqf-icons.svg")).text();
      const uses = [...document.querySelectorAll("use")].map((u) => u.getAttribute("href") ?? "");
      return {
        buttons: [...document.querySelectorAll(".icon-button")].map((b) => ({
          id: b.id,
          name: (b.getAttribute("aria-label") ?? b.textContent ?? "").trim(),
          title: b.getAttribute("title") ?? "",
        })),
        uses: uses.length,
        missing: uses.filter((href) => !href.startsWith("/static/waqf-icons.svg#") || !text.includes(`id="${href.split("#")[1]}"`)),
        decorative: [...document.querySelectorAll("svg.icon")].every((s) => s.getAttribute("aria-hidden") === "true"),
        // « Menu » n'existe à l'écran qu'au téléphone (P2-T12b) ; « Demander » est fermé tant qu'on ne l'ouvre pas (P1-T25) ; la note, derrière son onglet, est vue ensuite.
        drawn: [...document.querySelectorAll("svg.icon")].filter((s) => !s.closest("#rail-menu, #parole, #panneau-note")).every((s) => (s as SVGSVGElement).getBBox().width > 0),
      };
    });
    expect(found.buttons.length, language).toBeGreaterThanOrEqual(2);
    for (const button of found.buttons) {
      expect(button.name, `${language} ${button.id}`).not.toBe("");
      expect(button.title, `${language} ${button.id}`).not.toBe("");
    }
    expect(found.uses, language).toBeGreaterThanOrEqual(8);
    expect(found.missing, language).toEqual([]);
    expect(found.decorative, language).toBe(true);
    expect(found.drawn, language).toBe(true);
    // La note interne, une fois son onglet ouvert (P1-T31).
    await tab.locator("#onglet-note").click();
    const noted = await tab.locator("#panneau-note svg.icon").evaluateAll((all) => all.map((s) => (s as SVGSVGElement).getBBox().width > 0));
    expect(noted, language).toEqual([true, true]);
    await context.close();
  }
});

test("ac_p1_t8e_ornaments_are_decorative", async ({ browser }, info) => {
  // P1-T8e : les ornements (treillis au pied de la navigation, étoile de l'écran vide) sont
  // cachés aux lecteurs d'écran, ne prennent jamais un clic et se dessinent sous la CSP stricte, dans les deux sens.
  seedInbox();
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    const problems: string[] = [];
    tab.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") problems.push(`${msg.type()}: ${msg.text()}`);
    });
    await tab.goto("/inbox?view=open");
    const empty = await tab.evaluate(() =>
      [".lattice", ".empty-hint svg"].map((selector) => {
        const svg = document.querySelector(selector) as SVGSVGElement | null;
        const box = svg?.getBoundingClientRect();
        return {
          selector,
          hidden: svg?.getAttribute("aria-hidden"),
          clicks: svg ? getComputedStyle(svg).pointerEvents : "",
          drawn: (box?.width ?? 0) >= 48 && (box?.height ?? 0) >= 48,
          inside: (box?.right ?? 9999) <= window.innerWidth && (box?.left ?? -1) >= 0,
        };
      }),
    );
    for (const ornament of empty) expect(ornament, language).toMatchObject({ hidden: "true", clicks: "none", drawn: true, inside: true });
    // Le profil, au pied de la colonne sur le treillis, reçoit bien le clic ; la palette est dedans (P1-T29).
    await tab.locator(".profile-menu > summary").click();
    await tab.locator("#palette-open").click();
    await expect(tab.locator("#palette")).toBeVisible();
    await tab.keyboard.press("Escape");
    await tab.locator("li.conversation a").first().click();
    await tab.locator(".conv-header h1").waitFor();
    const thread = await tab.evaluate(() => ({
      days: document.querySelectorAll(".thread .day").length,
      stars: document.querySelectorAll(".day svg").length,
    }));
    expect(thread.days, language).toBeGreaterThanOrEqual(1);
    expect(thread.stars, language).toBe(0); // P1-T21c : séparateur de jour en texte seul, sans étoile
    expect(problems, language).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t8e_targets_at_least_24px", async ({ browser }, info) => {
  // WCAG 2.2, critère 2.5.8 : toute cible de l'écran (bouton, lien de vue, liste, case) mesure au moins 24 px de côté.
  // Les liens dans une phrase sont exemptés par le critère : on ne mesure que les commandes de l'écran.
  seedInbox();
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto("/inbox?view=open");
  await tab.locator("li.conversation a").first().click();
  await tab.locator(".conv-header h1").waitFor();
  const small = await tab.evaluate(() =>
    [...document.querySelectorAll(".screen :is(button, select, textarea, input:not([type=hidden]), .rail a, .liste-tete a, .liste-onglets a, summary)")]
      .map((e) => ({ e, box: e.getBoundingClientRect() }))
      .filter(({ e, box }) => e.checkVisibility({ contentVisibilityAuto: true }) && box.width > 0 && (box.width < 24 || box.height < 24))
      .map(({ e, box }) => `${e.tagName} ${e.id || e.className} ${Math.round(box.width)}x${Math.round(box.height)}`),
  );
  expect(small).toEqual([]);
  const sizes = await tab.evaluate(() => ({
    icon: (document.querySelector(".conv-actions .icon-button") as HTMLElement).getBoundingClientRect().height,
    action: (document.querySelector(".conv-actions .btn-2") as HTMLElement).getBoundingClientRect().height,
    ground: getComputedStyle(document.querySelector(".screen") as HTMLElement).backgroundColor,
    volet: getComputedStyle(document.querySelector("#volet") as HTMLElement).backgroundColor,
  }));
  expect(sizes.icon).toBeGreaterThanOrEqual(28);
  expect(sizes.action, "geste de statut d'au moins 34 px (DIRECTION §5, P1-T22a)").toBeGreaterThanOrEqual(34);
  expect(sizes.ground, "le volet de nuit se détache du papier (P1-T21b)").not.toBe(sizes.volet);
  await context.close();
});
