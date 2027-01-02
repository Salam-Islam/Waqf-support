// Ce que partagent les essais de l'équipe (enrolment.spec.ts et equipe-*.spec.ts) : la base jetable, des demandes inventées
// (domaines example.*), et l'administrateur connecté que le premier fichier laisse aux suivants.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { type Browser, type CDPSession, type Locator, type Page, type TestInfo, expect, test } from "@playwright/test";

export const root = path.resolve(__dirname, "..");

/** Requête SQL sur la base jetable des tests bout en bout (superutilisateur de dev), résultat brut. */
export const sql = (query: string) =>
  execFileSync(
    "docker",
    ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-U", "postgres", "-d", "waqf_e2e", "-c", query],
    { cwd: root, encoding: "utf8" },
  ).trim();

export const authenticator = {
  protocol: "ctap2",
  transport: "internal",
  hasResidentKey: true,
  hasUserVerification: true,
  isUserVerified: true,
  automaticPresenceSimulation: true,
} as const;

/** Données inventées (example.*), une seule fois pour tous les fichiers : une conversation ouverte dont le contact a écrit en dernier, en français et en arabe. */
export function seedInbox() {
  if (sql("SELECT count(*) FROM contact_emails WHERE email = 'imam.youssef@example.org'") !== "0") return;
  for (const [name, address, subject, body, priority] of [
    ["Imam Youssef", "imam.youssef@example.org", "Horaires du vendredi décalés", "Salam aleykoum, la prière du vendredi s’affiche avec 10 minutes d’avance sur l’écran de la salle.", "high"],
    ["أحمد", "ahmad@example.net", "لا يظهر الأذان على الشاشة", "السلام عليكم، الشاشة في المسجد لا تعرض وقت الأذان منذ يوم أمس.", "normal"],
  ]) {
    sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('${name}') RETURNING id),
               e AS (INSERT INTO contact_emails (email, contact_id) SELECT '${address}', id FROM c),
               v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, priority)
                     SELECT id, 'email', '${subject}', 'open', now(), '${priority}' FROM c RETURNING id, contact_id)
          INSERT INTO messages (conversation_id, kind, author_contact_id, body_text) SELECT id, 'inbound', contact_id, '${body}' FROM v`);
  }
}

/** Contexte neuf (axe en exige un) avec la session ouverte, dans la langue et le thème demandés. */
export async function signedInTab(
  browser: Browser,
  info: TestInfo,
  options: { language: string; colorScheme?: "light" | "dark"; width?: number; timezoneId?: string },
) {
  const { language, colorScheme = "light", width = 1440, timezoneId } = options;
  const context = await browser.newContext({
    baseURL: info.project.use.baseURL,
    locale: language,
    colorScheme,
    timezoneId,
    viewport: { width, height: 900 },
    extraHTTPHeaders: { "Accept-Language": language },
  });
  await context.addCookies(await page.context().cookies());
  return { context, tab: await context.newPage() };
}

/** Au téléphone, les pages, les réglages et le profil sont derrière « Menu » (P2-T12b) ; ailleurs, déjà à l'écran. */
export async function openRailMenu(tab: Page) {
  const button = tab.locator("#rail-menu");
  if (await button.isVisible()) await button.press("Enter");
}

export function urgentConversation(subject: string) {
  return sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Karim') RETURNING id),
                   e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'karim.' || gen_random_uuid() || '@example.net', id FROM c),
                   v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, priority)
                         SELECT id, 'email', '${subject}', 'open', now(), 'urgent' FROM c RETURNING id, contact_id, number),
                   m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                         SELECT id, 'inbound', contact_id, 'Bonjour, une question.' FROM v)
              SELECT number FROM v`);
}

