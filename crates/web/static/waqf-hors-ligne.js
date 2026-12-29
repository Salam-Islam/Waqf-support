// Service worker de l'outil (P2-T12c), servi à `/sw.js`. Il garde la page « pas de connexion » et ses feuilles de style, rien
// d'autre : une page de l'outil, une réponse ou un fichier reçu ne sont jamais mis en cache, et un envoi (POST) ne passe pas par
// lui. Le réseau répond toujours le premier : après une livraison, rien d'ancien n'est montré.
// CE FICHIER NE DÉPEND NI DE LA LANGUE NI DE LA LIVRAISON, et le modifier est à éviter : Chrome remplace alors le service worker, et
// une page qui s'ouvre à ce moment peut rester bloquée jusqu'à ce qu'on la rouvre (reproduit le 29 déc. 2026). Ce qu'il garde se
// met à jour seul (`refresh`). `skipWaiting` rend ce cas bien plus rare, sans l'exclure : 2 fois en 560 retours.
const OFFLINE = "/offline";
const CACHE = "waqf-hors-ligne";
let checked = false; // une vérification par démarrage : le navigateur arrête un service worker inactif après 30 s environ
const kept = (path) => caches.match(path, { cacheName: CACHE });
// Les feuilles d'abord, vérifiées par l'empreinte que la page donne, la page ensuite : pendant une livraison, un fichier d'une
// autre version ou une erreur arrête tout avant que la page gardée change.
async function refresh() {
  const got = await fetch(OFFLINE);
  if (!got.ok) throw new Error(`${OFFLINE} : ${got.status}`);
  const page = await got.clone().text();
  if (page === (await (await kept(OFFLINE))?.text())) return;
  const styles = page.matchAll(/href="(\/static\/[^"]+\.css)" integrity="([^"]+)"/g);
  const cache = await caches.open(CACHE);
  await cache.addAll(Array.from(styles, ([, path, integrity]) => new Request(path, { integrity })));
  await cache.put(OFFLINE, got);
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
