// Playwright : Chromium sur chaque PR (TESTING.md §1). Le serveur est le vrai binaire `app`, en `app_rw` sur la base jetable
// `waqf_e2e` (e2e/config.toml), recréée et migrée par e2e/prepare-db.sh juste avant son démarrage.
import { defineConfig, devices } from "@playwright/test";

// Clés de test uniquement (jamais utilisées ailleurs).
const TEST_CSRF_KEY = "ab".repeat(32);
const TEST_IP_HASH_KEY = "ef".repeat(32);

const FORM_SECRETS = "/tmp/waqf_e2e_formulaire-secrets";

const desktop = {
  ...devices["Desktop Chrome"],
  // Assez large pour la liste et le panneau ouverts ensemble (P1-T22c : panneau ouvert d'office dès 1360 px).
  viewport: { width: 1440, height: 900 },
  // Permet d'utiliser un Chromium déjà installé (variable facultative).
  launchOptions: process.env.PW_CHROMIUM_PATH ? { executablePath: process.env.PW_CHROMIUM_PATH } : {},
};

export default defineConfig({
  testDir: "tests",
  forbidOnly: !!process.env.CI,
  reporter: "list",
  use: { baseURL: "http://localhost:8080", locale: "fr-FR", trace: "off" },
  projects: [
    { name: "chromium", testIgnore: ["aide.spec.ts", "incidents.spec.ts", "issue-envoi.spec.ts", "classement.spec.ts", "demander.spec.ts", "formulaire.spec.ts", "bouton.spec.ts", "demonstration.spec.ts", "parcours.spec.ts", "chiffres.spec.ts", "chiffres-ecran.spec.ts", "listes.spec.ts", "editeur.spec.ts", "historique.spec.ts", "traiter-listes.spec.ts", "apercu.spec.ts", "publier.spec.ts", "modifier.spec.ts", "liste-parcours.spec.ts", "collegues.spec.ts", "envoi.spec.ts", "brouillon-ia.spec.ts", "fusion.spec.ts", "fiche-contact.spec.ts", "clavier.spec.ts", "telephone-arabe.spec.ts", "composeur.spec.ts", "gestes-bot.spec.ts"], use: desktop },
    // Après les autres : ses articles ont besoin d'un compte, et l'invitation du premier admin exige une base sans compte.
    { name: "aide", testMatch: "aide.spec.ts", dependencies: ["chromium"], use: desktop },
    // Même raison ; ce serveur lit le journal d'audit, que celui du formulaire n'a pas.
    { name: "chiffres-ecran", testMatch: ["chiffres-ecran.spec.ts", "incidents.spec.ts", "classement.spec.ts", "demander.spec.ts", "issue-envoi.spec.ts", "clavier.spec.ts", "telephone-arabe.spec.ts", "composeur.spec.ts"], dependencies: ["aide"], use: desktop },
    // Son propre serveur : le formulaire du site allumé (P3-T2a).
    { name: "formulaire", testMatch: ["formulaire.spec.ts", "bouton.spec.ts", "demonstration.spec.ts", "parcours.spec.ts", "chiffres.spec.ts", "listes.spec.ts", "editeur.spec.ts", "historique.spec.ts", "traiter-listes.spec.ts", "apercu.spec.ts", "publier.spec.ts", "envoi.spec.ts", "brouillon-ia.spec.ts", "fusion.spec.ts", "fiche-contact.spec.ts"], use: { ...desktop, baseURL: "http://localhost:8081" },
      // Un fichier à la fois : `editeur`, `historique`, `publier` et `listes` changent la version en ligne et l'état du bot, uniques dans la base.
      workers: 1 },
    // Après « formulaire » : les mêmes changements en attente du bot, que l'on modifie ici.
    { name: "modifier", testMatch: ["modifier.spec.ts", "liste-parcours.spec.ts", "collegues.spec.ts", "gestes-bot.spec.ts"], dependencies: ["formulaire"], use: { ...desktop, baseURL: "http://localhost:8081" }, workers: 1 },
  ],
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
  }],
});
