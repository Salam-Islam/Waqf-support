// P1-T25a (F-INBOX-11) : « Demander » est sur chaque écran. On tape un ordre, l'outil dit ce qu'il a compris ; aller et chercher se
// font tout de suite, passer la demande à un collègue attend « Valider ». Clavier, français et arabe, clair et sombre, téléphone.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const id = "0190a8f0-0000-7000-8000-0000000000e5";
const token = randomBytes(32);
const url = "https://localhost:8080";

function sql(input: string): string {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${id}', 'demander@example.org', 'Demander', 'admin') ON CONFLICT (email) DO UPDATE SET disabled_at = NULL;
    INSERT INTO agents (email, display_name, role) VALUES ('sarah.demander@example.org', 'Sârah Demander', 'agent'),
      ('zayd.un@example.org', 'Zayd Premier', 'agent'), ('zayd.deux@example.org', 'Zayd Second', 'agent') ON CONFLICT (email) DO UPDATE SET disabled_at = NULL;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${id}', now() + interval '1 day');`);
});
test.afterAll(() => {
  sql("DELETE FROM sessions WHERE agent_id = '" + id + "'; UPDATE agents SET disabled_at = now() WHERE email LIKE '%demander@example.org' OR email LIKE 'zayd.%@example.org';");
});

const words = {
  fr: { open: "Demander", field: "Dire un ordre", pass: "passe à Sarah", understood: "Compris : Passer à Sârah Demander", ok: "Valider", asked: "Demandé : Passer à Sârah Demander", changed: "a changé entre-temps", several: "Plusieurs collègues", nobody: "Personne de ce nom", back: "passe à l'équipe", setting: "réglages étiquettes", absent: "pas possible ici", refused: "Envoyer ne se fait pas", priority: "priorité haute", over: "À vous de continuer : Priorité", pause: "mets en pause demain", paused: "Compris : Mettre en pause (durée habituelle). Le moment demandé n'est pas pris en compte", held: "La demande est déjà à Sârah Demander" },
  ar: { open: "اطلب", field: "قل أمرًا", pass: "إحالة إلى Sarah", understood: "فهمت: إحالة إلى Sârah Demander", ok: "تأكيد", asked: "طُلب: إحالة إلى Sârah Demander", changed: "تغيّر الطلب", several: "أكثر من زميل", nobody: "لا يوجد زميل", back: "إحالة إلى الفريق", setting: "إعدادات الوسوم", absent: "غير متاح هنا", refused: "الإرسال لا يتم", priority: "أولوية عالية", over: "أكمل هنا: الأولوية", pause: "أجّل غدًا", paused: "فهمت: تأجيل (المدة المعتادة). لم يؤخذ الوقت", held: "الطلب مسند بالفعل إلى Sârah Demander" },
} as const;

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`demander-${name}.png`) });
}

