// Playwright : Chromium sur chaque PR (TESTING.md §1). Le serveur est le vrai binaire `app`, en `app_rw` sur la base jetable
// `waqf_e2e` (e2e/config.toml), recréée et migrée par e2e/prepare-db.sh juste avant son démarrage.
import { type Project, defineConfig, devices } from "@playwright/test";

// Clés de test uniquement (jamais utilisées ailleurs).
const TEST_CSRF_KEY = "ab".repeat(32);
const TEST_IP_HASH_KEY = "ef".repeat(32);

const FORM_SECRETS = "/tmp/waqf_e2e_formulaire-secrets";
const MAIL_SECRETS = "/tmp/waqf_e2e_essentiels-secrets";

const desktop = {
  ...devices["Desktop Chrome"],
  // Assez large pour la liste et le panneau ouverts ensemble (P1-T22c : panneau ouvert d'office dès 1360 px).
  viewport: { width: 1440, height: 900 },
  // Permet d'utiliser un Chromium déjà installé (variable facultative).
  launchOptions: process.env.PW_CHROMIUM_PATH ? { executablePath: process.env.PW_CHROMIUM_PATH } : {},
};

// Deux runners en CI (P2-T22o) : WAQF_E2E_PART vaut 1 ou 2 ; sans elle, tout tourne, comme en local.
// Dans « chromium » et « equipe », la part 2 prend les tests de `second`, la part 1 tous les autres : un test nouveau est donc
// toujours dans l'une des deux. Les tests `ac_p0_` (premier compte, connexion) ouvrent la session des suivants : ils tournent dans les deux.
// Un test `ac_p2_` ne peut donc pas s'appuyer sur ce qu'un test `ac_p1_t1…` a laissé, même s'il le suit dans le fichier.
// Un autre projet tourne dans la part 1 s'il est dans `firstPart`, sinon dans la part 2.
const part = process.env.WAQF_E2E_PART ?? "";
if (!["", "1", "2"].includes(part)) throw new Error(`WAQF_E2E_PART : 1 ou 2, reçu « ${part} »`);
const second = /\bac_p(1_t[789]|[2-9]_)/;
const firstPart = ["aide", "chiffres-ecran", "modifier"];
const split = (projects: Project[]): Project[] => {
  if (part === "") return projects;
  const shared = (p: Project) => p.name === "chromium" || p.name === "equipe";
  const kept = projects.filter((p) => shared(p) || firstPart.includes(p.name ?? "") === (part === "1"));
  const names = kept.map((p) => p.name);
  return kept.map((p) => ({
    ...p,
    ...(!shared(p) ? {} : part === "1" ? { grepInvert: second } : { grep: [second, /\bac_p0_/] }),
    // « modifier » n'attend « formulaire » que s'ils partagent la même base. Toute autre attente coupée par le partage est une erreur.
    dependencies: p.dependencies?.filter((d) => {
      if (names.includes(d)) return true;
      if (p.name === "modifier" && d === "formulaire") return false;
      throw new Error(`« ${p.name} » attend « ${d} », qui est dans l'autre part : voir firstPart`);
    }),
  }));
};

