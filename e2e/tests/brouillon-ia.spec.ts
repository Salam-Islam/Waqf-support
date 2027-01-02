// P6-T5b2c : le brouillon de l'IA dans la page d'une demande : demandé, attendu sans recharger, relu, inséré, écarté, envoyé par
// l'agent. En français et en arabe, au clavier, clair et sombre, téléphone compris. Aucun modèle n'écoute (127.0.0.1, port 1) :
// la vraie tâche de fond dit pourquoi elle n'a rien, et la proposition est écrite en base comme elle le ferait. Données inventées.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000f6";
const card = "0190a8f0-0000-7000-8000-0000000000f7";
const token = randomBytes(32);

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  sql(`UPDATE service_settings SET ai_on = true;
    INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'brouillon@example.org', 'Maryam Brouillon', 'agent');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');`);
});
test.afterAll(() => {
  sql("UPDATE service_settings SET ai_on = false;");
});

test.beforeEach(async ({ context }) => {
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
});

const request = (name: string, text: string) =>
  sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('${name}') RETURNING id),
      e AS (INSERT INTO contact_emails (email, contact_id, status) SELECT '${name.toLowerCase()}@example.net', id, 'verified' FROM c),
      v AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
            SELECT c.id, b.id, 'email', 'Écran noir', 'open', now() FROM c, mailboxes b RETURNING id, number, contact_id),
      m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, '${text}' FROM v)
    SELECT number FROM v;`);

// Ce que la tâche de fond noterait : la proposition, sa fiche, et l'annonce aux pages ouvertes.
const propose = (number: string, body: string) => {
  const run = sql(`INSERT INTO ai_runs (conversation_id, message_id, requested_by, requested_at, lang, started_at, finished_at, model, rules_version, proposal, question_cut)
    SELECT c.id, m.id, '${agent}'::uuid, now(), 'fr', now(), now(), 'essai', 1, 'answer', true
    FROM conversations c JOIN messages m ON m.conversation_id = c.id WHERE c.number = ${number} AND m.kind = 'inbound' RETURNING id;`);
  sql(`INSERT INTO ai_drafts (run_id, body) VALUES ('${run}', '${body}');
    INSERT INTO ai_run_sources (run_id, place, kind, source_id, title) VALUES ('${run}', 1, 'response', '${card}', 'Écran noir : débrancher');
    SELECT pg_notify('conv_changed', conversation_id::text) FROM ai_runs WHERE id = '${run}';`);
};

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`brouillon-${name}.png`) });
}

const texts = {
  fr: {
    name: "Zubayr", question: "Bonjour, mon écran est noir depuis hier.",
    ask: "Demander à l’IA", waits: /Demande notée|L’IA prépare/, nothing: "Pas de proposition", insert: "Insérer dans la réponse", seen: "attendez une minute",
    body: "Bonjour,\n\nDébranchez l’écran, **attendez une minute**, puis rebranchez-le.\n\n- Voyant rouge : dites-le-nous.\n- Voyant vert : patientez deux minutes.",
  },
  ar: {
    name: "Yasin", question: "السلام عليكم، شاشتي سوداء منذ أمس.",
    ask: "اسأل الذكاء الاصطناعي", waits: /سُجّل الطلب|يحضّر/, nothing: "لا اقتراح", insert: "إدراج في الرد", seen: "انتظر دقيقة",
    body: "السلام عليكم،\n\nافصل الشاشة، **انتظر دقيقة**، ثم أعد وصلها.\n\n- الضوء أحمر: أخبرنا.\n- الضوء أخضر: انتظر دقيقتين.",
  },
};

async function journey(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = texts[lang];
  const problems: string[] = [];
  const outside: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  page.on("request", (r) => {
    if (!r.url().startsWith("http://localhost:8081/")) outside.push(r.url());
  });
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
  const number = request(t.name, t.question);
  await page.goto(`/c/WS-${number}`);
  const field = page.locator("#reply-body");
  const ask = page.getByRole("button", { name: t.ask });
  const state = page.locator("#ia-etat");
  await expect(page.locator(".ia")).toBeHidden();
  await field.fill("Début");
  // Au clavier : l'attente, puis la raison dite par la vraie tâche de fond (pas de fiche, ou pas de modèle), sans recharger ; le texte commencé reste.
  // L'attente peut ne durer qu'un instant si la tâche de fond répond aussitôt : chaque texte affiché est noté.
  await page.evaluate(() => {
    const said: string[] = [];
    Object.assign(window, { said });
    new MutationObserver(() => said.push(document.querySelector("#ia-etat")?.textContent ?? "")).observe(document.body, { childList: true, subtree: true, characterData: true });
  });
  await ask.focus();
  await page.keyboard.press("Enter");
  await expect.poll(() => page.evaluate(() => (window as unknown as { said: string[] }).said.join("\n"))).toMatch(t.waits);
  await expect(ask).toBeFocused();
  await expect(state).toContainText(t.nothing, { timeout: 20_000 });
  await expect(field).toHaveValue("Début");
  await look(page, info, `${lang}-rien`);

  propose(number, t.body);
  const block = page.locator(".ia-texte");
  await expect(block.locator("strong")).toHaveText(t.seen);
  await expect(block.locator("li")).toHaveCount(2);
  await expect(block.getByRole("link")).toHaveAttribute("href", `/responses/${card}`);
  await expect(field).toHaveValue("Début");
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 844, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await look(page, info, `${lang}-${width}-${colorScheme}`);
  }
  await page.setViewportSize({ width: 1440, height: 900 });

  // Insérée à la suite, en proposition ; écartée, tout revient.
  const insert = page.getByRole("button", { name: t.insert });
  await insert.focus();
  await page.keyboard.press("Enter");
  await expect(field).toHaveValue(`Début\n${t.body}`);
  await expect(field).toBeFocused();
  await expect(page.locator("form.reply")).toHaveClass(/prop/);
  await expect(block).not.toHaveAttribute("open");
  await look(page, info, `${lang}-inseree`);
  await page.locator("#prop-discard").click();
  await expect(field).toHaveValue("Début");
  await field.fill("");

  // Relue, corrigée, envoyée par l'agent : la réponse garde la trace, et la proposition a disparu de la page.
  await block.locator("summary").click();
  await insert.click();
  await field.press("Control+End");
  await field.pressSequentially(" Salam.");
  await expect(page.locator("form.reply")).not.toHaveClass(/prop/);
  await page.locator("form.reply .gestes .btn").click();
  await expect(field).toHaveValue("");
  await expect(page.locator(".ia")).toBeHidden();
  const kept = `SELECT m.body_text = '${t.body} Salam.' AND m.ai_draft_run_id IS NOT NULL
    FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number} AND m.kind = 'public_reply'`;
  expect(sql(kept)).toBe("t");
  expect(problems).toEqual([]);
  expect(outside).toEqual([]);
}

test("ac_p6_t5_draft_fr_e2e", ({ page, context }, info) => journey(page, context, info, "fr"));
test("ac_p6_t5_draft_ar_e2e", ({ page, context }, info) => journey(page, context, info, "ar"));

// P6-T4a : l'étiquette proposée à l'arrivée paraît sans recharger ; un agent l'ajoute au clavier, ou l'écarte. La lecture est notée avec la
// demande, pour que la vraie tâche de fond ne la prenne pas.
async function suggestedTag(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = {
    fr: { name: "Idriss", question: "Bonjour, mon écran est noir.", by: "Proposée par l’IA", tag: "Écran noir", add: "Ajouter", dismiss: "Écarter" },
    ar: { name: "Bilal", question: "السلام عليكم، شاشتي سوداء.", by: "اقتراح من الذكاء الاصطناعي", tag: "شاشة سوداء", add: "إضافة", dismiss: "استبعاد" },
  }[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
  const arrived = () => {
    const number = request(t.name + randomBytes(3).toString("hex"), t.question);
    sql(`INSERT INTO ai_tags (conversation_id, message_id, started_at, finished_at, calls, input_used, output_used, model, rules_version)
      SELECT c.id, m.id, now(), now(), 1, 1, 1, 'essai', 1 FROM conversations c JOIN messages m ON m.conversation_id = c.id WHERE c.number = ${number};`);
    return number;
  };
  const suggest = (number: string) => sql(`UPDATE ai_tags SET tag_id = (SELECT id FROM tags WHERE slug = 'e2e-ecran-noir')
      WHERE conversation_id = (SELECT id FROM conversations WHERE number = ${number});
    SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number};`);
  sql(`INSERT INTO tags (slug, label, color, description) VALUES ('e2e-ecran-noir', '{"fr":"Écran noir","ar":"شاشة سوداء","en":"Black screen"}', '#336699', 'écran noir ou figé')
    ON CONFLICT (slug) DO NOTHING;`);
  const [kept, left] = [arrived(), arrived()];
  sql("UPDATE service_settings SET ai_uses = '{tags:server}';");
  try {
    await page.goto(`/c/WS-${kept}`);
    const block = page.locator(".tag-ia");
    const posed = page.locator(".tag-list");
    await expect(page.locator("#triage-tag")).toBeVisible();
    await expect(block).toHaveCount(0);
    suggest(kept);
    await expect(block).toContainText(t.by);
    await expect(block.locator(".tag-name")).toHaveText(t.tag);
    await block.scrollIntoViewIfNeeded();
    for (const colorScheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme });
      await look(page, info, `etiquette-${lang}-1440-${colorScheme}`);
    }
    await page.emulateMedia({ colorScheme: "light" });
    await block.getByRole("button", { name: t.add }).press("Enter");
    await expect(posed).toContainText(t.tag);
    await expect(block).toHaveCount(0);

    suggest(left);
    await page.goto(`/c/WS-${left}`);
    await page.setViewportSize({ width: 390, height: 844 });
    if (!(await block.isVisible())) await page.locator("details:has(.tag-ia) > summary").first().click();
    await block.scrollIntoViewIfNeeded();
    await look(page, info, `etiquette-${lang}-390`);
    await block.getByRole("button", { name: t.dismiss }).press("Enter");
    await expect(block).toHaveCount(0);
    await expect(posed).toHaveCount(0);
    expect(problems).toEqual([]);
  } finally {
    sql("UPDATE service_settings SET ai_uses = '{}';");
  }
}

test("ac_p6_t4_suggested_tag_fr_e2e", ({ page, context }, info) => suggestedTag(page, context, info, "fr"));
test("ac_p6_t4_suggested_tag_ar_e2e", ({ page, context }, info) => suggestedTag(page, context, info, "ar"));

// P6-T5b2d : une propriétaire éteint l'IA puis la rallume, avec sa clé (invitation, puis confirmation), dans sa langue.
async function settings(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = {
    fr: { on: "Allumer l’IA pour l’équipe", off: "Éteint", back: "Allumé", saved: "Réglages enregistrés.", policy: "politique de confidentialité, publiée sur votre site" },
    ar: { on: "تشغيل الذكاء الاصطناعي للفريق", off: "متوقف", back: "مفعّل", saved: "حُفظت الإعدادات.", policy: "سياسة خصوصية أخرى" },
  }[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const invitation = randomBytes(32);
  const email = `reglages-${lang}@example.org`;
  // Une invitation ne vaut que si son auteur peut inviter.
  sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('invite-${lang}@example.org', 'Hind Invitation', 'owner') RETURNING id)
    INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
    SELECT decode('${createHash("sha256").update(invitation).digest("hex")}', 'hex'), '${email}', 'admin', id, now() + interval '1 hour' FROM a;`);
  await context.clearCookies();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await page.goto(`/invitation/${invitation.toString("base64url")}`);
  await page.getByLabel("Votre nom affiché").fill("Khadija Réglages");
  await page.getByRole("button", { name: "Créer ma passkey" }).click();
  await expect(page.locator("#enrol-status")).toHaveText("Votre passkey est enregistrée.");
  sql(`UPDATE agents SET role = 'owner', security_changed_at = now() - interval '2 days' WHERE email = '${email}';`);
  await page.goto("/login");
  await page.getByLabel("Adresse email", { exact: true }).fill(email);
  await page.getByRole("button", { name: "Se connecter" }).click();
  await expect(page.locator("#login-status")).toContainText("Vous êtes connecté");
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);

  await page.goto("/admin");
  await page.locator('main a[href="/admin/ai"]').first().press("Enter");
  const on = page.getByRole("checkbox", { name: t.on });
  await expect(on).toBeChecked();
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 844, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await look(page, info, `reglages-${lang}-${width}-${colorScheme}`);
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  // Une limite hors bornes ou illisible, son repli refermé : le repli se rouvre sur le champ et rien ne part. « 1e » partait vide (P1-T30).
  const fold = page.locator("#limites > summary");
  for (const wrong of ["5000", "1e"]) {
    const field = page.locator('input[name="ai_calls_a_day"]');
    await fold.press("Enter");
    await field.fill("");
    await field.pressSequentially(wrong);
    await fold.press("Enter");
    await expect(field).toBeHidden();
    await page.locator("form[action='/admin/ai/confirm'] button").press("Enter");
    await expect(field, wrong).toBeVisible();
    await expect(field, wrong).toBeFocused();
    expect(new URL(page.url()).pathname, wrong).toBe("/admin/ai");
    await fold.press("Enter");
  }
  await page.goto("/admin/ai");
  const stored = () => sql("SELECT ai_on::text || ' ' || ai_calls_a_day FROM service_settings");
  for (const [press, state, calls] of [["Space", t.off, "40"], ["Space", t.back, "60"]] as const) {
    await on.press(press);
    // Les limites sont rangées ; leur repli dit la valeur en place (P1-T27d).
    if (state === t.back) await expect(page.locator("#limites > summary")).toContainText("40");
    await page.locator("#limites > summary").press("Enter");
    await page.locator('input[name="ai_calls_a_day"]').fill(calls);
    await page.locator('input[name="ai_calls_a_day"]').press("Enter");
    await expect(page.locator("tbody tr").first().locator("td").last()).toHaveText(state);
    await expect(page.locator("#main")).toContainText(t.policy);
    const save = page.locator("#settings-ai button");
    await expect(save).toBeHidden();
    await look(page, info, `confirmer-${lang}-${calls}`);
    await page.locator("#reauth button").press("Enter");
    // Le clavier va au bouton qui remplace celui de la clé.
    await expect(save).toBeFocused();
    await page.keyboard.press("Enter");
    await expect(page).toHaveURL(/\/admin\/ai\?saved=1$/);
    await expect(page.locator(".fait")).toContainText(t.saved);
    expect(stored()).toBe(`${state === t.back} ${calls}`);
  }
  expect(problems.filter((text) => !/422 \(Unprocessable|^info: Autofocus/.test(text))).toEqual([]);
}

