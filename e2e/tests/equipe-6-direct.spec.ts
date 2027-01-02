// Temps réel : ce qu'un collègue change, coupures du réseau, gestes qui se croisent.
// L'administrateur est celui qu'a enrôlé enrolment.spec.ts. Les essais se suivent : ils partagent sa page.
import { createHash } from "node:crypto";
import AxeBuilder from "@axe-core/playwright";
import fs from "node:fs";
import path from "node:path";
import { type Page, expect, test } from "@playwright/test";
import { asAdmin, consoleErrors, laptop, page, problems, readable, replyableConversation, signedInTab, sql } from "../equipe";

asAdmin();

/** File vidée des demandes des tests précédents : une demande qui arrive paraît sur la première page (50 lignes), quel que
 * soit le nombre de tests joués avant. */
function emptyQueue() {
  sql("UPDATE conversations SET status = 'resolved', status_by_kind = 'system', status_since = now() WHERE status = 'open'");
}

/** Même hauteur, assez large pour que le panneau d'une demande soit ouvert d'office (P1-T22c : dès 1360 px). */
const wideLaptop = { width: 1440, height: 529 };

test("ac_p1_t8c_list_beside_a_request_keeps_its_view_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E3) : demande ouverte sans `?view=` (depuis la recherche ou l'historique) : la file montre
  // « Toutes ouvertes » et la garde après un changement en direct ; un filtre illisible n'empêche pas la relecture.
  emptyQueue();
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const errors = consoleErrors(tab);
  for (const query of ["", "?priority=nimporte"]) {
    const number = replyableConversation(`Vue gardée ${query}`);
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${number}${query}`);
    expect((await stream).status()).toBe(200);
    await expect(tab.locator("#tab-open")).toHaveAttribute("aria-current", "page");
    const arrived = replyableConversation(`Arrivée ${query}`);
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${arrived}`);
    await expect(tab.locator(`#volet a[href="/c/WS-${arrived}?view=open"]`)).toHaveCount(1, { timeout: 5_000 });
    await expect(tab.locator("#tab-open")).toHaveAttribute("aria-current", "page");
  }
  expect(errors).toEqual([]);
  await context.close();
});