export default defineConfig({
  testDir: "tests",
  forbidOnly: !!process.env.CI,
  reporter: "list",
  use: { baseURL: "http://localhost:8080", locale: "fr-FR", trace: "off" },
  projects: split([
    { name: "chromium", testIgnore: ["equipe-*.spec.ts", "essentiels.spec.ts", "aide.spec.ts", "incidents.spec.ts", "issue-envoi.spec.ts", "classement.spec.ts", "demander.spec.ts", "formulaire.spec.ts", "bouton.spec.ts", "demonstration.spec.ts", "parcours.spec.ts", "chiffres.spec.ts", "chiffres-ecran.spec.ts", "listes.spec.ts", "editeur.spec.ts", "historique.spec.ts", "traiter-listes.spec.ts", "apercu.spec.ts", "publier.spec.ts", "modifier.spec.ts", "liste-parcours.spec.ts", "collegues.spec.ts", "envoi.spec.ts", "brouillon-ia.spec.ts", "fusion.spec.ts", "fiche-contact.spec.ts", "clavier.spec.ts", "telephone-arabe.spec.ts", "composeur.spec.ts", "finitions.spec.ts", "reglages.spec.ts", "gestes-bot.spec.ts", "voix.spec.ts"], use: desktop },
    // L'administrateur que « chromium » vient d'enrôler, sur la même base : un fichier à la fois (file, présence, réglages communs).
    { name: "equipe", testMatch: "equipe-*.spec.ts", dependencies: ["chromium"], use: desktop, workers: 1 },
    // Après les autres : ses articles ont besoin d'un compte, et l'invitation du premier admin exige une base sans compte.
    { name: "aide", testMatch: "aide.spec.ts", dependencies: ["equipe"], use: desktop },
    // Même raison ; ce serveur lit le journal d'audit, que celui du formulaire n'a pas.
    { name: "chiffres-ecran", testMatch: ["chiffres-ecran.spec.ts", "incidents.spec.ts", "classement.spec.ts", "demander.spec.ts", "issue-envoi.spec.ts", "clavier.spec.ts", "telephone-arabe.spec.ts", "composeur.spec.ts", "finitions.spec.ts", "reglages.spec.ts"], dependencies: ["aide"], use: desktop },
    // Son propre serveur : le formulaire du site allumé (P3-T2a).
    { name: "formulaire", testMatch: ["formulaire.spec.ts", "bouton.spec.ts", "demonstration.spec.ts", "parcours.spec.ts", "chiffres.spec.ts", "listes.spec.ts", "editeur.spec.ts", "historique.spec.ts", "traiter-listes.spec.ts", "apercu.spec.ts", "publier.spec.ts", "envoi.spec.ts", "brouillon-ia.spec.ts", "fusion.spec.ts", "fiche-contact.spec.ts", "voix.spec.ts"], use: { ...desktop, baseURL: "http://localhost:8081" },
      // Un fichier à la fois : `editeur`, `historique`, `publier` et `listes` changent la version en ligne et l'état du bot, uniques dans la base.
      workers: 1 },
    // Son propre serveur, le seul dont les emails arrivent et partent (serveurs de test de cette machine).
    { name: "essentiels", testMatch: "essentiels.spec.ts", use: { ...desktop, baseURL: "http://localhost:8082" }, workers: 1 },
    // Après « formulaire » : les mêmes changements en attente du bot, que l'on modifie ici.
    { name: "modifier", testMatch: ["modifier.spec.ts", "liste-parcours.spec.ts", "collegues.spec.ts", "gestes-bot.spec.ts"], dependencies: ["formulaire"], use: { ...desktop, baseURL: "http://localhost:8081" }, workers: 1 },
  ]),
  webServer: [{
    command: "bash e2e/prepare-db.sh && cargo run --locked -q -p app -- e2e/config.toml",
    cwd: "..",
    // `/readyz` : base joignable et rôle `app_rw` vérifié (P0-T9b), donc prête pour l'enrôlement.
    url: "http://localhost:8080/readyz",
    // Mot de passe quelconque : la base de dev accepte le rôle `app_ro` sans le vérifier (« trust »).
    env: { WAQF_CSRF_KEY: TEST_CSRF_KEY, WAQF_IP_HASH_KEY: TEST_IP_HASH_KEY, WAQF_DB_RO_PASSWORD: "e2e" },
    reuseExistingServer: false,
    timeout: 300_000,
  }, {
    command: `bash e2e/prepare-form.sh ${FORM_SECRETS} && cargo run --locked -q -p app -- e2e/formulaire.toml`,
    cwd: "..",
    url: "http://localhost:8081/readyz",
    env: { CREDENTIALS_DIRECTORY: FORM_SECRETS },
    reuseExistingServer: false,
    timeout: 300_000,
  }, ...(part === "1" ? [] : [{ // La part 1 n'a pas « essentiels ».
    command: `bash e2e/prepare-essentiels.sh ${MAIL_SECRETS} && SSL_CERT_FILE="$PWD/target/dev-mail/tls/ca.crt" cargo run --locked -q -p app -- e2e/essentiels.toml`,
    cwd: "..",
    url: "http://localhost:8082/readyz",
    env: { CREDENTIALS_DIRECTORY: MAIL_SECRETS },
    reuseExistingServer: false,
    timeout: 300_000,
  }])],
});
