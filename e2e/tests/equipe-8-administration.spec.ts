// Chiffres, réglages, droits, exports et effacement.
// L'administrateur est celui qu'a enrôlé enrolment.spec.ts. Les essais se suivent : ils partagent sa page.
import AxeBuilder from "@axe-core/playwright";
import fs from "node:fs";
import path from "node:path";
import { type Locator, type Page, expect, test } from "@playwright/test";
import { asAdmin, openRailMenu, page, problems, signedInTab, sql } from "../equipe";

asAdmin();

test("ac_p2_t6b_team_figures_e2e", async ({ browser }, info) => {
  // P2-T6b2 (F-REPORT-2 à 5) : la page « Chiffres » s'ouvre depuis la navigation ; 4 ou 13 semaines, petits nombres
  // masqués, tableau de chaque agent pour un administrateur, export du tableau affiché. Français et arabe (RTL), clair et
  // sombre, large et téléphone, axe sans violation. Données inventées, dans la dernière semaine entière.
  sql(`WITH w AS (SELECT date_bin('168 hours', now(), 'epoch'::timestamptz + interval '96 hours') - interval '160 hours' AS t),
            a AS (SELECT id FROM agents WHERE email = 'admin@example.org'),
            c AS (INSERT INTO contacts (display_name) VALUES ('Contact des chiffres') RETURNING id),
            v AS (INSERT INTO conversations (contact_id, channel, status, status_since, status_by_kind, created_at, language)
                  SELECT c.id, CASE WHEN i <= 3 THEN 'widget' ELSE 'email' END::conv_channel, 'resolved', w.t + interval '51 hours', 'system',
                         w.t, CASE WHEN i % 2 = 0 THEN 'ar' ELSE 'fr' END
                  FROM w, c, generate_series(1, 40) AS i RETURNING id, created_at)
       INSERT INTO conversation_events (conversation_id, type, payload, actor_kind, at)
       SELECT v.id, e.type, e.payload, 'agent', v.created_at + e.after
       FROM v, a, LATERAL (VALUES
         ('Assigned', jsonb_build_object('agent_id', a.id), interval '1 hour'),
         ('PublicReplyQueued', jsonb_build_object('author_id', a.id, 'message_id', v.id), interval '3 hours'),
         ('PublicReplySent', jsonb_build_object('message_id', v.id), interval '3 hours'),
         ('StatusChanged', jsonb_build_object('status', 'resolved', 'by_kind', 'agent', 'by_id', a.id), interval '51 hours')) AS e(type, payload, after)`);
  const words = {
    fr: { nav: "Chiffres", title: "Chiffres de l'équipe", long: "13 semaines", few: "moins de 5 ou masqué", delay: "2 j 3 h", channel: "Email" },
    ar: { nav: "الأرقام", title: "أرقام الفريق", long: "13 أسبوعًا", few: "أقل من 5 أو محجوب", delay: "يومان و3 ساعات", channel: "البريد الإلكتروني" },
  } as const;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    await tab.goto("/inbox?view=mine");
    await openRailMenu(tab);
    // Page moins courante : sous « Plus » sur un grand écran, déjà dans le menu d'un téléphone (P1-T26).
    const others = tab.locator(".rail-autres > summary");
    if (await others.isVisible()) await others.click();
    await tab.locator(".rail-pages").getByRole("link", { name: w.nav }).click();
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await expect(tab.locator('.rail-lien[href="/reports"]')).toHaveAttribute("aria-current", "true");
    await expect(tab.locator("#weeks ~ .tableau thead th")).toHaveCount(5);
    // La dernière semaine est la première colonne, en vue même sur un téléphone.
    const fold = (id: string) => tab.locator(`details.plus:has(#${id})`);
    await fold("weeks-detail").locator("> summary").click();
    const latest = fold("weeks-detail").locator(".tableau tbody tr").nth(4).locator("td").first();
    await expect(latest).toHaveText(w.delay);
    const box = (await latest.boundingBox())!;
    expect(box.x >= 0 && box.x + box.width <= width, `${language} ${width} : dernière semaine en vue`).toBe(true);
    // 3 formulaires du site sur 40 demandes : ni leur nombre, ni le voisin qui le trahirait.
    await expect(tab.locator("#channels ~ .tableau tbody tr").last().locator("td .visually-hidden").first()).toHaveText(w.few);
    await expect(fold("agents").locator(".tableau tbody").first().locator("tr")).toHaveCount(4);
    await tab.locator(".segments").getByRole("link", { name: w.long }).click();
    await expect(tab.locator("#weeks ~ .tableau thead th")).toHaveCount(14);
    await expect(tab.locator(".segments [aria-current]")).toHaveText(w.long);
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${language} ${width} : rien ne déborde`).toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} ${colorScheme} ${width} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    const downloading = tab.waitForEvent("download");
    await fold("channels").locator("> summary").click();
    await tab.locator('a[href="/reports/csv?table=channels&weeks=13"]').click();
    const file = await downloading;
    expect(file.suggestedFilename()).toMatch(/^waqf-channels-13-\d{4}-\d\d-\d\d\.csv$/);
    const text = fs.readFileSync(await file.path(), "utf8");
    expect(text).toContain(w.few);
    expect(text).not.toContain("Contact des chiffres");
    await tab.screenshot({ path: info.outputPath(`p2-t6b-${language}-${colorScheme}-${width}.png`), fullPage: true });
    await context.close();
  }
});

test("ac_p2_t8a_settings_page_e2e", async ({ browser }, info) => {
  // P2-T8a2 (AC-ADMIN-1-1) : la page des réglages s'ouvre depuis la navigation et s'enregistre au clavier ; ce qui ferme
  // ou supprime passe par une page qui dit l'effet, puis par la clé. Français et arabe, clair et sombre, large et
  // téléphone, axe sans violation.
  sql("UPDATE agents SET role = 'owner' WHERE email = 'admin@example.org'");
  const words = {
    fr: { title: "Délais et conservation", saved: "Réglages enregistrés.", confirm: "Confirmer la fermeture et la suppression", hours: "720 heures" },
    ar: { title: "المُهل ومدد الحفظ", saved: "حُفظت الإعدادات.", confirm: "تأكيد الإغلاق والحذف", hours: "720 ساعة" },
  } as const;
  let secs = 11;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const name = `p2-t8a-${language}-${colorScheme}-${width}`;
    const sound = async (screen: string) => {
      await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/inbox?view=mine");
    await openRailMenu(tab);
    await tab.locator("#reglages").click();
    // Un réglage rare est sous un repli nommé (P1-T27).
    await tab.locator('#reglages-liste details:has(a[href="/admin/settings#reply_cancel_secs"]) > summary').click();
    await tab.locator('#reglages-liste a[href="/admin/settings#reply_cancel_secs"]').click();
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await sound("page");
    const cancel = tab.locator('input[name="reply_cancel_secs"]');
    await cancel.focus();
    await tab.keyboard.press("ControlOrMeta+a");
    await tab.keyboard.type(String(++secs));
    await tab.keyboard.press("Enter");
    await expect(tab.getByRole("status").filter({ hasText: w.saved })).toBeVisible();
    await expect(cancel).toHaveValue(String(secs));
    // P2-T40a : les rappels ont leur formulaire ; vide, une relecture ne se rappelle jamais.
    const [soon, review] = [tab.locator('input[name="sla_soon_hours"]'), tab.locator('input[name="article_review_days"]')];
    // La page dit déjà « enregistrés » : c'est la version qui montre que ce second envoi est revenu.
    const version = tab.locator('input[name="reminders_version"]');
    const seen = Number(await version.inputValue());
    // Rappels et pauses sont sous un repli qui dit ce qui est en place (P1-T27).
    const unfold = (field: string) => tab.locator(`details:has(input[name="${field}"]) > summary`).click();
    await unfold("sla_soon_hours");
    await review.fill(secs % 2 ? "90" : "");
    await soon.focus();
    await tab.keyboard.press("ControlOrMeta+a");
    await tab.keyboard.type(String(secs));
    await tab.keyboard.press("Enter");
    await expect(version).toHaveValue(String(seen + 1));
    await expect(tab.getByRole("status").filter({ hasText: w.saved })).toBeVisible();
    await expect(soon).toHaveValue(String(secs));
    await expect(review).toHaveValue(secs % 2 ? "90" : "");
    // L'abandon d'un avis en retard est vide au départ : jamais.
    await expect(tab.locator('input[name="notice_keep_hours"]')).toHaveValue("");
    await expect(cancel).toHaveValue(String(secs));
    // P2-T40a : les durées de pause aussi ; vidée, une durée n'est plus proposée.
    const [last, pauses] = [tab.locator('input[name="pause_5_hours"]'), tab.locator('input[name="pauses_version"]')];
    const before = Number(await pauses.inputValue());
    await unfold("pause_5_hours");
    await last.fill(secs % 2 ? "336" : "");
    await tab.keyboard.press("Enter");
    await expect(pauses).toHaveValue(String(before + 1));
    await expect(last).toHaveValue(secs % 2 ? "336" : "");
    await expect(soon).toHaveValue(String(secs));
    await tab.locator('input[name="auto_close_hours"]').fill("720");
    // P2-T16 : l'âge d'archivage, 24 mois au départ.
    await expect(tab.locator('input[name="mailbox_archive_months"]')).toHaveValue("24");
    await unfold("mailbox_archive_months");
    await tab.locator('input[name="mailbox_archive_months"]').fill("12");
    // P2-T8b5 : l'anonymisation est décochée, 24 mois proposés ; cochée au clavier, la confirmation prévient.
    const anonymise = tab.locator('input[name="anonymise_on"]');
    await expect(anonymise).not.toBeChecked();
    await expect(tab.locator('input[name="anonymise_months"]')).toHaveValue("24");
    await anonymise.focus();
    await tab.keyboard.press("Space");
    await expect(anonymise).toBeChecked();
    await tab.locator('form[action="/admin/settings/lasting"] button').click();
    await expect(tab.getByRole("heading", { level: 1, name: w.confirm })).toBeVisible();
    await expect(tab.locator(".tags tbody tr").first().locator("td").nth(1)).toHaveText(w.hours);
    await expect(tab.locator("#settings-lasting button")).toBeHidden();
    await expect(tab.locator("main .form-error")).toHaveCount(1);
    await expect(tab.locator('#settings-lasting input[name="anonymise_months"]')).toHaveValue("24");
    await sound("confirmer");
    // P2-T40c : la durée des connexions a sa page.
    await tab.goto("/admin/sessions");
    await expect(tab.locator('input[name="signed_in_max_days"]')).toHaveValue("7");
    await sound("connexions");
    await tab.locator('input[name="signed_in_idle_hours"]').fill("8");
    await tab.keyboard.press("Enter");
    await expect(tab.locator(".tags tbody tr")).toHaveCount(2);
    await expect(tab.locator("#settings-sessions button")).toBeHidden();
    await sound("connexions-confirmer");
    await context.close();
  }
  expect(sql("SELECT reply_cancel_secs, lasting_version FROM service_settings")).toBe(`${secs}|0`);

  // Avec la clé : confirmation, enregistrement, retour à la page.
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  const asked = "/admin/settings/lasting?auto_close_hours=8760&raw_days=3650&sent_file_days="
    + "&received_file_days=&bot_list_email_months=12&bot_list_settled_months=36&bot_report_days=366&article_feedback_days=90&mailbox_archive_months=&anonymise_on=on&anonymise_months=36";
  await page.goto(asked);
  const save = page.locator("#settings-lasting button");
  await page.locator("#reauth button").click();
  await expect(save).toBeVisible();
  // Un collègue enregistre entre-temps : c'est dit, et rien n'est changé.
  sql("UPDATE service_settings SET lasting_version = 1, auto_close_hours = 0, raw_days = 0, sent_file_days = 0");
  await save.click();
  await expect(page.locator("#enrol-status")).toContainText("Un collègue a changé ces réglages");
  await page.goto(asked);
  await page.locator("#reauth button").click();
  await save.click();
  await expect(page.getByRole("status").filter({ hasText: "Réglages enregistrés." })).toBeVisible();
  await expect(page.locator('input[name="raw_days"]')).toHaveValue("3650");
  await expect(page.locator('input[name="sent_file_days"]')).toHaveValue("");
  expect(sql("SELECT auto_close_hours, raw_days, sent_file_days, lasting_version FROM service_settings")).toBe("8760|3650|0|2");
  expect(sql("SELECT received_file_days, bot_list_email_months, article_feedback_days, mailbox_archive_months, anonymise_months FROM service_settings")).toBe("0|12|90|0|36");
  await page.goto("/admin/sessions/confirm?signed_in_idle_hours=8&signed_in_max_days=7");
  const shorten = page.locator("#settings-sessions button");
  await page.locator("#reauth button").click();
  await expect(shorten).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Réglages enregistrés." })).toBeVisible();
  await expect(page.locator('input[name="signed_in_idle_hours"]')).toHaveValue("8");
  expect(sql("SELECT signed_in_idle_hours, signed_in_max_days, signed_in_version FROM service_settings")).toBe("8|7|1");
  // P2-T52b : les mises à jour, avec la clé et au clavier.
  await page.goto("/admin/updates");
  await page.getByRole("radio", { name: "Installer les correctifs de sécurité" }).check();
  await page.locator('input[name="updates_hour"]').fill("4");
  await page.keyboard.press("Enter");
  const updates = page.locator("#settings-updates button");
  await page.locator("#reauth button").click();
  await expect(updates).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Réglages enregistrés." })).toBeVisible();
  await expect(page.getByRole("radio", { name: "Installer les correctifs de sécurité" })).toBeChecked();
  expect(sql("SELECT updates_mode, updates_hour, updates_version FROM service_settings")).toBe("security|4|1");
  expect(problems.filter((text) => !/409 \(Conflict\)/.test(text))).toEqual([]);
});

test("ac_p2_t39_role_rights_e2e", async ({ browser }, info) => {
  // P2-T39 (F-RBAC-6) : le tableau des droits au clavier, les cases liées, la vérification, puis la clé et « Remettre comme avant ».
  // Français et arabe, clair et sombre, large et téléphone, axe sans violation.
  const starting = "{shared_macros,tag_catalog,bot_edit,kb_edit,reception}";
  const agents = () => sql("SELECT agent_rights FROM role_rights");
  // Seul dans l'outil, le propriétaire n'a pas ce tableau : un collègue, pour que ce fichier se joue aussi seul.
  sql("INSERT INTO agents (email, display_name, role) VALUES ('droits@example.org', 'Droits', 'agent')");
  // La clé d'essai vient d'être ajoutée : le compte serait bloqué (G6), cas déjà couvert côté serveur.
  sql("UPDATE agents SET security_changed_at = now() - interval '30 days' WHERE role = 'owner'");
  const words = {
    fr: { title: "Droits de chaque rôle", count: "Changements à vérifier :", needs: "« Écrire dans le centre d’aide » est coché aussi", added: "Ajouté", check: "Vérifier les changements" },
    ar: { title: "صلاحيات كل دور", count: "تغييرات للمراجعة:", needs: "«الكتابة في مركز المساعدة»", added: "أُضيفت", check: "مراجعة التغييرات" },
  } as const;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const name = `p2-t39-${language}-${colorScheme}-${width}`;
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const sound = async (screen: string) => {
      await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/admin");
    await tab.locator('#reglages-liste a[href="/admin/role-rights"]').press("Enter");
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    const bar = tab.locator("#droits-barre");
    const box = (role: string, right: string) => tab.locator(`input[name="${role}"][value="${right}"]`);
    await expect(bar).toBeHidden();
    await expect(tab.locator('input[name="hours"]')).toBeHidden();
    await sound("page");
    // Décocher « écrire » pour l'administrateur retire aussi « publier », et les deux à l'agent.
    await box("admin", "kb_edit").focus();
    await tab.keyboard.press("Space");
    for (const [role, right] of [["admin", "kb_publish"], ["agent", "kb_edit"], ["agent", "kb_publish"]]) await expect(box(role, right)).not.toBeChecked();
    await expect(tab.locator("#droits-compte")).toHaveText(`${w.count} 3`);
    // Cocher « publier » pour l'agent coche tout ce qu'il faut : il ne reste qu'un changement.
    await box("agent", "kb_publish").focus();
    await tab.keyboard.press("Space");
    for (const [role, right] of [["admin", "kb_edit"], ["admin", "kb_publish"], ["agent", "kb_edit"]]) await expect(box(role, right)).toBeChecked();
    await expect(tab.locator("#droits-compte")).toHaveText(`${w.count} 1`);
    await expect(tab.locator("#droits-note")).toContainText(w.needs);
    // La même chose est dite au lecteur d'écran, hors de la barre qui vient d'apparaître.
    await expect(tab.locator("#droits-annonce")).toContainText(w.needs);
    await expect(tab.getByText(w.added, { exact: true }).filter({ visible: true })).toHaveCount(1);
    // Une fraction de pixel peut tomber sous le bord, selon la hauteur du texte.
    await expect(bar).toBeInViewport({ ratio: 0.98 });
    // Au bas du tableau, les titres de colonnes se voient encore, au-dessus de la dernière ligne.
    await box("agent", "audit_log").focus();
    const heads = tab.locator("table.droits thead th");
    for (const head of [heads.nth(1), heads.nth(2)]) await expect(head).toBeInViewport({ ratio: 0.98 });
    // En remontant au clavier, la case atteinte n'est jamais cachée sous eux.
    for (let step = 0; step < 26; step += 1) {
      await tab.keyboard.press("Shift+Tab");
      const hidden = await tab.evaluate(() => {
        const [cell, head] = [document.activeElement, document.querySelector("table.droits thead th")].map((e) => e?.getBoundingClientRect());
        return !cell || !head || cell.top < head.bottom - 1;
      });
      expect(hidden, `${name} : case visible en remontant, pas ${step}`).toBe(false);
    }
    await tab.locator('input[name="wait"]').press("Space");
    await tab.locator('input[name="hours"]').fill("24");
    await expect(tab.locator("#droits-compte")).toHaveText(`${w.count} 2`);
    await sound("coche");
    // Page agrandie à 400 % : ni les titres ni la barre ne prennent la place du tableau.
    await tab.setViewportSize({ width: 320, height: 256 });
    for (const part of [heads.first(), bar]) await expect(part).toHaveCSS("position", "static");
    await tab.setViewportSize({ width, height: 900 });
    await bar.getByRole("button").press("Enter");
    await expect(tab.getByRole("heading", { level: 1, name: w.check })).toBeVisible();
    await expect(tab.locator(".droits-revue li")).toHaveCount(1);
    await expect(tab.locator("#settings-roles button")).toBeHidden();
    await sound("verifier");
    // Revenir en arrière garde la saisie et son compte.
    await tab.goBack();
    await expect(box("agent", "kb_publish")).toBeChecked();
    await expect(tab.locator("#droits-compte")).toHaveText(`${w.count} 2`);
    await bar.getByRole("link").press("Enter");
    await expect(bar).toBeHidden();
    await expect(box("agent", "kb_publish")).not.toBeChecked();
    expect(errors, name).toEqual([]);
    await context.close();
  }
  expect(agents()).toBe(starting);

  // Avec la clé : enregistré tout de suite, puis remis comme avant.
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto("/admin/role-rights");
  await page.locator('input[name="agent"][value="bulk_reply"]').press("Space");
  await page.locator("#droits-barre button").press("Enter");
  const save = page.locator("#settings-roles button");
  await page.locator("#reauth button").press("Enter");
  await expect(save).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Les droits sont enregistrés." })).toBeVisible();
  expect(agents()).toBe("{shared_macros,tag_catalog,bot_edit,kb_edit,reception,bulk_reply}");
  await page.getByRole("link", { name: "Remettre comme avant" }).press("Enter");
  await page.locator("#reauth button").press("Enter");
  await expect(save).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Les droits sont enregistrés." })).toBeVisible();
  expect(agents()).toBe(starting);
  expect(problems).toEqual([]);
});

test("ac_p2_t37_allowed_sites_e2e", async ({ browser }, info) => {
  // P2-T37c (AC-ADMIN-1-11) : la liste des sites s'ouvre depuis les réglages, une ligne fausse est nommée sans perdre la saisie,
  // la page de confirmation dit ce qui change, la clé enregistre. Français et arabe, clair et sombre, large et téléphone, axe.
  sql("UPDATE agents SET role = 'owner' WHERE email = 'admin@example.org'");
  const words = {
    fr: { title: "Sites autorisés", confirm: "Confirmer les sites autorisés" },
    ar: { title: "المواقع المسموح بها", confirm: "تأكيد المواقع المسموح بها" },
  } as const;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const name = `p2-t37c-${language}-${colorScheme}-${width}`;
    const sound = async (screen: string) => {
      await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/admin");
    await tab.locator('main a[href="/admin/links"]').first().click();
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    const list = tab.locator('textarea[name="links"]');
    await expect(list).toHaveValue("example.org/aide");
    await sound("page");
    await list.fill("www.example.org\nhttp://example.net");
    await list.press("Tab");
    await tab.keyboard.press("Enter");
    await expect(tab.locator("#reglage-erreur")).toContainText("http://example.net");
    await expect(list).toHaveValue("www.example.org\nhttp://example.net");
    await sound("refus");
    await list.fill("https://www.example.org\nexample.org/centre");
    await list.press("Tab");
    await tab.keyboard.press("Enter");
    await expect(tab.getByRole("heading", { level: 1, name: w.confirm })).toBeVisible();
    await expect(tab.locator("#liens-ajoutes li")).toHaveCount(2);
    await expect(tab.locator("#liens-retires li")).toHaveText(["example.org/aide"]);
    await expect(tab.locator("#settings-links button")).toBeHidden();
    await sound("confirmer");
    await context.close();
  }
  expect(sql("SELECT links_version FROM service_settings")).toBe("0");

  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto("/admin/links/confirm?version=0&links=example.org/aide%0Awww.example.org");
  const save = page.locator("#settings-links button");
  await page.locator("#reauth button").click();
  await expect(save).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Réglages enregistrés." })).toBeVisible();
  await expect(page.locator('textarea[name="links"]')).toHaveValue("example.org/aide\nwww.example.org/");
  expect(sql("SELECT links_version, array_to_string(allowed_links, ' ') FROM service_settings")).toBe("1|example.org/aide www.example.org/");
  expect(problems.filter((text) => !/422 \(Unprocessable/.test(text))).toEqual([]);
});

test("ac_p2_t38_mailboxes_e2e", async ({ browser }, info) => {
  test.setTimeout(90_000); // quatre écrans, chacun en quatre présentations
  // P2-T38c (AC-ADMIN-5-2) : une boîte s'ajoute depuis les réglages, une faute est nommée sans perdre la saisie, la confirmation
  // dit ce qui manque au serveur, la clé enregistre hors service. Français et arabe, clair et sombre, large et téléphone, axe.
  sql("UPDATE agents SET role = 'owner' WHERE email = 'admin@example.org'");
  const words = {
    fr: { title: "Boîtes mail", add: "Ajouter une boîte", confirm: "Confirmer la boîte" },
    ar: { title: "صناديق البريد", add: "إضافة صندوق بريد", confirm: "تأكيد صندوق البريد" },
  } as const;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const name = `p2-t38c-${language}-${colorScheme}-${width}`;
    const sound = async (screen: string) => {
      await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/admin");
    await tab.locator('main a[href="/admin/mailboxes"]').first().click();
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await sound("liste");
    await tab.getByRole("link", { name: w.add }).click();
    const field = (id: string) => tab.locator(`input[name="${id}"]`);
    await field("address").fill("nouvelle@example.org");
    await field("imap_host").fill("192.0.2.1");
    await field("smtp_host").fill("smtp.example.org");
    await field("secret").fill("mailbox-nouvelle");
    await tab.locator("main summary").click();
    await sound("ajouter");
    await field("secret").press("Enter");
    await expect(tab.locator("#reglage-erreur")).toBeVisible();
    await expect(field("imap_host")).toHaveAttribute("aria-invalid", "true");
    await expect(field("secret")).toHaveValue("mailbox-nouvelle");
    await sound("refus");
    await field("imap_host").fill("imap.example.org");
    await field("enabled").check();
    await field("secret").press("Enter");
    await expect(tab.getByRole("heading", { level: 1, name: w.confirm })).toBeVisible();
    await expect(tab.locator("#manque")).toBeVisible();
    await expect(tab.locator("#settings-mailbox")).toHaveCount(0);
    await sound("manque");
    await context.close();
  }
  expect(sql("SELECT count(*) FROM mailboxes WHERE address = 'nouvelle@example.org'")).toBe("0");

  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto("/admin/mailboxes/confirm?version=0&address=nouvelle@example.org&imap_host=imap.example.org&smtp_host=smtp.example.org&smtp_port=465&secret=mailbox-nouvelle");
  const save = page.locator("#settings-mailbox button");
  await page.locator("#reauth button").click();
  await expect(save).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Enregistré." })).toBeVisible();
  await expect(page.getByRole("heading", { level: 2, name: "nouvelle@example.org" })).toBeVisible();
  await expect(page.getByText("mailbox-secret.sh mailbox-nouvelle")).toBeVisible();
  await page.screenshot({ path: info.outputPath("p2-t38c-enregistree.png"), fullPage: true });
  expect(sql("SELECT enabled, setup_version FROM mailboxes WHERE address = 'nouvelle@example.org'")).toBe("f|1");
  // P2-T38b : « Tester » au clavier ; sans mot de passe sur le serveur, chaque côté le dit et rien n'est joint.
  // La base est partagée : d'autres essais y laissent leurs boîtes.
  const added = page.getByRole("button", { name: "Tester", description: /^nouvelle@example\.org/ });
  await added.press("Enter");
  const tried = page.getByRole("status").filter({ hasText: "À corriger." });
  await expect(tried.getByRole("listitem")).toHaveCount(2);
  await expect(tried).toContainText("Réception : mot de passe absent du serveur");
  await expect(added).toBeFocused();
  await page.screenshot({ path: info.outputPath("p2-t38b-essai.png"), fullPage: true });
  await page.getByRole("link", { name: "Modifier", description: "nouvelle@example.org" }).click();
  await page.locator("main summary").click();
  await page.getByRole("button", { name: "Lire les dossiers" }).press("Enter");
  await expect(page.locator("#dossiers-lus")).toContainText("Envoi : mot de passe absent du serveur");
  await page.screenshot({ path: info.outputPath("p2-t38b-dossiers.png"), fullPage: true });
  sql("DELETE FROM mailboxes WHERE address = 'nouvelle@example.org'");
  expect(problems.filter((text) => !/422 \(Unprocessable/.test(text))).toEqual([]);
});

test("ac_p6_t11_ai_service_e2e", async ({ browser }, info) => {
  // P6-T11e2 (ADR 0031) : choisir un service d'IA, le confirmer avec sa clé d'accès puis sa clé d'API, le tester, l'oublier. Aucun relais
  // n'écoute : le test dit qu'il n'a pas pu joindre le service. Français et arabe, clair et sombre, large et téléphone, axe sans violation.
  sql("UPDATE agents SET role = 'owner' WHERE email = 'admin@example.org'");
  const words = {
    fr: { title: "Un autre service", confirm: "Confirmer le service d’IA", wrong: "Adresse refusée" },
    ar: { title: "خدمة أخرى", confirm: "تأكيد خدمة الذكاء الاصطناعي", wrong: "العنوان مرفوض" },
  } as const;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const name = `p6-t11-${language}-${colorScheme}-${width}`;
    const sound = async (screen: string) => {
      await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/admin/ai");
    await expect(tab.getByRole("heading", { level: 2, name: w.title })).toBeVisible();
    const [service, address, model] = [tab.locator('select[name="service"]'), tab.locator('input[name="address"]'), tab.locator('input[name="model"]')];
    await expect(address).toBeHidden();
    await sound("page");
    // Sans service, son formulaire est rangé (P1-T27d).
    await expect(service).toBeHidden();
    await tab.locator("#regler-service > summary").press("Enter");
    await service.selectOption("other");
    await address.fill("http://llm.example.org");
    await model.fill("modele-1");
    await tab.keyboard.press("Enter");
    await expect(tab.locator("#erreur-service")).toContainText(w.wrong);
    await expect(address).toHaveValue("http://llm.example.org");
    await sound("refus");
    await service.selectOption("mistral");
    await expect(address).toBeHidden();
    await model.press("Enter");
    await expect(tab.getByRole("heading", { level: 1, name: w.confirm })).toBeVisible();
    await expect(tab.locator('input[name="key"]')).toBeHidden();
    await sound("confirmer");
    await context.close();
  }
  expect(sql("SELECT count(*) FROM ai_service")).toBe("0");

  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto("/admin/ai/service/confirm?service=mistral&model=modele-1");
  const key = page.locator('input[name="key"]');
  await page.locator("#reauth button").click();
  await expect(key).toBeFocused();
  await key.fill("deux mots");
  await page.keyboard.press("Enter");
  await expect(page.locator("#enrol-status")).toContainText("clé d’API manque");
  await key.fill("sk-inventee");
  await page.screenshot({ path: info.outputPath("p6-t11-cle.png"), fullPage: true });
  await page.keyboard.press("Enter");
  await expect(page.locator("#service-enregistre")).toContainText("Pas encore testé");
  expect(await page.content()).not.toContain("sk-inventee");
  await page.locator("#service").getByRole("button", { name: "Tester" }).press("Enter");
  await expect(page.locator("#erreur-service")).toContainText("ne répond pas");
  await expect(page.locator("#erreur-service")).toBeFocused();
  await page.screenshot({ path: info.outputPath("p6-t11-essai.png"), fullPage: true });
  await page.locator("#service").getByRole("button", { name: "Oublier ce service" }).click();
  await page.locator("#reauth button").click();
  const forget = page.locator("#settings-ai-service button");
  await expect(forget).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.locator("#service")).toBeVisible();
  await expect(page.locator("#service-enregistre")).toHaveCount(0);
  expect(sql("SELECT count(*) FROM ai_service")).toBe("0");
  expect(problems.filter((text) => !/422 \(Unprocessable/.test(text))).toEqual([]);
});

test("ac_p2_t36_one_settings_page_e2e", async ({ browser }, info) => {
  // P2-T36a (F-ADMIN-4) : la page unique « Réglages », trouvée et parcourue au clavier. La recherche filtre pendant la frappe, sans
  // perdre le focus ni la saisie. Français et arabe, clair et sombre, large et téléphone, axe sans violation.
  const words = {
    fr: { title: "Réglages", typed: "signature", nothing: "Aucun réglage ne correspond." },
    ar: { title: "الإعدادات", typed: "توقيع", nothing: "لا يوجد إعداد مطابق." },
  } as const;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const name = `p2-t36-${language}-${colorScheme}-${width}`;
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const sound = async (screen: string) => {
      await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/inbox?view=mine");
    await openRailMenu(tab);
    await tab.locator("#reglages").press("Enter");
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await expect(tab.locator("#reglages")).toHaveAttribute("aria-current", "page");
    const rows = tab.locator("#reglages-liste li");
    const all = await rows.count();
    expect(all).toBeGreaterThan(15);
    await sound("page");
    const search = tab.locator('main input[name="q"]');
    const announced = await tab.locator("#reglages-nombre").elementHandle();
    await search.focus();
    await tab.keyboard.type(w.typed);
    await expect(rows).toHaveCount(1);
    await expect(search).toBeFocused();
    await expect(search).toHaveValue(w.typed);
    await sound("recherche");
    expect(await announced?.evaluate((zone) => zone.isConnected && zone.textContent !== ""), "zone d'état gardée").toBe(true);
    await tab.keyboard.type("zzz");
    await expect(tab.getByRole("status").filter({ hasText: w.nothing })).toBeVisible();
    // Entrée ne recharge pas la page ; tout effacer rend la liste entière.
    await tab.keyboard.press("ControlOrMeta+a");
    await tab.keyboard.press("Delete");
    await tab.keyboard.press("Enter");
    await expect(rows).toHaveCount(all);
    await expect(search).toBeFocused();
    await tab.locator('#reglages-liste a[href="/admin/settings#signature"]').press("Enter");
    await expect(tab.locator("#signature")).toBeInViewport();
    await expect(tab.locator("#reglages")).toHaveAttribute("aria-current", "true");
    expect(errors, name).toEqual([]);
    await context.close();
  }
});

test("ac_p2_t34_organisation_page_e2e", async ({ browser }, info) => {
  // P2-T34 (F-GDPR-2) : l'association remplie au clavier depuis la navigation, puis la politique lue par un visiteur sans
  // session. Français et arabe, clair et sombre, large et téléphone, axe sans violation. Association inventée.
  const words = {
    fr: { title: "Association et confidentialité", policy: "Politique de confidentialité", missing: "Nom de l'association" },
    ar: { title: "الجمعية والخصوصية", policy: "سياسة الخصوصية", missing: "اسم الجمعية" },
  } as const;
  const typed = [
    ["name", "Association Exemple"], ["address", "1 rue des Exemples\n75000 Paris, France"], ["contact", "donnees@example.org"],
    ["host", "Hébergeur Exemple, France"], ["mail_host", "Courrier Exemple, Suisse"],
  ] as const;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    sql(`UPDATE service_settings SET org_name = NULL, org_address = NULL, org_contact = NULL, org_host = NULL, org_mail_host = NULL,
         org_backup_days = NULL, org_outside_eu = NULL`);
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const name = `p2-t34-${language}-${colorScheme}-${width}`;
    const sound = async (on: Page, screen: string) => {
      await expect(on.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
      expect(await on.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: on }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await on.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/inbox?view=mine");
    await openRailMenu(tab);
    await tab.locator("#reglages").click();
    await tab.locator('#reglages-liste a[href="/admin/organisation#confidentialite"]').click();
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await expect(tab.locator("#politique a")).toHaveCount(0);
    // Un champ oublié est nommé, et la saisie reste.
    await tab.locator('input[name="backup_days"]').fill("35");
    await tab.keyboard.press("Enter");
    await expect(tab.getByRole("alert")).toContainText(w.missing);
    await expect(tab.locator('input[name="name"]')).toHaveAttribute("aria-invalid", "true");
    await expect(tab.locator('input[name="backup_days"]')).toHaveValue("35");
    await sound(tab, "refus");
    await tab.locator('input[name="name"]').focus();
    for (const [field, text] of typed) {
      await expect(tab.locator(`[name="${field}"]`)).toBeFocused();
      await tab.keyboard.type(text);
      await tab.keyboard.press("Tab");
    }
    await expect(tab.locator('input[name="outside_eu"]')).toBeFocused();
    await tab.keyboard.press("Space");
    await tab.keyboard.press("Tab");
    await tab.keyboard.press("Enter");
    await expect(tab.getByRole("status").filter({ hasText: /./ }).first()).toBeVisible();
    await expect(tab.locator("#politique a")).toHaveAttribute("href", new RegExp(`/privacy/${language}$`));
    await sound(tab, "page");
    await context.close();
    // Un visiteur, sans session ni cookie.
    const visitor = await browser.newContext({ baseURL: info.project.use.baseURL, colorScheme, viewport: { width, height: 900 } });
    const policy = await visitor.newPage();
    const answer = await policy.goto(`/privacy/${language}`);
    expect(answer?.status()).toBe(200);
    await expect(policy.getByRole("heading", { level: 1, name: w.policy })).toBeVisible();
    await expect(policy.locator("address")).toContainText("75000 Paris");
    expect(await visitor.cookies()).toEqual([]);
    await sound(policy, "politique");
    await visitor.close();
  }
});

test("ac_p2_t35_accent_page_e2e", async ({ browser }, info) => {
  // P2-T35b (F-ADMIN-3) : une couleur trop claire est refusée et la plus proche proposée ; enregistrée, elle colore aussitôt
  // l'outil et la page de connexion, sans défaut de contraste ; puis celle d'origine revient.
  const saved = { fr: "Enregistrer la couleur", ar: "حفظ اللون" } as const;
  for (const [language, colorScheme, width] of [["fr", "light", 1280], ["ar", "dark", 390]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const problems: string[] = [];
    // Le refus (422) s'écrit de lui-même dans la console.
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type()) && !msg.text().includes("422")) problems.push(msg.text()); });
    const action = (page: typeof tab) => page.evaluate(() => getComputedStyle(document.documentElement).getPropertyValue("--action").trim().toLowerCase());
    const sound = async (page: typeof tab, where: string) => {
      const results = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${language} ${where} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "rien ne déborde").toBe(true);
    };
    await tab.goto("/admin/organisation");
    const origin = await action(tab);
    const colour = tab.locator('input[name="accent"]');
    const save = tab.getByRole("button", { name: saved[language] });
    await colour.fill("#ffe14d");
    await save.press("Enter");
    await expect(tab.locator("#couleur [role=alert]")).toBeVisible();
    await expect(colour).toHaveAttribute("aria-invalid", "true");
    const offered = await colour.inputValue();
    expect(offered).not.toBe("#ffe14d");
    expect(await action(tab)).toBe(origin);
    await tab.locator("#couleur").screenshot({ path: info.outputPath(`p2-t35-refus-${language}-${width}.png`) });
    for (const picked of [offered, "#0b6b4f"]) {
      await colour.fill(picked);
      await save.press("Enter");
      await expect(tab.locator("#couleur p.fait")).toBeVisible();
      await expect(tab.locator(`link[href="/static/waqf-couleur-${picked.slice(1)}.css"]`)).toHaveCount(1);
      if (colorScheme === "light") expect(await action(tab)).toBe(picked);
      else expect([origin, picked]).not.toContain(await action(tab));
      await sound(tab, picked);
    }
    await tab.screenshot({ path: info.outputPath(`p2-t35-couleur-${language}-${width}.png`), fullPage: true });
    const visitor = await browser.newContext({ baseURL: info.project.use.baseURL, colorScheme, viewport: { width, height: 800 } });
    const login = await visitor.newPage();
    await login.goto("/login");
    expect(await action(login)).toBe(await action(tab));
    await sound(login, "connexion");
    await login.screenshot({ path: info.outputPath(`p2-t35-connexion-${language}-${width}.png`) });
    await visitor.close();
    await tab.locator('#couleur button[name="original"]').press("Enter");
    await expect(tab.locator('#couleur button[name="original"]')).toHaveCount(0);
    expect(await action(tab)).toBe(origin);
    expect(problems).toEqual([]);
    await context.close();
  }
});

// Un essai par langue : ensemble, ils dépasseraient la limite de temps sur une machine lente.
for (const [language, colorScheme, width] of [["fr", "light", 1280], ["ar", "dark", 390]] as const) {
  test(`ac_p2_t35_logo_page_e2e (${language})`, async ({ browser }, info) => {
    // P2-T35b (F-ADMIN-3) : un logo choisi dans un fichier, suivi jusqu'à sa copie, montré, puis pris ; un visiteur le voit à la
    // connexion ; retiré, il n'y est plus. Aucun service de copie ici : la base joue son rôle.
    const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");
    const words = {
    fr: { wait: "préparation", use: "Utiliser ce logo", remove: "Retirer le logo", heavy: "trop lourde", format: "n'est pas une image" },
    ar: { wait: "تجهيزها", use: "استخدام هذا الشعار", remove: "إزالة الشعار", heavy: "كبيرة جدًا", format: "ليس صورة" },
    } as const;
    const settle = (what: string) => sql(`UPDATE article_images SET source = NULL, settled_at = now(), ${what} WHERE state = 'pending'`);
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const problems: string[] = [];
    // Un refus (415, 422) s'écrit de lui-même dans la console.
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type()) && !/ 4(15|22) /.test(msg.text())) problems.push(msg.text()); });
    tab.on("pageerror", (err) => problems.push(err.message));
    await tab.goto("/admin/organisation");
    const [file, told, use] = [tab.locator("#logo-fichier"), tab.locator("#logo-etat"), tab.getByRole("button", { name: w.use })];
    const pick = (buffer: Buffer) => file.setInputFiles({ name: "nom-du-fichier.png", mimeType: "image/png", buffer });
    await pick(Buffer.from("<svg/>"));
    await expect(told).toContainText(w.format);
    await pick(Buffer.alloc(2 * 1024 * 1024 + 1));
    await expect(told).toContainText(w.heavy);
    await pick(png);
    await expect(told).toContainText(w.wait);
    await expect.poll(() => sql("SELECT count(*) FROM article_images WHERE state = 'pending'")).toBe("1");
    settle("state = 'refused', refusal = 'too_heavy'");
    await expect(told).toContainText(w.heavy);
    await expect(use).toHaveCount(0);

    // Une saisie en cours dans un autre formulaire reste.
    await tab.locator('input[name="host"]').fill("Hébergeur en cours");
    const [sent] = await Promise.all([tab.waitForRequest("**/admin/organisation/logo/new"), pick(png)]);
    expect(JSON.stringify(await sent.allHeaders()) + (sent.postData() ?? "")).not.toContain("nom-du-fichier");
    await expect.poll(() => sql("SELECT count(*) FROM article_images WHERE state = 'pending'")).toBe("1");
    // Un autre fichier choisi pendant la préparation : lui seul est montré, même si le premier est prêt avant.
    const first = sql("SELECT id FROM article_images WHERE state = 'pending'");
    await tab.waitForTimeout(300);
    await pick(png);
    await expect.poll(() => sql("SELECT count(*) FROM article_images WHERE state = 'pending'")).toBe("2");
    const ready = `state = 'ready', png = decode('${png.toString("hex")}', 'hex'), width = 1, height = 1`;
    sql(`UPDATE article_images SET source = NULL, settled_at = now(), ${ready} WHERE id = '${first}'`);
    await tab.waitForTimeout(2_500);
    await expect(use).toHaveCount(0);
    settle(ready);
    await expect(use).toBeFocused();
    await expect(tab.locator('#logo input[name="logo"][value]')).not.toHaveValue(first);
    const shown = () => tab.locator("#logo img").evaluateAll((all) => all.map((img) => (img as HTMLImageElement).naturalWidth));
    await expect.poll(shown).toEqual([1, 1]);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "rien ne déborde").toBe(true);
    await use.press("Enter");
    await expect(tab.locator("#logo p.fait")).toBeVisible();
    await expect(tab.locator('input[name="host"]')).toHaveValue("Hébergeur en cours");

    const visitor = await browser.newContext({ baseURL: info.project.use.baseURL, colorScheme });
    const login = await visitor.newPage();
    await login.goto("/login");
    await expect.poll(() => login.locator("img.logo").evaluate((img) => (img as HTMLImageElement).naturalWidth)).toBe(1);
    await tab.getByRole("button", { name: w.remove }).press("Enter");
    await expect(tab.locator("#logo img")).toHaveCount(0);
    await login.reload();
    await expect(login.locator("img.logo")).toHaveCount(0);
    await visitor.close();
    expect(problems).toEqual([]);
    sql("DELETE FROM article_images");
    await context.close();
  });
}

test("ac_p2_t35_tool_name_page_e2e", async ({ browser }, info) => {
  // P2-T35a (F-ADMIN-3) : le nom de l'outil changé au clavier, lu aussitôt dans le titre de l'onglet, puis par un visiteur ;
  // vidé, celui d'origine revient. Nom inventé.
  const words = { fr: { long: "Texte trop long", origin: "Waqf Support" }, ar: { long: "النص طويل جدًا", origin: "دعم الوقف" } } as const;
  for (const [language, colorScheme, width] of [["fr", "light", 1280], ["ar", "dark", 390]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const problems: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) problems.push(msg.text()); });
    const w = words[language];
    await tab.goto("/admin/organisation");
    await expect(tab).toHaveTitle(new RegExp(w.origin));
    const name = tab.locator('input[name="tool_name"]');
    await name.evaluate((input) => input.removeAttribute("maxlength"));
    await name.fill("x".repeat(41));
    await name.press("Enter");
    await expect(tab.getByRole("alert")).toContainText(w.long);
    await expect(name).toHaveAttribute("aria-invalid", "true");
    await expect(name).toHaveValue("x".repeat(41));
    // Une saisie en cours dans l'autre formulaire reste.
    await tab.locator('input[name="host"]').fill("Hébergeur en cours");
    await name.fill("Aide <Exemple>");
    await name.press("Enter");
    await expect(tab.locator("#nom-outil p.fait")).toBeVisible();
    await expect(tab.locator('input[name="host"]')).toHaveValue("Hébergeur en cours");
    await expect(tab).toHaveTitle(/Aide <Exemple>/);
    await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "rien ne déborde").toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`p2-t35-${language}-${width}.png`), fullPage: true });
    const visitor = await browser.newContext({ baseURL: info.project.use.baseURL });
    const login = await visitor.newPage();
    await login.goto("/login");
    await expect(login).toHaveTitle(/Aide <Exemple>/);
    await visitor.close();
    await name.fill("");
    await name.press("Enter");
    await expect(tab).toHaveTitle(new RegExp(w.origin));
    // P2-T40a : le fuseau se choisit dans la même page, et les chiffres de l'équipe le nomment.
    const zone = tab.locator('select[name="time_zone"]');
    for (const [value, spoken] of [["America/Los_Angeles", "America/Los Angeles"], ["UTC", "UTC"]]) {
      await tab.goto("/admin/organisation");
      await zone.selectOption(value);
      await tab.locator("#fuseau button").press("Enter");
      await expect(tab.locator("#fuseau p.fait")).toBeVisible();
      await expect(zone).toHaveValue(value);
      await tab.goto("/reports");
      await expect(tab.getByText(`(${spoken})`).first()).toBeVisible();
    }
    // P2-T41 : sans la langue de cet écran, toute la page passe à celle par défaut ; rétablie, elle se choisit de nouveau.
    await tab.goto("/admin/organisation");
    const spoken = tab.locator(`#langues input[value="${language}"]`);
    await spoken.press("Space");
    await tab.locator('select[name="default_language"]').selectOption("en");
    await tab.locator("#langues button").press("Enter");
    await expect(tab.locator("html")).toHaveAttribute("lang", "en");
    await expect(tab.locator("#langues p.fait")).toBeVisible();
    await expect(tab.locator('#langues input[name="language"]:checked')).toHaveCount(2);
    await spoken.press("Space");
    await tab.locator('select[name="default_language"]').selectOption("fr");
    await tab.locator("#langues button").press("Enter");
    await expect(tab.locator("html")).toHaveAttribute("lang", language);
    expect(problems.filter((text) => !/422 \(Unprocessable/.test(text))).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t13f_rules_screen_with_keyboard_and_arabic", async ({ browser }, info) => {
  // P1-T13f : ajouter deux règles, les ordonner, en couper une et essayer une demande, au clavier seul ; français puis arabe.
  const words = {
    fr: { save: "Enregistrer", up: "Monter", off: "Couper", trial: "Essayer", rule: "Règle qui décide", chance: "Aucune règle ne dit à qui la donner" },
    ar: { save: "حفظ", up: "رفع", off: "إيقاف", trial: "تجربة", rule: "القاعدة التي تقرر", chance: "لا قاعدة تحدد من يستلمه" },
  } as const;
  for (const [language, colorScheme, width] of [["fr", "light", 1280], ["ar", "dark", 390]] as const) {
    sql("DELETE FROM routing_rules");
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    const press = async (target: Locator) => {
      await target.focus();
      await Promise.all([tab.waitForEvent("load"), tab.keyboard.press("Enter")]);
    };
    for (const [name, channel] of [["Emails", "email"], ["Tout", ""]]) {
      await tab.goto("/admin/routing");
      await press(tab.locator('a[href="/admin/routing/rules/new"]'));
      await tab.locator('input[name="name"]').fill(name);
      await tab.locator('select[name="channel"]').selectOption(channel);
      await tab.locator('select[name="to"]').first().selectOption({ index: 1 });
      await tab.locator('input[name="percent"]').first().fill("50");
      await press(tab.locator("#main").getByRole("button", { name: w.save, exact: true }));
      await expect(tab).toHaveURL(/\/admin\/routing\?saved=1$/);
    }
    const names = tab.locator(".regles h3 bdi");
    await expect(names).toHaveText(["Emails", "Tout"]);
    await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
    const ask = async () => {
      await tab.locator('select[name="channel"]').selectOption("email");
      await press(tab.getByRole("button", { name: w.trial, exact: true }));
      return tab.locator('#main p[role="status"]');
    };
    await expect(await ask()).toContainText("Emails");
    await press(tab.locator(".regles > li").nth(1).getByRole("button", { name: w.up, exact: true }));
    await expect(names).toHaveText(["Tout", "Emails"]);
    await expect(await ask()).toHaveText(new RegExp(`${w.rule}.*Tout`));
    for (const rank of [0, 1]) await press(tab.locator(".regles > li").nth(rank).getByRole("button", { name: w.off, exact: true }));
    await expect(await ask()).toContainText(w.chance);
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "rien ne déborde").toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`p1-t13f-${language}.png`), fullPage: true });
    await tab.goto("/admin/routing/rules/new");
    await tab.screenshot({ path: info.outputPath(`p1-t13f-${language}-regle.png`), fullPage: true });
    expect(errors).toEqual([]);
    await context.close();
  }
  sql("DELETE FROM routing_rules");
});