test("ac_p1_t8c_realtime_two_browsers", async ({ browser }, info) => {
  // AC-INBOX-1 (P1-T8c) : un changement fait dans un autre navigateur (priorité passée à « urgente », écrite par
  // l'application) et une demande arrivée (`NOTIFY conv_changed`, comme au COMMIT de la réception) apparaissent dans la
  // file d'un agent connecté en moins de 2 s, sans recharger la page (marque posée dans `window` gardée) : sur l'inbox,
  // puis dans la file à côté d'une demande ouverte, où la ligne de la demande reste marquée, le brouillon reste et le
  // volet garde son état. Français et arabe, console sans erreur.
  emptyQueue();
  const arrive = (subject: string) => {
    const number = replyableConversation(subject);
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    return number;
  };
  for (const language of ["fr", "ar"]) {
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto("/inbox?view=unassigned");
    expect((await stream).status()).toBe(200);
    await tab.evaluate(() => Object.assign(window, { waqfMarque: "même page" }));
    const kept = () => tab.evaluate(() => (window as unknown as { waqfMarque?: string }).waqfMarque);
    const first = arrive(`Arrivée en direct ${language} ${Date.now()}`);
    await expect(tab.locator(`#volet a[href^="/c/WS-${first}?"]`)).toHaveCount(1, { timeout: 2000 });
    // Dans un autre navigateur : la priorité passe à « urgente » par la page de la demande.
    const elsewhere = await signedInTab(browser, info, { language: "fr" });
    await elsewhere.tab.goto(`/c/WS-${first}`);
    await elsewhere.tab.locator("#triage-priority").selectOption("urgent");
    await elsewhere.tab.locator("form", { has: elsewhere.tab.locator("#triage-priority") }).locator("button[data-save]").click();
    await expect(elsewhere.tab.locator("#triage-status")).toHaveText("Enregistré.");
    await elsewhere.context.close();
    const row = tab.locator(".conversation", { has: tab.locator(`a[href^="/c/WS-${first}?"]`) });
    await expect(row.locator(".mark-priority")).toHaveCount(1, { timeout: 2000 });
    expect(await kept()).toBe("même page");
    // À côté d'une demande ouverte : la file suit, la page de la demande ne bouge pas.
    const open = replyableConversation(`Demande ouverte ${language}`);
    const again = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${open}?view=unassigned`);
    expect((await again).status()).toBe(200);
    await tab.evaluate(() => Object.assign(window, { waqfMarque: "même page" }));
    await tab.locator("#reply-body").fill(`Brouillon ${language}`);
    const fold = tab.locator("#volet-fold");
    const expanded = await fold.getAttribute("aria-expanded");
    const title = await tab.title();
    const second = arrive(`Arrivée à côté ${language} ${Date.now()}`);
    await expect(tab.locator(`#volet a[href^="/c/WS-${second}?"]`)).toHaveCount(1, { timeout: 2000 });
    await expect(tab.locator(`#volet .conversation[aria-current="true"] a[href^="/c/WS-${open}?"]`)).toHaveCount(1);
    await expect(tab.locator("#volet .conversation[aria-current]")).toHaveCount(1);
    await expect(fold).toHaveAttribute("aria-expanded", expanded ?? "");
    expect(await tab.title()).toBe(title);
    await expect(tab.locator("#reply-body")).toHaveValue(`Brouillon ${language}`);
    expect(await kept()).toBe("même page");
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t8c_open_request_live", async ({ browser }, info) => {
  // AC-INBOX-1 (P1-T8c2) : la demande ouverte se relit seule, sans recharger la page (marque posée dans `window`
  // gardée), en moins de 2 s : un message reçu paraît et s'annonce ; une priorité changée ailleurs paraît dans le
  // panneau ; le champ vide suit la nouvelle version (l'envoi passe, sans faux refus). Un brouillon commencé reste
  // intact quand un collègue ajoute une note, et garde sa version : son envoi est refusé comme périmé (AC-COLLAB-1) ;
  // de même pour un choix du panneau pas encore enregistré. Les refus affichés survivent aux relectures suivantes.
  // Français et arabe, console sans erreur.
  const texts = [
    ["fr", "Nouveau message dans cette demande.", "Réponse mise en file d'envoi.", "La demande a changé", "La conversation a changé"],
    ["ar", "رسالة جديدة في هذا الطلب.", "وُضع الرد في قائمة الإرسال.", "تغيّر الطلب", "تغيّرت المحادثة"],
  ];
  for (const [language, arrived, queued, stale, triageStale] of texts) {
    const number = replyableConversation(`Demande en direct ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.setViewportSize(wideLaptop);
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${number}`);
    expect((await stream).status()).toBe(200);
    await tab.evaluate(() => Object.assign(window, { waqfMarque: "même page" }));
    const kept = () => tab.evaluate(() => (window as unknown as { waqfMarque?: string }).waqfMarque);
    const title = await tab.title();
    // Un message reçu (écrit comme à la réception, puis `NOTIFY conv_changed`).
    sql(`WITH c AS (SELECT id, contact_id FROM conversations WHERE number = ${number})
         INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
         SELECT id, 'inbound', contact_id, 'Message en direct ${language}' FROM c`);
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await expect(tab.locator("article.message", { hasText: `Message en direct ${language}` })).toHaveCount(1, { timeout: 2000 });
    await expect(tab.locator("#live-news")).toHaveText(arrived);
    // Dans un autre navigateur : priorité « urgente ».
    const other = await signedInTab(browser, info, { language: "fr" });
    await other.tab.goto(`/c/WS-${number}`);
    await other.tab.locator("#triage-priority").selectOption("urgent");
    await other.tab.locator("form", { has: other.tab.locator("#triage-priority") }).locator("button[data-save]").click();
    await expect(other.tab.locator("#triage-status")).toHaveText("Enregistré.");
    await expect(tab.locator("#triage-priority")).toHaveValue("urgent", { timeout: 2000 });
    // Champ vide au moment du changement : la réponse écrite ensuite part sans refus.
    const field = tab.locator("#reply-body");
    await field.fill(`Réponse après relecture ${language}`);
    await tab.locator("form.reply .gestes button").click();
    await expect(tab.locator("#reply-status")).toHaveText(queued);
    await expect(field).toHaveValue("");
    // Brouillon commencé et priorité choisie sans l'enregistrer, puis une note du collègue : elle paraît, le brouillon
    // et le choix restent, sans annonce « nouveau message » (une note n'en est pas un).
    await tab.locator("#live-news").evaluate((zone) => zone.replaceChildren());
    await tab.locator("#triage-priority").selectOption("high");
    await field.fill(`Brouillon ${language}`);
    await field.focus();
    const note = async (text: string) => {
      await other.tab.reload();
      await other.tab.locator("#onglet-note").click();
      await other.tab.locator("#note-body").fill(text);
      await other.tab.locator(".note-form .note-bas > button").click();
      await expect(other.tab.locator("#note-status")).toHaveText("Note ajoutée.");
      await expect(tab.locator("article.message.note", { hasText: text })).toHaveCount(1, { timeout: 2000 });
    };
    await note(`Note du collègue ${language}`);
    await expect(field).toHaveValue(`Brouillon ${language}`);
    await expect(field).toBeFocused();
    await expect(tab.locator("#triage-priority")).toHaveValue("high");
    await expect(tab.locator("#live-news")).toHaveText("");
    expect(errors).toEqual([]);
    // Les refus attendus (409) s'inscrivent dans la console du navigateur : seules erreurs admises après ce point.
    // « Enregistrer » la priorité choisie avant la note est refusé ; la page relue après ce refus ne rend pas sa
    // version neuve au brouillon, dont l'envoi est refusé à son tour, texte intact.
    await tab.locator("form", { has: tab.locator("#triage-priority") }).locator("button[data-save]").click();
    await expect(tab.locator("#triage-status")).toContainText(triageStale);
    await tab.locator("form.reply .gestes button").click();
    await expect(tab.locator("#reply-status")).toContainText(stale);
    await expect(field).toHaveValue(`Brouillon ${language}`);
    // Une relecture de plus ne fait pas disparaître le refus affiché.
    await note(`Seconde note ${language}`);
    await expect(tab.locator("#reply-status")).toContainText(stale);
    await expect(tab.locator("#triage-status")).toContainText(triageStale);
    await other.context.close();
    expect(await tab.title()).toBe(title);
    expect(await kept()).toBe("même page");
    const conflict = "Failed to load resource: the server responded with a status of 409 (Conflict)";
    expect(errors).toEqual([conflict, conflict]);
    await context.close();
  }
});

test("ac_p1_t8c_word_said_during_live_read_stays_e2e", async ({ browser }, info) => {
  // Un message écrit pendant qu'une relecture de fond se fond dans la page (« La réponse n'est pas partie ») reste
  // affiché : le précédent ne revient pas à sa place. L'ordre est forcé : le message est écrit au début de la fusion.
  const number = replyableConversation("Dit pendant la relecture");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const errors = consoleErrors(tab);
  const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
  await tab.goto(`/c/WS-${number}`);
  expect((await stream).status()).toBe(200);
  const zones = ["reply-status", "triage-status", "note-status"];
  await tab.evaluate((ids) => {
    const say = (id: string, text: string) => document.getElementById(id)?.replaceChildren(text);
    for (const id of ids) say(id, "Avant");
    document.addEventListener("htmx:before:swap", (event) => {
      if ((event as CustomEvent).detail?.ctx?.live) for (const id of ids) say(id, "Pendant");
    });
    document.addEventListener("htmx:finally:request", (event) => {
      if ((event as CustomEvent).detail?.ctx?.live) document.body.dataset.relue = "oui";
    });
  }, zones);
  sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
  await expect(tab.locator("body")).toHaveAttribute("data-relue", "oui");
  for (const id of zones) await expect(tab.locator(`#${id}`)).toHaveText("Pendant");
  await expect(tab.locator("#main [hx-morph-skip-children]")).toHaveCount(0);
  expect(errors).toEqual([]);
  await context.close();
});

test("ac_p1_t8c_saved_said_despite_live_read_e2e", async ({ browser }, info) => {
  // La demande est relue en fond pendant que la page d'un geste accepté se met en place : « Enregistré. » reste dit, et la
  // page montre le geste. L'ordre est forcé : la relecture de fond n'est remise à htmx qu'au début de cette fusion.
  for (const [language, saved] of [["fr", "Enregistré."], ["ar", "تم الحفظ."]]) {
    const number = replyableConversation(`Relecture croisée ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    await tab.setViewportSize(wideLaptop);
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${number}`);
    expect((await stream).status()).toBe(200);
    await tab.evaluate(() => {
      const order: string[] = [];
      Object.assign(window, { waqfOrdre: order });
      let open = () => {};
      const merging = new Promise<void>((resolve) => (open = resolve));
      const real = window.fetch.bind(window);
      window.fetch = async (input, init) => {
        const answer = await real(input, init);
        const background = new Headers(init?.headers).has("X-Waqf-Background");
        if (!background || !String(input).startsWith("/c/") || order.length > 0) return answer;
        const text = await answer.text();
        order.push("relecture retenue");
        answer.text = () => merging.then(() => text);
        return answer;
      };
      for (const name of ["before:swap", "finally:request"]) {
        document.addEventListener(`htmx:${name}`, (event) => {
          const ctx = (event as CustomEvent).detail?.ctx;
          if (ctx?.target?.id !== "main") return;
          order.push(`${ctx.live ? "fond" : "geste"} ${name}`);
          if (!ctx.live) open();
        });
      }
    });
    const order = () => tab.evaluate(() => (window as unknown as { waqfOrdre: string[] }).waqfOrdre);
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await expect.poll(order).toEqual(["relecture retenue"]);
    await tab.locator("#triage-priority").selectOption("urgent");
    await tab.locator("form", { has: tab.locator("#triage-priority") }).locator("button[data-save]").click();
    await expect.poll(async () => (await order()).includes("fond finally:request")).toBe(true);
    // Le croisement voulu a bien eu lieu : la relecture de fond est arrivée avant la fin de la fusion du geste.
    expect((await order()).slice(0, 3)).toEqual(["relecture retenue", "geste before:swap", "fond before:swap"]);
    await expect(tab.locator("#triage-status")).toHaveText(saved);
    await expect(tab.locator("#triage-priority")).toHaveValue("urgent");
    // La relecture écartée est refaite, et ne l'efface pas non plus.
    await expect.poll(async () => (await order()).filter((step) => step === "fond finally:request").length).toBeGreaterThan(1);
    await expect(tab.locator("#triage-status")).toHaveText(saved);
    await context.close();
  }
});

test("ac_p1_t20_reply_sent_and_cancelled_without_reload", async ({ browser }, info) => {
  // P1-T20 : la réponse envoyée et « Annuler l'envoi » relisent la page sans la recharger (marque posée dans `window`
  // gardée). Après l'envoi : la réponse paraît dans le fil avec « Annuler l'envoi » et son décompte, le champ est vide et
  // garde le focus, la mise en file est annoncée. Un brouillon tapé ensuite, puis l'annulation : le texte annulé revient
  // dans le champ avant ce brouillon, focus au bout. Un nouvel envoi part avec la nouvelle version (aucun 409) et sa
  // pastille se relit seule. Français et arabe, au clavier, console sans erreur.
  const texts = [
    ["fr", "Réponse mise en file d'envoi.", "Envoi annulé : le texte est revenu dans le champ.", "envoyée"],
    ["ar", "وُضع الرد في قائمة الإرسال.", "أُلغي الإرسال: عاد النص إلى الحقل.", "تم الإرسال"],
  ];
  for (const [language, queued, cancelled, sent] of texts) {
    const number = replyableConversation(`Envoi sans rechargement ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.setViewportSize(laptop);
    await tab.goto(`/c/WS-${number}`);
    await tab.evaluate(() => Object.assign(window, { waqfMarque: "même page" }));
    const kept = () => tab.evaluate(() => (window as unknown as { waqfMarque?: string }).waqfMarque);
    const field = tab.locator("#reply-body");
    await field.fill(`Première réponse ${language}`);
    await tab.locator("form.reply .gestes button").focus();
    await tab.keyboard.press("Enter");
    const cancel = tab.locator("form[data-hide-after-ms]");
    await expect(cancel).toHaveCount(1);
    await expect(cancel.getByRole("button")).toBeInViewport();
    await expect(tab.locator(".message-outbound").filter({ hasText: `Première réponse ${language}` })).toHaveCount(1);
    await expect(field).toHaveValue("");
    await expect(field).toBeFocused();
    await expect(tab.locator("#reply-status")).toHaveText(queued);
    await expect(cancel.locator("[data-countdown]")).not.toHaveText("10", { timeout: 3000 });
    // Brouillon tapé pendant le délai, puis annulation au clavier.
    await field.fill(`Suite ${language}`);
    await cancel.getByRole("button").focus();
    await tab.keyboard.press("Enter");
    await expect(cancel).toHaveCount(0);
    await expect(field).toHaveValue(`Première réponse ${language}\n\nSuite ${language}`);
    await expect(field).toBeFocused();
    await expect(tab.locator("#reply-status")).toHaveText(cancelled);
    expect(sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
                WHERE c.number = ${number} AND o.cancelled_at IS NOT NULL`)).toBe("1");
    // Nouvel envoi sur la page relue, par un double clic : une seule réponse part, sans faux refus « la demande a
    // changé » ; puis la pastille suit l'envoi réel sans rechargement.
    const posts: number[] = [];
    tab.on("response", (r) => {
      if (r.url().endsWith("/reply")) posts.push(r.status());
    });
    await field.fill(`Seconde réponse ${language}`);
    await tab.locator("form.reply .gestes button").dblclick();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
    await expect(field).toHaveValue("");
    await expect(tab.locator("#reply-status")).toHaveText(queued);
    expect(posts).toEqual([200]);
    expect(sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                WHERE c.number = ${number} AND m.body_text = 'Seconde réponse ${language}'`)).toBe("1");
    sql(`UPDATE messages SET delivery = 'sent' FROM conversations c
         WHERE messages.conversation_id = c.id AND c.number = ${number} AND messages.delivery = 'queued'`);
    await expect(tab.locator(".message-outbound .badge-delivery").last()).toHaveText(sent, { timeout: 15000 });
    expect(await kept()).toBe("même page");
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t20_panel_saved_without_reload", async ({ browser }, info) => {
  // P1-T20c : priorité, langue, étiquette (ajout et retrait) et note s'enregistrent sans recharger la page. La page
  // n'est pas rechargée (marque posée dans `window` gardée), chaque geste suivant part avec la nouvelle version (aucun
  // 409), le panneau Détails reste ouvert, le brouillon de réponse reste, « Enregistré » est
  // annoncé et le focus reste dans le panneau. Français et arabe, au clavier, console sans erreur.
  const word = `panneau${Date.now()}`;
  sql(`INSERT INTO tags (slug, label, color) VALUES ('${word}', '{"fr":"Écran ${word}","ar":"شاشة ${word}","en":"Screen"}', '#2e7d32')`);
  for (const [language, saved, added] of [["fr", "Enregistré.", "Note ajoutée."], ["ar", "تم الحفظ.", "أُضيفت الملاحظة."]]) {
    const number = replyableConversation(`Sans rechargement ${language}`);
    const version = () => sql(`SELECT version FROM conversations WHERE number = ${number}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    tab.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.setViewportSize(wideLaptop);
    await tab.goto(`/c/WS-${number}`);
    await tab.evaluate(() => Object.assign(window, { waqfMarque: "même page" }));
    const kept = () => tab.evaluate(() => (window as unknown as { waqfMarque?: string }).waqfMarque);
    await tab.locator("#reply-body").fill(`Brouillon ${language}`);
    const status = tab.locator("#triage-status");
    // Priorité au clavier : flèche, Tab, Entrée.
    const before = version();
    await tab.locator("#triage-priority").focus();
    await tab.keyboard.press("ArrowDown");
    await tab.keyboard.press("Tab");
    await tab.keyboard.press("Enter");
    await expect(status).toHaveText(saved);
    await expect.poll(version).not.toBe(before);
    await expect(tab.locator("#triage-priority")).toBeFocused();
    await expect(tab.locator("form[data-save-when-changed]", { has: tab.locator("#triage-priority") }).locator("button[data-save]")).toBeHidden();
    // Ce que les scripts ont réglé reste : présence « écrit » (brouillon en cours), heures du fil dans le fuseau du
    // navigateur (sans « UTC »).
    await expect(tab.locator('#presence input[name="kind"]')).toHaveValue("composing");
    await expect(tab.locator(".message-meta time").first()).not.toContainText("UTC");
    // Le changement paraît dans le fil, à l'heure du navigateur lui aussi (P2-T30).
    await expect(tab.locator(".change")).toHaveCount(1);
    await expect(tab.locator(".change time")).not.toContainText("UTC");
    // Langue ensuite : la version de la page a suivi, le serveur accepte.
    await status.evaluate((element) => (element.textContent = ""));
    await tab.locator("#triage-language").selectOption("ar");
    await tab.locator("form[data-save-when-changed]", { has: tab.locator("#triage-language") }).locator("button[data-save]").click();
    await expect(status).toHaveText(saved);
    expect(sql(`SELECT language FROM conversations WHERE number = ${number}`)).toBe("ar");
    // Étiquette ajoutée, puis retirée (son bouton disparaît : le focus revient dans le panneau).
    await status.evaluate((element) => (element.textContent = ""));
    await tab.locator("#triage-tag").selectOption({ label: language === "fr" ? `Écran ${word}` : `شاشة ${word}` });
    await tab.locator("form.tag-add button").click();
    await expect(status).toHaveText(saved);
    const tagged = tab.locator(".tag-list li").filter({ hasText: word });
    await expect(tagged).toHaveCount(1);
    await expect(tab.locator("#fiche .tag-list")).toContainText(word);
    await status.evaluate((element) => (element.textContent = ""));
    await tagged.getByRole("button").press("Enter");
    await expect(status).toHaveText(saved);
    await expect(tagged).toHaveCount(0);
    await expect.poll(() => tab.evaluate(() => document.activeElement?.closest("#fiche") !== null)).toBe(true);
    // Note : elle paraît dans le fil, son champ est vidé, la réponse en cours reste.
    await tab.locator("#onglet-note").click();
    await tab.locator("#note-body").fill(`Note sans rechargement ${language}`);
    await tab.locator(".note-form .note-bas > button").click();
    await expect(tab.locator("article.note").filter({ hasText: `Note sans rechargement ${language}` })).toHaveCount(1);
    await expect(tab.locator("#note-status")).toHaveText(added);
    await expect(tab.locator("#note-body")).toHaveValue("");
    await expect(tab.locator("#fiche")).toHaveAttribute("open", "");
    await expect(tab.locator("#reply-body")).toHaveValue(`Brouillon ${language}`);
    expect(await kept()).toBe("même page");
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t7_attachments_shown_e2e", async ({ browser }, info) => {
  // P1-T7c1 : sous le message, la vignette d'une image (JPEG de 120 × 80 ici) s'affiche sous la CSP de la page et sa copie s'ouvre dans un
  // onglet ; les autres pièces disent pourquoi elles ne s'ouvrent pas ; axe sans violation, FR clair et AR sombre.
  // Copie PNG synthétique, rangée comme le ferait le job `render` (stockage par empreinte de e2e/config.toml).
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAPAAAACgCAIAAAC9uXYyAAABk0lEQVR42u3ZoQ0AIRREQYrAXRv0Xw/BXIAGsCdOIuBnkqlg89ym8VYII5kAQYOgQdAgaAQNggZBg6BB0AgaBA2CBkGDoBE0CBoEDYIGQSNoEDQIGgQNgkbQIGgQNAgaBI2gf+WnwF6CRtCCRtCCRtAgaAQtaAQtaAQtaAQNgkbQgkbQgkbQgkbQIGgELWgELWgEDYIGQSNoQSNoQSNoEDQIGkELGkELGkGDoCFA0LM3ohI0ghY0ghY0ghY0gha0oAWNoAWNoAWNoD2FeApB0Aha0Aha0Aha0AgaBI2gBY2gBY2gBY2gQdAIWtAIWtAIGgQNgkbQgkbQgkbQIGgQNIIWNIIWNIIGQYOgEbSgEbSgETQIGgSNoAWNoAWNoEHQCFrQCFrQCFrQCBoEjaAFjaAFjaAFjaBB0Aha0Aha0Aha0AgaBI2gBY2gBY2gQdAgaAQtaAQtaAQNtwcNRxE0ggZBg6BB0AgaBA2CBkGDoBE0CBoEDYIGQSNoEDQIGgQNgkbQIGgQNAgaBI2gQdAgaBA0fCwzEsTq3mYl3gAAAABJRU5ErkJggg==", "base64");
  const thumbnail = Buffer.from("/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDAA0JCgsKCA0LCgsODg0PEyAVExISEyccHhcgLikxMC4pLSwzOko+MzZGNywtQFdBRkxOUlNSMj5aYVpQYEpRUk//2wBDAQ4ODhMREyYVFSZPNS01T09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT09PT0//wAARCABQAHgDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDCooor0zzgooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigAooooAKKKKACiiigD/9k=", "base64").toString("hex");
  const hex = createHash("sha256").update(png).digest("hex");
  const folder = path.join("/tmp/waqf_e2e-blobs/sha256", hex.slice(0, 2), hex.slice(2, 4));
  fs.mkdirSync(folder, { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(folder, hex), png, { mode: 0o600 });
  sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Karim') RETURNING id),
             v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
                   SELECT id, 'email', 'Photo de l''écran de la salle', 'open', now() FROM c RETURNING id, contact_id),
             m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                   SELECT id, 'inbound', contact_id, 'Voici la photo de l''écran, l''heure du Asr ne change pas.' FROM v RETURNING id)
        INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, rendered_sha256, thumbnail, expires_at, purged_at)
        SELECT m.id, sha256('original'), f.name, f.mime, f.size, f.scan::scan_status,
               CASE WHEN f.copy THEN decode('${hex}', 'hex') END, CASE WHEN f.copy THEN decode('${thumbnail}', 'hex') END, now() + f.keep, CASE WHEN f.keep < interval '0' THEN now() END
        FROM m, (VALUES ('ecran-salle.jpg', 'image/jpeg', 1843200, 'clean', true, interval '90 days'),
                        ('horaires-ramadan.pdf', 'application/pdf', 245760, 'clean', true, interval '90 days'),
                        ('installer.bin', 'application/octet-stream', 52000, 'rejected', false, interval '90 days'),
                        ('ancienne-photo.png', 'image/png', 3500, 'clean', false, interval '-1 day')) f(name, mime, size, scan, copy, keep)`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Photo de l''écran de la salle' ORDER BY number DESC LIMIT 1");
  for (const [language, colorScheme] of [["fr", "light"], ["ar", "dark"]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width: 1440 });
    const errors: string[] = [];
    tab.on("console", (msg) => msg.type() === "error" && errors.push(msg.text()));
    await tab.goto(`/c/WS-${number}`);
    const list = tab.locator("ul.pj");
    await expect(list.locator("li")).toHaveCount(4);
    await expect(list.locator("img")).toHaveCount(2);
    const image = list.locator("img").first();
    await expect.poll(() => image.evaluate((img: HTMLImageElement) => img.complete && img.naturalWidth)).toBe(120);
    await expect(list.locator("a")).toHaveCount(2);
    // P1-T7b3 : d'un PDF, la première page seulement, et l'écran le dit.
    const first = language === "fr" ? "Première page seulement, peut-être incomplète" : "الصفحة الأولى فقط، وقد تكون ناقصة";
    await expect(list.locator("li", { hasText: "horaires-ramadan.pdf" })).toContainText(first);
    await expect(list.getByText(first)).toHaveCount(1);
    await expect(list).toContainText(language === "fr" ? "Pièce jointe expirée" : "انتهت صلاحية المرفق");
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await list.scrollIntoViewIfNeeded();
    await tab.screenshot({ path: info.outputPath(`pieces-jointes-${language}-${colorScheme}.png`) });
    // Au clavier : le lien de l'aperçu se prend au Tab et s'ouvre dans un onglet, en image seule.
    const opened = context.waitForEvent("page");
    await list.locator("a").first().focus();
    await tab.keyboard.press("Enter");
    const copy = await opened;
    await copy.waitForLoadState();
    expect(await copy.evaluate(() => document.contentType)).toBe("image/png");
    expect(await copy.evaluate(() => document.images[0].naturalWidth), "la copie entière, pas la vignette").toBe(240);
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t7_original_download_e2e", async ({ browser }, info) => {
  // P1-T7c2 : le fichier d'origine dit sain se télécharge au clavier, octet pour octet, sans quitter la demande ; les autres disent
  // pourquoi ils restent fermés. Axe sans violation, FR clair et AR sombre. L'avis de l'antivirus est écrit ici : aucun `clamd`.
  const pdf = Buffer.from("%PDF-1.4\n% attestation inventée\n%%EOF\n");
  const hex = createHash("sha256").update(pdf).digest("hex");
  const folder = path.join("/tmp/waqf_e2e-blobs/sha256", hex.slice(0, 2), hex.slice(2, 4));
  fs.mkdirSync(folder, { recursive: true, mode: 0o700 });
  fs.writeFileSync(path.join(folder, hex), pdf, { mode: 0o600 });
  const number = replyableConversation("Attestation à télécharger");
  sql(`INSERT INTO attachments (message_id, blob_sha256, filename, sniffed_mime, size_bytes, scan, antivirus, expires_at)
       SELECT m.id, decode('${hex}', 'hex'), f.name, f.mime, ${pdf.length}, f.scan::scan_status, f.antivirus::antivirus_status, now() + interval '90 days'
       FROM messages m JOIN conversations c ON c.id = m.conversation_id,
            (VALUES ('attestation.pdf', 'application/pdf', 'pending', 'clean'), ('attente.pdf', 'application/pdf', 'pending', 'pending'),
                    ('erreur.pdf', 'application/pdf', 'pending', 'error'), ('piege.pdf', 'application/pdf', 'pending', 'infected'),
                    ('installer.bin', 'application/octet-stream', 'rejected', 'pending')) f(name, mime, scan, antivirus)
       WHERE c.number = ${number} AND m.kind = 'inbound'`);
  for (const [language, colorScheme] of [["fr", "light"], ["ar", "dark"]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width: 1440 });
    const errors: string[] = [];
    tab.on("console", (msg) => msg.type() === "error" && errors.push(msg.text()));
    await tab.goto(`/c/WS-${number}`);
    const list = tab.locator("ul.pj");
    await expect(list.locator("li")).toHaveCount(5);
    await expect(list.locator("a")).toHaveCount(1);
    const texts = language === "fr"
      ? ["Contrôle antivirus en cours", "Non contrôlée par l'antivirus", "Bloquée par l'antivirus"]
      : ["فحص مكافح الفيروسات جارٍ", "تعذّر فحصه", "حظره مكافح الفيروسات"];
    for (const text of texts) await expect(list).toContainText(text);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await list.scrollIntoViewIfNeeded();
    await tab.screenshot({ path: info.outputPath(`original-${language}-${colorScheme}.png`) });
    const download = tab.waitForEvent("download");
    await list.locator("a").focus();
    await tab.keyboard.press("Enter");
    const file = await download;
    expect(file.suggestedFilename()).toBe("attestation.pdf");
    expect(fs.readFileSync(await file.path()).equals(pdf), "octet pour octet").toBe(true);
    expect(tab.url()).toContain(`/c/WS-${number}`);
    expect(errors).toEqual([]);
    await context.close();
  }
  expect(sql(`SELECT count(*) FROM audit.audit_log WHERE action = 'attachment.downloaded'`)).toBe("2");
});

test("ac_p1_t7_reply_files_e2e", async ({ browser }, info) => {
  // P1-T7d1 : « Joindre un fichier » au clavier ouvre le choix de fichiers ; le fichier part, la liste sous le champ se
  // relit (nom, taille, « Retirer ») et le texte en cours reste ; un format refusé est annoncé ; « Retirer » vide la
  // liste. Axe sans violation, FR clair et AR sombre. Contenus synthétiques.
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  for (const [language, colorScheme] of [["fr", "light"], ["ar", "dark"]] as const) {
    const number = replyableConversation(`Fichiers joints ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width: laptop.width });
    const errors: string[] = [];
    tab.on("console", (msg) => msg.type() === "error" && errors.push(msg.text()));
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").fill(`Texte en cours ${language}`);
    const attach = tab.locator("#reply-attach");
    await expect(attach).toBeVisible();
    // Au clavier : le bouton se prend au focus et ouvre le choix de fichiers.
    const chooser = tab.waitForEvent("filechooser");
    await attach.focus();
    await tab.keyboard.press("Enter");
    await (await chooser).setFiles({ name: language === "fr" ? "écran de la salle.png" : "شاشة المسجد.png", mimeType: "image/png", buffer: png });
    const listed = tab.locator("#reply-files li");
    await expect(listed).toHaveCount(1);
    await expect(listed).toContainText(language === "fr" ? "écran de la salle.png" : "شاشة المسجد.png");
    await expect(listed).toContainText(`${png.length}`);
    await expect(tab.locator("#reply-attach-status")).toHaveText(language === "fr" ? "Fichier joint à la réponse." : "أُرفق الملف بالرد.");
    await readable(tab.locator("#reply-attach-status"));
    await expect(tab.locator("#reply-body")).toHaveValue(`Texte en cours ${language}`);
    // Format refusé : rien n'est ajouté, la raison est annoncée.
    await tab.locator("#reply-attach-input").setInputFiles({ name: "programme.png", mimeType: "image/png", buffer: Buffer.from("MZ programme") });
    await expect(tab.locator("#reply-attach-status")).toContainText(language === "fr" ? "Format refusé" : "صيغة مرفوضة");
    await expect(tab.locator("#reply-attach-status")).toContainText("programme.png");
    await readable(tab.locator("#reply-attach-status"));
    await expect(listed).toHaveCount(1);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.locator("#reply-files").scrollIntoViewIfNeeded();
    await tab.screenshot({ path: info.outputPath(`fichiers-joints-${language}-${colorScheme}.png`) });
    // « Retirer » au clavier : la liste se vide, le fichier n'est plus en base.
    await listed.getByRole("button").focus();
    await tab.keyboard.press("Enter");
    await expect(listed).toHaveCount(0);
    expect(sql(`SELECT count(*) FROM reply_files f JOIN conversations c ON c.id = f.conversation_id WHERE c.number = ${number}`)).toBe("0");
    await expect(tab.locator("#reply-body")).toHaveValue(`Texte en cours ${language}`);
    // P1-T7d2 : un fichier ajouté ailleurs (autre onglet, simulé en base) après l'affichage : l'envoi est refusé (409),
    // la liste se relit et montre les deux fichiers ; le second envoi part avec eux.
    await tab.locator("#reply-attach-input").setInputFiles({ name: "plan.png", mimeType: "image/png", buffer: png });
    await expect(listed).toHaveCount(1);
    const files = `reply_files f JOIN conversations c ON c.id = f.conversation_id WHERE c.number = ${number}`;
    sql(`INSERT INTO reply_files (conversation_id, agent_id, blob_sha256, filename, sniffed_mime, size_bytes, created_at)
         SELECT f.conversation_id, f.agent_id, f.blob_sha256, 'autre-onglet.png', f.sniffed_mime, f.size_bytes, now() FROM ${files}`);
    const posts: number[] = [];
    tab.on("response", (r) => r.url().endsWith("/reply") && posts.push(r.status()));
    await tab.locator("form.reply .gestes button").click();
    await expect(listed).toHaveCount(2);
    await expect(listed).toContainText(["plan.png", "autre-onglet.png"]);
    await expect(tab.locator("#reply-body")).toHaveValue(`Texte en cours ${language}`);
    await tab.locator("form.reply .gestes button").click();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
    expect(posts).toEqual([409, 200]);
    expect(sql(`SELECT count(*) FROM ${files} AND f.message_id IS NOT NULL`)).toBe("2");
    await expect(listed).toHaveCount(0);
    // « Annuler l'envoi » : le texte et les deux fichiers reviennent au brouillon.
    await tab.locator("form[data-hide-after-ms]").getByRole("button").click();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(0);
    await expect(listed).toHaveCount(2);
    expect(sql(`SELECT count(*) FROM ${files} AND f.message_id IS NULL`)).toBe("2");
    // Seuls les refus voulus (415, 409) sont notés par le navigateur.
    expect(errors.filter((text) => !text.includes("415 (Unsupported Media Type)") && !text.includes("409 (Conflict)"))).toEqual([]);
    await context.close();
  }
});