async function journey(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const w = words[lang];
  const number = sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
      n AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since) SELECT id, 'email', 'Essai de Demander', 'open', now() FROM c RETURNING id, number, contact_id),
      m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Bonjour, l''horaire de vendredi est décalé.' FROM n)
    SELECT number FROM n`);
  const assignee = () => sql(`SELECT coalesce(a.display_name, '') FROM conversations c LEFT JOIN agents a ON a.id = c.assignee_id WHERE c.number = ${number}`);
  await context.addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: lang, url, secure: true },
  ]);
  const problems: string[] = [];
  page.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) problems.push(`${msg.type()}: ${msg.text()}`); });
  page.on("pageerror", (error) => problems.push(String(error)));

  const said = page.getByRole("textbox", { name: w.field });
  const heard = page.locator("#parole-etat");
  const opener = page.locator("#parole-ouvrir");
  const say = async (text: string) => {
    await said.fill(text);
    await said.press("Enter");
  };

  // Sur la liste : le bouton ouvre, le focus va au champ, Échap ferme et le rend au bouton ; Ctrl J fait de même.
  await page.goto("/inbox?view=open");
  await expect(said).toBeHidden();
  await opener.click();
  await expect(said).toBeFocused();
  await expect(opener).toHaveAttribute("aria-expanded", "true");
  await look(page, info, `${lang}-liste-1440-clair`);
  await page.keyboard.press("Escape");
  await expect(said).toBeHidden();
  await expect(opener).toBeFocused();
  await page.keyboard.press("Control+j");
  await expect(said).toBeFocused();
  // Un geste d'une demande n'existe pas ici ; un exemple cliqué remplit le champ sans rien faire.
  await say(w.pass);
  await expect(heard).toContainText(w.absent);
  await say("send");
  await expect(heard).toContainText(w.refused);
  await page.keyboard.press("Escape");
  await opener.click();
  await page.locator("#parole [data-exemple]").first().click();
  await expect(said).not.toHaveValue("");
  await expect(said).toBeFocused();

  // Ouvrir la demande par son numéro.
  await say(`WS-${number}`);
  await expect(page).toHaveURL(new RegExp(`/c/WS-${number}$`));
  await page.waitForLoadState(); // le raccourci attend le script de la page
  await page.keyboard.press("Control+j");
  // Deux collègues du même prénom, ou personne : rien n'est proposé, la phrase reste à compléter.
  await say(lang === "fr" ? "passe à Zayd" : "إحالة إلى Zayd");
  await expect(heard).toContainText(w.several);
  await expect(page.locator("#parole-gestes")).toBeHidden();
  await say(lang === "fr" ? "passe à Inconnue" : "إحالة إلى Inconnue");
  await expect(heard).toContainText(w.nobody);
  await expect(said).not.toHaveValue("");
  // Un seul : proposé, rien n'est fait avant Valider.
  await say(w.pass);
  await expect(heard).toHaveText(w.understood);
  await expect(page.getByRole("button", { name: w.ok, exact: true })).toBeFocused();
  expect(assignee()).toBe("");
  await look(page, info, `${lang}-demande-1440-clair`);
  await page.emulateMedia({ colorScheme: "dark" });
  await look(page, info, `${lang}-demande-1440-sombre`);
  await page.setViewportSize({ width: 390, height: 844 });
  await look(page, info, `${lang}-demande-390-sombre`);
  await page.setViewportSize({ width: 320, height: 640 });
  await look(page, info, `${lang}-demande-320-sombre`);
  await page.setViewportSize({ width: 1440, height: 900 });
  await page.emulateMedia({ colorScheme: "light" });
  // Un autre s'en occupe entre-temps : Valider ne l'écrase pas. L'ordre est redit sur la demande relue.
  const version = page.locator('input[name="version"]').first();
  const old = await version.inputValue();
  sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}; SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
  await expect(version).not.toHaveValue(old);
  await page.getByRole("button", { name: w.ok, exact: true }).press("Enter");
  await expect(heard).toContainText(w.changed);
  expect(assignee()).toBe("");
  await say(w.pass);
  await page.getByRole("button", { name: w.ok, exact: true }).press("Enter");
  await expect(heard).toHaveText(w.asked);
  await expect.poll(assignee).toBe("Sârah Demander");
  // Rendre à l'équipe : la même page, relue sans rechargement.
  await expect(page.locator("#pass-none")).toBeAttached();
  // Redit alors qu'elle l'a déjà : la page le dit, au lieu de « personne de ce nom ».
  await say(w.pass);
  await expect(heard).toHaveText(w.held);
  await expect(page.locator("#parole-gestes")).toBeHidden();
  // Un moment que la pause ne sait pas lire : proposée, mais dite. Annulée, rien ne change.
  await say(w.pause);
  await expect(heard).toContainText(w.paused);
  await page.keyboard.press("Escape");
  await expect(page.locator("#parole-gestes")).toBeHidden();
  // Au téléphone, le panneau se retire une fois l'ordre fait.
  await page.setViewportSize({ width: 390, height: 844 });
  await say(w.back);
  await page.getByRole("button", { name: w.ok, exact: true }).click();
  await expect(said).toBeHidden();
  await expect.poll(assignee).toBe("");
  await page.setViewportSize({ width: 1440, height: 900 });
  // « priorité haute » ne change rien : le curseur va au choix, et la page le dit au lieu d'annoncer un geste fait.
  const priority = () => sql(`SELECT priority FROM conversations WHERE number = ${number}`);
  const before = priority();
  await page.goto(`/c/WS-${number}`); // la page relue après « à l'équipe » déplacerait le curseur
  await page.keyboard.press("Control+j");
  await say(w.priority);
  await expect(heard).toHaveText(w.over);
  await expect(page.locator("#triage-priority")).toBeFocused();
  expect(priority()).toBe(before);
  // Pendant une réponse : Ctrl J puis Échap rendent le curseur au texte.
  await page.goto(`/c/WS-${number}`);
  const field = page.locator("#reply-body");
  await field.focus();
  await expect(field).toBeFocused();
  await page.keyboard.press("Control+j");
  await expect(said).toBeFocused();
  await page.keyboard.press("Escape");
  await expect(field).toBeFocused();

  // Depuis une autre page : un réglage, puis une recherche.
  await page.goto("/bot");
  await opener.click();
  await look(page, info, `${lang}-bot-1440-clair`);
  await say(w.setting);
  await expect(page).toHaveURL(/\/admin\?q=/);
  await expect(page.locator('main a[href="/admin/tags"]')).toBeVisible();
  await page.waitForLoadState();
  await page.keyboard.press("Control+j");
  await say(lang === "fr" ? "cherche Essai de Demander" : "ابحث Essai de Demander");
  await expect(page).toHaveURL(/\/search\?q=Essai\+de\+Demander$/);
  expect(problems).toEqual([]);
}

test("ac_p1_t25_order_from_every_screen_e2e", async ({ page, context }, info) => {
  test.slow();
  await journey(page, context, info, "fr");
});

test("ac_p1_t25_order_from_every_screen_arabic_e2e", async ({ page, context }, info) => {
  test.slow();
  await journey(page, context, info, "ar");
});

// P1-T25b : le modèle a choisi une ligne du menu. Son choix est simulé ici (le serveur est essayé en Rust, avec un faux modèle) ; la page dit
// que l'IA lit, puis ce qu'elle propose, et rien ne se fait avant Valider.
test("ac_p1_t25_model_proposal_waits_e2e", async ({ page, context }, info) => {
  test.slow();
  await context.addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: "fr", url, secure: true },
  ]);
  const problems: string[] = [];
  page.on("pageerror", (error) => problems.push(String(error)));
  let answer: object = {};
  let release = () => {};
  const read: string[] = [];
  await page.route("**/parole", (route) => route.fulfill({ json: { kind: "ask" } }));
  await page.route("**/parole/ia", async (route) => {
    read.push(route.request().postData() ?? "");
    await new Promise<void>((done) => (release = done));
    await route.fulfill({ json: answer }).catch(() => {}); // abandonnée par la page
  });
  const said = page.getByRole("textbox", { name: "Dire un ordre" });
  const heard = page.locator("#parole-etat");
  const ok = page.getByRole("button", { name: "Valider", exact: true });
  await page.goto("/inbox?view=open");
  await page.keyboard.press("Control+j");
  // Ouvrir une page : proposé, jamais fait d'office.
  answer = { kind: "go", href: "/responses", guess: true, name: "Réponses types" };
  await said.fill("je veux revoir nos textes tout prêts");
  await said.press("Enter");
  await expect(heard).toHaveText("L'IA lit votre phrase…");
  await expect(ok).toBeHidden();
  await expect(page.getByRole("button", { name: "Annuler", exact: true })).toBeVisible();
  await look(page, info, "ia-lit");
  release();
  await expect(heard).toHaveText("L'IA propose : Réponses types");
  // Le curseur reste dans le champ : une Entrée d'impatience ne valide rien.
  await expect(said).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(ok).toBeVisible();
  await look(page, info, "ia-propose");
  await expect(page).toHaveURL(/view=open$/);
  // Échap : rien n'est fait.
  await page.keyboard.press("Escape");
  await expect(ok).toBeHidden();
  // Abandonnée pendant la lecture, la phrase suivante part aussitôt ; la première réponse, tardive, ne fait rien.
  await said.fill("autre chose");
  await said.press("Enter");
  await expect.poll(() => read.length).toBe(2);
  const late = release;
  await page.keyboard.press("Escape");
  await said.fill("montre ce que personne ne prend");
  await said.press("Enter");
  await expect.poll(() => read.length).toBe(3);
  late();
  answer = { kind: "show", target: "palette-view-unassigned", guess: true, name: "" };
  // L'agent écrit déjà autre chose quand la réponse arrive : sa frappe reste dans le champ.
  await said.fill("je tape la suite");
  release();
  await expect(ok).toBeVisible();
  await expect(said).toBeFocused();
  await expect(said).toHaveValue("je tape la suite");
  await ok.click();
  await expect(page).toHaveURL(/view=unassigned/);
  await page.waitForLoadState();
  // Budget du jour dépensé : dit en mots, la phrase reste.
  await page.keyboard.press("Control+j");
  answer = { kind: "unread", why: "budget" };
  await said.fill("encore une");
  await said.press("Enter");
  await expect.poll(() => read.length).toBe(4);
  release();
  await expect(heard).toContainText("limite du jour");
  await expect(said).toHaveValue("encore une");
  // Sur une demande : un collègue la touche pendant la lecture, rien n'est proposé.
  const number = sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id)
    INSERT INTO conversations (contact_id, channel, subject, status, status_since) SELECT id, 'email', 'Essai du modèle', 'open', now() FROM c RETURNING number`);
  await page.goto(`/c/WS-${number}`);
  await page.keyboard.press("Control+j");
  answer = { kind: "act", target: "palette-action-assign-me", guess: true, name: "" };
  await said.fill("laisse, c'est pour ma pomme");
  await said.press("Enter");
  await expect.poll(() => read.length).toBe(5);
  const version = page.locator('input[name="version"]').first();
  const old = await version.inputValue();
  sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}; SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
  await expect(version).not.toHaveValue(old);
  release();
  await expect(heard).toContainText("a changé entre-temps");
  await expect(ok).toBeHidden();
  expect(problems).toEqual([]);
});

