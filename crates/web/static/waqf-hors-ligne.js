// Service worker de l'outil (P2-T12c), servi à `/sw.js` après une ligne `const SETUP = {…};` écrite par `installable.rs`.
// Il garde la page « pas de connexion » et ses feuilles de style, rien d'autre : une page de l'outil, une réponse ou un fichier
// reçu ne sont jamais mis en cache, et un envoi (POST) ne passe pas par lui. Le réseau répond toujours le premier : après une
// livraison, rien d'ancien n'est montré.
const kept = (path) => caches.match(path, { cacheName: SETUP.cache });
addEventListener("install", (event) => {
  skipWaiting();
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
  const spare = page ? SETUP.offline : url.pathname;
  event.respondWith(fetch(request).catch(async (lost) => (await kept(spare)) ?? Promise.reject(lost)));
});