/** Demande ouverte avec une boîte désactivée (aucun envoi réel) : on peut y répondre. Données inventées, example.*. */
export function replyableConversation(subject: string) {
  return sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                         SELECT 'support-' || x || '@example.org', 'reply-' || x || '.example.org', 'imap', 993, 'smtp', 465,
                                'mailbox-' || x, false
                         FROM (SELECT substr(md5(random()::text), 1, 12) AS x) r RETURNING id),
                   c AS (INSERT INTO contacts (display_name) VALUES ('Hafsa') RETURNING id),
                   e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'hafsa.' || gen_random_uuid() || '@example.net', id FROM c),
                   v AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
                         SELECT c.id, b.id, 'email', '${subject}', 'open', now() FROM c, b RETURNING id, contact_id, number),
                   m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                         SELECT id, 'inbound', contact_id, 'Salam, l''écran ne montre plus l''iqama.' FROM v)
              SELECT number FROM v`);
}

/** Taille utile d'un ordinateur portable à 150 % (essai du 15 déc. 2026 dans le navigateur du propriétaire). */
export const laptop = { width: 1280, height: 529 };

/** Zone lue par un agent voyant : présente, visible et d'une taille réelle (jamais un texte masqué visuellement). */
export async function readable(zone: Locator) {
  await expect(zone).toBeVisible();
  const box = await zone.boundingBox();
  expect(Math.min(box?.width ?? 0, box?.height ?? 0), "taille à l'écran").toBeGreaterThan(10);
}

/** Erreurs de la console d'un onglet, relues à la fin d'un test. */
export function consoleErrors(tab: Page) {
  const errors: string[] = [];
  tab.on("console", (msg) => (msg.type() === "error" || msg.type() === "warning") && errors.push(msg.text()));
  tab.on("pageerror", (err) => errors.push(err.message));
  return errors;
}

/**
 * Fin d'une relecture en direct, fusion dans la page comprise : la réponse du réseau, elle, arrive avant, et « rien n'a bougé » serait
 * vrai pour rien. À appeler avant ce qui la provoque ; rend l'attente.
 */
export async function liveRead(tab: Page, target: "main" | "volet") {
  await tab.evaluate((id) => {
    const page = window as unknown as { relue?: Promise<void> };
    page.relue = new Promise((done) => {
      const end = (event: Event) => {
        const ctx = (event as CustomEvent).detail?.ctx;
        if (ctx?.target?.id !== id || !ctx.request?.headers?.["X-Waqf-Background"]) return;
        document.removeEventListener("htmx:finally:request", end);
        setTimeout(done);
      };
      document.addEventListener("htmx:finally:request", end);
    });
  }, target);
  return () => tab.evaluate(() => (window as unknown as { relue?: Promise<void> }).relue);
}

/** Session et clé d'accès de l'administrateur, laissées par enrolment.spec.ts puis par chaque fichier : base jetable, sans valeur ailleurs. */
const handed = "/tmp/waqf_e2e-equipe.json";

/** À la fin d'un fichier : la session et la clé d'accès, dont le compteur a avancé. */
export async function handOver(tab: Page, cdp: CDPSession, authenticatorId: string) {
  const { credentials } = await cdp.send("WebAuthn.getCredentials", { authenticatorId });
  fs.writeFileSync(handed, JSON.stringify({ cookies: await tab.context().cookies(), credentials }), { mode: 0o600 });
}

/** L'administrateur connecté, sur une page partagée par les essais du fichier, avec sa clé d'accès. */
export let page: Page;
/** Erreurs de la console de cette page. */
export const problems: string[] = [];

/** À appeler en tête de chaque fichier « equipe-… » : ses essais se suivent sur la même page. */
export function asAdmin() {
  let cdp: CDPSession;
  let authenticatorId: string;
  test.describe.configure({ mode: "serial" });
  test.beforeAll(async ({ browser }, info) => {
    const { cookies, credentials } = JSON.parse(fs.readFileSync(handed, "utf8"));
    const context = await browser.newContext({ baseURL: info.project.use.baseURL, locale: info.project.use.locale });
    // Un essai échoué dans le fichier d'avant a pu laisser la session fermée, ou sa langue : on repart sans.
    const session = cookies.find((c: { name: string }) => c.name === "__Host-sid");
    const hash = createHash("sha256").update(Buffer.from(session.value, "base64url")).digest("hex");
    sql(`UPDATE sessions SET revoked_at = NULL WHERE id_hash = decode('${hash}', 'hex')`);
    await context.addCookies([session]);
    page = await context.newPage();
    page.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") problems.push(`${msg.type()}: ${msg.text()}`);
    });
    page.on("pageerror", (err) => problems.push(`exception: ${err.message}`));
    cdp = await context.newCDPSession(page);
    await cdp.send("WebAuthn.enable");
    ({ authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: authenticator }));
    for (const credential of credentials) await cdp.send("WebAuthn.addCredential", { authenticatorId, credential });
  });
  test.afterAll(async () => {
    await handOver(page, cdp, authenticatorId);
    await page.context().close();
  });
}
