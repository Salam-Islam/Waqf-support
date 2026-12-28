// Service worker de l'outil (P2-T12c), servi à `/sw.js` après une ligne `const SETUP = {…};` écrite par `installable.rs`.
// Il garde la page « pas de connexion » et ses feuilles de style, rien d'autre : une page de l'outil, une réponse ou un fichier
// reçu ne sont jamais mis en cache, et un envoi (POST) ne passe pas par lui. Le réseau répond toujours le premier : après une
// livraison, rien d'ancien n'est montré.
const kept = (path) => caches.match(path, { cacheName: SETUP.cache });
addEventListener("install", (event) => {
  // Ni `skipWaiting` ni changement en cours de route : une nouvelle version attend que l'outil soit fermé. L'ancienne ne gêne pas,
  // le réseau répondant le premier ; seule sa page hors ligne peut être dans la langue d'avant.
  // Tout ou rien : pendant une livraison, un fichier d'une autre version fait échouer l'installation, retentée plus tard.
  const all = [SETUP.offline, ...Object.entries(SETUP.files).map(([path, integrity]) => new Request(path, { integrity }))];
  event.waitUntil(caches.open(SETUP.cache).then((cache) => cache.addAll(all)));
});
addEventListener("activate", (event) => {
  event.waitUntil(
    caches.keys().then((names) => Promise.all(names.filter((name) => name !== SETUP.cache).map((name) => caches.delete(name)))),
  );
});
addEventListener("fetch", (event) => {
  const { request } = event;
  const url = new URL(request.url);
  if (request.method !== "GET" || url.origin !== location.origin) return;
  const page = request.mode === "navigate" && request.destination === "document";
  if (!page && !Object.hasOwn(SETUP.files, url.pathname)) return;
  event.respondWith(answer(request, page ? SETUP.offline : url.pathname));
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
