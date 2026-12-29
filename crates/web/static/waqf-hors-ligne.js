// Service worker de l'outil (P2-T12c), servi à `/sw.js`. Il garde la page « pas de connexion » et ses feuilles de style, rien
// d'autre : une page de l'outil, une réponse ou un fichier reçu ne sont jamais mis en cache, et un envoi (POST) ne passe pas par
// lui. Le réseau répond toujours le premier : après une livraison, rien d'ancien n'est montré.
// CE FICHIER NE DÉPEND NI DE LA LANGUE NI DE LA LIVRAISON : quand il change, Chrome remplace le service worker pendant l'ouverture
// d'une page, et cette page peut rester bloquée (reproduit le 29 déc. 2026, un retour sur quatorze environ). Ce qu'il garde se met à
// jour seul (`refresh`). `skipWaiting` : s'il change un jour, il est remplacé tout de suite, pas à l'ouverture suivante.
const OFFLINE = "/offline";
const CACHE = "waqf-hors-ligne";
let checked = false; // une vérification par démarrage : le navigateur arrête un service worker inactif après 30 s environ
const kept = (path) => caches.match(path, { cacheName: CACHE });
// Tout ou rien : pendant une livraison, un fichier d'une autre version fait échouer `addAll`, et ce qui était gardé reste.
async function refresh() {
  const page = await (await fetch(OFFLINE)).text();
  if (page === (await (await kept(OFFLINE))?.text())) return;
  const styles = page.matchAll(/href="(\/static\/[^"]+\.css)" integrity="([^"]+)"/g);
  const cache = await caches.open(CACHE);
  await cache.addAll([OFFLINE, ...Array.from(styles, ([, path, integrity]) => new Request(path, { integrity }))]);
}
addEventListener("install", (event) => {
  skipWaiting();
  event.waitUntil(refresh());
});
addEventListener("fetch", (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== location.origin) return;
  const page = request.mode === "navigate" && request.destination === "document";
  if (!page && !(url.pathname.startsWith("/static/") && url.pathname.endsWith(".css"))) return;
  const reply = answer(request, page ? OFFLINE : url.pathname);
  event.respondWith(reply);
  if (!page || checked) return;
  checked = true;
  // Après la réponse, sans la retarder. Un échec (réseau, livraison en cours) se retente à la page suivante.
  event.waitUntil(reply.then(refresh).catch(() => { checked = false; }));
});
// 502 et 504 : le relais (Caddy) répond à la place de l'outil arrêté, par exemple pendant une livraison ; l'outil ne les envoie jamais.
async function answer(request, spare) {
  let got;
  let lost;
  try {
    got = await fetch(request);
    if (got.status !== 502 && got.status !== 504) return got;
  } catch (error) {
    lost = error;
  }
  const found = (await kept(spare)) ?? got;
  if (!found) throw lost;
  return found;
}
