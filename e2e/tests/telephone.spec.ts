// P2-T12c : l'outil installé sur un téléphone (F-INBOX-6). Ce que le service worker garde et montre, dans un vrai navigateur.
import http from "node:http";
import type { AddressInfo } from "node:net";
import { expect, test } from "@playwright/test";

test.use({ viewport: { width: 390, height: 844 } });

/// Le service worker actif a rempli son cache : ce sont ses seules adresses gardées.
const keptPaths = async () => {
  await navigator.serviceWorker.ready;
  const paths: string[] = [];
  for (const name of await caches.keys()) {
    for (const request of await (await caches.open(name)).keys()) paths.push(new URL(request.url).pathname);
  }
  return paths;
};

test("ac_p2_t12_offline_page_e2e", async ({ browser }) => {
  for (const [lang, dir, title, retry] of [
    ["fr", "ltr", "Pas de connexion", "Réessayer"],
    ["ar", "rtl", "لا يوجد اتصال", "إعادة المحاولة"],
  ]) {
    const context = await browser.newContext({ locale: lang });
    const page = await context.newPage();
    const problems: string[] = [];
    page.on("console", (msg) => {
      if (msg.type() === "error" || msg.type() === "warning") problems.push(msg.text());
    });
    page.on("pageerror", (error) => problems.push(error.message));

    await page.goto("/login");
    const kept = await page.evaluate(keptPaths);
    expect(kept.sort()).toEqual(["/offline", "/static/waqf-fonts.css", "/static/waqf.css"]);

    // Une page vue avec le service worker actif n'est pas gardée.
    const login = await page.reload();
    expect(login?.fromServiceWorker()).toBe(true);
    await expect(page.locator("#login")).toBeVisible();
    expect((await page.evaluate(keptPaths)).sort()).toEqual(kept);
    expect(problems).toEqual([]);

    await context.setOffline(true);
    await page.goto("/login?next=/inbox");
    await expect(page.locator("html")).toHaveAttribute("dir", dir);
    await expect(page.getByRole("heading", { level: 1 })).toHaveText(title);
    // Mise en forme comprise : le bouton a la couleur de l'outil.
    await expect(page.getByRole("link", { name: retry })).toHaveCSS("text-decoration-line", "none");
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBeLessThanOrEqual(390);

    // Le réseau revient : « Réessayer » ouvre la page demandée, adresse comprise.
    await context.setOffline(false);
    await page.getByRole("link", { name: retry }).click();
    await expect(page.locator("#login")).toBeVisible();
    expect(new URL(page.url()).search).toBe("?next=/inbox");
    await context.close();
  }
});

// Session finie, outil déjà installé : une page de l'outil mène à la connexion, qui y ramène (jamais une page vide).
test("ac_p2_t12_ended_session_leads_to_login_e2e", async ({ page }) => {
  await page.goto("/login");
  await page.evaluate(keptPaths);
  const response = await page.goto("/inbox?view=open");
  expect(response?.fromServiceWorker()).toBe(true);
  await expect(page.locator("#login")).toBeVisible();
  expect(new URL(page.url()).searchParams.get("next")).toBe("/inbox?view=open");
});

// Le texte du service worker ne change pas avec la langue ; ce qu'il garde la suit, à son démarrage suivant (Chrome l'arrête
// quand il ne sert pas).
test("ac_p2_t12_offline_page_follows_the_language_e2e", async ({ browser }) => {
  const context = await browser.newContext({ locale: "fr" });
  const page = await context.newPage();
  await page.goto("/login");
  await page.evaluate(keptPaths);
  const offline = () => page.evaluate(async () => (await caches.match("/offline"))?.text());
  expect(await offline()).toContain('lang="fr"');
  await context.addCookies([{ name: "__Host-waqf-lang", value: "ar", url: "https://localhost:8080", secure: true }]);
  const chrome = await context.newCDPSession(page);
  await chrome.send("ServiceWorker.enable");
  await chrome.send("ServiceWorker.stopAllWorkers");
  await page.goto("/login");
  await expect.poll(offline).toContain('lang="ar"');
  await context.close();
});