test("ac_p2_t21_refusals_said_and_text_kept", async ({ browser }, info) => {
  // P2-T21 (audit W1 à W3) : un geste refusé ou perdu se dit à l'agent, la page reste en place et son texte aussi. Une
  // session finie ramène à la connexion puis à la même page, mais jamais en effaçant un texte que l'onglet ne garde pas.
  const number = replyableConversation("Refus dits");
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')"); // avancé par le test du compteur
  const said = {
    fr: { stale: "Cette page date d'avant", session: "Votre session est terminée", failed: "Le serveur a eu un problème", network: "Pas de réponse du serveur" },
    ar: { stale: "هذه الصفحة أقدم", session: "انتهت جلستك", failed: "حدثت مشكلة في الخادم", network: "لا رد من الخادم" },
  };
  for (const language of ["fr", "ar"] as const) {
    const words = said[language];
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors: string[] = [];
    // Les refus voulus (401, 403, 500) et la coupure sont notés par le navigateur lui-même ; rien d'autre n'est admis.
    tab.on("console", (msg) => {
      if ((msg.type() === "error" || msg.type() === "warning") && !/Failed to load resource|htmx:error: Failed to fetch/.test(msg.text())) errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    const banner = tab.locator("#request-error");
    const heard = async (key: keyof typeof words) => {
      await expect(banner.locator("p")).toContainText(words[key]);
      await expect(banner).toBeVisible();
    };
    const note = tab.locator("#note-body");
    const add = tab.locator(".note-form .note-bas > button");
    await tab.goto(`/c/WS-${number}`);
    await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
    await expect(banner).toBeHidden();
    await tab.locator("#reply-body").fill(`Réponse ${language}`);
    await tab.locator("#onglet-note").click();
    await note.fill(`Note ${language}`);
    const kept = async () => {
      await expect(note).toHaveValue(`Note ${language}`);
      await expect(tab.locator("#reply-body")).toHaveValue(`Réponse ${language}`);
      expect(new URL(tab.url()).pathname).toBe(`/c/WS-${number}`);
    };

    // Panne du serveur, puis réseau coupé.
    const path = "**/c/*/note";
    await tab.route(path, (route) => route.fulfill({ status: 500, body: "" }));
    await add.click();
    await heard("failed");
    await kept();
    await tab.screenshot({ path: info.outputPath(`refus-${language}.png`) });
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await banner.getByRole("button").click();
    await expect(banner).toBeHidden();
    await tab.unroute(path);
    await tab.route(path, (route) => route.abort("failed"));
    await add.click();
    await heard("network");
    await kept();
    await tab.unroute(path);

    // Ré-authentification dans un autre onglet : la session a changé, cette page est périmée (403 CSRF).
    await page.goto("/recovery-codes");
    const reauth = page.waitForResponse((r) => r.url().endsWith("/reauth"));
    await page.locator("#reauth button").click();
    expect((await reauth).status()).toBe(200);
    await context.addCookies(await page.context().cookies()); // les deux onglets ont les mêmes cookies
    await add.click();
    await heard("stale");
    await kept();
    expect(sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                WHERE c.number = ${number} AND m.kind = 'internal_note' AND m.body_text = 'Note ${language}'`)).toBe("0");

    // Même refus sur une page dont `#main` entier est la cible : le formulaire reste (audit W1, recette C).
    await tab.goto("/responses/new");
    await tab.locator('meta[name="csrf-token"]').evaluate((meta) => meta.setAttribute("content", "x"));
    const title = tab.locator('#main input[name="title"]').first();
    await title.fill(`Titre ${language}`);
    await tab.locator('#main textarea[name="body"]').first().fill("Texte.");
    await tab.locator("#main form", { has: tab.locator('textarea[name="body"]') }).locator("button.btn").click();
    await heard("stale");
    await expect(title).toHaveValue(`Titre ${language}`);

    // Session finie, note tapée : le message, et la page reste. Sans texte à perdre : connexion, puis retour ici.
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").fill("");
    await tab.locator("#onglet-note").click();
    await note.fill(`Note ${language}`);
    const row = sql("SELECT encode(id_hash, 'hex') FROM sessions WHERE revoked_at IS NULL ORDER BY created_at DESC LIMIT 1");
    sql(`UPDATE sessions SET revoked_at = now() WHERE id_hash = decode('${row}', 'hex')`);
    await add.click();
    await heard("session");
    await expect(note).toHaveValue(`Note ${language}`);
    await note.fill("");
    await tab.locator("#triage-priority").selectOption("high");
    const save = tab.locator("form[data-save-when-changed]", { has: tab.locator("#triage-priority") }).locator("button").first();
    // Une réponse tapée retient aussi la page : l'agent la copie ou se reconnecte dans un autre onglet.
    await tab.locator("#onglet-reponse").click();
    await tab.locator("#reply-body").fill(`Réponse tardive ${language}`);
    const refusedSave = tab.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith("/priority"));
    await save.click();
    expect((await refusedSave).status()).toBe(401);
    await tab.waitForTimeout(500);
    expect(new URL(tab.url()).pathname).toBe(`/c/WS-${number}`);
    await expect(tab.locator("#reply-body")).toHaveValue(`Réponse tardive ${language}`);
    await tab.locator("#reply-body").fill("");
    await save.click();
    await tab.waitForURL("**/login?next=*");
    expect(new URL(tab.url()).searchParams.get("next")).toBe(`/c/WS-${number}`);
    // Une recherche tapée ne retient pas la page : elle se retape.
    const revoke = (at: string) => sql(`UPDATE sessions SET revoked_at = ${at} WHERE id_hash = decode('${row}', 'hex')`);
    revoke("NULL");
    await tab.goto("/search");
    await tab.locator("#search-q").fill(`recherche ${language}`);
    revoke("now()");
    await tab.evaluate(() => void (window as unknown as { htmx: { ajax: (m: string, u: string, o: object) => unknown } }).htmx.ajax("GET", "/inbox", { target: "#main" }));
    await tab.waitForURL("**/login?next=%2Fsearch*");
    sql(`UPDATE sessions SET revoked_at = NULL WHERE id_hash = decode('${row}', 'hex')`);
    sql(`UPDATE conversations SET priority = 'normal' WHERE number = ${number}`);
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p2_t21b_team_gestures_explained", async ({}, info) => {
  // P2-T21b (audit S3 et S11) : un administrateur ferme les sessions d'un agent. Une confirmation expirée se dit et son
  // bouton revient, sans recharger ; une session finie a son propre message. Français et arabe.
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')"); // avancé par le test du compteur
  const agent = sql(`INSERT INTO agents (email, display_name, role) VALUES ('sessions@example.org', 'Salma', 'agent') RETURNING id`);
  const open = () => sql(`SELECT count(*) FROM sessions WHERE agent_id = '${agent}' AND revoked_at IS NULL`);
  const words = {
    fr: { expired: "La confirmation a expiré", session: "Votre session est terminée", network: "Pas de réponse du serveur" },
    ar: { expired: "انتهت صلاحية التأكيد", session: "انتهت جلستك", network: "لا رد من الخادم" },
  };
  for (const language of ["fr", "ar"] as const) {
    // Langue du profil : la locale de la page partagée l'emporte sur un en-tête ajouté.
    await page.context().addCookies([{ name: "__Host-waqf-lang", value: language, domain: "localhost", path: "/", secure: true }]);
    sql(`INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (sha256('salma-${language}'), '${agent}', now() + interval '1 day')`);
    await page.goto(`/admin/team/${agent}`);
    await expect(page.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
    problems.length = 0;
    const confirm = page.locator("#reauth button");
    const close = page.locator("#team-sessions button");
    const status = page.locator("#enrol-status");
    await expect(close).toBeHidden();
    await confirm.click();
    await expect(close).toBeVisible();
    await expect(confirm).toBeHidden();
    await page.screenshot({ path: info.outputPath(`equipe-${language}.png`) });
    // Plus de 5 minutes ont passé.
    sql("UPDATE sessions SET reauth_at = NULL, reauth_token_hash = NULL");
    await close.click();
    await expect(status).toContainText(words[language].expired);
    await expect(close).toBeHidden();
    await expect(confirm).toBeVisible();
    expect(open()).toBe("1");
    // Session finie : ce n'est pas la confirmation qui est en cause.
    const mine = sql("SELECT encode(id_hash, 'hex') FROM sessions WHERE revoked_at IS NULL AND kind = 'full' ORDER BY created_at DESC LIMIT 1");
    const revoke = (at: string) => sql(`UPDATE sessions SET revoked_at = ${at} WHERE id_hash = decode('${mine}', 'hex')`);
    revoke("now()");
    await confirm.click();
    await expect(status).toContainText(words[language].session);
    revoke("NULL");
    // Réseau coupé : ni la confirmation ni le geste ne sont en cause.
    await page.route("**/reauth/options", (route) => route.abort("failed"));
    await confirm.click();
    await expect(status).toContainText(words[language].network);
    await page.unroute("**/reauth/options");
    await confirm.click();
    await expect(status).toHaveText("");
    const closed = page.waitForResponse((r) => r.url().endsWith("/sessions"));
    await close.click();
    expect((await closed).status()).toBe(200);
    await expect(confirm).toBeVisible(); // page relue
    expect(open()).toBe("0");
    expect(problems.filter((text) => !/401 \(Unauthorized\)|net::ERR_FAILED/.test(text))).toEqual([]);
  }
  await page.context().clearCookies({ name: "__Host-waqf-lang" });
  problems.length = 0;
});

test("ac_p1_t7_sent_files_shown_and_returned_e2e", async ({ browser }, info) => {
  // P1-T7d3 : joindre, envoyer, voir les pastilles (nom, taille, sans lien ni aperçu) sous la réponse envoyée, même
  // après rechargement ; « Annuler l'envoi » au clavier : les pastilles quittent la réponse et les fichiers reviennent
  // sous le champ, encore après rechargement. Axe sans violation, FR clair et AR sombre. Contenus synthétiques.
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
  const pdf = Buffer.from("%PDF-1.7\n% horaires synthetiques\n%%EOF\n");
  for (const [language, colorScheme] of [["fr", "light"], ["ar", "dark"]] as const) {
    const number = replyableConversation(`Pastilles envoyées ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width: 1440 });
    const errors: string[] = [];
    tab.on("console", (msg) => msg.type() === "error" && errors.push(msg.text()));
    await tab.goto(`/c/WS-${number}`);
    const names = language === "fr" ? ["écran de la salle.png", "horaires.pdf"] : ["شاشة المسجد.png", "المواقيت.pdf"];
    const listed = tab.locator("#reply-files li");
    await tab.locator("#reply-attach-input").setInputFiles({ name: names[0], mimeType: "image/png", buffer: png });
    await expect(listed).toHaveCount(1);
    await tab.locator("#reply-attach-input").setInputFiles({ name: names[1], mimeType: "application/pdf", buffer: pdf });
    await expect(listed).toHaveCount(2);
    await tab.locator("#reply-body").fill(`Voici l'écran et les horaires ${language}`);
    await tab.locator("form.reply .gestes button").click();
    const cancel = tab.locator("form[data-hide-after-ms]");
    await expect(cancel).toHaveCount(1);
    await expect(listed).toHaveCount(0);
    const message = sql(`SELECT m.id FROM messages m JOIN conversations c ON c.id = m.conversation_id
                         WHERE c.number = ${number} AND m.kind = 'public_reply'`);
    const chips = tab.locator(`#msg-${message} ul.pj li`);
    await expect(chips).toHaveCount(2);
    await expect(chips).toContainText(names);
    await expect(chips.nth(0)).toContainText(`${png.length}`);
    await expect(tab.locator(`#msg-${message} ul.pj a, #msg-${message} ul.pj img`)).toHaveCount(0);
    // Rechargement : les pastilles restent sous la réponse envoyée.
    await tab.reload();
    await expect(chips).toHaveCount(2);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} ${colorScheme} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.locator(`#msg-${message} ul.pj`).scrollIntoViewIfNeeded();
    await tab.screenshot({ path: info.outputPath(`pastilles-envoyees-${language}-${colorScheme}.png`) });
    // « Annuler l'envoi » au clavier : les fichiers quittent la réponse et reviennent sous le champ.
    await cancel.getByRole("button").focus();
    await tab.keyboard.press("Enter");
    await expect(cancel).toHaveCount(0);
    await expect(listed).toHaveCount(2);
    await expect(listed).toContainText(names);
    await expect(chips).toHaveCount(0);
    await expect(tab.locator("#reply-body")).toHaveValue(`Voici l'écran et les horaires ${language}`);
    await tab.reload();
    await expect(listed).toHaveCount(2);
    await expect(listed).toContainText(names);
    await expect(chips).toHaveCount(0);
    await tab.locator("#reply-files").scrollIntoViewIfNeeded();
    await tab.screenshot({ path: info.outputPath(`pastilles-rendues-${language}-${colorScheme}.png`) });
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p2_t4_sla_views_e2e", async ({ browser }, info) => {
  // P2-T4c (F-INBOX-1, F-SLA-1) : une demande sans réponse ouverte depuis 30 h est en retard, une autre depuis 22 h
  // bientôt en retard (objectif par défaut : 24 h). Les vues les listent, la ligne le dit en mots, sans violation axe,
  // en français et en arabe (RTL), clair et sombre. Données inventées.
  for (const [name, address, subject, hours] of [
    ["Bilal", "bilal@example.org", "Écran de la salle éteint", 30],
    ["سارة", "sara@example.net", "الإقامة لا تظهر", 22],
  ] as const) {
    sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('${name}') RETURNING id),
               e AS (INSERT INTO contact_emails (email, contact_id) SELECT '${address}', id FROM c),
               v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, created_at)
                     SELECT id, 'email', '${subject}', 'open', now(), now() - interval '${hours} hours' FROM c RETURNING id, contact_id)
          INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, created_at)
          SELECT id, 'inbound', contact_id, 'Salam', now() - interval '${hours} hours' FROM v`);
  }
  const words = { fr: ["En retard", "Bientôt en retard"], ar: ["متأخرة", "تتأخر قريبًا"] } as const;
  for (const language of ["fr", "ar"] as const) {
    for (const colorScheme of ["light", "dark"] as const) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width: 1440 });
      const late = await tab.goto("/inbox?view=late");
      expect(late?.status()).toBe(200);
      const row = tab.locator("li.conversation", { hasText: "Écran de la salle éteint" });
      await expect(row.locator(".mark-late")).toHaveText(words[language][0]);
      await expect(tab.locator("li.conversation", { hasText: "الإقامة لا تظهر" })).toHaveCount(0);
      await expect(tab.locator("#view-late")).toHaveAttribute("aria-current", "page");
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${colorScheme} late : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`p2-t4c-late-${language}-${colorScheme}.png`) });
      await tab.goto("/inbox?view=soon");
      await expect(tab.locator("li.conversation", { hasText: "الإقامة لا تظهر" }).locator(".mark-soon")).toHaveText(words[language][1]);
      await expect(tab.locator("#list-title")).toHaveText(words[language][1]);
      if (colorScheme === "light") await tab.screenshot({ path: info.outputPath(`p2-t4c-soon-${language}.png`) });
      await context.close();
    }
  }
});

test("ac_p2_t21b_live_stream_retried_after_outage", async ({ browser }, info) => {
  // P2-T21b : base en panne plusieurs minutes (500 à chaque ouverture du flux). Le temps réel ne s'éteint pas : la page
  // continue d'essayer, au plus une fois par minute environ, et reprend seule.
  const number = replyableConversation("Panne du temps réel");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.clock.install();
  let tries = 0;
  await tab.route("**/events", (route) => {
    tries += 1;
    return tries <= 9 ? route.fulfill({ status: 500, body: "" }) : route.continue();
  });
  const back = tab.waitForResponse((r) => r.url().endsWith("/events") && r.status() === 200);
  await tab.goto(`/c/WS-${number}`);
  await expect.poll(() => tries).toBeGreaterThan(0);
  for (let minutes = 0; minutes < 14 && tries < 10; minutes += 1) {
    await tab.clock.runFor(65000);
    await tab.waitForTimeout(150); // la réponse du réseau, elle, prend un temps réel
  }
  expect(tries).toBe(10);
  await back;
  await context.close();
});

test("ac_p2_t21b_saved_draft_does_not_hold_the_page", async ({ browser }, info) => {
  // P2-T21b : session finie. Un brouillon que le serveur vient d'enregistrer, ou l'autre texte d'une autre demande, ne
  // retient pas la page ; l'autre texte de cette demande-ci, si : il n'existe que dans l'onglet.
  const number = replyableConversation("Brouillon enregistré");
  const here = `/c/WS-${number}`;
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const row = sql("SELECT encode(id_hash, 'hex') FROM sessions WHERE revoked_at IS NULL ORDER BY created_at DESC LIMIT 1");
  const revoke = (at: string) => sql(`UPDATE sessions SET revoked_at = ${at} WHERE id_hash = decode('${row}', 'hex')`);
  const act = async (other: string) => {
    await tab.evaluate((where) => {
      const owner = document.querySelector<HTMLFormElement>("form.reply")?.dataset.owner ?? "";
      window.sessionStorage.setItem(`waqf.others:${owner}:${where}`, JSON.stringify(["autre texte"]));
    }, other);
    revoke("now()");
    await tab.locator("#triage-priority").selectOption("high");
    await tab.locator("form[data-save-when-changed]", { has: tab.locator("#triage-priority") }).locator("button").first().click();
  };
  await tab.goto(here);
  const drafted = tab.waitForResponse((r) => r.url().endsWith("/draft") && r.status() === 204, { timeout: 15000 });
  await tab.locator("#reply-body").fill("Réponse enregistrée");
  await drafted;
  await act("/c/WS-1");
  await tab.waitForURL("**/login?next=*");
  revoke("NULL");
  await tab.goto(here);
  await expect(tab.locator("#reply-body")).toHaveValue("Réponse enregistrée");
  await act(here);
  await expect(tab.locator("#request-error p")).toContainText("Votre session est terminée");
  expect(new URL(tab.url()).pathname).toBe(here);
  revoke("NULL");
  await context.close();
});

/** L'onglet passe à l'arrière-plan, ou en revient, comme le voient les scripts de la page. */
const showTab = (tab: Page, visible: boolean) =>
  tab.evaluate((state) => {
    Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
    document.dispatchEvent(new Event("visibilitychange"));
  }, visible ? "visible" : "hidden");

test("ac_p1_t9a_spam_puts_the_reply_aside_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (W10) : classée en spam par un collègue pendant qu'on écrit, la demande n'offre plus le champ
  // de réponse et dit pourquoi ; le focus n'est pas perdu, la palette n'insère plus de réponse type, la note reste. « Pas
  // un spam » : le texte est encore là. Français et arabe.
  for (const [language, why] of [["fr", "classée en spam"], ["ar", "مصنف كرسائل مزعجة"]] as const) {
    const number = replyableConversation(`Classée ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors = consoleErrors(tab);
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${number}`);
    await stream;
    const field = tab.locator("#reply-body");
    await field.fill(`Texte en cours ${language}`);
    await expect(tab.locator("#reply-closed")).toBeHidden();
    const { context: elsewhere, tab: other } = await signedInTab(browser, info, { language });
    await other.goto(`/c/WS-${number}`);
    await other.locator("details.menu", { has: other.locator("#status-spam") }).locator("summary").click();
    await other.locator("#status-spam").click();
    await expect(field).toBeHidden({ timeout: 5000 });
    await expect(tab.locator("#reply-closed")).toContainText(why);
    await readable(tab.locator("#reply-closed"));
    await expect(tab.locator("#live-news")).toContainText(why); // dit aussi au lecteur d'écran
    await expect.poll(() => tab.evaluate(() => !!document.activeElement?.closest("#main"))).toBe(true);
    await tab.keyboard.press("Control+k");
    await expect(tab.locator("#palette")).toBeVisible();
    await expect(tab.locator('#palette [data-run="insert"]:visible, #palette-action-reply')).toHaveCount(0);
    await tab.keyboard.press("Escape");
    // Celui qui l'a classée continue sur la demande : le focus va à l'onglet, le champ n'étant plus là.
    await other.locator("#fait-rester").click();
    await expect(other.locator("#onglet-reponse")).toBeFocused();
    await other.locator("#onglet-note").click();
    await expect(other.locator("#note-body")).toBeFocused();
    await elsewhere.close();
    await tab.locator("#status-not-spam").click();
    await expect(field).toBeVisible();
    await expect(tab.locator("#reply-closed")).toBeHidden();
    await expect(field).toHaveValue(`Texte en cours ${language}`);
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t11_hidden_tab_is_not_present_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E13) : un onglet oublié à l'arrière-plan ne dit pas « consulte ». Un texte commencé cesse
  // aussitôt d'être annoncé « écrit », puis plus rien ne part ; de retour, la présence repart tout de suite.
  const number = replyableConversation("Onglet oublié");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.clock.install();
  const beats: string[] = [];
  tab.on("request", (r) => {
    if (r.url().endsWith("/presence")) beats.push(new URLSearchParams(r.postData() ?? "").get("kind") ?? "");
  });
  await tab.goto(`/c/WS-${number}`);
  await expect.poll(() => beats).toEqual(["viewing"]);
  await tab.locator("#reply-body").fill("Un mot");
  await expect.poll(() => beats).toEqual(["viewing", "composing"]);
  await showTab(tab, false);
  await expect.poll(() => beats).toEqual(["viewing", "composing", "viewing"]);
  for (let turn = 0; turn < 4; turn += 1) {
    await tab.clock.runFor(10_000);
    await tab.waitForTimeout(100); // la requête, elle, prend un temps réel
  }
  expect(beats).toEqual(["viewing", "composing", "viewing"]);
  await showTab(tab, true);
  await expect.poll(() => beats).toEqual(["viewing", "composing", "viewing", "composing"]);
  await tab.locator("#reply-body").fill("");
  await expect.poll(() => beats.length).toBe(5);
  await showTab(tab, false);
  await tab.clock.runFor(11_000);
  await tab.waitForTimeout(100);
  expect(beats.length).toBe(5);
  await showTab(tab, true);
  await expect.poll(() => beats.at(-1)).toBe("viewing");
  expect(beats.length).toBe(6);
  await context.close();
});

test("ac_p1_t9c_cancel_at_the_last_moment_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E16) : « Annuler l'envoi » cliqué juste avant l'échéance. Tant que le serveur n'a pas répondu,
  // la page ne dit pas « délai écoulé » ; refusé, l'agent lit la raison ; accepté, le texte revient et rien ne dit plus
  // que la réponse est partie.
  for (const refused of [true, false]) {
    const number = replyableConversation(`Dernier moment ${refused}`);
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    await tab.route("**/events", (route) => route.abort());
    let answer = () => {};
    const held = new Promise<void>((resolve) => (answer = resolve));
    await tab.route("**/cancel", async (route) => {
      await held;
      if (refused) await route.fulfill({ status: 409, contentType: "text/plain; charset=utf-8", body: "Trop tard : l'envoi est déjà parti ou en cours." });
      else await route.continue();
    });
    await tab.clock.install();
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").fill("Wa alaykum salam.");
    await tab.locator("form.reply .gestes button").click();
    const form = tab.locator("form[data-hide-after-ms]");
    await expect(form).toBeVisible();
    const asked = tab.waitForRequest((r) => r.url().endsWith("/cancel"));
    await form.getByRole("button").click();
    await asked;
    await tab.clock.runFor(11_000);
    await expect(form).toHaveCount(1);
    await expect(tab.locator("#cancel-expired")).toHaveText("");
    answer();
    if (refused) {
      await expect(form.locator('[role="status"]')).toHaveText(/Trop tard/);
      await tab.clock.runFor(1000);
      await expect(form).toHaveCount(0);
      await expect(tab.locator("#reply-status")).toHaveText("Trop tard : l'envoi est déjà parti ou en cours.");
      await readable(tab.locator("#reply-status"));
      await expect(tab.locator("#reply-body")).toBeFocused();
    } else {
      await expect(tab.locator("#reply-body")).toHaveValue("Wa alaykum salam.");
      await expect(form).toHaveCount(0);
      await tab.clock.runFor(1000);
      await expect(tab.locator("#reply-status")).toHaveText("Envoi annulé : le texte est revenu dans le champ.");
    }
    await expect(tab.locator("#cancel-expired")).toHaveText("");
    await context.close();
  }
});

test("ac_p1_t9c_cancelled_reply_never_said_gone_e2e", async ({ browser }, info) => {
  // Relevé en corrigeant E16 : une annulation acceptée à temps ne doit pas être suivie, à l'échéance, de « la réponse
  // est partie en file d'envoi » (dit au lecteur d'écran).
  const number = replyableConversation("Annulée à temps");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.route("**/events", (route) => route.abort());
  await tab.clock.install();
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-body").fill("Wa alaykum salam.");
  await tab.locator("form.reply .gestes button").click();
  const form = tab.locator("form[data-hide-after-ms]");
  await form.getByRole("button").click();
  await expect(tab.locator("#reply-body")).toHaveValue("Wa alaykum salam.");
  await expect(form).toHaveCount(0);
  await tab.clock.runFor(12_000);
  await expect(tab.locator("#cancel-expired")).toHaveText("");
  await context.close();
});

test("ac_p1_t11_own_note_never_hides_a_colleague_change_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E17), AC-COLLAB-1 : un collègue change la demande, et la page ne l'a pas encore relue. La note
  // de l'agent relit la page : son brouillon ne prend pas la version du collègue, l'envoi est refusé comme périmé. Sans
  // changement du collègue, la note de l'agent ne gêne pas son envoi.
  for (const changed of [true, false]) {
    const number = replyableConversation(`Note et brouillon ${changed}`);
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    await tab.route("**/events", (route) => route.abort());
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").fill("Réponse préparée avant");
    if (changed) sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}`);
    await tab.locator("#onglet-note").click();
    await tab.locator("#note-body").fill("Je m'en occupe");
    await tab.locator(".note-form .note-bas > button").click();
    await expect(tab.locator("#note-status")).toHaveText("Note ajoutée.");
    await tab.locator("#onglet-reponse").click();
    const answer = tab.waitForResponse((r) => r.url().endsWith("/reply"));
    await tab.locator("form.reply .gestes button").click();
    expect((await answer).status()).toBe(changed ? 409 : 200);
    if (changed) await expect(tab.locator("#reply-body")).toHaveValue("Réponse préparée avant");
    await context.close();
  }
});