test("ac_p6_t5_settings_fr_e2e", ({ page, context }, info) => settings(page, context, info, "fr"));
test("ac_p6_t5_settings_ar_e2e", ({ page, context }, info) => settings(page, context, info, "ar"));

// P6-T7 : le bac à sable. La vraie tâche de fond répond (aucun modèle n'écoute), la page l'attend seule ; puis un essai réussi, écrit comme elle.
async function sandbox(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = {
    fr: { title: "Essayer l’IA", question: "Mon écran est noir, je m’appelle Yacine.", waits: /Essai noté|L’IA prépare/, nothing: "Pas de proposition", empty: "Écrivez une question", passed: "passé toutes les vérifications", refused: "Voir le texte refusé" },
    ar: { title: "تجربة الذكاء الاصطناعي", question: "شاشتي سوداء، اسمي ياسين.", waits: /سُجِّلت التجربة|يُعدّ/, nothing: "لا اقتراح", empty: "اكتبوا سؤالًا", passed: "اجتاز الرد", refused: "عرض النص المرفوض" },
  }[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const admin = randomBytes(32);
  sql(`UPDATE service_settings SET ai_on = false;
    WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('essai-${lang}@example.org', 'Safiya Essai', 'admin') RETURNING id)
    INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${createHash("sha256").update(admin).digest("hex")}', 'hex'), id, now() + interval '1 day' FROM a;`);
  await context.clearCookies();
  await context.addCookies([
    { name: "__Host-sid", value: admin.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true },
  ]);
  await page.goto("/admin/ai");
  await page.locator('main a[href="/admin/ai/sandbox"]').press("Enter");
  await expect(page.getByRole("heading", { level: 1, name: t.title })).toBeVisible();
  const field = page.locator('textarea[name="question"]');
  await look(page, info, `essai-${lang}-vide`);
  await field.fill("  ");
  await page.locator("form.reglages-form button").press("Enter");
  await expect(page.locator("#essai-erreur")).toContainText(t.empty);
  await expect(page.locator("#essai-erreur")).toBeFocused();

  await field.fill(t.question);
  await page.locator("form.reglages-form button").press("Enter");
  await expect(page.locator("#essai-etat")).toContainText(t.waits);
  await expect(page.locator("#essai-etat")).toBeFocused();
  await expect(field).toHaveCount(0);
  await look(page, info, `essai-${lang}-attente`);
  await expect(page.locator("#essai-etat")).toContainText(t.nothing, { timeout: 30_000 });
  await expect(field).toBeVisible();

  const last = `WHERE id = (SELECT id FROM ai_sandbox ORDER BY requested_at DESC LIMIT 1)`;
  sql(`UPDATE ai_sandbox SET reason = NULL, proposal = 'answer', body = '${texts[lang].body}', masked = 'Je m’appelle [PERSONNE_1]', calls = 2, input_used = 9400, output_used = 310,
    cards = '[{"kind":"response","id":"${card}","version":null,"section":null,"title":"Écran noir : débrancher","cited":true},{"kind":"bulletin","id":"${card}","version":null,"section":null,"title":"Panne en cours","cited":false}]' ${last};`);
  await page.reload();
  await expect(page.locator("#essai")).toContainText(t.passed);
  await expect(page.locator("#essai ol li")).toHaveCount(2);
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 844, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await look(page, info, `essai-${lang}-${width}-${colorScheme}`);
  }
  sql(`UPDATE ai_sandbox SET reason = 'refused', proposal = NULL, body = NULL, failed_check = 12, raw = '${"Nous avons réparé votre écran. ".repeat(20)}' ${last};`);
  await page.reload();
  await page.locator("#essai summary").press("Enter");
  await expect(page.locator("#essai details")).toContainText("Nous avons réparé");
  await look(page, info, `essai-${lang}-refus`);
  expect(problems.filter((text) => !/422 \(Unprocessable|^info: Autofocus/.test(text))).toEqual([]);
  // Éteinte pour cet essai seulement : ceux d'après la veulent allumée.
  sql("UPDATE service_settings SET ai_on = true;");
}

/** Réserver un sujet au clavier : la ligne fautive est dite, la saisie reste, la liste enregistrée revient. */
async function topics(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = {
    fr: { title: "Sujets réservés à une personne", typed: "Dons : don, remboursement\nxx", wrong: "Ligne 2", saved: "Dons : don, remboursement", read: ["don", "remboursement"] },
    ar: { title: "مواضيع يجيب عنها شخص", typed: "التبرعات : تبرع\nxx", wrong: "السطر 2", saved: "التبرعات : تبرع", read: ["تبرع"] },
  }[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const admin = randomBytes(32);
  sql(`UPDATE service_settings SET ai_topics = '{}';
    WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('sujets-${lang}@example.org', 'Safiya Sujets', 'admin') RETURNING id)
    INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${createHash("sha256").update(admin).digest("hex")}', 'hex'), id, now() + interval '1 day' FROM a;`);
  await context.clearCookies();
  await context.addCookies([
    { name: "__Host-sid", value: admin.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true },
  ]);
  await page.goto("/admin/ai");
  await page.locator('main a[href="/admin/ai/topics"]').press("Enter");
  await expect(page.getByRole("heading", { level: 1, name: t.title })).toBeVisible();
  const field = page.locator('textarea[name="topics"]');
  await field.fill(t.typed);
  await page.locator("form.reglages-form button").press("Enter");
  await expect(page.locator("#reglage-erreur")).toContainText(t.wrong);
  await expect(page.locator("#reglage-erreur")).toBeFocused();
  await expect(field).toHaveValue(t.typed);
  await field.fill(t.saved);
  await page.locator("form.reglages-form button").press("Enter");
  await expect(page.locator("p.fait")).toBeFocused();
  await page.reload();
  await expect(field).toHaveValue(t.saved);
  // Les mots retenus, un par un : c'est là qu'une liste mal ponctuée se voit (P6-T10c).
  await expect(page.locator("#sujets-lus li")).toHaveText(t.read);
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [390, 844, "dark"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await look(page, info, `sujets-${lang}-${width}-${colorScheme}`);
  }
  sql(`UPDATE service_settings SET ai_topics = '{}';`);
  expect(problems.filter((text) => !/422 \(Unprocessable|^info: Autofocus/.test(text))).toEqual([]);
}

/** « Après action » se coche avec la portée, au clavier, et se dit en tête de la réponse. */
async function afterAction(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const mark = { fr: "Après action", ar: "بعد تدخّل الفريق" }[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  const admin = randomBytes(32);
  const id = sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('apres-${lang}@example.org', 'Safiya Après', 'admin') RETURNING id),
      s AS (INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${createHash("sha256").update(admin).digest("hex")}', 'hex'), id, now() + interval '1 day' FROM a),
      r AS (INSERT INTO responses (title, scope, owner_id, source_lang, verified_at, created_at) SELECT 'Mosquée corrigée', 'public', id, 'fr', now(), now() FROM a RETURNING id, owner_id)
    INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at) SELECT id, 'fr', 1, 'Votre mosquée est corrigée.', owner_id, now() FROM r RETURNING response_id;`);
  await context.clearCookies();
  await context.addCookies([
    { name: "__Host-sid", value: admin.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true },
  ]);
  await page.goto(`/responses/${id}`);
  await page.locator("#gestion > summary").press("Enter");
  const box = page.getByRole("checkbox", { name: mark });
  await expect(box).not.toBeChecked();
  await box.press("Space");
  await page.locator('form:has(input[value="scope"]) button').press("Enter");
  await expect(page.locator("header .mark", { hasText: mark })).toBeVisible();
  await page.locator("#gestion > summary").press("Enter");
  await expect(box).toBeChecked();
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [390, 844, "dark"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await box.scrollIntoViewIfNeeded();
    await look(page, info, `apres-${lang}-${width}-${colorScheme}`);
  }
  sql(`UPDATE responses SET archived_at = now() WHERE id = '${id}';`);
  expect(problems).toEqual([]);
}

test("ac_p6_t2_after_action_fr_e2e", ({ page, context }, info) => afterAction(page, context, info, "fr"));
test("ac_p6_t2_after_action_ar_e2e", ({ page, context }, info) => afterAction(page, context, info, "ar"));

test("ac_p6_t10_topics_fr_e2e", ({ page, context }, info) => topics(page, context, info, "fr"));
test("ac_p6_t10_topics_ar_e2e", ({ page, context }, info) => topics(page, context, info, "ar"));

test("ac_p6_t7_sandbox_fr_e2e", ({ page, context }, info) => sandbox(page, context, info, "fr"));
test("ac_p6_t7_sandbox_ar_e2e", ({ page, context }, info) => sandbox(page, context, info, "ar"));

// P6-T3a : un message reçu, traduit vers la langue de l'écran : demandé au clavier, attendu sans recharger, lu sous l'original.
const received = {
  fr: {
    name: "Bilal", original: "السلام عليكم، الشاشة سوداء منذ الساعة 18:30، ماذا أفعل؟", from: "rtl",
    ask: "Traduire", why: "l’IA ne répond pas", ready: "non relue", numbers: "fiez-vous à l’original",
    body: "Salam alaykoum,\n\nL’écran est noir depuis 19:30, que dois-je faire ?",
  },
  ar: {
    name: "Salma", original: "Bonjour, l’écran est noir depuis 18:30, que dois-je faire pour le rallumer ?", from: "ltr",
    ask: "ترجمة", why: "لا يستجيب", ready: "لم تُراجَع", numbers: "اعتمد على الأصل",
    body: "السلام عليكم،\n\nالشاشة سوداء منذ 19:30، ماذا أفعل لإعادة تشغيلها؟",
  },
};

async function translation(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = received[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
  const number = request(t.name, t.original);
  await page.goto(`/c/WS-${number}`);
  const message = page.locator(".message-inbound");
  const block = message.locator(".traduction");
  const ask = block.getByRole("button", { name: t.ask });
  await look(page, info, `traduction-${lang}-avant`);
  // Au clavier : la vraie tâche de fond dit pourquoi il n'y a rien, sans recharger ; le texte commencé reste.
  await page.locator("#reply-body").fill("Début");
  await ask.focus();
  await page.keyboard.press("Enter");
  await expect(ask).toBeFocused();
  await expect(block.getByRole("status")).toContainText(t.why, { timeout: 20_000 });
  await expect(ask).toBeVisible();

  sql(`INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang, started_at, finished_at, model, rules_version, body, numbers_differ)
    SELECT 'message', c.id, m.id, '${agent}'::uuid, now(), '${lang}', now(), now(), 'essai', 1, '${t.body}', true
    FROM conversations c JOIN messages m ON m.conversation_id = c.id WHERE c.number = ${number};
    SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number};`);
  const translated = block.locator("details");
  await expect(translated.locator("summary")).toContainText(t.ready);
  await expect(translated).toContainText(t.numbers);
  await expect(translated.locator(".rich p")).toHaveCount(2);
  await expect(ask).toHaveCount(0);
  // L'original est resté, dans son sens de lecture.
  const original = message.locator(".bubble");
  await expect(original).toContainText(t.original);
  await expect(original.locator("p").first()).toHaveCSS("direction", t.from);
  await expect(page.locator("#reply-body")).toHaveValue("Début");
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 844, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await look(page, info, `traduction-${lang}-${width}-${colorScheme}`);
  }
  // Repliée, elle le reste quand la page se relit.
  await translated.locator("summary").click();
  sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number};`);
  await page.waitForTimeout(1_500);
  await expect(translated).not.toHaveAttribute("open");
  expect(problems).toEqual([]);
}

