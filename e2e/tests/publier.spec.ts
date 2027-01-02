// P5-T6 : relire les changements en attente et les mettre en ligne (`/bot/review`) dans un vrai navigateur, avec une vraie clé
// d'accès (authentificateur virtuel de Chromium), en français et en arabe, clair et sombre, téléphone compris.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000b6";

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

// `wait` : le message d'attente, dans ses langues.
const plan = (question: string, wait: string) => `{"format":3,"flows":[{"id":1,"name":"Accueil","kind":"default","blocks":[
  {"id":1,"type":"start","next":2},
  {"id":2,"type":"buttons","text":{"fr":"${question}","ar":"كيف نساعدكم؟"},"buttons":[{"label":{"fr":"Accès au compte","ar":"الدخول إلى الحساب"},"next":3},{"label":{"fr":"Autre","ar":"غير ذلك"},"next":4}]},
  {"id":3,"type":"message","text":{${wait}},"next":4},{"id":4,"type":"team"}]}],"responses":[]}`;
const both = '"fr":"Un instant, l’équipe vous répond.","ar":"لحظة من فضلكم، سيجيبكم الفريق."';
const before = plan("Quel souci ?", both);
const after = plan("Quel est votre besoin ?", both);
const missing = plan("Quel est votre besoin ?", '"fr":"Un instant, l’équipe vous répond."');

const draft = (text: string) =>
  sql(`INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 2, $plan$${text}$plan$, '${agent}', now())
    ON CONFLICT (id) DO UPDATE SET plan = excluded.plan, revision = bot_draft.revision + 1;`);