test("ac_p2_t23_priority_rule_with_keyboard_and_arabic", async ({ browser }, info) => {
  // P2-T23 : une règle qui fixe seulement la priorité, au clavier : refusée si elle ne fait rien, puis enregistrée et essayée.
  const words = {
    fr: { save: "Enregistrer", trial: "Essayer", nothing: "Cette règle ne ferait rien", high: "Priorité : haute" },
    ar: { save: "حفظ", trial: "تجربة", nothing: "هذه القاعدة لا تفعل شيئًا", high: "الأولوية: عالية" },
  } as const;
  for (const [language, colorScheme, width] of [["fr", "light", 1280], ["ar", "dark", 390]] as const) {
    sql("DELETE FROM routing_rules");
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    const main = tab.locator("#main");
    const save = async () => {
      await main.getByRole("button", { name: w.save, exact: true }).focus();
      await tab.keyboard.press("Enter");
    };
    await tab.goto("/admin/routing/rules/new");
    await tab.locator('input[name="name"]').fill("Formulaire");
    await tab.locator('select[name="channel"]').selectOption("widget");
    await save();
    await expect(main.getByRole("alert")).toContainText(w.nothing);
    await expect(tab.locator('select[name="channel"]')).toHaveValue("widget");
    await tab.locator('select[name="priority"]').selectOption("high");
    await tab.screenshot({ path: info.outputPath(`p2-t23-${language}-regle.png`), fullPage: true });
    await save();
    await expect(tab).toHaveURL(/\/admin\/routing\?saved=1$/);
    await expect(tab.locator(".regles li li")).toHaveText([w.high]);
    await tab.locator('select[name="channel"]').selectOption("widget");
    await tab.getByRole("button", { name: w.trial, exact: true }).focus();
    await tab.keyboard.press("Enter");
    await expect(main.getByRole("status").last()).toHaveText(`${w.high} · Formulaire`);
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), "rien ne déborde").toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`p2-t23-${language}.png`), fullPage: true });
    expect(errors.filter((text) => !/422 \(Unprocessable/.test(text))).toEqual([]);
    await context.close();
  }
  sql("DELETE FROM routing_rules");
});