test("ac_p6_t3_translate_fr_e2e", ({ page, context }, info) => translation(page, context, info, "fr"));
test("ac_p6_t3_translate_ar_e2e", ({ page, context }, info) => translation(page, context, info, "ar"));

// P6-T3b : sa réponse, traduite vers la langue de la demande : demandée au clavier, relue, mise à la place du texte, écartée, reprise, envoyée.
const replies = {
  fr: { name: "Idris", question: "السلام عليكم، الشاشة سوداء.", to: "ar", ask: "Traduire (Arabe)", why: "l’IA ne répond pas", ready: "à relire", put: "Remplacer mon texte", stale: "Votre texte a changé",
    mine: "Débranchez l’écran, puis rebranchez-le.", body: "افصل الشاشة، ثم أعد وصلها." },
  ar: { name: "Amina", question: "Bonjour, l’écran est noir.", to: "fr", ask: "ترجمة (الفرنسية)", why: "لا يستجيب", ready: "للمراجعة", put: "استبدال نصي", stale: "تغيّر نصك",
    mine: "افصل الشاشة، ثم أعد وصلها.", body: "Débranchez l’écran, puis rebranchez-le." },
};

async function reply(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = replies[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
  const number = request(t.name, t.question);
  sql(`UPDATE conversations SET language = '${t.to}' WHERE number = ${number};`);
  await page.goto(`/c/WS-${number}`);
  const field = page.locator("#reply-body");
  const ask = page.getByRole("button", { name: t.ask });
  await ask.click();
  await expect(field).toBeFocused(); // vide : le navigateur dit de le remplir
  await field.fill(t.mine);
  await ask.focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#tr-etat")).toContainText(t.why, { timeout: 20_000 });
  await expect(ask).toBeFocused();
  await expect(field).toHaveValue(t.mine);

  sql(`INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang, source, started_at, finished_at, model, rules_version, body)
    SELECT 'reply', c.id, m.id, '${agent}'::uuid, now(), '${t.to}', '${t.mine}', now(), now(), 'essai', 1, '${t.body}'
    FROM conversations c JOIN messages m ON m.conversation_id = c.id WHERE c.number = ${number};
    SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number};`);
  const block = page.locator(".ia-texte");
  await expect(block.locator("summary")).toContainText(t.ready);
  await expect(field).toHaveValue(t.mine);
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 844, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await look(page, info, `reponse-${lang}-${width}-${colorScheme}`);
  }
  await page.setViewportSize({ width: 1440, height: 900 });
  const put = page.getByRole("button", { name: t.put });
  // Son texte a changé depuis : plus de remplacement, et l'écran le dit ; revenu au même, il est là de nouveau.
  await field.fill(`${t.mine} 10`);
  await expect(put).toBeHidden();
  await expect(page.locator("#tr-perimee")).toContainText(t.stale);
  await look(page, info, `reponse-${lang}-perimee`);
  await field.fill(t.mine);
  await expect(page.locator("#tr-perimee")).toBeHidden();
  await put.focus();
  await page.keyboard.press("Enter");
  await expect(field).toHaveValue(t.body);
  await expect(field).toBeFocused();
  await look(page, info, `reponse-${lang}-placee`);
  // Retraduit depuis ce texte encore proposé, puis écarté : c'est lui qui revient, pas celui d'avant.
  sql(`UPDATE ai_texts SET source = body, body = 'autre' WHERE body = '${t.body}';
    SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number};`);
  await expect(block.locator(".rich")).toContainText("autre");
  await block.locator("summary").click();
  await put.click();
  await expect(field).toHaveValue("autre");
  await page.locator("#prop-discard").click();
  await expect(field).toHaveValue(t.body);
  sql(`UPDATE ai_texts SET body = source, source = '${t.mine}' WHERE body = 'autre';
    SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number};`);
  await field.fill(t.mine);
  await expect(block.locator(".rich")).toContainText(t.body);
  await block.locator("summary").click();
  await put.click();
  await expect(put).toBeHidden(); // déjà prise
  await expect(page.locator("#tr-perimee")).toBeHidden();
  await page.locator("form.reply .gestes .btn").click();
  await expect(field).toHaveValue("");
  await expect(page.locator(".ia")).toBeHidden();
  expect(sql(`SELECT m.body_text FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number} AND m.kind = 'public_reply'`)).toBe(t.body);
  expect(problems.filter((said) => !said.includes("422"))).toEqual([]);
}

