// AC-AUTH-1 : de l'invitation du premier admin à sa passkey enregistrée (P0-T8a), puis à la connexion (P0-T8b), avec
// l'authentificateur virtuel de Chromium (protocole CDP WebAuthn ; n'existe ni sous Firefox ni sous WebKit).
// Les tests partagent la page et l'authentificateur : ils s'exécutent dans l'ordre.
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import AxeBuilder from "@axe-core/playwright";
import fs from "node:fs";
import path from "node:path";
import { type Browser, type CDPSession, type Locator, type Page, type TestInfo, expect, request, test } from "@playwright/test";

const root = path.resolve(__dirname, "../..");
/** Requête SQL sur la base jetable des tests bout en bout (superutilisateur de dev), résultat brut. */
const sql = (query: string) =>
  execFileSync(
    "docker",
    ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-U", "postgres", "-d", "waqf_e2e", "-c", query],
    { cwd: root, encoding: "utf8" },
  ).trim();

test.describe.configure({ mode: "serial" });

let page: Page;
let cdp: CDPSession;
let authenticatorId: string;
let recoveryCodes: string[] = [];
const problems: string[] = [];
const authenticator = {
  protocol: "ctap2",
  transport: "internal",
  hasResidentKey: true,
  hasUserVerification: true,
  isUserVerified: true,
  automaticPresenceSimulation: true,
} as const;

test.beforeAll(async ({ browser }, info) => {
  // Page créée à la main (partagée) : elle ne reçoit pas d'elle-même les réglages `use` de la configuration.
  const context = await browser.newContext({ baseURL: info.project.use.baseURL, locale: info.project.use.locale });
  page = await context.newPage();
  page.on("console", (msg) => {
    if (msg.type() === "error" || msg.type() === "warning") problems.push(`${msg.type()}: ${msg.text()}`);
  });
  page.on("pageerror", (err) => problems.push(`exception: ${err.message}`));
  cdp = await page.context().newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  ({ authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: authenticator }));
});

test.afterAll(async () => {
  await page.context().close();
});

test("ac_p0_t8a_invitation_to_passkey_e2e", async () => {
  // Base neuve (e2e/prepare-db.sh) : l'invitation du premier admin est acceptée.
  const app = ["run", "--locked", "-q", "-p", "app", "--", "bootstrap-admin", "--email", "admin@example.org", "e2e/config.toml"];
  const link = new URL(execFileSync("cargo", app, { cwd: root, encoding: "utf8" }).trim());

  await page.goto(link.pathname);
  // Sans JavaScript, le formulaire ne doit jamais mettre le nom dans l'URL.
  await expect(page.locator("#enrol")).toHaveAttribute("method", "post");
  await page.getByLabel("Votre nom affiché").fill("عائشة بن علي");
  const finish = page.waitForResponse((r) => r.url().endsWith("/passkey"));
  await page.getByRole("button", { name: "Créer ma passkey" }).click();
  const response = await finish;
  expect(response.status()).toBe(201);
  expect(response.headers()["cache-control"]).toBe("no-store");
  await expect(page.locator("#enrol-status")).toHaveText("Votre passkey est enregistrée.");
  expect(page.url()).toBe(link.href);

  // P0-T8b3b (ac_p0_t8b_recovery_codes_shown_once_and_hashed) : 10 codes de récupération, montrés cette fois seulement.
  await expect(page.getByText("ils ne seront plus affichés")).toBeVisible();
  const codes = await page.locator("#recovery-codes li").allTextContents();
  expect(codes).toHaveLength(10);
  for (const code of codes) expect(code).toMatch(/^([A-Z2-7]{4}-){6}[A-Z2-7]{2}$/);
  expect(new Set(codes).size).toBe(10);
  recoveryCodes = codes;

  const { credentials } = await cdp.send("WebAuthn.getCredentials", { authenticatorId });
  expect(credentials).toHaveLength(1);
  expect(problems).toEqual([]);

  // Le lien ne sert qu'une fois : ni la page, ni les codes ne reviennent.
  const again = await page.goto(link.pathname);
  expect(again?.status()).toBe(404);
  expect(await page.content()).not.toContain(codes[0]);
});

test("ac_p0_t8b_invite_to_login_e2e", async () => {
  problems.length = 0; // Le test précédent finit volontairement sur une page 404.
  await page.goto("/login?next=%2F%3Fvenu%3Dconnexion");
  await page.getByLabel("Adresse email", { exact: true }).fill("Admin@Example.org");
  const finish = page.waitForResponse((r) => r.url().endsWith("/login/finish"));
  await page.getByRole("button", { name: "Se connecter" }).click();
  expect((await finish).status()).toBe(200);
  // Une seule passkey : le rappel s'affiche (AC-AUTH-5), avec le lien de retour vers la page demandée.
  await expect(page.locator("#login-status")).toHaveText("Vous êtes connecté. Ajoutez une 2ᵉ passkey pour ne pas perdre l'accès.");
  await expect(page.getByRole("link", { name: "Continuer" })).toHaveAttribute("href", "/?venu=connexion");
  const session = (await page.context().cookies()).find((c) => c.name === "__Host-sid");
  expect(session?.httpOnly && session.secure && session.sameSite === "Strict").toBe(true);
  expect(problems).toEqual([]);
});

test("ac_p0_t8b_recovery_code_to_new_passkey_e2e", async () => {
  problems.length = 0;
  // Appareil perdu : la passkey disparaît avec son authentificateur ; un autre appareil, vierge, le remplace.
  await cdp.send("WebAuthn.removeVirtualAuthenticator", { authenticatorId });
  ({ authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: authenticator }));
  await page.goto("/login");
  await page.getByText("J'ai perdu mes passkeys").click();
  await page.getByLabel("Adresse email du compte").fill("admin@example.org");
  await page.getByLabel("Code de récupération").fill(recoveryCodes[0].toLowerCase().replace(/-/g, " "));
  const used = page.waitForResponse((r) => r.url().endsWith("/login/recovery"));
  await page.getByRole("button", { name: "Utiliser un code de récupération" }).click();
  expect((await used).status()).toBe(200);
  await page.waitForURL("**/passkeys/new");
  const sid = async () => (await page.context().cookies()).find((c) => c.name === "__Host-sid")?.value;
  const recoverySession = await sid();

  // Relecture de sécurité de P0 (M3) : l'ancienne passkey, peut-être volée avec l'appareil, est retirée avec l'ajout
  // (case cochée par défaut).
  await expect(page.getByLabel("Retirer toutes mes autres passkeys (appareil perdu ou volé)")).toBeChecked();
  const added = page.waitForResponse((r) => r.url().endsWith("/passkeys/new/passkey?remove_others=1"));
  await page.getByRole("button", { name: "Créer une passkey sur cet appareil" }).click();
  expect((await added).status()).toBe(200);
  await expect(page.locator("#enrol-status")).toHaveText("Votre nouvelle passkey est enregistrée.");
  expect(await sid()).not.toBe(recoverySession); // session complète neuve (rotation)
  expect(sql("SELECT count(*) FROM agent_passkeys")).toBe("1");
  expect(sql("SELECT count(*) FROM audit.audit_log WHERE action = 'agent.passkey.removed'")).toBe("1");

  // La nouvelle passkey, désormais seule, ouvre une session (avec le rappel d'une 2ᵉ passkey).
  await page.goto("/login");
  await page.getByLabel("Adresse email", { exact: true }).fill("admin@example.org");
  const finish = page.waitForResponse((r) => r.url().endsWith("/login/finish"));
  await page.getByRole("button", { name: "Se connecter" }).click();
  expect((await finish).status()).toBe(200);
  await expect(page.locator("#login-status")).toHaveText("Vous êtes connecté. Ajoutez une 2ᵉ passkey pour ne pas perdre l'accès.");
  expect(problems).toEqual([]);
});

test("ac_p0_t8b_reauth_then_add_passkey_e2e", async () => {
  problems.length = 0;
  // Session complète (connexion du test précédent) : la page demande d'abord une signature de passkey (P0-T8b4c).
  await page.goto("/passkeys/new");
  await expect(page.getByRole("button", { name: "Créer une passkey sur cet appareil" })).toHaveCount(0);
  const sid = async () => (await page.context().cookies()).find((c) => c.name === "__Host-sid")?.value;
  const before = await sid();
  const reauth = page.waitForResponse((r) => r.url().endsWith("/reauth"));
  await page.getByRole("button", { name: "Confirmer avec ma passkey" }).click();
  expect((await reauth).status()).toBe(200);

  // Relecture de sécurité de P0 (H1) : nouvelle session à la ré-authentification, l'ancien cookie (copié) ne vaut plus.
  expect(await sid()).not.toBe(before);
  const copied = await request.newContext({ baseURL: new URL(page.url()).origin });
  const stale = await copied.get("/recovery-codes", { headers: { Cookie: `__Host-sid=${before}` }, maxRedirects: 0 });
  expect(stale.status()).toBe(303);
  await copied.dispose();

  // Ré-authentifiée : l'ajout est ouvert, sur un autre appareil (l'actuel détient déjà une passkey exclue).
  const create = page.getByRole("button", { name: "Créer une passkey sur cet appareil" });
  await expect(create).toBeVisible();
  await cdp.send("WebAuthn.removeVirtualAuthenticator", { authenticatorId });
  ({ authenticatorId } = await cdp.send("WebAuthn.addVirtualAuthenticator", { options: authenticator }));
  const added = page.waitForResponse((r) => r.url().endsWith("/passkeys/new/passkey"));
  await create.click();
  expect((await added).status()).toBe(200);
  await expect(page.locator("#enrol-status")).toHaveText("Votre nouvelle passkey est enregistrée.");

  // Ré-authentification consommée par l'ajout : à refaire pour un autre ajout.
  await page.goto("/passkeys/new");
  await expect(page.getByRole("button", { name: "Confirmer avec ma passkey" })).toBeVisible();
  expect(problems).toEqual([]);
});

test("ac_p0_t8b_reauth_then_renew_codes_e2e", async () => {
  problems.length = 0;
  await page.goto("/passkeys");
  await page.getByRole("link", { name: "Nouveaux codes de récupération" }).click();
  const reauth = page.waitForResponse((r) => r.url().endsWith("/reauth"));
  await page.getByRole("button", { name: "Confirmer avec ma passkey" }).click();
  expect((await reauth).status()).toBe(200);
  const renewed = page.waitForResponse((r) => r.url().endsWith("/recovery-codes") && r.request().method() === "POST");
  await page.getByRole("button", { name: "Générer de nouveaux codes" }).click();
  expect((await renewed).status()).toBe(200);
  await expect(page.locator("#recovery-codes li")).toHaveCount(10);
  // P1-T22e : montrés une seule fois, à côté de la navigation ; un clic ailleurs demande confirmation. Refusée, ils restent.
  const asked = new Promise<string>((resolve) => page.once("dialog", (d) => { resolve(d.type()); void d.dismiss(); }));
  await page.locator("#view-mine").click();
  expect(await asked).toBe("beforeunload");
  await expect(page.locator("#recovery-codes li")).toHaveCount(10);
  // Ré-authentification consommée : une autre série la redemande.
  await page.reload();
  await expect(page.getByRole("button", { name: "Confirmer avec ma passkey" })).toBeVisible();
  expect(problems).toEqual([]);
});