test("ac_p2_t8b_export_screen_e2e", async ({ browser }, info) => {
  // P2-T8b6 (F-CONTACT-5) : du panneau d'une demande à la page d'export, puis le fichier avec la clé. Français et arabe,
  // clair et sombre, large et téléphone, axe sans violation. Données inventées.
  const number = `WS-${sql(`WITH c AS (INSERT INTO contacts (display_name, unverified_email) VALUES ('Salma', 'salma-autre@example.net') RETURNING id),
         e AS (INSERT INTO contact_emails (email, contact_id, status) SELECT 'salma@example.net', id, 'verified' FROM c),
         v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
               SELECT id, 'email', 'Demande de Salma', 'open', now() FROM c RETURNING id, contact_id, number),
         m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
               SELECT id, 'inbound', contact_id, 'message-de-salma' FROM v)
    SELECT number FROM v`)}`;
  const words = {
    fr: { link: "Exporter ses données", title: "Exporter les données d'une personne", unsure: "(non confirmée)" },
    ar: { link: "تصدير بياناته", title: "تصدير بيانات شخص", unsure: "salma-autre@example.net" },
  } as const;
  for (const [language, colorScheme, width] of [["fr", "light", 1440], ["ar", "dark", 1440], ["fr", "dark", 390], ["ar", "light", 390]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    if (width > 390) {
      await tab.goto(`/c/${number}`);
      await tab.locator("#gerer-personne").click();
      await tab.getByRole("link", { name: w.link }).click();
    } else await tab.goto(`/c/${number}/export`);
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await expect(tab.locator("#main")).toContainText("salma@example.net");
    await expect(tab.locator("#main")).toContainText(w.unsure);
    await expect(tab.locator("#export-person button")).toBeHidden();
    const name = `p2-t8b-export-${language}-${colorScheme}-${width}`;
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} : rien ne déborde`).toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${name} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`${name}.png`), fullPage: true });
    await context.close();
  }
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto(`/c/${number}/export`);
  await page.locator("#reauth button").click();
  const button = page.locator("#export-person button");
  await expect(button).toBeVisible();
  const shown = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(shown.violations.map((v) => `${v.id} (${v.nodes.length})`)).toEqual([]);
  const [download] = await Promise.all([page.waitForEvent("download"), button.click()]);
  expect(download.suggestedFilename()).toBe(`export-${number}.zip`);
  const file = info.outputPath("p2-t8b-export.zip");
  await download.saveAs(file);
  const zip = fs.readFileSync(file);
  expect(zip.subarray(0, 4).toString("latin1")).toBe("PK\x03\x04");
  expect(zip.includes("export.json") && zip.includes("message-de-salma")).toBe(true);
  await expect(page.locator("#enrol-status")).toContainText("Le fichier est téléchargé.");
  await expect(button).toBeHidden();
  expect(problems).toEqual([]);
});

test("ac_p5_t16_export_with_the_key_e2e", async ({ browser }, info) => {
  // P5-T16 : de l'écran « Listes » à la page d'export, puis le fichier de cette recherche avec la vraie clé. Français et arabe,
  // clair et sombre, large et téléphone, axe sans violation. Données inventées.
  sql(`INSERT INTO bot_versions (number, origin, languages, texts, content_digest, record_digest, author_id, created_at)
         SELECT 9051, 'publish', '{fr}', '{"format":3,"flows":[],"responses":[]}', sha256('contenu-9051'), sha256('version-9051'), id, now() FROM agents ORDER BY created_at, id LIMIT 1;
       WITH l AS (INSERT INTO bot_lists (name, created_at) VALUES ('Idées à garder', now()) RETURNING id),
         e AS (INSERT INTO bot_list_entries (list_id, bot_version, bot_at, locale, created_at, status_since)
               SELECT id, 9051, '1.4.0', 'fr', now(), now() FROM l, generate_series(1, 2) RETURNING id),
         n AS (SELECT id, row_number() OVER () AS n FROM e)
       INSERT INTO bot_list_answers (entry_id, rank, question, is_email, value)
         SELECT id, 1, 3, true, 'idee' || n || '@example.net' FROM n`);
  const words = { fr: ["Exporter les listes", "Exporter en CSV"], ar: ["تصدير القوائم", ""] } as const;
  const tags = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"];
  for (const [language, colorScheme, width] of [["fr", "light", 1440], ["ar", "dark", 1440], ["fr", "dark", 390], ["ar", "light", 390]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    await tab.goto("/bot/lists/export?status=new&q=idee1");
    await expect(tab.getByRole("heading", { level: 1, name: words[language][0] })).toBeVisible();
    await expect(tab.locator("#export-lists button")).toBeHidden();
    const name = `p5-t16-export-${language}-${colorScheme}-${width}`;
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} : rien ne déborde`).toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(tags).analyze();
    expect(results.violations.map((v) => `${name} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`${name}.png`), fullPage: true });
    await context.close();
  }
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto("/bot/lists?q=idee1");
  await page.getByRole("link", { name: words.fr[1] }).click();
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  const button = page.locator("#export-lists button");
  await expect(button).toBeFocused();
  const [download] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("Enter")]);
  expect(download.suggestedFilename()).toBe("waqf-lists.csv");
  const file = info.outputPath("p5-t16-listes.csv");
  await download.saveAs(file);
  const csv = fs.readFileSync(file, "utf8");
  expect(csv.includes("idee1@example.net") && !csv.includes("idee2@example.net"), "la recherche de la page").toBe(true);
  await expect(page.locator("#enrol-status")).toHaveText("Le fichier est dans vos téléchargements. Pour un autre export, rechargez cette page.");
  await expect(button).toBeHidden();
  expect(problems).toEqual([]);
});

test("ac_p2_t13_full_copy_screen_e2e", async ({ browser }, info) => {
  // P2-T13d (F-GDPR-3) : des réglages à la page, la vraie clé, puis la copie faite par le service et la page qui se met à jour
  // seule ; suppression. Français et arabe, clair et sombre, large et téléphone, axe sans violation. Données inventées.
  test.setTimeout(120_000);
  const words = {
    fr: { title: "Copie de toutes les données", ready: "La copie est prête, sur le serveur." },
    ar: { title: "نسخة من جميع البيانات", ready: "النسخة جاهزة على الخادم." },
  } as const;
  const views = [["fr", "light", 1440], ["ar", "dark", 1440], ["fr", "dark", 390], ["ar", "light", 390]] as const;
  const look = async (state: "demande" | "prete") => {
    for (const [language, colorScheme, width] of views) {
      const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
      await tab.goto("/admin/export");
      await expect(tab.getByRole("heading", { level: 1, name: words[language].title })).toBeVisible();
      if (state === "prete") await expect(tab.getByRole("status")).toContainText(words[language].ready);
      else await expect(tab.locator("#export-everything button")).toBeHidden();
      const name = `p2-t13d-${state}-${language}-${colorScheme}-${width}`;
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}.png`), fullPage: true });
      await context.close();
    }
  };
  await look("demande");
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto("/admin/export");
  await page.locator("#reauth button").click();
  const button = page.locator("#export-everything button");
  await expect(button).toBeVisible();
  await button.click();
  // La page relue seule montre un lien quand c'est fini.
  await page.getByRole("link", { name: "La préparation est finie. Voir le résultat" }).click({ timeout: 60_000 });
  await expect(page.getByRole("status").filter({ hasText: "La copie est prête" })).toBeVisible();
  const folder = path.join("/tmp/waqf_e2e-blobs", (await page.locator("#copie-dossier").textContent()) ?? "");
  expect(fs.readdirSync(folder)).toEqual(expect.arrayContaining(["manifest.json", "messages.jsonl", "audit-000001.jsonl", "files"]));
  expect(fs.statSync(folder).mode & 0o777).toBe(0o700);
  await look("prete");
  await page.getByRole("button", { name: "Supprimer la copie" }).click();
  await expect(page.getByText("La copie est supprimée.")).toBeVisible();
  await expect.poll(() => fs.existsSync(folder), { timeout: 70_000 }).toBe(false);
  expect(problems).toEqual([]);
});