test("ac_p1_t8c_stopped_live_updates_are_said_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E6), F-INBOX-3 : flux refusé. Une coupure courte ne dit rien ; au-delà d'une demi-minute
  // environ, la page le dit, une fois par panne. Le retour sur l'onglet réessaie tout de suite, et la reprise efface le
  // message.
  for (const [language, stopped] of [["fr", "Mise à jour automatique interrompue"], ["ar", "توقف التحديث التلقائي"]] as const) {
    const number = replyableConversation(`Flux refusé ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    await tab.clock.install();
    let tries = 0;
    let down = true;
    await tab.route("**/events", (route) => {
      if (route.request().method() === "GET") tries += 1; // `HEAD` : la session est-elle finie ?
      return down ? route.fulfill({ status: 500, body: "" }) : route.continue();
    });
    await tab.goto(`/c/WS-${number}`);
    const message = tab.locator("#request-error p");
    const next = async (count: number, ms: number) => {
      await tab.waitForTimeout(150);
      await tab.clock.runFor(ms);
      await expect.poll(() => tries).toBe(count);
    };
    await expect.poll(() => tries).toBe(1);
    await next(2, 2000);
    await next(3, 4000);
    await expect(message).toHaveText("");
    await next(4, 8000);
    await next(5, 16_000);
    await expect(message).toContainText(stopped);
    await readable(message);
    // En français, l'agent ferme le message ; en arabe, il le laisse, et la reprise l'efface.
    if (language === "fr") {
      await tab.locator("#request-error button").click();
      await expect(message).toHaveText("");
    }
    await next(6, 32_000);
    await tab.waitForTimeout(150);
    if (language === "fr") await expect(message).toHaveText(""); // déjà dit pour cette panne
    // Retour sur l'onglet : essai immédiat, sans attendre la minute.
    await showTab(tab, false);
    await showTab(tab, true);
    await expect.poll(() => tries).toBe(7);
    await tab.waitForTimeout(150);
    down = false;
    if (language === "ar") await expect(message).toContainText(stopped);
    const back = tab.waitForResponse((r) => r.url().endsWith("/events") && r.status() === 200);
    await showTab(tab, true);
    await back;
    await expect(message).toHaveText("");
    await context.close();
  }
});

test("ac_p1_t20_shared_computer_keeps_no_text_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (W10) et sa relecture : à « Se déconnecter », les autres onglets cachent la page derrière « Vous
  // êtes déconnecté ». Le même agent y retrouve ses textes, note comprise ; un autre compte les efface, et une page
  // restée ouverte n'est jamais relue sous son nom. Français, arabe, anglais.
  test.setTimeout(60_000);
  const words = [
    ["fr", "Vous êtes déconnecté", "Se connecter"],
    ["ar", "تم تسجيل خروجك", "تسجيل الدخول"],
    ["en", "You are signed out", "Sign in"],
  ] as const;
  const kept = (tab: Page) => tab.evaluate(() => Object.keys(sessionStorage).filter((key) => key.startsWith("waqf.")));
  for (const [language, out, signIn] of words) {
    const number = replyableConversation(`Poste partagé ${language}`);
    const raw = createHash("sha256").update(`autre compte ${language}`).digest();
    const hash = createHash("sha256").update(raw).digest("hex");
    sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('poste.${language}@example.org', 'Bilal', 'agent') RETURNING id)
         INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${hash}', 'hex'), id, now() + interval '1 day' FROM a`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors = consoleErrors(tab);
    // Brouillon jamais enregistré sur le serveur : il n'existe que dans l'onglet.
    await tab.route("**/draft", (route) => route.abort());
    const open = async () => {
      await tab.goto(`/c/WS-${number}`);
      await tab.locator("#reply-body").fill("Texte privé");
      await tab.locator("#onglet-note").click();
      await tab.locator("#note-body").fill("Note privée");
    };
    await open();
    const second = await context.newPage();
    // Session gardée : la déconnexion ne ferme pas celle des autres tests.
    await second.route("**/logout", (route) => route.fulfill({ status: 200, headers: { "HX-Redirect": "/healthz" } }));
    const leave = async () => {
      await second.goto("/inbox");
      await second.locator(".profile-menu > summary").click();
      await second.locator('form[hx-post="/logout"] button').click();
      await expect(second).toHaveURL(/healthz/);
    };
    // Une page sans la navigation (historique d'un contact) est cachée aussi.
    const history = await context.newPage();
    await history.goto(`/c/WS-${number}/history`);
    await leave();
    await expect(history.locator("h1")).toHaveText(out);
    await history.close();
    const cover = async () => {
      await expect(tab.locator("h1")).toHaveText(out);
      await expect(tab.getByRole("link")).toHaveText([signIn]);
      await expect(tab.getByRole("link")).toBeFocused();
      const shown = await tab.evaluate(() => `${document.title} ${document.documentElement.innerHTML}`);
      for (const secret of ["Texte privé", "Note privée", "Poste partagé", "Hafsa", `WS-${number}<`]) expect(shown).not.toContain(secret);
    };
    await cover();
    // Les raccourcis de la page couverte ne font plus rien.
    for (const key of ["Control+k", "?", "e"]) await tab.keyboard.press(key);
    await cover();
    // Le même agent revient.
    await tab.getByRole("link").click();
    await expect(tab.locator("#reply-body")).toHaveValue("Texte privé");
    await expect(tab.locator("#note-body")).toHaveValue("Note privée");
    // Déconnexion, puis un autre compte se connecte dans l'autre onglet : tout est effacé, même derrière le message.
    await leave();
    await cover();
    const mine = (await context.cookies()).find((c) => c.name === "__Host-sid");
    if (!mine) throw new Error("pas de session");
    await context.addCookies([{ ...mine, value: raw.toString("base64url") }]);
    await second.goto("/inbox");
    await expect.poll(() => kept(tab)).toEqual([]);
    await tab.getByRole("link").click();
    await expect(tab.locator("#reply-body")).toHaveValue("");
    await expect(tab.locator("#note-body")).toHaveValue("");
    // Sans déconnexion (session finie, autre compte ensuite) : la page de l'autre compte est couverte aussi.
    await open();
    await context.addCookies([mine]);
    await second.goto("/search");
    await cover();
    await expect.poll(() => kept(tab)).toEqual([]);
    expect(errors.filter((text) => !text.includes("ERR_FAILED"))).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t11_cancel_or_resend_never_hides_a_colleague_change_e2e", async ({ browser }, info) => {
  // Relecture d'E17, AC-COLLAB-1 : « Annuler l'envoi » et « Renvoyer » relisent la page sans changer la version. Si un
  // collègue a changé la demande sans que la page le sache, le brouillon garde sa version et son envoi est refusé. Sans
  // changement, il part.
  test.setTimeout(60_000);
  for (const gesture of ["annuler", "renvoyer"]) {
    for (const changed of [true, false]) {
      const number = replyableConversation(`Version ${gesture} ${changed}`);
      const { context, tab } = await signedInTab(browser, info, { language: "fr" });
      await tab.route("**/events", (route) => route.abort());
      await tab.goto(`/c/WS-${number}`);
      await tab.locator("#reply-body").fill("Première réponse");
      await tab.locator("form.reply .gestes button").click();
      const cancel = tab.locator("form[data-hide-after-ms] button");
      await expect(cancel).toBeVisible();
      if (gesture === "renvoyer") {
        sql(`UPDATE outbox o SET dead_at = now(), send_error = 'unknown_result', attempts = 1 FROM messages m JOIN conversations c ON c.id = m.conversation_id
             WHERE m.id = o.message_id AND c.number = ${number}`);
        sql(`UPDATE messages m SET delivery = 'failed' FROM conversations c WHERE c.id = m.conversation_id AND c.number = ${number} AND m.kind = 'public_reply'`);
        await tab.goto(`/c/WS-${number}`);
      }
      await tab.locator("#reply-body").fill("Suite préparée");
      if (changed) sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}`);
      const act = gesture === "annuler" ? cancel : tab.locator('form[hx-post$="/resend"] button');
      const reread = tab.waitForResponse((r) => r.request().method() === "GET" && new URL(r.url()).pathname === `/c/WS-${number}`);
      await act.click();
      await reread;
      await expect(act).toHaveCount(0);
      const answer = tab.waitForResponse((r) => r.url().endsWith("/reply"));
      await tab.locator("form.reply .gestes button").click();
      expect((await answer).status(), `${gesture}, ${changed}`).toBe(changed ? 409 : 200);
      if (changed) await expect(tab.locator("#reply-body")).toHaveValue(/Suite préparée/);
      await context.close();
    }
  }
});

test("ac_p1_t8c_lost_network_is_said_e2e", async ({ browser }, info) => {
  // Relecture d'E6 : réseau coupé, le navigateur rouvre le flux tout seul sans fin, et la page restait muette. Elle le
  // dit au bout de 30 s, mais jamais à la place d'un autre message : elle attend qu'il soit fermé. La reprise l'efface.
  const number = replyableConversation("Réseau coupé");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.clock.install();
  // Flux ouvert puis fini : le navigateur le rouvre après 300 ms, comme après une coupure.
  await tab.route("**/events", (route) => route.fulfill({ status: 200, contentType: "text/event-stream", body: "retry: 300\n\n" }), { times: 1 });
  await tab.goto(`/c/WS-${number}`);
  await context.setOffline(true);
  await tab.waitForTimeout(1000);
  const message = tab.locator("#request-error p");
  await tab.clock.runFor(20_000);
  await expect(message).toHaveText("");
  await tab.locator("#triage-priority").selectOption("high");
  await tab.locator("form", { has: tab.locator("#triage-priority") }).locator("button[data-save]").click();
  await expect(message).toContainText("Pas de réponse du serveur");
  await tab.clock.runFor(20_000);
  await expect(message).toContainText("Pas de réponse du serveur");
  await tab.locator("#request-error button").click();
  await expect(message).toHaveText("");
  await tab.clock.runFor(5_000);
  await expect(message).toContainText("Mise à jour automatique interrompue");
  await tab.locator("#request-error button").click();
  await tab.clock.runFor(60_000);
  await expect(message).toHaveText(""); // une fois par panne
  await context.setOffline(false);
  await tab.waitForResponse((r) => r.url().endsWith("/events") && r.status() === 200, { timeout: 15_000 });
  await tab.clock.runFor(60_000);
  await expect(message).toHaveText("");
  await context.close();
});

test("ac_p1_t11_gestures_in_a_row_keep_the_draft_e2e", async ({ browser }, info) => {
  // Seconde relecture d'E17, AC-COLLAB-1 : un battement de présence entre la réponse d'une note et la relecture, ou deux
  // gestes coup sur coup (relus ensemble, ou l'un après l'autre), ne font pas refuser l'envoi. Un changement de collègue
  // glissé entre les deux gestes le fait toujours refuser.
  test.setTimeout(90_000);
  for (const [name, second, changed] of [
    ["battement", "", false],
    ["note puis annulation", "annulation", false],
    ["note, collègue, annulation", "annulation", true],
    ["deux notes", "note", false],
    ["note, collègue, note", "note", true],
  ] as const) {
    const number = replyableConversation(`Gestes ${name}`);
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    await tab.route("**/events", (route) => route.abort());
    await tab.goto(`/c/WS-${number}`);
    const cancel = tab.locator("form[data-hide-after-ms] button");
    if (second === "annulation") {
      await tab.locator("#reply-body").fill("Première réponse");
      await tab.locator("form.reply .gestes button").click();
      await expect(cancel).toBeVisible();
    }
    await tab.locator("#reply-body").fill("Réponse préparée avant");
    await tab.locator("#onglet-note").click();
    // Un formulaire de note attend sa relecture avant d'en accepter une autre : deux notes sont relues l'une après
    // l'autre. Dans les autres cas, les relectures attendent que tout soit fait.
    let release = () => {};
    const held = second === "note" ? Promise.resolve() : new Promise<void>((resolve) => (release = resolve));
    const reread = (r: { method(): string; url(): string }) => r.method() === "GET" && new URL(r.url()).pathname === `/c/WS-${number}`;
    await tab.route(`**/c/WS-${number}*`, async (route) => {
      await held;
      await route.continue();
    });
    const note = async (text: string) => {
      const asked = tab.waitForRequest(reread);
      await tab.locator("#note-body").fill(text);
      await tab.locator(".note-form .note-bas > button").click();
      await asked;
    };
    const shown = (text: string) => expect(tab.locator("#main article", { hasText: text })).toHaveCount(1);
    await note("Première note");
    if (second === "note") await shown("Première note");
    if (changed) sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}`);
    if (second === "note") await note("Seconde note");
    if (second === "annulation") {
      const done = tab.waitForResponse((r) => r.url().endsWith("/cancel"));
      await cancel.click();
      expect((await done).status()).toBe(200);
    }
    if (second === "") {
      const beat = tab.waitForResponse((r) => r.url().endsWith("/presence"));
      await tab.locator("#presence").dispatchEvent("presencechange");
      await beat;
    }
    await tab.waitForTimeout(150);
    release();
    await shown(second === "note" ? "Seconde note" : "Première note");
    if (second === "annulation") await expect(cancel).toHaveCount(0);
    await tab.waitForTimeout(150);
    await tab.locator("#onglet-reponse").click();
    const answer = tab.waitForResponse((r) => r.url().endsWith("/reply"));
    await tab.locator("form.reply .gestes button").click();
    expect((await answer).status(), name).toBe(changed ? 409 : 200);
    await context.close();
  }
});