test("ac_p0_t8b_passkeys_list_and_remove_e2e", async () => {
  problems.length = 0;
  // Relecture de sécurité de P0 (M3) : 2 passkeys ; la plus ancienne (appareil précédent) est retirée après confirmation.
  await page.goto("/inbox"); // P1-T22e : le menu du profil y mène
  await page.locator(".profile-menu > summary").click();
  await page.getByRole("link", { name: "Mon compte et sécurité" }).click();
  await expect(page.locator("#passkeys li")).toHaveCount(2);
  const remove = page.getByRole("button", { name: "Retirer" });
  await expect(remove).toHaveCount(0); // boutons cachés tant que la confirmation n'est pas faite
  const reauth = page.waitForResponse((r) => r.url().endsWith("/reauth"));
  await page.getByRole("button", { name: "Confirmer avec ma passkey" }).click();
  expect((await reauth).status()).toBe(200);
  // P1-T22e : la confirmation ouvre une nouvelle session ; les autres gestes de la page marchent encore.
  const others = page.waitForResponse((r) => r.url().endsWith("/sessions/others"));
  await page.getByRole("button", { name: "Déconnecter mes autres sessions" }).click();
  expect((await others).status()).toBe(200);
  const unlocked = await new AxeBuilder({ page }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
  expect(unlocked.violations.map((v) => v.id)).toEqual([]);
  const removed = page.waitForResponse((r) => r.url().endsWith("/passkeys/remove"));
  await remove.first().click();
  expect((await removed).status()).toBe(200);
  await expect(page.locator("#passkeys li")).toHaveCount(1);
  // La dernière passkey n'a jamais de bouton de retrait.
  await expect(page.locator("[data-remove]")).toHaveCount(0);
  expect(sql("SELECT count(*) FROM audit.audit_log WHERE action = 'agent.passkey.removed'")).toBe("2");
  expect(problems).toEqual([]);
});

test("ac_p0_t8b_reauth_counter_regression_audited_e2e", async () => {
  problems.length = 0;
  // Compteur enregistré en avance sur celui de l'authentificateur : la passkey a peut-être été copiée.
  sql(`UPDATE agent_passkeys SET passkey_json = jsonb_set(passkey_json, '{cred,counter}', '1000000')`);
  await page.goto("/recovery-codes");
  const reauth = page.waitForResponse((r) => r.url().endsWith("/reauth"));
  await page.getByRole("button", { name: "Confirmer avec ma passkey" }).click();
  expect((await reauth).status()).toBe(401);
  await expect(page.locator("#enrol-status")).toHaveText("La confirmation a échoué. Réessayez.");
  const audited = sql(
    "SELECT action, ip_hash IS NOT NULL FROM audit.audit_log WHERE action = 'agent.login.counter_regression'",
  );
  expect(audited).toBe("agent.login.counter_regression|t");
  expect(sql("SELECT count(*) FROM sessions WHERE reauth_at IS NOT NULL")).toBe("0");
  problems.length = 0; // Le refus 401 est attendu (la console le signale).
});

/** Remise à zéro d'un accès par la commande du serveur : sa sortie standard (le lien, seul) et son journal. */
function resetAccess(address: string) {
  const app = ["run", "--locked", "-q", "-p", "app", "--", "agent-reset", "--email", address, "e2e/config.toml"];
  const done = spawnSync("cargo", app, { cwd: root, encoding: "utf8" });
  expect(done.status, done.stderr).toBe(0);
  return { link: done.stdout.trim(), log: done.stderr };
}

test("ac_p5_t14_access_reset_link_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E1) : un compte sans passkey ni code retrouve un accès, de la commande à la nouvelle passkey.
  const address = "sans-acces@example.org";
  const agent = `(SELECT id FROM agents WHERE email = '${address}')`;
  sql(`INSERT INTO agents (email, display_name, role) VALUES ('${address}', 'Sans accès', 'agent')`);
  const { link, log } = resetAccess(address);
  const code = /^http:\/\/localhost:8080\/login#recovery=((?:[A-Z2-7]{4}-){6}[A-Z2-7]{2})$/.exec(link)?.[1] ?? "";
  expect(code, link).not.toBe("");
  // Ni l'adresse ni le code dans les journaux de la commande.
  expect(log).toContain("accès d'un compte remis à zéro");
  expect(log).not.toContain(address);
  expect(log).not.toContain(code);

  const context = await browser.newContext({ baseURL: info.project.use.baseURL, locale: "fr-FR" });
  const tab = await context.newPage();
  const errors: string[] = [];
  tab.on("console", (msg) => ["error", "warning"].includes(msg.type()) && errors.push(msg.text()));
  tab.on("pageerror", (err) => errors.push(err.message));
  const urls: string[] = [];
  tab.on("request", (r) => urls.push(`${r.url()} ${r.headers()["referer"] ?? ""}`));
  const client = await context.newCDPSession(tab);
  await client.send("WebAuthn.enable");
  await client.send("WebAuthn.addVirtualAuthenticator", { options: authenticator });

  await tab.goto(link);
  await expect(tab.getByLabel("Code de récupération")).toHaveValue(code);
  await expect(tab.getByLabel("Adresse email du compte")).toBeFocused();
  expect(new URL(tab.url()).hash).toBe(""); // le code quitte la barre d'adresse
  await tab.getByLabel("Adresse email du compte").fill(address);
  await tab.getByRole("button", { name: "Utiliser un code de récupération" }).click();
  await tab.waitForURL("**/passkeys/new");
  const added = tab.waitForResponse((r) => r.url().includes("/passkeys/new/passkey"));
  await tab.getByRole("button", { name: "Créer une passkey sur cet appareil" }).click();
  expect((await added).status()).toBe(200);
  await expect(tab.locator("#enrol-status")).toHaveText("Votre nouvelle passkey est enregistrée.");
  expect(sql(`SELECT count(*) FROM agent_passkeys WHERE agent_id = ${agent}`)).toBe("1");
  expect(urls.filter((url) => url.includes(code))).toEqual([]);
  expect(errors).toEqual([]);

  // Le lien, collé dans un onglet déjà sur la page de connexion, remplit aussi le champ ; il ne sert qu'une fois.
  await context.clearCookies();
  await tab.goto("/login");
  await tab.evaluate((hash) => (location.hash = hash), new URL(link).hash);
  await expect(tab.getByLabel("Code de récupération")).toHaveValue(code);
  await tab.getByLabel("Adresse email du compte").fill(address);
  const refused = tab.waitForResponse((r) => r.url().endsWith("/login/recovery"));
  await tab.getByRole("button", { name: "Utiliser un code de récupération" }).click();
  expect((await refused).status()).toBe(401);
  await context.close();
  // Compte et annonces d'essai retirés : les tests suivants comptent les agents et la file.
  sql(`DELETE FROM outbox WHERE payload->>'about' = ${agent}::text`);
  sql(`DELETE FROM agents WHERE email = '${address}'`);
});

let inboxSeeded = false;
/** Données inventées (example.*), une seule fois : une conversation ouverte dont le contact a écrit en dernier, en français et en arabe. */
function seedInbox() {
  if (inboxSeeded) return;
  inboxSeeded = true;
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
async function signedInTab(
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

/** Au téléphone, les pages, les réglages et le profil sont derrière « Menu » (P2-T12b) ; ailleurs, déjà à l'écran. */
async function openRailMenu(tab: Page) {
  const button = tab.locator("#rail-menu");
  if (await button.isVisible()) await button.press("Enter");
}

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
        // « Menu » n'existe à l'écran qu'au téléphone (P2-T12b) ; « Demander » est fermé tant qu'on ne l'ouvre pas (P1-T25).
        drawn: [...document.querySelectorAll("svg.icon")].filter((s) => !s.closest("#rail-menu, #parole")).every((s) => (s as SVGSVGElement).getBBox().width > 0),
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

function urgentConversation(subject: string) {
  return sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Karim') RETURNING id),
                   e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'karim.' || gen_random_uuid() || '@example.net', id FROM c),
                   v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since, priority)
                         SELECT id, 'email', '${subject}', 'open', now(), 'urgent' FROM c RETURNING id, contact_id, number),
                   m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                         SELECT id, 'inbound', contact_id, 'Bonjour, une question.' FROM v)
              SELECT number FROM v`);
}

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

test("ac_p1_t6_script_never_executes", async ({ browser }, info) => {
  // P1-T6c : un HTML piégé écrit directement en base (sans passer par le nettoyage de la réception) est nettoyé de
  // nouveau par la route, puis affiché dans l'iframe isolée : aucun script, aucune boîte de dialogue, aucune requête
  // vers un autre hôte. Données inventées, domaines example.*.
  sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Karim') RETURNING id),
             v AS (INSERT INTO conversations (contact_id, channel, subject, status, status_since)
                   SELECT id, 'email', 'Piège HTML', 'open', now() FROM c RETURNING id, contact_id),
             m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text, body_html_clean)
                   SELECT id, 'inbound', contact_id, 'texte',
                          $h$<p>Salam</p><script>parent.document.title='pwned'</script>
                          <img src=x onerror="parent.document.title='pwned'"><svg onload="alert(1)"></svg>
                          <a href="javascript:alert(2)">lien</a><img src="https://track.example/p.gif">
                          <form action="https://evil.example"><button>envoyer</button></form>$h$
                   FROM v RETURNING id)
        INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, suspicion,
                                sender_mismatch, category, from_junk)
        SELECT id, sha256('t6c-key'), sha256('t6c-raw'), 'karim@example.net', '{}', '{}', false, 'human', false FROM m`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Piège HTML'");
  const baseURL = info.project.use.baseURL ?? "";
  const context = await browser.newContext({ baseURL, locale: "fr", extraHTTPHeaders: { "Accept-Language": "fr" } });
  await context.addCookies(await page.context().cookies());
  const tab = await context.newPage();
  // La page parente note tout message reçu d'une autre fenêtre (postMessage) : l'iframe ne doit jamais lui parler.
  await tab.addInitScript(() => {
    (window as unknown as { received: unknown[] }).received = [];
    window.addEventListener("message", (e) => (window as unknown as { received: unknown[] }).received.push(e.data));
  });
  const dialogs: string[] = [];
  tab.on("dialog", (dialog) => {
    dialogs.push(dialog.message());
    void dialog.dismiss();
  });
  const consoleLines: string[] = [];
  tab.on("console", (msg) => consoleLines.push(`${msg.type()}: ${msg.text()}`));
  tab.on("pageerror", (err) => consoleLines.push(`exception: ${err.message}`));
  const outside: string[] = [];
  context.on("request", (r) => {
    if (!r.url().startsWith(baseURL)) outside.push(r.url());
  });
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("details.more > summary", { hasText: "Email d'origine" }).click();
  const frame = tab.frameLocator("iframe");
  await expect(frame.locator("p").first()).toHaveText("Salam");
  await frame.getByText("lien").click();
  await expect(frame.locator("script, svg, form, button, [onerror], [onload], a[href^='javascript']")).toHaveCount(0);
  expect(await tab.title()).not.toBe("pwned");
  expect(await tab.evaluate(() => (window as unknown as { received: unknown[] }).received)).toEqual([]);
  // Le document de l'iframe a une origine opaque (sandbox), dans la page comme ouvert directement par son URL.
  const src = (await tab.locator("iframe").getAttribute("src")) ?? "";
  const inner = tab.frames().find((f) => f.url().endsWith(src));
  expect(await inner?.evaluate(() => window.origin)).toBe("null");
  const direct = await tab.goto(src);
  expect(direct?.headers()["content-security-policy"]).toContain("sandbox allow-popups allow-popups-to-escape-sandbox");
  expect(await tab.evaluate(() => window.origin)).toBe("null");
  expect(dialogs).toEqual([]);
  expect(consoleLines).toEqual([]);
  expect(outside).toEqual([]);
  await context.close();
});

test("ac_p1_t9a_reply_queued_e2e", async () => {
  // P1-T9a : réponse saisie dans le formulaire (htmx, jeton CSRF, corps urlencoded), mise en file, puis affichée
  // « en file d'envoi » et échappée. Boîte désactivée (aucune relève IMAP). Données inventées, domaines example.*.
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support@example.org', 'reply.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Yacine') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'yacine@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Horaires du vendredi', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Horaires du vendredi'");
  problems.length = 0;
  await page.goto(`/c/WS-${number}`);
  await page.getByLabel("Répondre au contact").fill("Wa alaykum salam,\n<b>c'est corrigé</b>.");
  const posted = page.waitForResponse((r) => r.url().endsWith("/reply"));
  await page.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await posted).status()).toBe(200);
  await expect(page.getByText("en file d'envoi", { exact: true })).toBeVisible();
  await expect(page.locator(".rich p", { hasText: "<b>c'est corrigé</b>." })).toBeVisible();
  expect(sql("SELECT count(*) FROM outbox WHERE kind = 'send_email' AND sent_at IS NULL")).toBe("1");
  expect(problems).toEqual([]);
});

