// AC-AUTH-1 : de l'invitation du premier admin à sa passkey enregistrée (P0-T8a), puis à la connexion (P0-T8b), avec
// l'authentificateur virtuel de Chromium (protocole CDP WebAuthn ; n'existe ni sous Firefox ni sous WebKit).
// Les tests partagent la page et l'authentificateur : ils s'exécutent dans l'ordre.
import { execFileSync, spawnSync } from "node:child_process";
import AxeBuilder from "@axe-core/playwright";
import { type CDPSession, type Page, expect, request, test } from "@playwright/test";
import { authenticator, handOver, root, sql } from "../equipe";

test.describe.configure({ mode: "serial" });

let page: Page;

let cdp: CDPSession;

let authenticatorId: string;

let recoveryCodes: string[] = [];

const problems: string[] = [];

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
  await handOver(page, cdp, authenticatorId);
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