test("ac_p6_t3_translate_reply_fr_e2e", ({ page, context }, info) => reply(page, context, info, "fr"));
test("ac_p6_t3_translate_reply_ar_e2e", ({ page, context }, info) => reply(page, context, info, "ar"));

// P6-T3c : le résumé d'un échange long, demandé au clavier, non relu, puis dépassé quand un message arrive.
const summaries = {
  fr: { name: "Yunus", question: "Bonjour, l’écran est noir depuis 18h30.", ask: "Résumer", why: "l’IA ne répond pas", ready: "non relu", stale: "depuis ce résumé",
    body: "- Yunus a un écran noir depuis 18h30.\n- L’équipe a demandé de le débrancher : sans effet.\n- Reste à faire : proposer une autre solution." },
  ar: { name: "Maryam", question: "السلام عليكم، الشاشة سوداء منذ 18:30.", ask: "تلخيص", why: "لا يستجيب", ready: "لم يُراجَع", stale: "بعد هذا الملخّص",
    body: "- الشاشة سوداء عند مريم منذ 18:30.\n- طلب الفريق فصلها، دون نتيجة.\n- يبقى اقتراح حل آخر." },
};

async function summary(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = summaries[lang];
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  await context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);
  const number = request(t.name, t.question);
  const more = (count: number) => sql(`INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
    SELECT m.conversation_id, 'inbound', m.author_contact_id, m.body_text FROM (SELECT m.* FROM messages m JOIN conversations c ON c.id = m.conversation_id
    WHERE c.number = ${number} LIMIT 1) m, generate_series(1, ${count}); SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number};`);
  const ask = page.getByRole("button", { name: t.ask });
  await page.goto(`/c/WS-${number}`);
  await expect(ask).toHaveCount(0); // un seul message : rien à résumer
  more(3);
  await page.locator("#reply-body").fill("Début");
  await ask.focus();
  await page.keyboard.press("Enter");
  await expect(page.locator("#rs-etat")).toContainText(t.why, { timeout: 20_000 });
  await expect(ask).toBeFocused();
  sql(`INSERT INTO ai_texts (kind, conversation_id, message_id, requested_by, requested_at, lang, started_at, finished_at, model, rules_version, body, read_mark)
    SELECT 'summary', c.id, m.id, '${agent}'::uuid, now(), '${lang}', now(), now(), 'essai', 1, '${t.body}',
      (SELECT md5(string_agg(x.id::text, ',' ORDER BY x.id)) FROM messages x WHERE x.conversation_id = c.id)
    FROM conversations c JOIN messages m ON m.conversation_id = c.id WHERE c.number = ${number} LIMIT 1;
    SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number};`);
  const block = page.locator("#rs-texte");
  await expect(block.locator("summary")).toContainText(t.ready);
  await expect(block.locator("li")).toHaveCount(3);
  await expect(ask).toHaveCount(0);
  await expect(page.locator("#reply-body")).toHaveValue("Début");
  for (const [width, height, colorScheme] of [[1440, 900, "light"], [1440, 900, "dark"], [390, 844, "light"]] as const) {
    await page.setViewportSize({ width, height });
    await page.emulateMedia({ colorScheme });
    await look(page, info, `resume-${lang}-${width}-${colorScheme}`);
  }
  more(1);
  await expect(block).toContainText(t.stale);
  await expect(ask).toBeVisible();
  await look(page, info, `resume-${lang}-depasse`);
  expect(problems).toEqual([]);
}

test("ac_p6_t3_summary_fr_e2e", ({ page, context }, info) => summary(page, context, info, "fr"));
test("ac_p6_t3_summary_ar_e2e", ({ page, context }, info) => summary(page, context, info, "ar"));