test("ac_p1_t8c_wake_up_and_ended_session_are_not_an_outage_e2e", async ({ browser }, info) => {
  // Seconde relecture d'E6 : au réveil d'une mise en veille, le flux a le temps de se rouvrir avant que la page parle.
  // Session finie : la page le dit, sans promettre une reprise qui ne viendra pas.
  for (const ended of [false, true]) {
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    await tab.clock.install();
    let tries = 0;
    await tab.route("**/events", (route) => {
      tries += 1;
      return route.fulfill({ status: ended ? 401 : 500, body: "" });
    });
    await tab.goto("/inbox");
    await expect.poll(() => tries).toBe(1);
    await tab.waitForTimeout(150);
    const message = tab.locator("#request-error p");
    if (!ended) {
      await tab.clock.fastForward(3_600_000);
      await tab.waitForTimeout(300);
      await tab.clock.runFor(20_000);
      await expect(message).toHaveText("");
    }
    await tab.clock.runFor(31_000);
    await expect(message).toContainText(ended ? "Votre session est terminée" : "Mise à jour automatique interrompue");
    await context.close();
  }
});

test("ac_p1_t20_covered_page_closes_its_stream_e2e", async ({ browser }, info) => {
  // Seconde relecture de W10 : la page cachée après une déconnexion n'écoute plus le serveur, que son flux soit ouvert
  // ou en attente d'un nouvel essai.
  for (const refused of [false, true]) {
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    await tab.clock.install();
    await tab.addInitScript(() => {
      const Native = window.EventSource;
      const all: EventSource[] = [];
      Object.assign(window, { streams: all });
      window.EventSource = class extends Native {
        constructor(url: string | URL) {
          super(url);
          all.push(this);
        }
      };
    });
    if (refused) await tab.route("**/events", (route) => route.fulfill({ status: 500, body: "" }));
    const states = () => tab.evaluate(() => (window as unknown as { streams: EventSource[] }).streams.map((s) => s.readyState));
    await tab.goto("/inbox");
    await expect.poll(states).toEqual([refused ? 2 : 1]);
    const second = await context.newPage();
    await second.goto("/healthz");
    await second.evaluate(() => new BroadcastChannel("waqf").postMessage("logout"));
    await expect(tab.locator("h1")).toHaveText("Vous êtes déconnecté");
    await tab.clock.runFor(60_000);
    await tab.waitForTimeout(300);
    expect(await states()).toEqual([2]);
    await context.close();
  }
});