test("ac_p1_t11_concurrent_replies_e2e", async ({ browser }, info) => {
  // AC-COLLAB-1 (P1-T11d) : deux agents ont la même demande ouverte et répondent. Le premier envoi part ; le second
  // est refusé avec le message de collision et la réponse reste dans le champ. (Le premier envoi demande d'abord une
  // confirmation, puisque le second agent écrit : présence, P1-T11c.) « Recharger en gardant ma réponse »
  // montre la réponse du premier agent et remet la réponse du second dans le champ ; il peut alors l'envoyer.
  // Second agent : session posée en base (jeton de test de faible entropie, empreinte SHA-256 comme en production).
  const raw = Buffer.alloc(32, 0xcd);
  const hash = createHash("sha256").update(raw).digest("hex");
  sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('karim@example.org', 'Karim', 'agent') RETURNING id)
        INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${hash}', 'hex'), id, now() + interval '1 day' FROM a`);
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-collision@example.org', 'reply-collision.example.org', 'imap', 993, 'smtp', 465, 'mailbox-collision', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Samir') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'samir@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Deux réponses en même temps', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Deux réponses en même temps'");
  const sent = () => sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                          WHERE c.number = ${number} AND m.kind = 'public_reply'`);
  const first = await signedInTab(browser, info, { language: "fr" });
  const second = await browser.newContext({ baseURL: info.project.use.baseURL, locale: "fr", extraHTTPHeaders: { "Accept-Language": "fr" } });
  // Même cookie que celui de la connexion de l'admin (domaine, drapeaux), avec le jeton du second agent.
  const admin = (await page.context().cookies()).find((c) => c.name === "__Host-sid");
  if (!admin) throw new Error("pas de session admin");
  await second.addCookies([{ ...admin, value: raw.toString("base64url") }]);
  const other = await second.newPage();
  const errors: string[] = [];
  for (const tab of [first.tab, other]) {
    tab.on("console", (msg) => {
      // Le refus 409 est attendu : Chromium l'écrit dans la console comme une ressource en échec.
      if ((msg.type() === "error" || msg.type() === "warning") && !msg.text().includes("409")) errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.goto(`/c/WS-${number}`);
  }
  await first.tab.getByLabel("Répondre au contact").fill("Réponse d'Aïcha");
  const draft = "Réponse de Karim,\nsur deux lignes.";
  const composing = other.waitForResponse((r) => r.url().endsWith("/presence") && r.request().postData() === "kind=composing");
  await other.getByLabel("Répondre au contact").fill(draft);
  expect((await composing).status()).toBe(200);
  // Karim écrit (présence, P1-T11c) : l'envoi d'Aïcha demande d'abord une confirmation, puis part.
  const asked = first.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await first.tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await asked).status()).toBe(409);
  await expect(first.tab.locator("#reply-status")).toContainText("Karim écrit une réponse à cette demande.");
  const ok = first.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await first.tab.locator("#reply-status").getByRole("button", { name: "Envoyer quand même" }).click();
  expect((await ok).status()).toBe(200);
  const refused = other.waitForResponse((r) => r.url().endsWith("/reply"));
  await other.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await refused).status()).toBe(409);
  await expect(other.locator("#reply-status")).toContainText("La demande a changé pendant que vous écriviez");
  await expect(other.getByLabel("Répondre au contact")).toHaveValue(draft);
  expect(sent()).toBe("1");
  await other.getByRole("button", { name: "Recharger en gardant ma réponse" }).click();
  await expect(other.locator(".rich p", { hasText: "Réponse d'Aïcha" })).toBeVisible();
  await expect(other.getByLabel("Répondre au contact")).toHaveValue(draft);
  await expect(other.locator("#reply-status")).toHaveText("Votre réponse est remise dans le champ. Relisez les nouveaux messages avant d'envoyer.");
  // Depuis P1-T20, le brouillon reste gardé tant qu'il n'est pas envoyé ; le message de collision ne sert qu'une fois.
  const drafts = () => other.evaluate(() => Object.keys(window.sessionStorage).filter((k) => k.startsWith("waqf.draft:")).length);
  expect(await drafts()).toBe(1);
  const again = other.waitForResponse((r) => r.url().endsWith("/reply"));
  await other.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await again).status()).toBe(200);
  await expect(other.locator(".rich p", { hasText: "sur deux lignes." })).toBeVisible();
  await expect(other.locator("#reply-status")).toHaveText("Réponse mise en file d'envoi.");
  expect(await drafts()).toBe(0);
  expect(sent()).toBe("2");
  expect(errors).toEqual([]);
  await first.context.close();
  await second.close();
});

test("ac_p1_t15_send_confirmation_e2e", async ({ browser }, info) => {
  // P1-T15c : la même personne a une autre demande en cours, assignée à un autre agent. L'envoi demande une
  // confirmation qui nomme l'autre demande ; « Envoyer quand même » renvoie le formulaire (même texte) et la réponse
  // part. Données inventées, domaines example.*.
  sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('leila@example.org', 'Leila', 'agent') RETURNING id),
             b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-confirm@example.org', 'reply-confirm.example.org', 'imap', 993, 'smtp', 465, 'mailbox-confirm', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Imane') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'imane@example.net', id FROM c),
             o AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, assignee_id)
                   SELECT c.id, b.id, 'email', 'Première demande d''Imane', 'open', now(), a.id FROM c, b, a)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Seconde demande d''Imane', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Seconde demande d''Imane'");
  const other = sql("SELECT number FROM conversations WHERE subject = 'Première demande d''Imane'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const errors: string[] = [];
  tab.on("console", (msg) => {
    // Le refus 409 (confirmation demandée) est attendu : Chromium l'écrit dans la console comme une ressource en échec.
    if ((msg.type() === "error" || msg.type() === "warning") && !msg.text().includes("409")) errors.push(msg.text());
  });
  tab.on("pageerror", (err) => errors.push(err.message));
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Wa alaykum salam Imane");
  const asked = tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await asked).status()).toBe(409);
  const status = tab.locator("#reply-status");
  await expect(status).toContainText("Cette personne a une autre demande en cours");
  await expect(status.getByRole("link", { name: `WS-${other}` })).toHaveAttribute("target", "_blank");
  await expect(status).toContainText("Assignée à Leila");
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("Wa alaykum salam Imane");
  const sentNow = tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await status.getByRole("button", { name: "Envoyer quand même" }).click();
  const answer = await sentNow;
  expect(answer.request().postData()).toContain("confirm=");
  expect(answer.status()).toBe(200);
  await expect(tab.locator(".rich p", { hasText: "Wa alaykum salam Imane" })).toBeVisible();
  expect(errors).toEqual([]);
  await context.close();
});

test("ac_p1_t11_presence_e2e", async ({ browser }, info) => {
  // P1-T11c (F-COLLAB-4) : deux agents ont la même demande ouverte. Dès que Nour écrit dans le champ de réponse, l'autre
  // agent voit « Nour écrit une réponse… » (à son battement suivant, au plus 10 s) ; s'il envoie quand même, l'envoi
  // demande une confirmation qui nomme Nour, puis part. Quand Nour vide le champ, elle redevient « consulte ».
  // Trois attentes d'un battement (au plus 10 s chacune) : le délai par défaut de 30 s ne suffit pas toujours.
  test.setTimeout(60_000);
  // Second agent : session posée en base (jeton de test de faible entropie, empreinte SHA-256 comme en production).
  const raw = Buffer.alloc(32, 0xce);
  const hash = createHash("sha256").update(raw).digest("hex");
  sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('nour@example.org', 'Nour', 'agent') RETURNING id)
        INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${hash}', 'hex'), id, now() + interval '1 day' FROM a`);
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-presence@example.org', 'reply-presence.example.org', 'imap', 993, 'smtp', 465, 'mailbox-presence', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Yasmine') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'yasmine@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Qui écrit ?', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Qui écrit ?'");
  const first = await signedInTab(browser, info, { language: "fr" });
  const second = await browser.newContext({ baseURL: info.project.use.baseURL, locale: "fr", extraHTTPHeaders: { "Accept-Language": "fr" } });
  const admin = (await page.context().cookies()).find((c) => c.name === "__Host-sid");
  if (!admin) throw new Error("pas de session admin");
  await second.addCookies([{ ...admin, value: raw.toString("base64url") }]);
  const nour = await second.newPage();
  const errors: string[] = [];
  for (const tab of [first.tab, nour]) {
    tab.on("console", (msg) => {
      // Le refus 409 (confirmation demandée) est attendu : Chromium l'écrit dans la console comme une ressource en échec.
      if ((msg.type() === "error" || msg.type() === "warning") && !msg.text().includes("409")) errors.push(msg.text());
    });
    tab.on("pageerror", (err) => errors.push(err.message));
    await tab.goto(`/c/WS-${number}`);
  }
  const seen = first.tab.locator("#presence-list");
  await expect(seen).toHaveText("Nour consulte", { timeout: 15_000 });
  await expect(nour.locator("#presence-list")).toContainText("consulte", { timeout: 15_000 });
  await nour.getByLabel("Répondre au contact").fill("Je m'en occupe");
  await expect(seen).toHaveText("Nour écrit une réponse…", { timeout: 15_000 });
  await first.tab.getByLabel("Répondre au contact").fill("Wa alaykum salam Yasmine");
  const asked = first.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await first.tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await asked).status()).toBe(409);
  const status = first.tab.locator("#reply-status");
  await expect(status).toContainText("Nour écrit une réponse à cette demande.");
  expect(sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
              WHERE c.number = ${number} AND m.kind = 'public_reply'`)).toBe("0");
  const sentNow = first.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await status.getByRole("button", { name: "Envoyer quand même" }).click();
  expect((await sentNow).status()).toBe(200);
  await expect(first.tab.locator(".rich p", { hasText: "Wa alaykum salam Yasmine" })).toBeVisible();
  await nour.getByLabel("Répondre au contact").fill("");
  await expect(first.tab.locator("#presence-list")).toHaveText("Nour consulte", { timeout: 15_000 });
  expect(errors).toEqual([]);
  // Battement refusé (session finie, panne) : le bandeau est vidé, il ne montre pas une présence périmée.
  await first.tab.route("**/presence", (route) => route.fulfill({ status: 401, body: "" }));
  await first.tab.getByLabel("Répondre au contact").fill("Encore un mot");
  await expect(first.tab.locator("#presence-list")).toBeEmpty({ timeout: 15_000 });
  await first.context.close();
  await second.close();
});

test("ac_p1_t19c_format_buttons_e2e", async ({ browser }, info) => {
  // P1-T19c : les boutons du champ de réponse écrivent la syntaxe dans le texte (gras au clavier par Ctrl B, liste
  // et lien par leur bouton, activés au clavier) ; la réponse envoyée s'affiche avec du gras, une liste et un lien
  // qui montre son libellé.
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-ter@example.org', 'reply-ter.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support-ter', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia-forme@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Boutons de mise en forme', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Boutons de mise en forme'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  const tools = tab.getByRole("group", { name: "Mise en forme" });
  await expect(tools).toBeVisible();
  const select = (text: string) =>
    field.evaluate((el: HTMLTextAreaElement, part) => {
      const at = el.value.indexOf(part);
      el.setSelectionRange(at, at + part.length);
    }, text);
  await field.fill("Appuyez sur Enregistrer\nouvrir\nrégler\nle guide");
  await select("Enregistrer");
  await field.press("Control+b");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\nouvrir\nrégler\nle guide");
  // Une seconde fois sur la même sélection : le gras est retiré ; Ctrl Z le rend.
  await field.press("Control+b");
  await expect(field).toHaveValue("Appuyez sur Enregistrer\nouvrir\nrégler\nle guide");
  await field.press("Control+z");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\nouvrir\nrégler\nle guide");
  await select("ouvrir\nrég");
  await tools.getByRole("button", { name: "Liste" }).press("Enter");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\n- ouvrir\n- régler\nle guide");
  await expect(field).toBeFocused();
  await select("le guide");
  await tools.getByRole("button", { name: "Lien" }).press("Enter");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\n- ouvrir\n- régler\n[le guide](https://)");
  // L'adresse à remplacer est sélectionnée : la saisie la remplace.
  await tab.keyboard.type("https://example.org/aide");
  await expect(field).toHaveValue("Appuyez sur **Enregistrer**\n- ouvrir\n- régler\n[le guide](https://example.org/aide)");
  // Sans sélection : le bouton Gras pose les étoiles et place le curseur entre elles.
  await field.press("Control+End");
  await tools.getByRole("button", { name: "Gras" }).click();
  await tab.keyboard.type("Merci");
  await expect(field).toHaveValue(/\(https:\/\/example\.org\/aide\)\*\*Merci\*\*$/);
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.getByText("en file d'envoi", { exact: true })).toBeVisible();
  const reply = tab.locator(".thread .message").last();
  await expect(reply.locator(".rich strong").first()).toHaveText("Enregistrer");
  await expect(reply.locator(".rich ul li")).toHaveText(["ouvrir", "régler"]);
  await expect(reply.getByRole("link", { name: "le guide" })).toHaveAttribute("href", "https://example.org/aide");
  await context.close();
});

test("ac_p1_t19c_email_preview_e2e", async ({ browser }, info) => {
  // P1-T19c2 : « Aperçu de l'email », au clavier. Le dialogue montre l'email tel qu'il partirait (mise en forme,
  // styles en ligne appliqués sous la CSP propre à l'iframe, message cité), dans la langue du contact (ici l'arabe,
  // alors que l'interface est en français). Le brouillon ne bouge pas, rien n'est envoyé ; Échap ferme et rend le
  // focus. Un texte vide n'ouvre rien et l'explique.
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-apercu@example.org', 'reply-apercu.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support-apercu', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Nadia') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'nadia-apercu@example.net', id FROM c),
             v AS (INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since, language)
                   SELECT c.id, b.id, 'email', 'Aperçu avant envoi', 'open', now(), 'ar' FROM c, b RETURNING id, contact_id),
             m AS (INSERT INTO messages (conversation_id, kind, author_contact_id, body_text)
                   SELECT id, 'inbound', contact_id, 'الشاشة سوداء' FROM v RETURNING id)
        INSERT INTO email_meta (message_id_pk, message_id_hash, raw_sha256, from_address, auth_results, category, rfc_message_id)
        SELECT id, sha256(convert_to(id::text, 'UTF8')), sha256(convert_to(id::text || 'r', 'UTF8')),
               'nadia-apercu@example.net', '{}', 'human', 'apercu-1@example.net' FROM m`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Aperçu avant envoi'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const seen: string[] = [];
  tab.on("console", (msg) => {
    // L'iframe de l'aperçu n'exécute aucun script : le navigateur le note quand Playwright y clique (son propre
    // script d'action). L'email, lui, n'a pas de script (`ac_p1_t9b_html_has_no_script_or_tracking`).
    if (msg.text().startsWith("Blocked script execution in ")) return;
    if (msg.type() === "error" || msg.type() === "warning") seen.push(`${msg.type()}: ${msg.text()}`);
  });
  tab.on("pageerror", (err) => seen.push(`exception: ${err.message}`));
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  const open = tab.getByRole("button", { name: "Aperçu de l'email" });
  const dialog = tab.getByRole("dialog", { name: "Aperçu de l'email" });
  const draft = "السلام عليكم\n\nاضغط **حفظ** ثم [الدليل](https://example.org/aide).";
  await field.fill(draft);
  await open.press("Enter");
  await expect(dialog).toBeVisible();
  const email = tab.frameLocator("#email-preview iframe");
  await expect(email.locator("strong", { hasText: "حفظ" })).toBeVisible();
  await expect(email.getByRole("link", { name: "الدليل" })).toHaveAttribute("href", "https://example.org/aide");
  await expect(email.locator("html")).toHaveAttribute("dir", "rtl");
  await expect(email.locator("blockquote")).toHaveText("الشاشة سوداء");
  await expect(email.getByText(`WS-${number}`)).toBeVisible();
  // Les styles en ligne de l'email sont appliqués : la CSP de la page (sans style en ligne) ne s'y étend pas.
  expect(await email.locator("body").evaluate((el) => getComputedStyle(el).backgroundColor)).toBe("rgb(245, 242, 234)");
  // Un lien cliqué dans l'aperçu s'ouvre dans un autre onglet : l'aperçu reste en place.
  // (La page visée est simulée : le test ne sort pas sur le réseau.)
  await context.route("https://example.org/**", (route) => route.fulfill({ contentType: "text/plain", body: "guide" }));
  const [popup] = await Promise.all([context.waitForEvent("page"), email.getByRole("link", { name: "الدليل" }).click()]);
  await popup.waitForURL("https://example.org/aide");
  await popup.close();
  await expect(email.locator("strong", { hasText: "حفظ" })).toBeVisible();
  await dialog.getByRole("button", { name: "Fermer" }).focus();
  await tab.keyboard.press("Escape");
  await expect(dialog).toBeHidden();
  await expect(open).toBeFocused();
  await expect(tab.locator("#email-preview iframe")).toHaveCount(0);
  await expect(field).toHaveValue(draft);
  expect(sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number}`)).toBe("1");
  // Un second aperçu, après une retouche, montre le nouveau texte ; un double clic n'en demande qu'un.
  await field.fill("نص جديد");
  await open.dblclick();
  await expect(tab.frameLocator("#email-preview iframe").getByText("نص جديد")).toBeVisible();
  await dialog.getByRole("button", { name: "Fermer" }).click();
  await expect(dialog).toBeHidden();
  expect(seen).toEqual([]);
  // Texte vide : pas de dialogue, le message d'état du formulaire l'explique (le navigateur note le refus 422 dans
  // sa console : la console n'est donc plus lue ensuite).
  await field.fill("");
  await open.click();
  await expect(tab.locator("#reply-status")).toHaveText("La réponse est vide.");
  await expect(dialog).toBeHidden();
  // Demande refusée (ici un jeton CSRF abîmé, comme sur une page périmée) : rien ne s'ouvre, et c'est dit.
  await field.fill("نص جديد");
  await tab.evaluate(() => document.querySelector('meta[name="csrf-token"]')?.setAttribute("content", "x"));
  await open.click();
  await expect(tab.locator("#reply-status")).toContainText("L'aperçu n'a pas pu être préparé.");
  await expect(dialog).toBeHidden();
  await expect(tab.locator("#email-preview-body")).toBeEmpty();
  await context.close();
});

test("ac_p1_t8d_cancel_countdown_announced", async ({ browser }, info) => {
  // Compte à rebours de « Annuler l'envoi » : le nombre décroît (masqué aux lecteurs d'écran, qui reçoivent une
  // description fixe) ; à l'échéance le bouton disparaît et une zone role="status" déjà présente l'annonce.
  // L'horloge de la page est simulée (page.clock) : l'échéance côté page ne dépend que de data-hide-after-ms.
  sql(`WITH b AS (INSERT INTO mailboxes (address, reply_domain, imap_host, imap_port, smtp_host, smtp_port, secret_ref, enabled)
                  VALUES ('support-bis@example.org', 'reply-bis.example.org', 'imap', 993, 'smtp', 465, 'mailbox-support-bis', false)
                  RETURNING id),
             c AS (INSERT INTO contacts (display_name) VALUES ('Samia') RETURNING id),
             e AS (INSERT INTO contact_emails (email, contact_id) SELECT 'samia@example.net', id FROM c)
        INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
        SELECT c.id, b.id, 'email', 'Compte à rebours', 'open', now() FROM c, b`);
  const number = sql("SELECT number FROM conversations WHERE subject = 'Compte à rebours'");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  // Sans temps réel (P1-T8c) : une relecture de la page arrivée après l'échéance simulée remettrait le bouton, que le
  // serveur, à l'heure réelle, offre encore.
  await tab.route("**/events", (route) => route.abort());
  await tab.clock.install();
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Wa alaykum salam.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  const form = tab.locator("form[data-hide-after-ms]");
  await expect(form).toBeVisible();
  const countdown = form.locator("[data-countdown]");
  await expect(countdown).toHaveAttribute("aria-hidden", "true");
  const first = Number(await countdown.textContent());
  expect(first).toBeGreaterThanOrEqual(8);
  expect(first).toBeLessThanOrEqual(10);
  const button = form.getByRole("button");
  await expect(button).toHaveAccessibleName("Annuler l'envoi");
  await expect(button).toHaveAccessibleDescription("possible pendant quelques secondes après l'envoi");
  const status = tab.locator("#cancel-expired[role=status]");
  await expect(status).toHaveCount(1);
  await expect(status).toHaveText("");
  await tab.clock.runFor(3000);
  const later = Number(await countdown.textContent());
  expect(later).toBeLessThan(first);
  expect(later).toBeLessThanOrEqual(first - 2);
  await expect(form).toBeVisible();
  await tab.clock.runFor(8000);
  await expect(form).toHaveCount(0);
  await expect(status).toHaveText("Délai d'annulation écoulé : la réponse est partie en file d'envoi");
  await context.close();
});

/** Demande ouverte avec une boîte désactivée (aucun envoi réel) : on peut y répondre. Données inventées, example.*. */
function replyableConversation(subject: string) {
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
const laptop = { width: 1280, height: 529 };
/** Même hauteur, assez large pour que le panneau d'une demande soit ouvert d'office (P1-T22c : dès 1360 px). */
const wideLaptop = { width: 1440, height: 529 };

test("ac_p1_t20_draft_survives_a_panel_change", async ({ browser }, info) => {
  // Essai du 15 déc. : changer la priorité rechargeait la page et le texte en cours de saisie était perdu.
  const number = replyableConversation("Brouillon et priorité");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  await field.fill("Wa alaykum salam,\nmerci, nous regardons.");
  await tab.locator("#triage-priority").selectOption("high");
  const save = tab.locator("form[data-save-when-changed]", { has: tab.locator("#triage-priority") }).getByRole("button", { name: "Enregistrer" });
  await save.click();
  // Page relue sans rechargement (P1-T20c) : « Enregistrer » est caché car la valeur du serveur est maintenant « haute ».
  await expect(tab.locator("#triage-status")).toHaveText("Enregistré.");
  await expect(save).toBeHidden();
  expect(sql(`SELECT priority FROM conversations WHERE number = ${number}`)).toBe("high");
  await expect(field).toHaveValue("Wa alaykum salam,\nmerci, nous regardons.");
  // Le texte revient sans prendre le focus : l'agent garde sa place dans la page.
  await expect(field).not.toBeFocused();
  // Un rechargement de la page (F5) ne le perd pas non plus.
  await tab.reload();
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("Wa alaykum salam,\nmerci, nous regardons.");
  // Le brouillon est propre à la demande : une autre demande a un champ vide.
  const other = replyableConversation("Autre demande");
  await tab.goto(`/c/WS-${other}`);
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("");
  await context.close();
});

test("ac_p1_t26_ctrl_enter_sends_once_and_can_be_undone", async ({ browser }, info) => {
  // Ctrl Entrée dans le champ : même envoi que le bouton, annulable. Entrée seule va à la ligne, une touche tenue n'envoie rien
  // de plus, et le même geste range une note interne sans rien envoyer.
  const number = replyableConversation("Envoi au clavier");
  const count = (where: string) => sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                                        WHERE c.number = ${number} AND ${where}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const reply = tab.getByLabel("Répondre au contact");
  await reply.fill("Bonjour,");
  await reply.press("Enter");
  await reply.pressSequentially("on regarde.");
  await expect(reply).toHaveValue("Bonjour,\non regarde.");
  await reply.evaluate((area) => area.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", ctrlKey: true, repeat: true, bubbles: true, cancelable: true })));
  expect(await count("m.kind = 'public_reply'")).toBe("0");
  // Ce qui est tapé avant la réponse du serveur n'est pas perdu : c'est le texte suivant.
  await tab.route(/\/reply$/, async (route) => {
    await new Promise((done) => setTimeout(done, 700));
    await route.continue();
  });
  await reply.press("Control+Enter");
  await reply.pressSequentially("Ensuite");
  const cancel = tab.locator("form[data-hide-after-ms]").getByRole("button");
  await expect(cancel).toBeVisible();
  await expect(reply).toHaveValue("Ensuite");
  expect(await count("m.kind = 'public_reply'")).toBe("1");
  await cancel.click();
  await expect(reply).toHaveValue("Bonjour,\non regarde.\n\nEnsuite");
  await expect.poll(() => sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id
                                JOIN conversations c ON c.id = m.conversation_id
                                WHERE c.number = ${number} AND o.cancelled_at IS NOT NULL`)).toBe("1");
  await tab.locator("#onglet-note").click();
  await tab.locator("#note-body").fill("Vu avec le bureau.");
  await tab.locator("#note-body").press("Meta+Enter");
  await expect(tab.locator("#main").getByText("Vu avec le bureau.").first()).toBeVisible();
  await expect(tab.locator("#note-body")).toHaveValue("");
  expect(await count("m.kind = 'public_reply'")).toBe("1");
  // Un geste replié dans un panneau fermé (fenêtre étroite) s'atteint par la palette, qui ouvre les deux.
  await tab.setViewportSize({ width: 1100, height: 800 });
  await tab.locator("#fiche").evaluate((panel: HTMLDetailsElement) => (panel.open = false));
  await tab.keyboard.press("Control+k");
  await tab.locator("#palette-input").fill("Gérer cette");
  await tab.keyboard.press("Enter");
  await expect(tab.locator("#gerer-personne")).toBeFocused();
  await expect(tab.locator("#gerer a").last()).toBeVisible();
  await context.close();
});