// Le modèle choisit un geste à finir à la main : validé, il place le curseur et ne se dit pas « demandé » ; au téléphone, le panneau se retire
// sans reprendre le curseur.
test("ac_p1_t25_model_gesture_to_finish_by_hand_e2e", async ({ page, context }) => {
  const number = sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
      n AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since) SELECT id, 'email', 'À finir à la main', 'open', now() FROM c RETURNING id, number, contact_id),
      m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, 'Bonjour.' FROM n)
    SELECT number FROM n`);
  await context.addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: "fr", url, secure: true },
  ]);
  await page.route("**/parole", (route) => route.fulfill({ json: { kind: "ask" } }));
  await page.route("**/parole/ia", (route) => route.fulfill({ json: { kind: "show", target: "palette-action-priority", guess: true, name: "" } }));
  const said = page.getByRole("textbox", { name: "Dire un ordre" });
  for (const width of [1440, 390]) {
    await page.setViewportSize({ width, height: 844 });
    await page.goto(`/c/WS-${number}`);
    await page.locator("#reply-body").focus(); // là où le panneau, fermé, rendrait le curseur
    await page.keyboard.press("Control+j");
    await said.fill("cette personne attend depuis longtemps");
    await said.press("Enter");
    await expect(page.locator("#parole-etat")).toHaveText("L'IA propose : Priorité");
    await page.getByRole("button", { name: "Valider", exact: true }).click();
    await expect(page.locator("#parole-etat")).toHaveText("À vous de continuer : Priorité");
    await expect(page.locator("#triage-priority")).toBeFocused();
  }
});

// P1-T25c : « dis-lui que c'est réparé ». Le texte du modèle est simulé ; il va dans le champ, en pointillé, après ce qui y était, et rien ne part.
test("ac_p1_t25_told_words_wait_in_the_reply_field_e2e", async ({ page, context }, info) => {
  test.slow();
  await context.addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url, secure: true, httpOnly: true, sameSite: "Strict" },
    { name: "__Host-waqf-lang", value: "fr", url, secure: true },
  ]);
  const problems: string[] = [];
  page.on("pageerror", (error) => problems.push(String(error)));
  const number = sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
      b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref)
            VALUES ('dicte@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-dicte')
            ON CONFLICT (address) DO UPDATE SET address = EXCLUDED.address RETURNING id),
      e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia.dicte.' || gen_random_uuid() || '@example.net', id FROM c)
    INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
    SELECT c.id, b.id, 'email', 'Réponse dictée', 'open', now() FROM c, b RETURNING number`);
  let sent = "";
  let release = () => {};
  await page.route("**/parole", (route) => route.fulfill({ json: { kind: "tell" } }));
  await page.route("**/parole/ecrire", async (route) => {
    sent = route.request().postData() ?? "";
    await new Promise<void>((done) => (release = done));
    await route.fulfill({ json: { kind: "told", text: "Bonjour, c'est réparé." } });
  });
  const said = page.getByRole("textbox", { name: "Dire un ordre" });
  const heard = page.locator("#parole-etat");
  const field = page.locator("#reply-body");
  // Hors d'une demande : rien à écrire.
  await page.goto("/inbox?view=open");
  await page.keyboard.press("Control+j");
  await said.fill("dis-lui que c'est réparé");
  await said.press("Enter");
  await expect(heard).toContainText("pas possible ici");
  await page.goto(`/c/WS-${number}`);
  const queue = (value: string, label: string) =>
    page.locator("#reply-actions").evaluate(
      (list, detail) => list.dispatchEvent(new CustomEvent("restore", { detail })),
      [{ name: "macro_assign", value, label }],
    );
  await queue("avant", "Sara");
  await field.fill("Salam,");
  await page.keyboard.press("Control+j");
  await said.fill("dis-lui que c'est réparé");
  await said.press("Enter");
  await expect(heard).toHaveText("L'IA écrit la réponse…");
  await expect.poll(() => new URLSearchParams(sent).get("demande")).toBe(`WS-${number}`);
  release();
  await expect(field).toHaveValue("Salam,\nBonjour, c'est réparé.");
  await expect(field).toBeFocused();
  await expect(heard).toContainText("Relisez");
  await expect(page.locator("#prop-gestes")).toBeVisible();
  await look(page, info, "ia-dictee");
  expect(sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number}`)).toBe("0");
  // P1-T22za : page rechargée, le texte de l'IA reste à relire : pointillé, mention, et « Écarter » qui rend le texte d'avant.
  // Une macro insérée ensuite remplace l'assignation d'avant : « Écarter » la rend quand même.
  await queue("apres", "Omar");
  await page.reload();
  await expect(field).toHaveValue("Salam,\nBonjour, c'est réparé.");
  await expect(page.locator("form.reply")).toHaveClass(/prop/);
  await expect(page.locator("#reply-insert-note")).toContainText("Écrit par l'IA");
  await expect(page.locator("#reply-actions bdi")).toHaveText(["Omar"]);
  await page.locator("#prop-discard").click();
  await expect(field).toHaveValue("Salam,");
  await expect(page.locator("#reply-actions bdi")).toHaveText(["Sara"]);
  await page.reload();
  await expect(field).toHaveValue("Salam,");
  await expect(page.locator("#prop-gestes")).toBeHidden();
  // Retouché, il est à la personne : rechargé, c'est un brouillon ordinaire.
  sent = "";
  await page.keyboard.press("Control+j");
  await said.fill("dis-lui que c'est réparé");
  await said.press("Enter");
  await expect.poll(() => sent).not.toBe("");
  release();
  await expect(field).toHaveValue("Salam,\nBonjour, c'est réparé.");
  await field.press("Control+End");
  await field.pressSequentially(" Merci.");
  await page.reload();
  await expect(field).toHaveValue("Salam,\nBonjour, c'est réparé. Merci.");
  await expect(page.locator("#prop-gestes")).toBeHidden();
  await field.fill("Salam,");
  await page.keyboard.press("Control+j");
  // Elle reprend sa réponse pendant que l'IA écrit : rien ne se glisse sous sa frappe, le texte attend Valider.
  sent = "";
  await said.fill("dis-lui que c'est réparé");
  await said.press("Enter");
  await expect.poll(() => sent).not.toBe("");
  await field.fill("Salam, je regarde");
  release();
  await expect(heard).toHaveText("L'IA propose : Bonjour, c'est réparé.");
  await expect(field).toHaveValue("Salam, je regarde");
  await page.getByRole("button", { name: "Valider", exact: true }).click();
  await expect(field).toHaveValue("Salam, je regarde\nBonjour, c'est réparé.");
  expect(problems).toEqual([]);
});