test("ac_p2_t24_audit_export_screen_e2e", async ({ browser }, info) => {
  // P2-T24 (F-ADMIN-2, D21) : du journal à la page d'export, la vraie clé, le fichier signé remis au navigateur, puis la suite
  // proposée. Français et arabe, clair et sombre, large et téléphone, axe sans violation. Données inventées.
  const words = {
    fr: { link: "Exporter le journal d'audit", start: "Télécharger le fichier" },
    ar: { link: "تصدير سجل التدقيق", start: "تنزيل الملف" },
  } as const;
  const tags = ["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"];
  // Un export déjà fait : le choix entre tout et la suite est montré.
  sql(`SELECT audit.audit_append('agent', (SELECT id FROM agents WHERE email = 'admin@example.org'), 'audit.exported', NULL, NULL, '{"after": 0, "last": 1, "rows": 1, "complete": true}')`);
  for (const [language, colorScheme, width] of [["fr", "light", 1440], ["ar", "dark", 1440], ["fr", "dark", 390], ["ar", "light", 390]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    await tab.goto("/admin/audit");
    // Au téléphone, une ligne du journal se lit de haut en bas, sans rien faire glisser.
    await expect(tab.locator(".journal").getByRole("columnheader")).toHaveCount(5);
    if (width === 390) {
      for (const narrow of [390, 320]) {
        await tab.setViewportSize({ width: narrow, height: 844 });
        const hidden = await tab.locator(".tableau").evaluate((box) => box.scrollWidth - box.clientWidth);
        expect(hidden, `${language} ${narrow} : rien à faire glisser`).toBe(0);
      }
      await tab.setViewportSize({ width, height: 844 });
      const phone = await new AxeBuilder({ page: tab }).withTags(tags).analyze();
      expect(phone.violations.map((v) => `journal ${language} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    }
    await tab.screenshot({ path: info.outputPath(`p2-t24-journal-${language}-${colorScheme}-${width}.png`), fullPage: true });
    await tab.getByRole("link", { name: w.link }).click();
    await expect(tab.getByRole("heading", { level: 1, name: w.link })).toBeVisible();
    await expect(tab.locator("#export-audit button")).toBeHidden();
    // Ce que la clé découvre, montré sans elle pour le regarder dans chaque rendu.
    await tab.locator("#export-audit").evaluate((form: HTMLElement) => (form.hidden = false));
    await tab.locator("#reauth").evaluate((form: HTMLElement) => (form.hidden = true));
    await expect(tab.locator("#export-audit input[type=radio]")).toHaveCount(2);
    await expect(tab.getByRole("button", { name: w.start })).toBeVisible();
    const name = `p2-t24-${language}-${colorScheme}-${width}`;
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} : rien ne déborde`).toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(tags).analyze();
    expect(results.violations.map((v) => `${name} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`${name}.png`), fullPage: true });
    await context.close();
  }
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto("/admin/audit/export");
  const take = async () => {
    await page.locator("#reauth button").focus();
    await page.keyboard.press("Enter");
    const button = page.locator("#export-audit button");
    await expect(button).toBeVisible();
    await expect(page.locator("#export-audit :focus")).toHaveCount(1);
    const [download] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("Enter")]);
    const file = info.outputPath(download.suggestedFilename());
    await download.saveAs(file);
    await expect(page.locator("#enrol-status")).toHaveText("Le fichier est téléchargé. Il va jusqu'à la fin du journal.");
    await expect(button).toBeHidden();
    return { name: download.suggestedFilename(), lines: fs.readFileSync(file, "utf8").trimEnd().split("\n").map((l) => JSON.parse(l)) };
  };
  // Coupé en route : la page dit de refaire le même export, sans prétendre que rien n'est écrit.
  await page.evaluate(() => {
    const blob = Response.prototype.blob;
    Response.prototype.blob = () => {
      Response.prototype.blob = blob;
      return Promise.reject(new TypeError("coupé"));
    };
  });
  await page.locator("#reauth button").click();
  await page.locator("#export-audit button").click();
  await expect(page.locator("#enrol-status")).toHaveText("Le fichier n'est pas arrivé en entier. Refaites le même export, sans changer de choix.");
  await page.reload();
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  const first = await take();
  const last = Number(/^journal-audit-0-(\d+)\.jsonl$/.exec(first.name)?.[1]);
  expect(first.lines[0]).toMatchObject({ format: "audit-export-v1", after_seq: 0 });
  expect(first.lines.at(-2)).toMatchObject({ end: true, complete: true });
  expect(first.lines.at(-1).signature).toMatch(/^hmac-sha256:[0-9a-f]{64}$/);
  // La suite du dernier fichier : la ligne du premier export en fait partie.
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  await page.getByRole("link", { name: "Faire un autre export" }).click();
  await expect(page.locator("#export-audit")).toBeHidden();
  await page.locator(`#export-audit input[value="${last}"]`).evaluate((input: HTMLInputElement) => (input.checked = true));
  const second = await take();
  expect(second.name).toMatch(new RegExp(`^journal-audit-${last}-\\d+\\.jsonl$`));
  expect(second.lines[1]).toMatchObject({ prev_hash: first.lines.at(-3).hash });
  expect(second.lines.some((l) => l.action === "audit.exported")).toBe(true);
  expect(problems).toEqual([]);
});

test("ac_p2_t8b_erase_screen_e2e", async ({ browser }, info) => {
  // P2-T8b2 (F-CONTACT-4) : du panneau d'une demande à la page d'effacement, puis avec la clé. Français et arabe, clair
  // et sombre, large et téléphone, axe sans violation. Données inventées.
  const number = `WS-${sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Safia') RETURNING id),
         e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'safia@example.net', id FROM c)
    INSERT INTO conversations (contact_id, channel, subject, status, status_since)
    SELECT id, 'email', 'Demande de Safia', 'open', now() FROM c RETURNING number`)}`;
  const words = {
    fr: { link: "Effacer cette personne", title: "Effacer une personne" },
    ar: { link: "محو بيانات هذا الشخص", title: "محو بيانات شخص" },
  } as const;
  for (const [language, colorScheme, width] of [["fr", "light", 1440], ["ar", "dark", 1440], ["fr", "dark", 390], ["ar", "light", 390]] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    if (width > 390) {
      await tab.goto(`/c/${number}`);
      await tab.locator("#gerer-personne").click();
      await tab.getByRole("link", { name: w.link }).click();
    } else await tab.goto(`/c/${number}/erase`);
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await expect(tab.locator("#main")).toContainText("safia@example.net");
    await expect(tab.locator("#erase-person button")).toBeHidden();
    const name = `p2-t8b-${language}-${colorScheme}-${width}`;
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} : rien ne déborde`).toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${name} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`${name}.png`), fullPage: true });
    await context.close();
  }
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto(`/c/${number}/erase`);
  await page.locator("#reauth button").click();
  await expect(page.locator("#erase-person button")).toBeVisible();
  const shown = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(shown.violations.map((v) => `${v.id} (${v.nodes.length})`)).toEqual([]);
  // Une fiche liée apparue depuis la page fait refuser, sans rien effacer.
  sql(`WITH c AS (INSERT INTO contacts (unverified_email) VALUES ('safia@example.net') RETURNING id)
       INSERT INTO contact_emails (email, contact_id) SELECT 'safia-autre@example.net', id FROM c`);
  await page.locator("#erase-person button").click();
  await expect(page.locator("#enrol-status")).toContainText("cette fiche a changé");
  problems.length = 0;
  await page.goto(`/c/${number}/erase`);
  await expect(page.getByText("Une autre fiche utilise une de ces adresses.")).toBeVisible();
  await page.locator("#reauth button").click();
  await page.locator("#erase-person button").click();
  await expect(page.getByText("Cette personne est effacée.")).toBeVisible();
  await page.screenshot({ path: info.outputPath("p2-t8b-fait.png") });
  expect(sql("SELECT count(*) FROM contact_emails WHERE email = 'safia@example.net'")).toBe("0");
  await page.goto(`/c/${number}`);
  await expect(page.locator("#main")).not.toContainText("Safia");
  expect(problems).toEqual([]);
});