test("ac_p1_t20_draft_cleared_after_send_and_back_after_cancel", async ({ browser }, info) => {
  // Après l'envoi, le champ est vide ; « Annuler l'envoi » remet le texte annulé dans le champ (il était perdu).
  const number = replyableConversation("Envoi puis annulation");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Réponse **annulée** ensuite.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  const cancel = tab.locator("form[data-hide-after-ms]").getByRole("button");
  await expect(cancel).toBeVisible();
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("");
  await cancel.click();
  await expect.poll(() => sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id
                                JOIN conversations c ON c.id = m.conversation_id
                                WHERE c.number = ${number} AND o.cancelled_at IS NOT NULL`)).toBe("1");
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("Réponse **annulée** ensuite.");
  await expect(tab.getByLabel("Répondre au contact")).toBeFocused();
  // Une réponse partie ne revient jamais dans le champ, même après F5.
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("form[data-hide-after-ms]")).toBeVisible();
  await tab.reload();
  await expect(tab.getByLabel("Répondre au contact")).toHaveValue("");
  await context.close();
});

/** Commande du serveur `app mailbox-send-mode`, par le binaire déjà construit pour le serveur de test (pas de `cargo`). */
function sendMode(address: string, mode: "parallel" | "live") {
  const app = path.join(process.env.CARGO_TARGET_DIR ?? path.join(root, "target"), "debug", "app");
  return execFileSync(app, ["mailbox-send-mode", "--address", address, mode, "e2e/config.toml"], { cwd: root, encoding: "utf8" });
}

test("ac_p2_t10_held_reply_shown_in_french_and_arabic", async ({ browser }, info) => {
  // P2-T10a : la boîte passe en marche parallèle par la commande du serveur ; l'agent en est prévenu avant d'écrire
  // (FR et AR), répond, puis l'envoi est rallumé : la réponse écrite pendant la marche parallèle est retenue (jamais
  // envoyée) et la page le dit, sans bouton d'annulation. Rien ne dépend du délai d'annulation : le rallumage retient
  // ce qui attend, que ce délai soit écoulé ou non.
  const number = replyableConversation("Marche parallèle");
  const address = sql(`SELECT b.address FROM mailboxes b JOIN conversations c ON c.mailbox_id = b.id WHERE c.number = ${number}`);
  expect(sendMode(address, "parallel")).toContain("0 réponse(s) retenue(s)");
  const fr = await signedInTab(browser, info, { language: "fr" });
  await fr.tab.goto(`/c/WS-${number}`);
  await expect(fr.tab.getByText("Marche parallèle : rien ne partira.", { exact: true })).toBeVisible();
  const ar = await signedInTab(browser, info, { language: "ar" });
  await ar.tab.goto(`/c/WS-${number}`);
  await expect(ar.tab.locator("html")).toHaveAttribute("dir", "rtl");
  await expect(ar.tab.getByText("تشغيل موازٍ: لن يُرسل شيء.", { exact: true })).toBeVisible();
  await ar.tab.screenshot({ path: info.outputPath("p2-t10-before-ar.png") });
  await fr.tab.getByLabel("Répondre au contact").fill("Wa alaykum salam, c'est corrigé.");
  const posted = fr.tab.waitForResponse((r) => r.url().endsWith("/reply"));
  await fr.tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  expect((await posted).status()).toBe(200);
  await expect(fr.tab.locator("#reply-status")).toHaveText("Réponse enregistrée. Marche parallèle : elle ne partira pas.");
  await fr.tab.screenshot({ path: info.outputPath("p2-t10-before-fr.png") });
  // Fin du délai d'annulation (P2-T10b, relecture de la PR 277) : le script annonce que la réponse ne partira pas.
  await expect(fr.tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
  await expect(fr.tab.locator("#cancel-expired")).toHaveText(
    "Délai d'annulation écoulé : réponse enregistrée, elle ne partira pas (marche parallèle)",
    { timeout: 20_000 },
  );
  await expect(fr.tab.locator("form[data-hide-after-ms]")).toHaveCount(0);
  expect(sendMode(address, "live")).toContain("1 réponse(s) retenue(s)");
  await fr.tab.reload();
  await expect(fr.tab.getByText("retenue, non envoyée (marche parallèle)", { exact: true })).toBeVisible();
  await expect(fr.tab.locator("form[data-hide-after-ms]")).toHaveCount(0);
  await expect(fr.tab.getByText("Marche parallèle : rien ne partira.", { exact: true })).toHaveCount(0);
  await ar.tab.reload();
  await expect(ar.tab.getByText("محتجزة، لم تُرسل (تشغيل موازٍ)", { exact: true })).toBeVisible();
  expect(sql(`SELECT count(*) FROM outbox o JOIN messages m ON m.id = o.message_id JOIN conversations c ON c.id = m.conversation_id
              WHERE c.number = ${number} AND o.held_at IS NOT NULL AND o.sent_at IS NULL AND m.delivery = 'held'`)).toBe("1");
  await fr.tab.screenshot({ path: info.outputPath("p2-t10-held-fr.png") });
  await ar.tab.screenshot({ path: info.outputPath("p2-t10-held-ar.png") });
  await fr.context.close();
  await ar.context.close();
});

test("ac_p1_t12_draft_saved_every_5_seconds", async ({ browser }, info) => {
  // Brouillon enregistré (P1-T12f2) : le texte du champ part au serveur toutes les 5 s ; un autre onglet (sans le
  // brouillon de l'onglet) le retrouve dans le champ ; une fois la réponse envoyée, il ne revient plus.
  const number = replyableConversation("Brouillon enregistré");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Salam, je vérifie l'heure du Asr.");
  await expect
    .poll(() => sql(`SELECT body FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`), { timeout: 15000 })
    .toBe("Salam, je vérifie l'heure du Asr.");
  const other = await context.newPage();
  await other.goto(`/c/WS-${number}`);
  await expect(other.getByLabel("Répondre au contact")).toHaveValue("Salam, je vérifie l'heure du Asr.");
  await expect(other.locator("#reply-status")).toHaveText("Brouillon enregistré remis dans le champ.");
  await other.close();
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("form[data-hide-after-ms]")).toBeVisible();
  const again = await context.newPage();
  await again.goto(`/c/WS-${number}`);
  await expect(again.getByLabel("Répondre au contact")).toHaveValue("");
  await context.close();
});

test("ac_p1_t22_emptied_field_erases_the_saved_draft", async ({ browser }, info) => {
  // P1-T22h (audit du 22 déc., G1) : vider le champ efface le brouillon du serveur, même après un enregistrement refusé ;
  // il ne revient ni au rechargement, ni dans un autre onglet.
  const number = replyableConversation("Brouillon vidé");
  const saved = () => sql(`SELECT coalesce(max(body), 'aucun') FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  await field.fill("Texte à oublier");
  await expect.poll(saved, { timeout: 15000 }).toBe("Texte à oublier");
  const refusals: string[] = [];
  await tab.route(`**/c/WS-${number}/draft`, async (route) => {
    refusals.push(route.request().postData() ?? "");
    await route.fulfill({ status: 422, body: "" });
  });
  await field.fill("Texte refusé");
  await expect.poll(() => refusals.length, { timeout: 15000 }).toBeGreaterThan(0);
  await tab.unroute(`**/c/WS-${number}/draft`);
  await field.fill("");
  await expect.poll(saved, { timeout: 15000 }).toBe("aucun");
  await tab.reload();
  await expect(field).toHaveValue("");
  const other = await context.newPage();
  await other.goto(`/c/WS-${number}`);
  await expect(other.getByLabel("Répondre au contact")).toHaveValue("");
  await context.close();
});

test("ac_p1_t22_reload_while_writing_keeps_the_last_text_e2e", async ({ browser }, info) => {
  // Deuxième essai du 31 déc. 2026 (lot 1) : recharger pendant qu'on écrit ramenait un texte plus ancien, dit « écrit
  // ailleurs ». Un enregistrement est écrit par le serveur mais sa réponse n'est jamais lue ; le suivant part, est refusé, et
  // sa réponse se perd aussi.
  test.setTimeout(90_000); // Plusieurs tours de 5 s entre deux enregistrements.
  const number = replyableConversation("Rechargée en écrivant");
  const saved = () => sql(`SELECT coalesce(max(body), 'aucun') FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  const status = tab.locator("#reply-status");
  await field.fill("Premier");
  await expect.poll(saved, { timeout: 15000 }).toBe("Premier");
  const answers: [string, number][] = [];
  await tab.route(`**/c/WS-${number}/draft`, async (route) => {
    const body = new URLSearchParams(route.request().postData() ?? "").get("body") ?? "";
    const answer = await route.fetch();
    answers.push([body, answer.status()]);
    await route.abort();
  });
  await field.fill("Premier, la suite");
  await expect.poll(saved, { timeout: 15000 }).toBe("Premier, la suite");
  await field.fill("Premier, la suite et la fin");
  await expect.poll(() => answers.some(([body, code]) => body.endsWith("la fin") && code === 409), { timeout: 15000 }).toBe(true);
  await tab.unroute(`**/c/WS-${number}/draft`);
  await tab.reload();
  await expect(field).toHaveValue("Premier, la suite et la fin");
  await expect(status).toHaveText("");
  await expect.poll(saved, { timeout: 15000 }).toBe("Premier, la suite et la fin");
  // Le même geste, à la vitesse d'une personne : l'enregistrement fait en quittant croise la page relue.
  for (let turn = 1; turn <= 5; turn++) {
    for (const text of [`Tour ${turn}`, `Tour ${turn}, puis la fin`]) {
      await field.fill(text);
      await tab.reload();
      await expect(field).toHaveValue(text);
      await expect(status).toHaveText("");
    }
  }
  await expect.poll(saved, { timeout: 15000 }).toBe("Tour 5, puis la fin");
  // Un texte vraiment écrit ailleurs reste annoncé, et l'autre proposé.
  sql(`UPDATE drafts d SET body = 'Écrit ailleurs', updated_at = d.updated_at + interval '1 minute' FROM conversations c WHERE c.id = d.conversation_id AND c.number = ${number}`);
  await field.fill("Ici");
  await tab.reload();
  await expect(field).toHaveValue("Écrit ailleurs");
  await expect(status).toContainText("écrit ailleurs");
  await context.close();
});

test("ac_p1_t22_long_cut_keeps_the_last_text_e2e", async ({ browser }, info) => {
  // Réseau coupé longtemps (deuxième essai du 31 déc. 2026, lot 1) : le premier texte est arrivé, sa réponse non, et bien
  // d'autres partent en vain. Le premier reste reconnu. L'onglet « caché » envoie tout de suite.
  const number = replyableConversation("Coupée longtemps");
  const saved = () => sql(`SELECT coalesce(max(body), 'aucun') FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`);
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  const status = tab.locator("#reply-status");
  const accepted = tab.waitForResponse((res) => res.url().endsWith("/draft") && res.status() === 204);
  await field.fill("Avant la coupure");
  await accepted;
  const sent: string[] = [];
  await tab.route(`**/c/WS-${number}/draft`, async (route) => {
    const body = new URLSearchParams(route.request().postData() ?? "").get("body") ?? "";
    if (body === "Coupure 1") await route.fetch();
    sent.push(body);
    await route.abort();
  });
  await tab.evaluate(() => Object.defineProperty(document, "visibilityState", { value: "hidden", configurable: true }));
  for (let n = 1; n <= 7; n++) {
    await field.fill(`Coupure ${n}`);
    await expect.poll(async () => {
      await tab.evaluate(() => document.dispatchEvent(new Event("visibilitychange")));
      return sent.includes(`Coupure ${n}`);
    }).toBe(true);
  }
  await tab.unroute(`**/c/WS-${number}/draft`);
  expect(saved()).toBe("Coupure 1");
  await tab.reload();
  await expect(field).toHaveValue("Coupure 7");
  await expect(status).toHaveText("");
  await expect.poll(saved, { timeout: 15000 }).toBe("Coupure 7");
  await context.close();
});

/** Zone lue par un agent voyant : présente, visible et d'une taille réelle (jamais un texte masqué visuellement). */
async function readable(zone: Locator) {
  await expect(zone).toBeVisible();
  const box = await zone.boundingBox();
  expect(Math.min(box?.width ?? 0, box?.height ?? 0), "taille à l'écran").toBeGreaterThan(10);
}

/** Erreurs de la console d'un onglet, relues à la fin d'un test. */
function consoleErrors(tab: Page) {
  const errors: string[] = [];
  tab.on("console", (msg) => (msg.type() === "error" || msg.type() === "warning") && errors.push(msg.text()));
  tab.on("pageerror", (err) => errors.push(err.message));
  return errors;
}

/**
 * Fin d'une relecture en direct, fusion dans la page comprise : la réponse du réseau, elle, arrive avant, et « rien n'a bougé » serait
 * vrai pour rien. À appeler avant ce qui la provoque ; rend l'attente.
 */
async function liveRead(tab: Page, target: "main" | "volet") {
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

const onePixel = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==", "base64");

test("ac_p1_t7_reply_waits_for_the_upload_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E1) : « Envoyer » pendant l'envoi d'un fichier. La réponse attend, l'écran le dit (zone
  // visible), puis elle part seule avec le fichier. Texte repris entre-temps : elle ne part pas seule. Fichier refusé :
  // elle ne part pas, et la raison se lit. Français et arabe, au clavier.
  const texts = [
    ["fr", "Envoi du fichier…", "La réponse partira dès que les fichiers seront joints. Pour y renoncer, modifiez le texte ou annulez le fichier.", "la réponse ne partira pas seule", "La réponse n'est pas partie"],
    ["ar", "جارٍ رفع الملف…", "سيُرسل الرد فور إرفاق الملفات. للتراجع، عدّل النص أو ألغِ الملف.", "لن يُرسل الرد تلقائيًا", "لم يُرسل الرد"],
  ] as const;
  for (const [language, sending, waiting, resumed, notSent] of texts) {
    const number = replyableConversation(`Fichier lent ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language, width: 1440 });
    const errors = consoleErrors(tab);
    // L'écran annonce l'envoi avant que la requête n'arrive ici : l'attendre, sinon c'est la porte d'avant qui s'ouvre.
    let held: (() => void) | undefined;
    const open = async () => {
      await expect.poll(() => held !== undefined).toBe(true);
      held?.();
      held = undefined;
    };
    await tab.route("**/files/new", async (route) => {
      await new Promise<void>((resolve) => (held = resolve));
      await route.continue();
    });
    await tab.goto(`/c/WS-${number}`);
    const field = tab.locator("#reply-body");
    const files = tab.locator("#reply-attach-status");
    const status = tab.locator("#reply-status");
    const send = tab.locator("form.reply .gestes button");
    const sent = `SELECT count(*) FROM reply_files f JOIN conversations c ON c.id = f.conversation_id
                  WHERE c.number = ${number} AND f.message_id IS NOT NULL`;
    const replies = `SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                     WHERE c.number = ${number} AND m.kind = 'public_reply'`;
    await field.fill(`Voir le fichier joint ${language}`);
    await tab.locator("#reply-attach-input").setInputFiles({ name: "écran-صالة.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toContainText(sending);
    await expect(files).toContainText("écran-صالة.png");
    await readable(files);
    await send.focus();
    await tab.keyboard.press("Enter");
    await expect(status).toHaveText(waiting);
    await readable(status);
    expect(sql(replies)).toBe("0");
    const axe = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(axe.violations.map((v) => `${language} : ${v.id}`)).toEqual([]);
    await tab.locator("form.reply").scrollIntoViewIfNeeded();
    await tab.screenshot({ path: info.outputPath(`fichier-en-cours-${language}.png`) });
    await open();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
    expect(sql(sent)).toBe("1");
    expect(sql(replies)).toBe("1");
    await expect(field).toHaveValue("");
    await expect(files).toHaveText("");
    // Texte repris pendant l'attente : la réponse ne part pas sans un nouveau geste.
    await field.fill("Autre réponse");
    await tab.locator("#reply-attach-input").setInputFiles({ name: "deux.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toContainText(sending);
    await send.click();
    await expect(status).toHaveText(waiting);
    await field.pressSequentially(", suite");
    await expect(status).toContainText(resumed);
    await open();
    await expect(tab.locator("#reply-files li")).toHaveCount(1);
    await expect(files).not.toContainText(sending);
    expect(sql(replies)).toBe("1");
    // Fichier refusé pendant l'attente : rien ne part, la raison et le nom du fichier restent lisibles.
    await tab.locator("#reply-attach-input").setInputFiles({ name: "programme.png", mimeType: "image/png", buffer: Buffer.from("MZ programme") });
    await expect(files).toContainText(sending);
    await send.click();
    await expect(status).toHaveText(waiting);
    await open();
    await expect(status).toContainText(notSent);
    await expect(files).toContainText("programme.png");
    await readable(files);
    await expect(field).toHaveValue("Autre réponse, suite");
    expect(sql(replies)).toBe("1");
    // La décision revient à l'agent : un nouvel envoi part avec le fichier bien joint.
    await send.click();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(2);
    expect(sql(sent)).toBe("2");
    expect(errors.filter((text) => !text.includes("415 (Unsupported Media Type)"))).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t7_joined_file_survives_an_older_read_e2e", async ({ browser }, info) => {
  // Un fichier joint pendant que la page se relit (temps réel, ou geste accepté) reste sous le champ : la page relue,
  // écrite par le serveur avant l'ajout, ne remet pas l'ancienne liste. Un fichier retiré ne revient pas non plus.
  // L'ordre est forcé : la relecture est lue avant l'ajout, et remise à htmx après.
  for (const reread of ["fond", "geste"]) {
    const number = replyableConversation(`Fichier et relecture (${reread})`);
    const { context, tab } = await signedInTab(browser, info, { language: "fr" });
    const errors = consoleErrors(tab);
    // Le geste se relit seul : sans flux, aucune autre relecture ne se mêle à la sienne.
    if (reread === "geste") await tab.route("**/events", (route) => route.fulfill({ status: 204 }));
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${number}`);
    expect((await stream).status()).toBe(reread === "geste" ? 204 : 200);
    await tab.evaluate(() => {
      const held: (() => void)[] = [];
      let merged = 0;
      Object.assign(window, { waqfRetenues: () => held.length, waqfFondues: () => merged, waqfLaisser: () => held.splice(0).forEach((go) => go()) });
      const real = window.fetch.bind(window);
      window.fetch = async (input, init) => {
        const answer = await real(input, init);
        if (!/^\/c\/[^/?]+(\?|$)/.test(String(input)) || (init?.method ?? "GET") !== "GET") return answer;
        const text = await answer.text();
        const opened = new Promise<void>((resolve) => held.push(resolve));
        answer.text = () => opened.then(() => text);
        return answer;
      };
      document.addEventListener("htmx:finally:request", (event) => {
        if ((event as CustomEvent).detail?.ctx?.target?.id === "main") merged += 1;
      });
    });
    type Probe = { waqfRetenues: () => number; waqfFondues: () => number; waqfLaisser: () => void };
    const heldReads = () => tab.evaluate(() => (window as unknown as Probe).waqfRetenues());
    const merges = () => tab.evaluate(() => (window as unknown as Probe).waqfFondues());
    // Une relecture lue maintenant par le serveur, gardée jusqu'à `release`.
    let urgent = false;
    const startRead = async () => {
      if (reread === "fond") {
        sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
      } else {
        urgent = !urgent;
        await tab.locator("#triage-priority").selectOption(urgent ? "urgent" : "normal");
        await tab.locator("form", { has: tab.locator("#triage-priority") }).locator("button[data-save]").click();
      }
      await expect.poll(heldReads).toBeGreaterThan(0);
    };
    const release = async () => {
      const before = await merges();
      await tab.evaluate(() => (window as unknown as Probe).waqfLaisser());
      await expect.poll(merges).toBeGreaterThan(before);
    };
    const files = tab.locator("#reply-files li");
    await startRead();
    await tab.locator("#reply-attach-input").setInputFiles({ name: "écran.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toHaveCount(1);
    await release();
    await expect(files, `${reread} : fichier joint`).toHaveCount(1);
    await startRead();
    await files.getByRole("button").click();
    await expect(files).toHaveCount(0);
    await release();
    await expect(files, `${reread} : fichier retiré`).toHaveCount(0);
    // Une relecture partie après l'ajout montre toujours la liste du serveur (fichier retiré dans un autre onglet).
    await tab.locator("#reply-attach-input").setInputFiles({ name: "deux.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toHaveCount(1);
    sql(`DELETE FROM reply_files f USING conversations c WHERE c.id = f.conversation_id AND c.number = ${number}`);
    await startRead();
    await release();
    await expect(files, `${reread} : liste du serveur`).toHaveCount(0);
    // Retrait refusé (fichier déjà parti ailleurs) pendant une relecture : le fichier ne reste pas affiché pour autant.
    await tab.locator("#reply-attach-input").setInputFiles({ name: "trois.png", mimeType: "image/png", buffer: onePixel });
    await expect(files).toHaveCount(1);
    sql(`DELETE FROM reply_files f USING conversations c WHERE c.id = f.conversation_id AND c.number = ${number}`);
    await startRead();
    const refused = tab.waitForResponse((r) => r.url().endsWith("/remove") && r.status() === 404);
    await files.getByRole("button").click();
    await (await refused).finished();
    await release();
    await expect(files, `${reread} : retrait refusé`).toHaveCount(0);
    await expect(tab.locator("#reply-files[hx-morph-skip]")).toHaveCount(0);
    expect(errors.filter((text) => !text.includes("404 (Not Found)"))).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t7_attach_refusals_stay_readable_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E1) : chaque refus s'affiche avec le nom de son fichier et survit au fichier suivant accepté ;
  // au-delà de 5 fichiers choisis, le reste est annoncé ; des fichiers ajoutés pendant un envoi attendent leur tour.
  // Une relecture en direct de la demande n'efface pas ces messages.
  for (const [language, refused, big, many] of [
    ["fr", "Format refusé", "Fichier trop lourd", "Pas plus de 5 fichiers"],
    ["ar", "صيغة مرفوضة", "الملف كبير جدًا", "لا أكثر من 5 ملفات"],
  ] as const) {
    const number = replyableConversation(`Refus lisibles ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors = consoleErrors(tab);
    const stream = tab.waitForResponse((r) => r.url().endsWith("/events"));
    await tab.goto(`/c/WS-${number}`);
    expect((await stream).status()).toBe(200);
    const image = (name: string) => ({ name, mimeType: "image/png", buffer: Buffer.concat([onePixel, Buffer.from(name)]) });
    const input = tab.locator("#reply-attach-input");
    const status = tab.locator("#reply-attach-status");
    await input.setInputFiles([
      { name: "programme.png", mimeType: "image/png", buffer: Buffer.from("MZ programme") },
      { name: "lourd.png", mimeType: "image/png", buffer: Buffer.alloc(10 * 1024 * 1024 + 1) },
      image("bon.png"),
    ]);
    await expect(tab.locator("#reply-files li")).toHaveCount(1);
    await expect(status.locator("p")).toHaveCount(2);
    await expect(status.locator("p").nth(0)).toContainText("programme.png");
    await expect(status.locator("p").nth(0)).toContainText(refused);
    await expect(status.locator("p").nth(1)).toContainText("lourd.png");
    await expect(status.locator("p").nth(1)).toContainText(big);
    await readable(status);
    const live = await liveRead(tab, "main");
    sql(`SELECT pg_notify('conv_changed', id::text) FROM conversations WHERE number = ${number}`);
    await live();
    await expect(status.locator("p")).toHaveCount(2);
    // Six fichiers d'un coup : cinq au plus sont essayés, le reste est dit.
    await input.setInputFiles(["1", "2", "3", "4", "5", "6"].map((n) => image(`${n}.png`)));
    await expect(tab.locator("#reply-files li")).toHaveCount(5);
    await expect(status).toContainText(many);
    await expect(status).toContainText("5.png");
    await readable(status);
    for (let left = 4; left >= 0; left -= 1) {
      await tab.locator("#reply-files li button").first().click();
      await expect(tab.locator("#reply-files li")).toHaveCount(left);
    }
    // Un second choix pendant un envoi n'est pas perdu.
    let first = true;
    await tab.route("**/files/new", async (route) => {
      if (first) await new Promise((resolve) => setTimeout(resolve, 1000));
      first = false;
      await route.continue();
    });
    await input.setInputFiles(image("un.png"));
    await input.setInputFiles(image("deux.png"));
    await expect(tab.locator("#reply-files li")).toHaveCount(2);
    expect(errors.filter((text) => !/415 \(Unsupported Media Type\)|409 \(Conflict\)/.test(text))).toEqual([]);
    await context.close();
  }
});

const draftBody = (number: string) =>
  sql(`SELECT body FROM drafts d JOIN conversations c ON c.id = d.conversation_id WHERE c.number = ${number}`);

test("ac_p1_t12_old_tab_keeps_the_newer_draft_e2e", async ({ browser }, info) => {
  test.setTimeout(120_000); // chaque enregistrement attend 5 s, dans deux langues
  // Audit du 22 déc. 2026 (E2) : un agent commence une réponse au bureau, la termine ailleurs, puis revient au premier
  // onglet. Ni une frappe dans ce vieil onglet, ni son rechargement n'écrasent la version complète ; l'autre texte reste
  // à portée d'un bouton, dans les deux sens.
  const saves = { timeout: 15_000 };
  for (const [language, elsewhere, newer, swap] of [
    ["fr", "ce texte n'est plus enregistré", "écrit ailleurs, est dans le champ", "Afficher l'autre texte"],
    ["ar", "لم يعد هذا النص يُحفظ", "كُتبت في مكان آخر", "عرض النص الآخر"],
  ] as const) {
    const [swapped, kept] = language === "fr" ? ["L'autre texte est dans le champ", "Un autre texte écrit ici est gardé"] : ["النص الآخر في الحقل", "نص آخر كُتب هنا محفوظ"];
    const number = replyableConversation(`Deux postes ${language}`);
    const a = await signedInTab(browser, info, { language });
    const b = await signedInTab(browser, info, { language });
    const errors = consoleErrors(a.tab);
    const field = a.tab.locator("#reply-body");
    const status = a.tab.locator("#reply-status");
    await a.tab.goto(`/c/WS-${number}`);
    await field.fill("vieux");
    await expect.poll(() => draftBody(number), saves).toBe("vieux");
    await b.tab.goto(`/c/WS-${number}`);
    await expect(b.tab.locator("#reply-body")).toHaveValue("vieux");
    await b.tab.locator("#reply-body").fill("vieux, puis complet");
    await expect.poll(() => draftBody(number), saves).toBe("vieux, puis complet");
    // Rechargé sans avoir été retouché : le plus récent est dans le champ.
    await a.tab.reload();
    await expect(field).toHaveValue("vieux, puis complet");
    // Resté ouvert et retouché : le serveur refuse, l'agent lit pourquoi, son texte reste dans le champ.
    await b.tab.locator("#reply-body").fill("la version complète");
    await expect.poll(() => draftBody(number), saves).toBe("la version complète");
    const refusedSave = a.tab.waitForResponse((r) => r.url().endsWith("/draft") && r.status() === 409, saves);
    await field.fill("vieux, retouché");
    await refusedSave;
    await expect(status).toContainText(elsewhere);
    await readable(status);
    await expect(field).toHaveValue("vieux, retouché");
    expect(draftBody(number)).toBe("la version complète");
    // Les refus suivants ne répètent pas l'annonce : le message et son bouton restent en place.
    await status.getByRole("button", { name: swap }).evaluate((b) => b.setAttribute("data-same", ""));
    const again = a.tab.waitForResponse((r) => r.url().endsWith("/draft") && r.status() === 409, saves);
    await field.fill("vieux, retouché !");
    await again;
    await a.tab.waitForTimeout(300);
    await expect(status.locator("[data-same]")).toHaveCount(1);
    await expect(status).toContainText(elsewhere);
    // Rechargé alors : le plus récent dans le champ, l'autre à portée d'un bouton (au clavier).
    await a.tab.reload();
    await expect(field).toHaveValue("la version complète");
    await expect(status).toContainText(newer);
    await a.tab.waitForTimeout(6_000);
    expect(draftBody(number)).toBe("la version complète");
    // Le texte de l'onglet n'est nulle part ailleurs : une frappe puis un rechargement ne le perdent pas.
    await field.fill("la version complète.");
    await expect.poll(() => draftBody(number), saves).toBe("la version complète.");
    await a.tab.reload();
    await expect(field).toHaveValue("la version complète.");
    await expect(status).toContainText(kept);
    const button = status.getByRole("button", { name: swap });
    await button.focus();
    await a.tab.keyboard.press("Enter");
    await expect(field).toHaveValue("vieux, retouché !");
    await expect(status).toContainText(swapped);
    await expect(button).toBeFocused();
    await a.tab.keyboard.press("Enter");
    await expect(field).toHaveValue("la version complète.");
    // Reprendre l'ancien texte est un choix de l'agent : il est alors enregistré.
    await a.tab.keyboard.press("Enter");
    await expect.poll(() => draftBody(number), saves).toBe("vieux, retouché !");
    expect(errors.filter((text) => !text.includes("409 (Conflict)"))).toEqual([]);
    await a.context.close();
    await b.context.close();
  }
});

/** Textes propres à l'onglet, posés dans son stockage comme `waqf-compose.js` les y garde. */
const keepTexts = (tab: Page, texts: string[]) =>
  tab.evaluate((list) => {
    const owner = document.querySelector<HTMLElement>("form.reply")?.dataset.owner ?? "";
    sessionStorage.setItem(`waqf.others:${owner}:${location.pathname}`, JSON.stringify(list));
  }, texts);

test("ac_p1_t12_other_texts_bounded_and_focus_kept_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : cinq textes gardés par l'onglet n'évincent jamais celui du serveur ; quand il n'y a plus
  // d'autre texte à afficher, le bouton disparaît et le focus va dans le champ.
  const number = replyableConversation("Textes gardés");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const field = tab.locator("#reply-body");
  const swap = tab.locator("#reply-status").getByRole("button", { name: "Afficher l'autre texte" });
  await tab.goto(`/c/WS-${number}`);
  await keepTexts(tab, ["gardé seul"]);
  await tab.reload();
  await expect(field).toHaveValue("");
  await swap.focus();
  await tab.keyboard.press("Enter");
  await expect(field).toHaveValue("gardé seul");
  await expect(swap).toHaveCount(0);
  await expect(field).toBeFocused();
  await expect.poll(() => draftBody(number), { timeout: 15_000 }).toBe("gardé seul");
  await keepTexts(tab, ["un", "deux", "trois", "quatre", "cinq"]);
  await tab.reload();
  await expect(swap).toBeVisible();
  sql(`UPDATE drafts SET body = 'écrit ailleurs', updated_at = updated_at + interval '1 second'
       WHERE conversation_id = (SELECT id FROM conversations WHERE number = ${number})`);
  const refusedSave = tab.waitForResponse((r) => r.url().endsWith("/draft") && r.status() === 409);
  await field.fill("en cours");
  await refusedSave;
  await expect(tab.locator("#reply-status")).toContainText("ce texte n'est plus enregistré");
  await swap.click();
  await expect(field).toHaveValue("écrit ailleurs");
  await expect(swap).toBeFocused();
  await context.close();
});

test("ac_p1_t20_logout_forgets_the_texts_of_the_tab_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : sur un poste partagé, aucun texte de réponse ne reste dans l'onglet après « Se
  // déconnecter ». Une session finie (page de connexion) ne perd pas ce qui n'est que dans l'onglet. Les réglages du
  // poste (`localStorage`) restent.
  const number = replyableConversation("Poste partagé");
  const kept = (tab: Page) => tab.evaluate(() => Object.keys(sessionStorage).filter((key) => key.startsWith("waqf.")));
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-body").fill("Texte privé");
  expect(await kept(tab)).not.toEqual([]);
  await tab.evaluate(() => localStorage.setItem("waqf.volet", "ouvert"));
  await tab.goto("/login");
  await expect(tab.locator("#login")).toBeVisible();
  expect(await kept(tab)).not.toEqual([]);
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-body").fill("Texte privé, suite");
  expect(await kept(tab)).not.toEqual([]);
  // Session propre à cet onglet : la déconnexion ne ferme pas celle des autres tests.
  await tab.route("**/logout", (route) => route.fulfill({ status: 200, headers: { "HX-Redirect": "/healthz" } }));
  await tab.locator(".profile-menu > summary").click();
  await tab.getByRole("button", { name: "Se déconnecter" }).click();
  await expect(tab).toHaveURL(/healthz/);
  expect(await kept(tab)).toEqual([]);
  expect(await tab.evaluate(() => localStorage.getItem("waqf.volet"))).toBe("ouvert");
  await context.close();
});

test("ac_p1_t12_draft_resumed_after_a_change_warns_e2e", async ({ browser }, info) => {
  test.setTimeout(120_000); // chaque enregistrement attend 5 s, dans deux langues
  // Audit du 22 déc. 2026 (E2) : brouillon repris alors que la demande a changé depuis : l'agent est averti, dans un
  // onglet neuf comme dans le même onglet rechargé, tant qu'il n'a pas retouché le texte.
  for (const [language, warning] of [["fr", "La demande a changé depuis ce brouillon"], ["ar", "تغيّر الطلب منذ هذه المسودة"]] as const) {
    const number = replyableConversation(`Reprise ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors = consoleErrors(tab);
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#reply-body").fill(`Brouillon ${language}`);
    await expect.poll(() => draftBody(number), { timeout: 15_000 }).toBe(`Brouillon ${language}`);
    // Sans changement : aucun avertissement.
    await tab.reload();
    await expect(tab.locator("#reply-body")).toHaveValue(`Brouillon ${language}`);
    await expect(tab.locator("#reply-status")).not.toContainText(warning);
    await tab.goto("/inbox");
    sql(`UPDATE conversations SET version = version + 1 WHERE number = ${number}`);
    const fresh = await context.newPage();
    for (const reopened of [tab, fresh, tab]) {
      await reopened.goto(`/c/WS-${number}`);
      await expect(reopened.locator("#reply-body")).toHaveValue(`Brouillon ${language}`);
      await expect(reopened.locator("#reply-status")).toContainText(warning);
      await readable(reopened.locator("#reply-status"));
      await reopened.waitForTimeout(6_000);
    }
    expect(errors).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t10_double_click_writes_once_e2e", async ({ browser }, info) => {
  // Audit du 22 déc. 2026 (E5) : un double clic n'écrit qu'une fois, même si la première réponse arrive entre les deux
  // clics ; deux Entrées de suite pendant l'envoi non plus. Note interne et création d'une réponse type.
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const errors = consoleErrors(tab);
  const notes = (number: string) =>
    sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id WHERE c.number = ${number} AND m.kind = 'internal_note'`);
  for (const delay of [0, 40, 120]) {
    const number = replyableConversation(`Double clic ${delay}`);
    await tab.goto(`/c/WS-${number}`);
    await tab.locator("#onglet-note").click();
    await tab.locator("#note-body").fill("Une seule fois");
    const button = tab.locator(".note-form .note-bas button");
    const box = (await button.boundingBox()) ?? { x: 0, y: 0, width: 0, height: 0 };
    await button.scrollIntoViewIfNeeded();
    if (delay === 0) await button.dblclick();
    else {
      const seen = (await button.boundingBox()) ?? box;
      const at = [seen.x + seen.width / 2, seen.y + seen.height / 2] as const;
      await tab.mouse.click(...at);
      await tab.waitForTimeout(delay);
      await tab.mouse.click(...at, { clickCount: 2 });
    }
    await expect(tab.locator("#note-status")).toHaveText("Note ajoutée.");
    await tab.waitForTimeout(500);
    expect(notes(number), `écart de ${delay} ms`).toBe("1");
  }
  await tab.goto("/responses/new");
  await tab.getByLabel("Titre").fill("Double clic, une fiche");
  await tab.getByLabel("Texte de l'original").fill("Une seule fiche.");
  await tab.getByRole("button", { name: "Enregistrer", exact: true }).dblclick();
  await expect(tab.getByRole("heading", { level: 1, name: "Double clic, une fiche" })).toBeVisible();
  await tab.waitForTimeout(500);
  expect(sql("SELECT count(*) FROM responses WHERE title = 'Double clic, une fiche'")).toBe("1");
  // Au clavier, pendant l'envoi : le second geste tombe.
  const number = replyableConversation("Deux Entrées");
  await tab.goto(`/c/WS-${number}`);
  await tab.route("**/note", async (route) => {
    await new Promise((resolve) => setTimeout(resolve, 400));
    await route.continue();
  });
  await tab.locator("#onglet-note").click();
  await tab.locator("#note-body").fill("Une seule fois");
  await tab.locator(".note-form .note-bas button").focus();
  await tab.keyboard.press("Enter");
  await tab.keyboard.press("Enter");
  await expect(tab.locator("#note-status")).toHaveText("Note ajoutée.");
  await tab.waitForTimeout(800);
  expect(notes(number)).toBe("1");
  expect(errors).toEqual([]);
  await context.close();
});

test("ac_p1_t7_stuck_upload_can_be_given_up_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : un envoi de fichier figé ne retient jamais « Envoyer » sans issue. « Annuler » sur la
  // ligne du fichier (au clavier), un délai côté navigateur et une coupure du réseau rendent la main.
  for (const [language, cancel, cancelled, failed, notSent] of [
    ["fr", "Annuler le fichier", "Envoi du fichier annulé.", "Le fichier n'a pas pu être joint", "La réponse n'est pas partie"],
    ["ar", "إلغاء الملف", "أُلغي رفع الملف.", "تعذّر إرفاق الملف", "لم يُرسل الرد"],
  ] as const) {
    const number = replyableConversation(`Envoi figé ${language}`);
    const { context, tab } = await signedInTab(browser, info, { language });
    const errors = consoleErrors(tab);
    let cut = false;
    await tab.route("**/files/new", async (route) => {
      if (cut) await route.abort("internetdisconnected");
    });
    await tab.goto(`/c/WS-${number}`);
    const field = tab.locator("#reply-body");
    const files = tab.locator("#reply-attach-status");
    const status = tab.locator("#reply-status");
    const send = tab.locator("form.reply .gestes button");
    const replies = () => sql(`SELECT count(*) FROM messages m JOIN conversations c ON c.id = m.conversation_id
                               WHERE c.number = ${number} AND m.kind = 'public_reply'`);
    const choose = (name: string) => tab.locator("#reply-attach-input").setInputFiles({ name, mimeType: "image/png", buffer: onePixel });
    await field.fill("Avec un fichier");
    await choose("figé.png");
    await send.click();
    const button = files.getByRole("button", { name: `${cancel} figé.png` });
    await readable(button);
    const axe = await new AxeBuilder({ page: tab }).withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa"]).analyze();
    expect(axe.violations.map((v) => `${language} : ${v.id}`)).toEqual([]);
    await button.focus();
    await tab.keyboard.press("Enter");
    await expect(files).toContainText(cancelled);
    await expect(files).toContainText("figé.png");
    await expect(status).toContainText(notSent);
    await expect(field).toBeFocused();
    expect(replies()).toBe("0");
    // Délai du navigateur, raccourci ici : même issue, dite comme un échec.
    const max = await tab.locator("#reply-attach").getAttribute("data-max-ms");
    expect(max).toBe("900000");
    await tab.locator("#reply-attach").evaluate((b) => b.setAttribute("data-max-ms", "700"));
    await choose("lent.png");
    await send.click();
    await expect(files).toContainText(failed);
    await expect(status).toContainText(notSent);
    // Réseau coupé.
    cut = true;
    await choose("coupé.png");
    await expect(files).toContainText("coupé.png");
    await expect(files).toContainText(failed);
    await expect(files.getByRole("button")).toHaveCount(0);
    expect(replies()).toBe("0");
    // Plus rien ne retient la réponse.
    await send.click();
    await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
    expect(replies()).toBe("1");
    expect(errors.filter((text) => !text.includes("ERR_INTERNET_DISCONNECTED"))).toEqual([]);
    await context.close();
  }
});

test("ac_p1_t7_held_reply_never_leaves_with_another_text_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : « Annuler l'envoi » de la réponse précédente remet son texte dans le champ pendant qu'une
  // autre attend son fichier. Ce texte n'a pas été validé : rien ne part seul.
  const number = replyableConversation("Retenue et annulation");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  const field = tab.locator("#reply-body");
  const status = tab.locator("#reply-status");
  const send = tab.locator("form.reply .gestes button");
  let open = () => {};
  await tab.route("**/files/new", async (route) => {
    await new Promise<void>((resolve) => (open = resolve));
    await route.continue();
  });
  await tab.goto(`/c/WS-${number}`);
  await field.fill("Première.");
  await send.click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
  await field.fill("Seconde.");
  await tab.locator("#reply-attach-input").setInputFiles({ name: "un.png", mimeType: "image/png", buffer: onePixel });
  await send.click();
  await expect(status).toContainText("La réponse partira");
  await tab.locator("form[data-hide-after-ms]").getByRole("button").click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(0);
  await expect(field).toHaveValue("Première.\n\nSeconde.");
  let posted = 0;
  tab.on("request", (r) => (posted += r.url().endsWith("/reply") ? 1 : 0));
  open();
  await expect(tab.locator("#reply-files li")).toHaveCount(1);
  await expect(status).toContainText("la réponse ne partira pas seule");
  await tab.waitForTimeout(500);
  expect(posted).toBe(0);
  await expect(field).toHaveValue("Première.\n\nSeconde.");
  await context.close();
});

test("ac_p1_t20_accepted_but_not_reread_says_so_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : la réponse ou la note est acceptée, puis la page ne peut pas être relue (réseau coupé,
  // panne). La page reste en place et le dit, au lieu d'un champ vidé sans un mot.
  for (const [language, said] of [["fr", "la page n'a pas pu être relue"], ["ar", "تعذّرت إعادة قراءة الصفحة"]] as const) {
    for (const failure of ["coupure", "panne"]) {
      const number = replyableConversation(`Relecture ${failure} ${language}`);
      const { context, tab } = await signedInTab(browser, info, { language });
      await tab.goto(`/c/WS-${number}`);
      await tab.route(`**/c/WS-${number}`, async (route) => {
        if (route.request().headers()["x-waqf-background"]) return route.continue();
        if (failure === "coupure") return route.abort();
        return route.fulfill({ status: 503, body: "" });
      });
      await tab.locator("#reply-body").fill("Salam.");
      await tab.locator("form.reply .gestes button").click();
      await expect(tab.locator("#reply-status")).toContainText(said);
      await readable(tab.locator("#reply-status"));
      await expect(tab.locator("#reply-body")).toHaveValue("");
      await tab.locator("#onglet-note").click();
      await tab.locator("#note-body").fill("Une note.");
      await tab.locator(".note-form .note-bas button").click();
      await expect(tab.locator("#note-status")).toContainText(said);
      await tab.unroute(`**/c/WS-${number}`);
      await tab.reload();
      await expect(tab.getByText("Une note.", { exact: true })).toHaveCount(1);
      await context.close();
    }
  }
});