let live = "";
test.beforeAll(() => {
  live = sql("SELECT coalesce(version::text, 'NULL') FROM bot_live;");
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'publier@example.org', 'Salma Relecture', 'owner');
    INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, note, author_id, created_at)
    SELECT 61, o, '{fr,ar}', '', t, c, sha256(convert_to('waqf-bot-version/1' || chr(10) || '61' || chr(10) || o || chr(10), 'UTF8') || c), '', '${agent}'::uuid, '2026-12-20 10:05:00Z'
    FROM (SELECT o, t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,ar,' || chr(10) || t, 'UTF8')) AS c
      FROM (SELECT 'publish'::text AS o, $plan$${before}$plan$::text AS t) AS a) AS b;
    UPDATE bot_live SET version = 61;`);
});
// Les fichiers suivants retrouvent la base jetable comme avant.
test.afterAll(() => {
  sql(`DELETE FROM bot_draft; DELETE FROM bot_discarded; UPDATE bot_live SET version = ${live};`);
});

function listen(page: Page) {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  return problems;
}

const speak = (context: BrowserContext, value: "fr" | "ar") =>
  context.addCookies([{ name: "__Host-waqf-lang", value, url: "https://localhost:8081", secure: true }]);

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth), name).toBe(true);
  await page.screenshot({ path: info.outputPath(`publier-${name}.png`), fullPage: true });
}

/** La page ouverte, en arabe puis en français, clair, sombre et sur un téléphone. */
async function everywhere(page: Page, context: BrowserContext, info: TestInfo, name: string) {
  for (const lang of ["ar", "fr"] as const) {
    await speak(context, lang);
    for (const [width, colorScheme] of [[1440, "dark"], [320, "light"], [1440, "light"]] as const) {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme });
      await page.reload();
      await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
      await look(page, info, `${name}-${lang}-${width}-${colorScheme}`);
    }
  }
}

/** Un administrateur neuf, sa clé d'accès virtuelle et sa session. */
async function signIn(page: Page, context: BrowserContext, email: string, name: string) {
  const invitation = randomBytes(32);
  sql(`INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
      VALUES (decode('${createHash("sha256").update(invitation).digest("hex")}', 'hex'), '${email}', 'admin', '${agent}', now() + interval '1 hour');`);
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await page.goto(`/invitation/${invitation.toString("base64url")}`);
  await page.getByLabel("Votre nom affiché").fill(name);
  await page.getByRole("button", { name: "Créer ma passkey" }).click();
  await expect(page.locator("#enrol-status")).toHaveText("Votre passkey est enregistrée.");
  // Compte et clé anciens : un délai de sécurité coché serait passé.
  sql(`UPDATE agents SET security_changed_at = now() - interval '2 days' WHERE email = '${email}';`);
  await page.goto("/login");
  await page.getByLabel("Adresse email", { exact: true }).fill(email);
  await page.getByRole("button", { name: "Se connecter" }).click();
  await expect(page.locator("#login-status")).toContainText("Vous êtes connecté");
}

test("ac_p5_t6_review_then_publish_e2e", async ({ page, context }, info) => {
  test.setTimeout(240_000);
  const problems = listen(page);
  await signIn(page, context, "mise-en-ligne@example.org", "Idris Publication");
  const publish = page.locator("main").getByRole("button", { name: "Mettre en ligne", exact: true });

  // Un texte manque en arabe : la page mène au bloc à corriger, sans rien à signer.
  draft(missing);
  await page.goto("/bot");
  await page.getByRole("link", { name: "Mettre en ligne…" }).click();
  await expect(publish).toBeDisabled();
  await expect(page.locator("#reauth")).toHaveCount(0);
  await everywhere(page, context, info, "a-corriger");
  await page.locator('a[href="/bot?flow=1#ouvrir-3"]').first().click();
  await expect(page.locator("#fiche-3")).toBeFocused();

  // L'organisation a choisi l'accord d'une deuxième personne (P5-T17c : jamais demandé au départ). Sans l'arabe, une langue de moins.
  sql("UPDATE service_settings SET bot_lockout_hours = 24, bot_second_person = 'risky';");
  await page.goto("/bot/review");
  await page.getByText("Changer les langues").click();
  await page.getByLabel("Arabe", { exact: true }).uncheck();
  await page.getByRole("button", { name: "Relire avec ces langues" }).click();
  await expect(page.getByText("une langue servie est ajoutée ou retirée")).toBeVisible();
  await everywhere(page, context, info, "deuxieme-personne");
  // Donner son accord, au clavier ; la page garde ses langues et passe la suite à une autre personne.
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Donner mon accord" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByText("Vous avez donné votre accord")).toBeVisible();
  await expect(page).toHaveURL(/\/bot\/review\?lang=fr&approved=[0-9a-f]{64}$/);
  await expect(page.getByText("C’est fait : votre accord est donné.")).toBeFocused();
  await expect(page.locator("#reauth")).toHaveCount(0);
  await everywhere(page, context, info, "accord-donne");

  // Corrigé : relire, écrire la note, signer, mettre en ligne, tout au clavier.
  draft(after);
  await page.goto("/bot/review");
  await expect(page.locator("ins")).toContainText("Quel est votre besoin ?");
  await everywhere(page, context, info, "pret");
  // Compte changé à l'instant : rien n'attend, la clé d'accès est proposée (P5-T17b).
  sql("UPDATE agents SET security_changed_at = now() WHERE email = 'mise-en-ligne@example.org';");
  await page.goto("/bot/review");
  await expect(page.locator("#reauth")).toHaveCount(1);
  // Délai de sécurité coché : l'heure où il pourra signer est dite dès l'ouverture, sans demander la clé d'accès.
  sql("UPDATE service_settings SET bot_lockout_on = true, bot_lockout_hours = 24, bot_second_person = 'risky';");
  await page.goto("/bot/review");
  await expect(page.getByText("Vous pourrez le faire à partir de cette heure :").locator("time")).toHaveAttribute("datetime", /Z$/);
  await expect(page.locator("#reauth")).toHaveCount(0);
  await everywhere(page, context, info, "delai");
  sql("UPDATE service_settings SET bot_lockout_on = false, bot_lockout_hours = NULL, bot_second_person = NULL;");
  sql("UPDATE agents SET security_changed_at = now() - interval '2 days' WHERE email = 'mise-en-ligne@example.org';");
  await page.goto("/bot/review");
  // Un changement s'annule au clavier : la page se relit sans lui. On le remet pour la suite.
  await page.getByRole("button", { name: "Annuler ce changement" }).first().focus();
  await page.keyboard.press("Enter");
  await expect(page.getByText("C’est fait : le changement est annulé.")).toBeFocused();
  await expect(page.locator("main")).not.toContainText("Quel est votre besoin ?");
  draft(after);
  await page.goto("/bot/review");
  await expect(publish).toBeHidden();
  const note = page.getByLabel("Note pour l’équipe");
  await expect(note).toHaveValue(/^Modifié : /);
  await note.fill("Appelez le 06 12 34 56 78.");
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  await expect(publish).toBeFocused();
  // Une fois confirmé, plus rien ne demande de confirmer.
  await expect(page.getByText(/confirmez d.abord que/)).toBeHidden();
  await look(page, info, "signe");
  await page.keyboard.press("Enter");
  await expect(page.locator("#enrol-status")).toContainText("La note ne peut pas");
  await look(page, info, "note-refusee");
  await note.fill("Question plus claire à l’accueil.");
  await publish.focus();
  await page.keyboard.press("Enter");
  await expect(page).toHaveURL(/\/bot\/history\?done=1$/);
  // D'autres essais laissent des versions dans la même base : le numéro est le suivant du plus grand.
  const done = sql("SELECT version FROM bot_live;");
  expect(done).toBe(sql("SELECT max(number) FROM bot_versions;"));
  await expect(page.getByText(`C’est fait : la version ${done} est en place.`)).toBeVisible();
  await expect(page.getByText("Question plus claire à l’accueil.").first()).toBeVisible();
  await look(page, info, "fait");
  expect(sql(`SELECT note FROM bot_versions WHERE number = ${done};`)).toBe("Question plus claire à l’accueil.");

  // Plus rien à mettre en ligne.
  await page.goto("/bot/review");
  await expect(publish).toHaveCount(0);
  await look(page, info, "rien");

  // Une version de plus, puis le retour à celle d'avant : par défaut, on laisse la version en ligne.
  draft(plan("De quoi avez-vous besoin ?", both));
  await page.goto("/bot/review");
  await page.locator("#reauth button").click();
  await expect(publish).toBeFocused();
  await publish.click();
  await expect(page).toHaveURL(/\/bot\/history\?done=1$/);
  const next = Number(done) + 1;
  await everywhere(page, context, info, "historique");
  await page.getByRole("link", { name: `Revenir à la version ${done}…` }).click();
  await expect(page.locator("del")).toContainText("De quoi avez-vous besoin ?");
  await everywhere(page, context, info, "revenir");
  await expect(page.getByRole("link", { name: `Laisser la version ${next}` })).toBeVisible();
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: `Revenir à la version ${done}` })).toBeFocused();
  await look(page, info, "revenir-signe");
  await page.keyboard.press("Enter");
  await expect(page.getByText(`C’est fait : la version ${next + 1} est en place.`)).toBeVisible();

  // Le changement écarté attend une décision : le garder se signe, le reprendre est un geste.
  await page.goto("/bot/review");
  await expect(publish).toBeDisabled();
  await everywhere(page, context, info, "ecarte");
  await page.getByRole("link", { name: "Garder ce changement…" }).click();
  await everywhere(page, context, info, "garder");
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Garder ce changement" })).toBeFocused();
  await page.getByRole("link", { name: "Relire et mettre en ligne" }).click();
  await page.getByRole("button", { name: "Reprendre le contenu en place" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByText("Rien ne change pour les visiteurs.")).toBeVisible();
  await expect(page.getByText("Changements écartés")).toHaveCount(0);

  // Deux changements attendent : n'en mettre en ligne qu'un, au clavier ; l'autre attend toujours.
  draft(plan("Que cherchez-vous ?", '"fr":"Un instant, merci.","ar":"لحظة من فضلكم، شكرًا."'));
  await page.goto("/bot/review");
  await everywhere(page, context, info, "deux-changements");
  await page.getByRole("link", { name: "Mettre en ligne seulement ce changement…" }).last().click();
  await expect(page.locator("main")).toContainText("Un instant, merci.");
  await expect(page.locator("main")).not.toContainText("Que cherchez-vous ?");
  await everywhere(page, context, info, "un-seul");
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  await expect(publish).toBeFocused();
  await look(page, info, "un-seul-signe");
  await page.keyboard.press("Enter");
  await expect(page.getByText(`C’est fait : la version ${next + 2} est en place.`)).toBeVisible();
  await page.goto("/bot/review");
  await expect(page.locator("main")).toContainText("Que cherchez-vous ?");
  await expect(page.locator("main")).not.toContainText("Un instant, merci.");

  // Retirer un sujet depuis la version en ligne : par défaut, on le laisse ; il mène ensuite à l'équipe.
  await page.goto("/bot?version=live#ouvrir-3");
  await page.locator("#fiche-3").getByRole("link", { name: "Retirer ce sujet…" }).click();
  await expect(page.getByRole("link", { name: `Laisser la version ${next + 2}` })).toBeVisible();
  await everywhere(page, context, info, "retirer");
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Retirer le sujet" })).toBeFocused();
  await look(page, info, "retirer-signe");
  await page.keyboard.press("Enter");
  await expect(page.getByText(`C’est fait : la version ${next + 3} est en place.`)).toBeVisible();
  // Le brouillon l'a encore : il attend une décision, et le reprendre le retire aussi du brouillon.
  await page.goto("/bot/review");
  await expect(publish).toBeDisabled();
  await everywhere(page, context, info, "retire");
  const take = page.getByRole("button", { name: "Reprendre le contenu en place" });
  await take.last().focus();
  await page.keyboard.press("Enter");
  await expect(take).toHaveCount(1);
  await expect(page.locator("main")).toContainText("Que cherchez-vous ?");
  await expect(page.locator("main")).not.toContainText("Un instant, merci.");
  // La question, déjà écartée par le retour plus haut, se tranche à part.
  await take.click();
  await expect(page.getByText("Rien ne change pour les visiteurs.")).toBeVisible();
  // Le refus de la note est une réponse 422, que Chromium écrit dans sa console.
  expect(problems.filter((said) => !said.includes("status of 422"))).toEqual([]);
});

test("ac_p5_t17_protections_e2e", async ({ page, context }, info) => {
  test.setTimeout(120_000);
  const problems = listen(page);
  const email = "protections@example.org";
  await signIn(page, context, email, "Maryam Propriétaire");
  // Un propriétaire ne se nomme que sur le serveur.
  sql(`UPDATE agents SET role = 'owner', security_changed_at = now() - interval '2 days' WHERE email = '${email}';`);
  const kept = "SELECT bot_lockout_on, bot_lockout_hours, bot_second_person, bot_next_lockout_on, bot_next_lockout_hours, bot_next_second_person FROM service_settings;";
  const save = page.getByRole("button", { name: "Enregistrer ces protections" });
  await page.goto("/admin/settings");
  const wait = page.getByLabel("Faire attendre un compte qui vient de changer");
  await expect(wait).not.toBeChecked();
  await expect(page.getByLabel("Durée de cette attente")).toHaveValue("24");
  await everywhere(page, context, info, "protections");

  // Au clavier, sans délai : rien n'attend. On coche le délai ; il vaut tout de suite.
  await wait.focus();
  await page.keyboard.press("Space");
  await expect(wait).toBeChecked();
  const second = page.getByLabel("Accord d’une deuxième personne");
  await expect(second).toHaveValue("never");
  await second.selectOption("risky");
  await page.locator('form[action="/admin/settings/bot"] button').focus();
  await page.keyboard.press("Enter");
  await expect(page.locator(".tags tbody tr td:last-child")).toHaveText(["tout de suite", "tout de suite"]);
  await page.locator("#reauth button").click();
  await save.click();
  await expect(page.getByRole("status").filter({ hasText: "Réglages enregistrés." })).toBeVisible();
  expect(sql(kept)).toBe("t|24|risky|f||");

  // Délai coché : la durée plus longue vaut tout de suite, l'accord plus souple attend.
  await expect(wait).toBeChecked();
  await page.getByLabel("Durée de cette attente").fill("48");
  await page.getByLabel("Accord d’une deuxième personne").selectOption("risky_agents");
  await page.locator('form[action="/admin/settings/bot"] button').focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { level: 1, name: "Confirmer les protections du bot" })).toBeVisible();
  await expect(page.locator(".tags tbody tr td:last-child")).toHaveText(["tout de suite", "plus tard"]);
  await expect(save).toBeHidden();
  await everywhere(page, context, info, "protections-confirmer");
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  await expect(save).toBeFocused();
  // Le compte change pendant la signature : c'est dit, et rien n'est enregistré.
  sql(`UPDATE agents SET security_changed_at = now() WHERE email = '${email}';`);
  await page.keyboard.press("Enter");
  await expect(page.locator("#enrol-status")).toContainText("Votre compte a changé il y a peu");
  expect(sql(kept)).toBe("t|24|risky|f||");
  await page.reload();
  await expect(page.locator("#reauth")).toHaveCount(0);
  await everywhere(page, context, info, "protections-delai");
  sql(`UPDATE agents SET security_changed_at = now() - interval '3 days' WHERE email = '${email}';`);
  await page.reload();
  await page.locator("#reauth button").click();
  await save.click();
  await expect(page.getByRole("status").filter({ hasText: "Réglages enregistrés." })).toBeVisible();
  expect(sql(kept)).toBe("t|48|risky|t|48|risky_agents");
  await expect(page.getByText("Un changement attend.")).toBeVisible();
  await everywhere(page, context, info, "protections-attente");
  // Dit aussi sur les pages du bot, avec le lien pour annuler.
  await page.goto("/bot/history");
  await expect(page.getByText("Une protection du bot va devenir plus souple.")).toBeVisible();
  await everywhere(page, context, info, "protections-bot");
  await page.getByRole("link", { name: "Voir ou annuler" }).click();
  await expect(page).toHaveURL(/\/admin\/settings#bot$/);
  await page.locator("#main").evaluate((main) => (main.scrollTop = 0));
  await page.locator("#bot").scrollIntoViewIfNeeded();
  // `caret: "initial"` : sinon Playwright laisse un `style=""` sur chaque champ, que htmx recopie au geste suivant et que la CSP refuse.
  await page.screenshot({ path: info.outputPath("publier-protections-partie-fr.png"), caret: "initial" });
  expect(sql("SELECT count(*) > 0 FROM outbox WHERE payload->>'template' = 'bot_rules_changed';")).toBe("t");

  // Annuler ne demande pas de clé.
  await page.getByRole("button", { name: "Annuler ce changement" }).focus();
  await page.keyboard.press("Enter");
  await expect(page.getByText("Changement annulé")).toBeVisible();
  await expect(page.getByText("Un changement attend.")).toHaveCount(0);
  expect(sql(kept)).toBe("t|48|risky|f||");
  sql("UPDATE service_settings SET bot_version = 0, bot_lockout_on = false, bot_lockout_hours = NULL, bot_second_person = NULL;");
  expect(problems.filter((text) => !/409 \(Conflict\)/.test(text))).toEqual([]);
});

test("ac_p2_t36_profile_e2e", async ({ page, context }, info) => {
  test.setTimeout(120_000);
  const problems = listen(page);
  const email = "profils@example.org";
  await signIn(page, context, email, "Salma Propriétaire");
  sql(`UPDATE agents SET role = 'owner', security_changed_at = now() - interval '2 days' WHERE email = '${email}';`);
  const kept = "SELECT routing_on, bot_second_person, bot_next_second_person FROM service_settings;";
  const before = sql(kept);
  await page.goto("/admin?q=profil");
  await page.getByRole("link", { name: "Profil : seul ou en équipe" }).click();
  await expect(page.locator("#profil-actuel")).toContainText("Réglages choisis un par un");
  await everywhere(page, context, info, "profils");

  // Au clavier : choisir, voir avant et après, toucher sa clé, appliquer.
  await page.getByRole("radio", { name: "Petite équipe" }).focus();
  await page.keyboard.press("Space");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("heading", { level: 1, name: "Appliquer le profil « Petite équipe »" })).toBeVisible();
  await expect(page.locator(".tags tbody tr td:last-child")).toHaveText(["tout de suite", "pas de changement"]);
  await everywhere(page, context, info, "profils-confirmer");
  expect(sql(kept)).toBe(before);
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Appliquer ce profil" })).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Profil appliqué." })).toBeVisible();
  await expect(page.locator("#profil-actuel")).toContainText("Petite équipe");
  await expect(page.getByRole("radio", { name: "Petite équipe" })).toBeChecked();
  expect(sql(kept)).toBe("f|never|");
  await everywhere(page, context, info, "profils-applique");
  sql("UPDATE service_settings SET routing_on = true, bot_version = 0, bot_lockout_hours = NULL, bot_second_person = NULL, bot_next_lockout_hours = NULL, bot_next_second_person = NULL, bot_next_at = NULL;");
  expect(problems).toEqual([]);
});

test("ac_p2_t42_settings_file_e2e", async ({ page, context }, info) => {
  test.setTimeout(120_000);
  const problems = listen(page);
  const email = "fichier-reglages@example.org";
  await signIn(page, context, email, "Salma Propriétaire");
  sql(`UPDATE agents SET role = 'owner', security_changed_at = now() - interval '2 days' WHERE email = '${email}';`);
  const kept = "SELECT tool_name, sla_soon_hours, sent_file_days FROM service_settings;";
  const before = sql(kept);
  await page.goto("/admin");
  // P1-T27 : rarement ouvert, donc sous un repli qui le nomme.
  await page.getByText("copie des réglages").click();
  await page.getByRole("link", { name: "Fichier des réglages" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Fichier des réglages" })).toBeVisible();
  await expect(page.locator("#revue-cle")).toBeHidden();
  await everywhere(page, context, info, "fichier-reglages");

  // Le fichier téléchargé ici ne change rien ici.
  const [download] = await Promise.all([page.waitForEvent("download"), page.getByRole("link", { name: "Télécharger le fichier" }).click()]);
  expect(download.suggestedFilename()).toBe("waqf-settings.json");
  const source = page.getByLabel("Fichier des réglages");
  await source.setInputFiles(await download.path());
  await expect(page.locator("#revue")).toContainText("rien à changer");
  await expect(page.locator("#revue-cle")).toBeHidden();

  const file = (settings: object) => ({ name: "reglages.json", mimeType: "application/json", buffer: Buffer.from(JSON.stringify({ kind: "waqf-settings", format: 1, ...settings })) });
  await source.setInputFiles(file({ reminders: { sla_soon_hours: 0 } }));
  await expect(page.getByRole("alert").filter({ hasText: "Marquer une demande « Bientôt en retard »" })).toBeFocused();
  await source.setInputFiles({ ...file({}), buffer: Buffer.alloc(40_000, " ") });
  await expect(page.locator("#enrol-status")).toContainText("trop gros");
  await expect(page.locator("#revue")).toBeEmpty();

  const taken = file({ tool_name: "Aide Exemple", reminders: { sla_soon_hours: 9 }, lasting: { sent_file_days: 100 } });
  for (const lang of ["ar", "fr"] as const) {
    await speak(context, lang);
    await page.reload();
    await page.locator("#settings-source").setInputFiles(taken);
    await expect(page.locator("#revue-titre")).toBeFocused();
    await expect(page.locator("#revue tbody tr")).toHaveCount(3);
    await expect(page.locator("#enrol-status")).toBeEmpty();
    for (const [width, colorScheme] of [[1440, "dark"], [320, "light"], [1440, "light"]] as const) {
      await page.setViewportSize({ width, height: 900 });
      await page.emulateMedia({ colorScheme });
      await look(page, info, `fichier-reglages-revue-${lang}-${width}-${colorScheme}`);
    }
  }
  expect(sql(kept)).toBe(before);
  await page.locator("#reauth button").focus();
  await page.keyboard.press("Enter");
  const confirm = page.getByRole("button", { name: "Reprendre ces réglages" });
  await expect(confirm).toBeFocused();
  // Un autre fichier demande une autre clé.
  await page.locator("#settings-source").setInputFiles(taken);
  await expect(page.locator("#revue tbody tr")).toHaveCount(3);
  await expect(confirm).toBeHidden();
  await page.locator("#reauth button").click();
  await expect(confirm).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(page.getByRole("status").filter({ hasText: "Réglages repris du fichier." })).toBeVisible();
  await expect(page).toHaveTitle(/Aide Exemple/);
  expect(sql(kept)).toBe("Aide Exemple|9|100");
  sql("UPDATE service_settings SET tool_name = NULL, sla_soon_hours = 4, lasting_version = 0, auto_close_hours = NULL, raw_days = NULL, sent_file_days = NULL;");
  // Attendus dans la console : le refus d’un fichier (422), et le navigateur qui laisse la page placer le clavier.
  expect(problems.filter((said) => !/422|Autofocus/.test(said))).toEqual([]);
});

test("ac_p2_t42_first_setup_e2e", async ({ page, context }, info) => {
  test.setTimeout(120_000);
  const problems = listen(page);
  const email = "mise-en-route@example.org";
  await signIn(page, context, email, "Salma Propriétaire");
  sql(`UPDATE agents SET role = 'owner', security_changed_at = now() - interval '2 days' WHERE email = '${email}';`);
  const before = sql("SELECT setup_passed, setup_ended, setup_profile, tool_version, languages_version FROM service_settings;");
  sql("UPDATE service_settings SET setup_passed = '{}', setup_ended = false, setup_profile = false, tool_version = 0, languages_version = 0;");
  await page.goto("/inbox");
  await page.getByRole("link", { name: "Commencer par la mise en route" }).click();
  await expect(page.getByRole("heading", { level: 1, name: "Mise en route" })).toBeVisible();
  const current = page.locator('.etapes > li[aria-current="step"]');
  await expect(current).toHaveAttribute("id", "etape-name");
  await everywhere(page, context, info, "mise-en-route");

  // Fenêtre basse ou téléphone : l'entrée du guide laisse sa place ; là où elle se montre, la navigation tient.
  const entry = page.locator("#mise-en-route");
  for (const [width, height, shown] of [[910, 608, false], [910, 609, true], [910, 784, true], [910, 785, true], [390, 800, false]] as const) {
    await page.setViewportSize({ width, height });
    await expect(entry, `${width} x ${height}`).toBeVisible({ visible: shown });
    const tall = await page.evaluate(() => document.documentElement.scrollHeight - innerHeight);
    expect(shown ? tall : 0, `${width} x ${height}`).toBeLessThanOrEqual(0);
  }
  await page.setViewportSize({ width: 1440, height: 900 });

  // Au clavier : passer l'étape ; la lecture reprend à la suivante.
  await current.getByRole("button", { name: "Passer cette étape" }).focus();
  await page.keyboard.press("Enter");
  await expect(current).toHaveAttribute("id", "etape-profile");
  await expect(current.getByRole("heading")).toBeFocused();
  // La page normale, puis le retour.
  await current.getByRole("link", { name: "Ouvrir « Profil : seul ou en équipe »" }).click();
  await everywhere(page, context, info, "mise-en-route-retour");
  await page.getByRole("link", { name: "Retour à la mise en route" }).click();
  await page.locator("#etape-name").getByRole("button", { name: "Reprendre cette étape" }).click();
  await expect(current).toHaveAttribute("id", "etape-name");
  for (const step of ["name", "profile", "languages", "mailbox", "form"]) {
    const pass = page.locator(`#etape-${step}`).getByRole("button", { name: "Passer cette étape" });
    if (await pass.count()) {
      await pass.click();
      await expect(page.locator(`#etape-${step} .etape-etat`)).toHaveText("Passée");
    }
  }
  await expect(page.getByText("Aucune étape ne reste.")).toBeFocused();
  await everywhere(page, context, info, "mise-en-route-prete");
  await page.getByRole("button", { name: "Fermer le guide" }).click();
  await expect(page).toHaveURL(/\/inbox$/);
  await expect(page.locator("#mise-en-route")).toHaveCount(0);
  const [passed, ended, profile, tool, languages] = before.split("|");
  sql(`UPDATE service_settings SET setup_passed = '${passed}', setup_ended = '${ended}', setup_profile = '${profile}', tool_version = ${tool}, languages_version = ${languages};`);
  expect(problems).toEqual([]);
});