test("ac_p1_t9c_cancel_without_answer_never_says_gone_e2e", async ({ browser }, info) => {
  // Relecture d'E16 : la demande d'annulation n'a reçu aucune réponse. On ne sait pas si elle est passée : à l'échéance,
  // la page ne dit pas « la réponse est partie » ; elle a dit « pas de réponse du serveur ».
  const number = replyableConversation("Annulation sans réponse");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.route("**/events", (route) => route.abort());
  await tab.route("**/cancel", (route) => route.abort());
  await tab.clock.install();
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-body").fill("Wa alaykum salam.");
  await tab.locator("form.reply .gestes button").click();
  const form = tab.locator("form[data-hide-after-ms]");
  await form.getByRole("button").click();
  await expect(tab.locator("#request-error p")).toContainText("Pas de réponse du serveur");
  await tab.clock.runFor(12_000);
  await expect(form).toHaveCount(0);
  await expect(tab.locator("#cancel-expired")).toHaveText("");
  await expect(tab.locator("#request-error p")).toContainText("Pas de réponse du serveur");
  await context.close();
});

test("ac_p2_t12_browser_notifications_e2e", async ({ browser }, info) => {
  // P2-T12g (F-NOTIF-3) : chacun active les notifications pour ce navigateur ; une demande qui arrive est annoncée une seule fois,
  // même avec deux onglets, et seulement quand on n'est pas sur l'outil ; un clic l'ouvre. Le navigateur de test n'affiche pas de
  // vraie notification et se croit toujours regardé : `Notification` et `hasFocus` sont remplacés, le reste est le vrai parcours.
  test.setTimeout(120_000);
  type Shown = { title: string; body: string; click: () => void };
  type Fake = { shown: Shown[]; focused: boolean };
  const words = {
    fr: { start: "Activer les notifications", stop: "Désactiver les notifications", on: "Activées dans ce navigateur.", off: "Désactivées", refused: "bloque les notifications", absent: "ne peut pas afficher", trial: "Les notifications sont activées.", one: "Nouvelle demande", many: "Plusieurs nouvelles demandes" },
    ar: { start: "تفعيل الإشعارات", stop: "إيقاف الإشعارات", on: "مفعّلة في هذا المتصفح.", off: "متوقفة", refused: "يحظر هذا المتصفح", absent: "لا يستطيع هذا المتصفح", trial: "الإشعارات مفعّلة.", one: "طلب جديد", many: "عدة طلبات جديدة" },
  } as const;
  const arrive = (...subjects: string[]) => {
    const numbers = subjects.map((subject) => replyableConversation(subject));
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number IN (${numbers.join(",")})`);
    return numbers;
  };
  for (const [language, colorScheme, width] of [["fr", "light", 1280], ["ar", "dark", 360]] as const) {
    const w = words[language];
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    await context.addInitScript(() => {
      const page = window as unknown as { fake: Fake; answer?: string };
      page.fake = { shown: [], focused: false };
      document.hasFocus = () => page.fake.focused;
      const state = () => window.localStorage.getItem("essai.permission") ?? "default";
      class Fake extends EventTarget {
        static get permission() { return state(); }
        static requestPermission() {
          const answer = window.localStorage.getItem("essai.reponse") ?? "granted";
          if (answer !== "telephone") window.localStorage.setItem("essai.permission", answer);
          return Promise.resolve(answer === "telephone" ? "granted" : answer);
        }
        constructor(title: string, options: { body: string }) {
          super();
          if (window.localStorage.getItem("essai.reponse") === "telephone") throw new TypeError("Illegal constructor");
          page.fake.shown.push({ title, body: options.body, click: () => this.dispatchEvent(new Event("click")) });
        }
        close() {}
      }
      Object.defineProperty(window, "Notification", { value: Fake });
    });
    const shown = (on: Page) => on.evaluate(() => (window as unknown as { fake: Fake }).fake.shown.map(({ title, body }) => `${title} : ${body}`));
    const focus = (on: Page, focused: boolean) => on.evaluate((yes) => {
      (window as unknown as { fake: Fake }).fake.focused = yes;
      window.dispatchEvent(new Event(yes ? "focus" : "blur"));
    }, focused);
    const click = (on: Page) => on.evaluate(() => (window as unknown as { fake: Fake }).fake.shown.at(-1)?.click());
    const stored = (on: Page, prefix: string) => on.evaluate((start) => {
      const key = Object.keys(window.localStorage).find((name) => name.startsWith(start));
      return key ? window.localStorage.getItem(key) : null;
    }, prefix);
    const title = language === "ar" ? "دعم الوقف" : "Waqf Support";
    const errors = consoleErrors(tab);
    await tab.goto("/passkeys");
    const button = tab.locator("#nouvelles");
    const status = tab.locator("#nouvelles-status");
    await expect(button).toHaveText(w.start);
    // Refusées, puis un téléphone qui ne sait pas les afficher : rien ne s'active, et la page dit pourquoi.
    for (const [answer, said] of [["denied", w.refused], ["telephone", w.absent]] as const) {
      await tab.evaluate((value) => window.localStorage.setItem("essai.reponse", value), answer);
      await button.press("Enter");
      await expect(status).toContainText(said);
      await expect(button).toHaveText(w.start);
      expect(await stored(tab, "waqf.nouvelles:")).toBeNull();
    }
    await tab.evaluate(() => window.localStorage.setItem("essai.reponse", "granted"));
    const baseline = tab.waitForResponse((r) => r.url().endsWith("/arrivals"));
    await button.press("Enter");
    await expect(status).toContainText(w.on);
    await expect(button).toHaveText(w.stop);
    expect(await shown(tab)).toEqual([`${title} : ${w.trial}`]);
    expect((await baseline).status()).toBe(200);
    await tab.locator("#account-browser").scrollIntoViewIfNeeded();
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`p2-t12g-${language}-${colorScheme}-${width}.png`), fullPage: true });
    // Deux onglets, aucun regardé : un seul l'annonce, sans rien dire de la demande. Un clic l'ouvre à côté de cette page.
    const other = await context.newPage();
    const otherErrors = consoleErrors(other);
    await other.goto("/inbox");
    const [first] = arrive(`Objet secret ${language}`);
    await expect.poll(() => shown(tab), { timeout: 10_000 }).toEqual([`${title} : ${w.trial}`, `${title} : ${w.one}`]);
    expect(await shown(other)).toEqual([]);
    const opened = context.waitForEvent("page");
    await click(tab);
    const beside = await opened;
    await expect(beside).toHaveURL(new RegExp(`/c/WS-${first}$`));
    await beside.close();
    // La suivante attend, pour réunir un afflux. De retour sur l'outil avant elle : vue, elle n'est plus annoncée ensuite.
    const [held] = arrive(`Arrivée retenue ${language}`);
    await tab.waitForTimeout(2000);
    expect(await stored(tab, "waqf.nouvelles-vues:")).not.toContain(`WS-${held}`);
    await focus(tab, true);
    await expect.poll(() => stored(tab, "waqf.nouvelles-vues:")).toContain(`WS-${held}`);
    await focus(tab, false);
    // L'onglet regardé prend le relais. Tant qu'on est sur l'outil, rien : la demande compte comme vue, même après être parti.
    const taken = other.waitForResponse((r) => r.url().endsWith("/arrivals"));
    await focus(other, true);
    await taken;
    const seen = other.waitForResponse((r) => r.url().endsWith("/arrivals"));
    const [second] = arrive(`Arrivée regardée ${language}`);
    await seen;
    await expect.poll(() => stored(other, "waqf.nouvelles-vues:")).toContain(`WS-${second}`);
    await focus(other, false);
    // Plusieurs à la fois : une seule notification, qui mène à la file.
    arrive(`Afflux 1 ${language}`, `Afflux 2 ${language}`);
    await expect.poll(() => shown(other), { timeout: 10_000 }).toEqual([`${title} : ${w.many}`]);
    expect(await shown(tab)).toHaveLength(2);
    await click(other);
    await expect(other).toHaveURL(/\/inbox$/);
    // L'onglet qui écoutait est fermé : un autre prend sa place.
    const relay = tab.waitForResponse((r) => r.url().endsWith("/arrivals"));
    await other.close();
    await relay;
    // Éteintes dans un onglet : plus rien n'est lu ni annoncé nulle part, même après un rechargement.
    const asked: string[] = [];
    context.on("request", (r) => { if (/\/(arrivals|events)$/.test(r.url())) asked.push(r.url()); });
    await button.press("Enter");
    await expect(status).toContainText(w.off);
    const before = await shown(tab);
    for (const reload of [false, true]) {
      if (reload) await tab.reload();
      await expect(button).toHaveText(w.start);
      asked.length = 0;
      arrive(`Après arrêt ${reload} ${language}`);
      await tab.waitForTimeout(2500);
      expect([asked, await shown(tab)]).toEqual([[], reload ? [] : before]);
    }
    // Déconnexion dans un autre onglet (requête retenue : la session sert aux essais suivants) : celui qui écoutait se tait.
    const again = tab.waitForResponse((r) => r.url().endsWith("/arrivals"));
    await button.press("Enter");
    await again;
    const leaving = await context.newPage();
    await leaving.route("**/logout", (route) => route.fulfill({ status: 200, headers: { "HX-Redirect": "/healthz" } }));
    await leaving.goto("/passkeys");
    await leaving.setViewportSize(wideLaptop);
    await leaving.locator(".profile-menu > summary").click();
    await leaving.locator('form[hx-post="/logout"] button').click();
    await expect(leaving).toHaveURL(/healthz/);
    await expect(tab.locator("#nouvelles")).toHaveCount(0);
    asked.length = 0;
    arrive(`Après la déconnexion ${language}`);
    await tab.waitForTimeout(2500);
    expect([asked, await shown(tab)]).toEqual([[], [`${title} : ${w.trial}`]]);
    expect([errors, otherErrors]).toEqual([[], []]);
    await context.close();
  }
});