test("ac_p1_t10_quick_clicks_on_other_buttons_all_count_e2e", async ({ browser }, info) => {
  // Relecture du 22 déc. 2026 : seuls les clics répétés sur le même bouton tombent ; retirer vite trois fichiers les
  // retire tous. Une seconde Entrée pendant qu'une fiche créée s'ouvre n'en crée pas une autre.
  const number = replyableConversation("Trois retraits");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  await tab.locator("#reply-attach-input").setInputFiles(
    ["1", "2", "3"].map((n) => ({ name: `${n}.png`, mimeType: "image/png", buffer: Buffer.concat([onePixel, Buffer.from(n)]) })),
  );
  const items = tab.locator("#reply-files li");
  await expect(items).toHaveCount(3);
  for (const clickCount of [1, 2, 3]) {
    const box = (await items.last().getByRole("button").boundingBox()) ?? { x: 0, y: 0, width: 0, height: 0 };
    await tab.mouse.move(box.x + box.width / 2, box.y + box.height / 2);
    await tab.mouse.down({ clickCount });
    await tab.mouse.up({ clickCount });
    await expect(items).toHaveCount(3 - clickCount);
  }
  await tab.goto("/responses/new");
  await tab.route("**/responses/*", async (route) => {
    if (route.request().isNavigationRequest()) await new Promise((resolve) => setTimeout(resolve, 1500));
    await route.continue();
  });
  await tab.getByLabel("Texte de l'original").fill("Une seule fiche.");
  await tab.getByLabel("Titre").fill("Entrée maintenue, une fiche");
  const created = tab.waitForResponse((r) => r.request().method() === "POST" && r.url().endsWith("/responses"));
  await tab.getByLabel("Titre").press("Enter");
  await created;
  await tab.waitForTimeout(200);
  await tab.keyboard.press("Enter");
  await expect(tab.getByRole("heading", { level: 1, name: "Entrée maintenue, une fiche" })).toBeVisible();
  expect(sql("SELECT count(*) FROM responses WHERE title = 'Entrée maintenue, une fiche'")).toBe("1");
  await context.close();
});