test("ac_p2_t37_public_page_e2e", async ({ browser }, info) => {
  // P2-T37a (F-ADMIN-1) : la page « Site public », au clavier. Un enregistrement ne remplace que sa partie : la saisie de l'autre
  // reste. Ce serveur n'envoie pas d'accusés : la page dit pourquoi le formulaire ne s'ouvre pas.
  const words = {
    fr: { title: "Site public", saved: "Réglages enregistrés.", refused: "Domaine refusé : pas un domaine", acks: "accusés de réception sont éteints" },
    ar: { title: "الموقع العام", saved: "حُفظت الإعدادات.", refused: "نطاق مرفوض", acks: "متوقفة" },
  } as const;
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 390], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const w = words[language];
    const name = `p2-t37-${language}-${colorScheme}-${width}`;
    const errors: string[] = [];
    tab.on("pageerror", (err) => errors.push(err.message));
    const sound = async (screen: string) => {
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/admin");
    await tab.locator('main a[href="/admin/public#formulaire"]').press("Enter");
    await expect(tab.getByRole("heading", { level: 1, name: w.title })).toBeVisible();
    await expect(tab.locator("#manque")).toContainText(w.acks);
    await sound("page");
    const sites = tab.locator('textarea[name="sites"]');
    const domains = tab.locator('textarea[name="disposable"]');
    const save = tab.locator("#formulaire form button");
    await sites.fill(`www.${language}-${width}.example.org`);
    await domains.fill("pas un domaine");
    await save.press("Enter");
    const alert = tab.getByRole("alert").filter({ hasText: w.refused });
    await expect(alert).toBeFocused();
    await expect(domains).toHaveAttribute("aria-invalid", "true");
    await sound("refus");
    await domains.fill("jetable.example.com");
    // L'autre partie s'enregistre sans perdre cette saisie.
    await tab.locator("#centre-aide form button").press("Enter");
    await expect(tab.locator("#centre-aide").getByRole("status")).toBeVisible();
    await expect(domains).toHaveValue("jetable.example.com");
    // Le bot montré, puis caché (P2-T37d) ; la page dit que le formulaire, fermé, l'empêche encore de paraître.
    const bot = tab.locator("#bot");
    for (const [from, to] of [["off", "live"], ["live", "off"]]) {
      const choice = bot.locator(`input[name="bot"][value="${from}"]`);
      await expect(choice).toBeChecked();
      await choice.press(from === "off" ? "ArrowDown" : "ArrowUp");
      await expect(bot.locator(`input[name="bot"][value="${to}"]`)).toBeChecked();
      await bot.locator("form button").press("Enter");
      await expect(bot.getByRole("status")).toHaveText(w.saved);
      await sound(`bot-${to}`);
    }
    await expect(domains).toHaveValue("jetable.example.com");
    await save.press("Enter");
    await expect(tab.locator("#formulaire").getByRole("status")).toHaveText(w.saved);
    await tab.reload();
    await expect(sites).toHaveValue(`https://www.${language}-${width}.example.org`);
    expect(errors, name).toEqual([]);
    await context.close();
  }
});