/// Relais devant l'outil, comme Caddy : `change` rend le corps à servir, ou `null` pour un 502.
async function relayTo(baseURL: string | undefined, change: (path: string, body: Buffer) => Buffer | string | null) {
  const relay = http.createServer((asked, answer) => {
    const path = asked.url ?? "/";
    http.get(new URL(path, baseURL), { headers: asked.headers }, async (got) => {
      const body = change(path, Buffer.concat(await got.toArray()));
      if (body === null) return void answer.writeHead(502).end();
      const { "content-length": _, "transfer-encoding": __, ...headers } = got.headers;
      answer.writeHead(got.statusCode ?? 500, headers).end(body);
    });
  });
  await new Promise<void>((ready) => relay.listen(0, "localhost", ready));
  return { relay, address: `http://localhost:${(relay.address() as AddressInfo).port}` };
}

// Pendant une livraison, la page « pas de connexion » et ses feuilles de style peuvent venir de deux versions : l'appareil garde
// alors l'ancienne page entière, puis prend la nouvelle à la page suivante.
test("ac_p2_t12_delivery_never_mixes_two_versions_e2e", async ({ page, baseURL }) => {
  let state: "before" | "down" | "half" | "after" = "before";
  let asked = 0;
  const { relay, address } = await relayTo(baseURL, (path, body) => {
    if (path !== "/offline" || state === "before") return body;
    asked += 1;
    if (state === "down") return null;
    const next = `${body}<!-- version suivante -->`;
    return state === "half" ? next.replace(/sha384-..../g, "sha384-AAAA") : next;
  });
  const offline = () => page.evaluate(async () => (await caches.match("/offline"))?.text());
  try {
    await page.goto(`${address}/login`);
    await page.evaluate(keptPaths);
    const first = await offline();
    for (state of ["down", "half"] as const) {
      asked = 0;
      await page.goto(`${address}/login`);
      await expect.poll(() => asked, state).toBeGreaterThan(0);
      await page.waitForTimeout(300); // le temps d'écrire à tort, s'il le faisait
      expect(await offline(), state).toBe(first);
    }
    state = "after";
    await page.goto(`${address}/login`);
    await expect.poll(offline).toContain("version suivante");
  } finally {
    relay.closeAllConnections();
    relay.close();
  }
});

// Serveur en cours de mise à jour : le relais devant l'outil répond 502 à sa place, et la page le dit pareil.
test("ac_p2_t12_stopped_server_shows_the_offline_page_e2e", async ({ page, baseURL }) => {
  let stopped = false;
  const { relay, address } = await relayTo(baseURL, (_path, body) => (stopped ? null : body));
  try {
    await page.goto(`${address}/login`);
    await page.evaluate(keptPaths);
    stopped = true;
    await page.reload();
    await expect(page.getByRole("heading", { level: 1 })).toHaveText("Pas de connexion");
    // Les feuilles de style aussi viennent de l'appareil.
    await expect(page.getByRole("link", { name: "Réessayer" })).toHaveCSS("text-decoration-line", "none");
    stopped = false;
    await page.getByRole("link", { name: "Réessayer" }).click();
    await expect(page.locator("#login")).toBeVisible();
  } finally {
    relay.closeAllConnections();
    relay.close();
  }
});

// Chrome lit le manifeste comme pour l'installer : aucune erreur, et l'installation est offerte.
test("ac_p2_t12_chrome_finds_the_tool_installable_e2e", async ({ page }) => {
  await page.goto("/login");
  await page.evaluate(() => navigator.serviceWorker.ready.then(() => undefined));
  const chrome = await page.context().newCDPSession(page);
  const manifest = await chrome.send("Page.getAppManifest");
  expect(manifest.errors).toEqual([]);
  expect(manifest.url).toContain("/manifest.webmanifest");
  const refused = (await chrome.send("Page.getInstallabilityErrors")).installabilityErrors.map((error) => error.errorId);
  // Un contexte de test est une fenêtre privée : c'est la seule raison admise.
  expect(refused.filter((reason) => reason !== "in-incognito")).toEqual([]);
});