test("ac_p1_t20_cancel_gives_back_the_cancelled_text", async ({ browser }, info) => {
  // Deux réponses envoyées dans les 10 s : annuler la première remet la première, jamais la seconde (déjà partie).
  const number = replyableConversation("Deux envois, une annulation");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const field = tab.getByLabel("Répondre au contact");
  await field.fill("Première réponse.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
  await field.fill("Seconde réponse.");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(2);
  await tab.locator("form[data-hide-after-ms]").first().getByRole("button").click();
  await expect(tab.locator("form[data-hide-after-ms]")).toHaveCount(1);
  await expect(field).toHaveValue("Première réponse.");
  await context.close();
});

test("ac_p1_t20_cancel_button_in_view_on_a_laptop", async ({ browser }, info) => {
  // Sur un portable (529 px utiles), « Annuler l'envoi » était à moitié caché sous le champ de réponse.
  const number = replyableConversation("Annuler visible");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.setViewportSize(laptop);
  await tab.goto(`/c/WS-${number}`);
  await tab.getByLabel("Répondre au contact").fill("Un texte assez long pour la bulle.\n\n- point un\n- point deux\n- point trois");
  await tab.getByRole("button", { name: "Envoyer", exact: true }).click();
  const cancel = tab.locator("form[data-hide-after-ms]").getByRole("button");
  await expect(cancel).toBeVisible();
  await expect(cancel).toBeInViewport({ ratio: 1 });
  // P1-T22b : l'annulation est juste au-dessus du champ, hors de la conversation qui défile.
  const composer = await tab.locator(".composer").boundingBox();
  const box = await cancel.boundingBox();
  expect(composer && box && box.y + box.height <= composer.y).toBeTruthy();
  await context.close();
});

test("ac_p1_t20_reply_field_leaves_room_to_read", async ({ browser }, info) => {
  // Sur un portable, le champ de réponse vide prenait la moitié de la colonne : on ne lisait que deux messages.
  // Vide, il laisse au moins 60 % de la hauteur de la colonne au fil ; il grandit quand on écrit, sans dépasser 40 %.
  const number = replyableConversation("Place pour lire");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.setViewportSize(laptop);
  await tab.goto(`/c/WS-${number}`);
  const height = async (selector: string) => (await tab.locator(selector).boundingBox())?.height ?? 0;
  const column = await height(".screen > main");
  // P1-T22b : une seule colonne ; champ vide, la conversation garde plus de la moitié de la hauteur.
  expect(await height("#fil")).toBeGreaterThanOrEqual(column * 0.5);
  const send = tab.getByRole("button", { name: "Envoyer", exact: true });
  await expect(send).toBeInViewport({ ratio: 1 });
  const field = tab.getByLabel("Répondre au contact");
  const empty = await height("#reply-body");
  await field.fill(Array.from({ length: 6 }, (_, i) => `ligne ${i + 1}`).join("\n"));
  expect(await height("#reply-body")).toBeGreaterThan(empty);
  await field.fill(Array.from({ length: 60 }, (_, i) => `ligne ${i + 1}`).join("\n"));
  expect(await height(".reply")).toBeLessThanOrEqual(column * 0.4 + 120);
  await context.close();
});

test("ac_p1_t20_snooze_menu_with_keyboard", async ({ browser }, info) => {
  // « Mettre en pause » s'ouvre au clavier et propose des délais ; la demande dit jusqu'à quand, et la vue « En pause » la montre.
  const number = urgentConversation("Pause au clavier");
  const { context, tab } = await signedInTab(browser, info, { language: "fr" });
  await tab.goto(`/c/WS-${number}`);
  const summary = tab.locator(".snooze-menu > summary");
  await expect(summary).toHaveAccessibleName("Mettre en pause");
  await summary.focus();
  await tab.keyboard.press("Enter");
  const choices = tab.locator(".snooze-menu button");
  await expect(choices).toHaveText(["1 heure", "4 heures", "1 jour", "3 jours", "1 semaine"]);
  // Échap referme le menu et rend le focus à « Mettre en pause » ; on le rouvre, puis Tab mène aux délais.
  await tab.keyboard.press("Escape");
  await expect(choices.first()).toBeHidden();
  await expect(summary).toBeFocused();
  await tab.keyboard.press("Enter");
  await tab.keyboard.press("Tab");
  await tab.keyboard.press("Tab");
  await expect(choices.nth(1)).toBeFocused();
  await tab.keyboard.press("Enter");
  await expect(tab.locator("#fait")).toContainText("Demande en pause.");
  await expect(tab.locator(".statut")).toContainText("En pause");
  await expect(tab.locator(".snoozed-until time")).toBeVisible();
  // Sur un portable, l'échéance se lit en entier : dans l'en-tête, elle passait sous le bouton « Reprendre ».
  await tab.setViewportSize(laptop);
  const until = tab.locator(".snoozed-until");
  expect(await until.evaluate((node) => node.scrollWidth <= node.clientWidth && node.getBoundingClientRect().right <= innerWidth)).toBe(true);
  const hours = Number(sql(`SELECT round(extract(epoch FROM snoozed_until - now()) / 3600) FROM conversations WHERE number = ${number}`));
  expect(hours).toBe(4);
  await tab.goto("/inbox?view=snoozed");
  await expect(tab.locator(".conversation", { hasText: "Pause au clavier" })).toBeVisible();
  await context.close();
});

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
    await tab.keyboard.press("Tab");
    await expect(tab.locator(".note-form button")).toBeFocused();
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
    await tab.locator(".note-form button").click();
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
  await tab.locator(".note-form .note-bas button").click();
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

/** File vidée des demandes des tests précédents : une demande qui arrive paraît sur la première page (50 lignes), quel que
 * soit le nombre de tests joués avant. */
function emptyQueue() {
  sql("UPDATE conversations SET status = 'resolved', status_by_kind = 'system', status_since = now() WHERE status = 'open'");
}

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
      await other.tab.locator(".note-form .note-bas button").click();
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
    await tab.locator(".note-form button").click();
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
    const add = tab.locator(".note-form button");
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
    await tab.locator(".note-form .note-bas button").click();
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
      await tab.locator(".note-form .note-bas button").click();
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