test("ac_p2_t12_quiet_hours_in_the_browser", async ({ browser }, info) => {
  // P2-T12f2 (F-NOTIF-2) : heures calmes sur « Mon compte et sécurité ». Le fuseau du navigateur est proposé, jamais imposé.
  const words = {
    fr: { on: "Ne pas m'envoyer d'avis", digest: "Réunir les mentions", save: "Enregistrer ces horaires", saved: "Horaires enregistrés.", long: "16 heures au plus", time: "indiquez l'heure du résumé" },
    ar: { on: "لا ترسل لي تنبيهات", digest: "جمع الإشارات", save: "حفظ هذه المواعيد", saved: "تم حفظ المواعيد.", long: "16 ساعة على الأكثر", time: "أدخل ساعة الملخّص" },
  } as const;
  for (const [language, colorScheme, width, timezoneId] of [
    ["fr", "light", 1280, "Europe/Paris"], ["ar", "dark", 1280, "Africa/Casablanca"], ["fr", "dark", 360, "Asia/Kolkata"], ["ar", "light", 360, "Europe/Paris"],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width, timezoneId });
    const w = words[language];
    const name = `p2-t12f2-${language}-${colorScheme}-${width}`;
    const errors: string[] = [];
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.goto("/passkeys");
    const box = tab.getByRole("checkbox", { name: w.on });
    const zone = tab.locator("#quiet-zone");
    const until = tab.locator('input[name="until"]');
    const status = tab.locator("#quiet-status");
    const save = tab.getByRole("button", { name: w.save });
    await expect(box).not.toBeChecked();
    await expect(zone).toHaveValue(timezoneId);
    await box.press("Space");
    await until.fill("21:00");
    await save.press("Enter");
    await expect(status).toContainText(w.long);
    await until.fill("06:30");
    await save.press("Enter");
    await expect(status).toHaveText(w.saved);
    // P2-T12d : résumé quotidien, au même endroit et dans le même fuseau.
    const digest = tab.getByRole("checkbox", { name: w.digest });
    const digestAt = tab.locator('input[name="digest_at"]');
    await expect(digest).not.toBeChecked();
    await digest.press("Space");
    await digestAt.fill("");
    await save.press("Enter");
    await expect(status).toContainText(w.time);
    await digestAt.fill("09:15");
    await save.press("Enter");
    await expect(status).toHaveText(w.saved);
    expect(sql("SELECT digest_at || ' ' || digest_zone FROM agents WHERE email = 'admin@example.org'")).toBe(`09:15:00 ${timezoneId}`);
    expect(sql("SELECT quiet_from || ' ' || quiet_until || ' ' || quiet_zone FROM agents WHERE email = 'admin@example.org'")).toBe(`22:00:00 06:30:00 ${timezoneId}`);
    await tab.locator("#account-quiet").scrollIntoViewIfNeeded();
    expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} : rien ne déborde`).toBe(true);
    const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(results.violations.map((v) => `${name} : ${v.id} (${v.nodes.length})`)).toEqual([]);
    await tab.screenshot({ path: info.outputPath(`${name}.png`), fullPage: true });
    // Un fuseau enregistré reste celui de l'agent, même en voyage.
    sql("UPDATE agents SET quiet_zone = 'America/New_York' WHERE email = 'admin@example.org'");
    await tab.reload();
    await expect(box).toBeChecked();
    await expect(zone).toHaveValue("America/New_York");
    await expect(until).toHaveValue("06:30");
    await expect(digest).toBeChecked();
    await expect(digestAt).toHaveValue("09:15");
    await box.press("Space");
    await save.press("Enter");
    await expect(status).toHaveText(w.saved);
    expect(sql("SELECT coalesce(quiet_zone, '-') || ' ' || digest_zone FROM agents WHERE email = 'admin@example.org'")).toBe("- America/New_York");
    // Sans heures calmes, le fuseau affiché est celui du résumé.
    await tab.reload();
    await expect(zone).toHaveValue("America/New_York");
    await digest.press("Space");
    await save.press("Enter");
    await expect(status).toHaveText(w.saved);
    expect(sql("SELECT count(*) FROM agents WHERE num_nonnulls(quiet_zone, digest_zone) > 0")).toBe("0");
    expect(errors, name).toEqual([]);
    await context.close();
  }
});

test("ac_p2_t52_updates_screen_e2e", async ({ browser }, info) => {
  // P2-T52b (F-ADMIN-7) : la page des mises à jour avec une version qui attend. Français et arabe, clair et sombre, large et
  // téléphone, axe sans violation, rien ne déborde, console vide.
  sql("UPDATE service_settings SET updates_checked_at = now(), updates_found = '99.0.1', updates_security = true, updates_by_hand = true");
  for (const [language, colorScheme, width] of [
    ["fr", "light", 1280], ["ar", "dark", 1280], ["fr", "dark", 320], ["ar", "light", 390],
  ] as const) {
    const { context, tab } = await signedInTab(browser, info, { language, colorScheme, width });
    const name = `p2-t52-${language}-${colorScheme}-${width}`;
    const errors: string[] = [];
    tab.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) errors.push(msg.text()); });
    tab.on("pageerror", (err) => errors.push(err.message));
    const sound = async (screen: string) => {
      await expect(tab.locator("html")).toHaveAttribute("dir", language === "ar" ? "rtl" : "ltr");
      expect(await tab.evaluate(() => document.documentElement.scrollWidth <= innerWidth), `${name} ${screen} : rien ne déborde`).toBe(true);
      const results = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
      expect(results.violations.map((v) => `${name} ${screen} : ${v.id} (${v.nodes.length})`)).toEqual([]);
      await tab.screenshot({ path: info.outputPath(`${name}-${screen}.png`), fullPage: true });
    };
    await tab.goto("/admin/updates");
    await expect(tab.locator("#en-attente")).toContainText("99.0.1");
    await sound("page");
    await tab.locator('input[name="updates_mode"][value="frozen"]').check();
    await tab.locator('input[name="updates_hour"]').fill("5");
    await tab.keyboard.press("Enter");
    await expect(tab.locator(".tags tbody tr")).toHaveCount(2);
    await expect(tab.locator("#settings-updates button")).toBeHidden();
    await sound("confirmer");
    expect(errors).toEqual([]);
    await context.close();
  }
  sql("UPDATE service_settings SET updates_checked_at = NULL, updates_found = NULL, updates_security = NULL, updates_by_hand = NULL");
});

test("ac_p5_t6_give_publishing_from_the_team_page_e2e", async ({}) => {
  // Revue des tests du 31 déc. : « Mettre le bot en ligne » n'était coché par aucun essai. La case qu'il exige suit (cochée,
  // puis décochée avec l'autre), et la clé enregistre les deux.
  const agent = sql("INSERT INTO agents (email, display_name, role) VALUES ('en-ligne@example.org', 'Nadia', 'agent') RETURNING id");
  const held = () => sql(`SELECT coalesce(string_agg(grant_name::text, ',' ORDER BY grant_name::text), '') FROM agent_grants WHERE agent_id = '${agent}'`);
  // La clé d'essai vient d'être ajoutée : le compte serait bloqué (G6), cas déjà couvert côté serveur.
  sql("UPDATE agents SET security_changed_at = now() - interval '30 days' WHERE role = 'owner'");
  sql("UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '0')");
  problems.length = 0;
  await page.goto(`/admin/team/${agent}`);
  const box = (value: string) => page.locator(`#team-extras input[value="${value}"]`);
  const save = page.locator("#team-extras button[type=submit]");
  const confirmAndSave = async (gesture: () => Promise<void>) => {
    await page.locator("#reauth button").press("Enter");
    await expect(save).toBeVisible();
    await gesture();
    const saved = page.waitForResponse((r) => r.url().endsWith("/extras"));
    await save.press("Enter");
    expect((await saved).status()).toBe(200);
    await expect(page.locator("#reauth button")).toBeVisible(); // page relue
  };
  await confirmAndSave(async () => {
    await box("bot_publish").press("Space");
    await expect(box("bot_edit")).toBeChecked();
    await expect(box("kb_publish")).not.toBeChecked();
  });
  expect(held()).toBe("bot_edit,bot_publish");
  await expect(box("bot_publish")).toBeChecked();
  // Retirer « Modifier » retire aussi « Mettre en ligne ».
  await confirmAndSave(async () => {
    await box("bot_edit").press("Space");
    await expect(box("bot_publish")).not.toBeChecked();
  });
  expect(held()).toBe("");
  // Le raccourci coche les deux cases du bot, et elles seules.
  await confirmAndSave(async () => {
    await page.locator('#team-extras [data-shortcut="bot_edit bot_publish"]').press("Enter");
    await expect(box("kb_edit")).not.toBeChecked();
  });
  expect(held()).toBe("bot_edit,bot_publish");
  expect(problems).toEqual([]);
});
