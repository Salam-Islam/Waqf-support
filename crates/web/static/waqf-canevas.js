// Dessin d'un parcours du bot (P5-T11) : pose chaque bloc à la place calculée par le serveur (`web::bot_canvas`), puis
// déplacement, zoom, « Tout voir » et mini-carte. La page défile pour de vrai (`#toile`) : molette, doigts, flèches du
// clavier et barres de défilement marchent sans rien écrire ici. Rien n'est enregistré.
"use strict";
{
  const MIN = 0.25;
  const MAX = 2;
  const STEP = 1.25;
  // En dessous, un texte de 14 px ne se lit plus : `data-loin` n'en garde que l'essentiel, en grand.
  const FAR = 0.5;
  // Zoom d'ouverture au moins : un grand parcours s'ouvre sur son Début, lisible, plutôt qu'en entier.
  const OPENING = 0.75;

  const byId = (id) => document.getElementById(id);
  const [stage, world, drawing, map, view] = ["toile", "monde", "dessin", "mini-carte", "mini-vue"].map(byId);
  const width = Number(drawing.dataset.width);
  const height = Number(drawing.dataset.height);
  let zoom = 1;

  const size = (element, w, h) => {
    element.style.width = `${w}px`;
    element.style.height = `${h}px`;
  };
  for (const block of drawing.querySelectorAll(".bloc")) {
    block.style.left = `${block.dataset.x}px`;
    block.style.top = `${block.dataset.y}px`;
    block.style.height = `${block.dataset.height}px`;
  }
  size(drawing, width, height);
  drawing.dataset.pose = "";
  document.querySelector(".outils").hidden = false;

  // La partie visible du dessin, en pixels à 100 %.
  const seen = () => {
    const [outer, inner] = [stage.getBoundingClientRect(), drawing.getBoundingClientRect()];
    return { x: (outer.x - inner.x) / zoom, y: (outer.y - inner.y) / zoom, w: stage.clientWidth / zoom, h: stage.clientHeight / zoom };
  };
  const showMap = () => {
    const { x, y, w, h } = seen();
    // Tout est visible : la carte ne dirait rien.
    map.toggleAttribute("hidden", w >= width && h >= height);
    const [left, top] = [Math.max(0, x), Math.max(0, y)];
    view.setAttribute("x", left);
    view.setAttribute("y", top);
    view.setAttribute("width", Math.max(0, Math.min(width, x + w) - left));
    view.setAttribute("height", Math.max(0, Math.min(height, y + h) - top));
  };
  const centre = (x, y) => {
    const now = seen();
    stage.scrollBy((x - now.x - now.w / 2) * zoom, (y - now.y - now.h / 2) * zoom);
  };
  const fitting = () => Math.min(1, stage.clientWidth / width, stage.clientHeight / height);
  // Le point du dessin sous (`atX`, `atY`) dans la fenêtre ne bouge pas ; par défaut, le milieu.
  const setZoom = (wanted, atX, atY) => {
    const outer = stage.getBoundingClientRect();
    const [px, py] = [atX ?? outer.x + stage.clientWidth / 2, atY ?? outer.y + stage.clientHeight / 2];
    const before = drawing.getBoundingClientRect();
    const [x, y] = [(px - before.x) / zoom, (py - before.y) / zoom];
    // Un parcours trop grand pour 25 % descend plus bas, juste assez pour être vu en entier.
    const least = Math.min(MIN, fitting());
    zoom = Math.min(MAX, Math.max(least, wanted));
    drawing.style.transform = `scale(${zoom})`;
    size(world, width * zoom, height * zoom);
    drawing.toggleAttribute("data-loin", zoom < FAR);
    const after = drawing.getBoundingClientRect();
    stage.scrollBy(after.x + x * zoom - px, after.y + y * zoom - py);
    byId("zoom").textContent = `${Math.round(zoom * 100)} %`;
    byId("zoom-out").disabled = zoom <= least;
    byId("zoom-in").disabled = zoom >= MAX;
    showMap();
  };
  const toStart = () => {
    const start = drawing.querySelector(".bloc");
    const half = seen().w / 2;
    // Contre le bord d'où part la lecture.
    centre(drawing.dir === "rtl" ? width - half : half, Number(start.dataset.y) + Number(start.dataset.height) / 2);
  };

  byId("zoom-in").addEventListener("click", () => setZoom(zoom * STEP));
  byId("zoom-out").addEventListener("click", () => setZoom(zoom / STEP));
  byId("zoom-fit").addEventListener("click", () => {
    setZoom(fitting());
    toStart();
  });
  // Ctrl et molette, ou pincer sur un pavé tactile ; la molette seule fait défiler.
  stage.addEventListener("wheel", (event) => {
    if (!event.ctrlKey && !event.metaKey) return;
    event.preventDefault();
    const turn = Math.max(-50, Math.min(50, event.deltaY));
    setZoom(zoom * Math.exp(-turn / 200), event.clientX, event.clientY);
  }, { passive: false });

  // Glisser à la souris ; au doigt, le défilement du navigateur suffit.
  const onScrollbar = (event) => event.offsetX > stage.clientWidth || event.offsetY > stage.clientHeight;
  let held = null;
  stage.addEventListener("pointerdown", (event) => {
    if (event.button !== 0 || event.pointerType !== "mouse" || (event.target === stage && onScrollbar(event))) return;
    held = [event.clientX + stage.scrollLeft, event.clientY + stage.scrollTop];
    stage.setPointerCapture(event.pointerId);
    stage.dataset.tire = "";
  });
  stage.addEventListener("pointermove", (event) => {
    if (held) stage.scrollTo(held[0] - event.clientX, held[1] - event.clientY);
  });
  stage.addEventListener("lostpointercapture", () => {
    held = null;
    delete stage.dataset.tire;
  });

  const go = (event) => {
    const at = new DOMPoint(event.clientX, event.clientY).matrixTransform(map.getScreenCTM().inverse());
    centre(at.x, at.y);
  };
  map.addEventListener("pointerdown", (event) => {
    if (event.button !== 0) return;
    map.setPointerCapture(event.pointerId);
    go(event);
  });
  map.addEventListener("pointermove", (event) => {
    if (map.hasPointerCapture(event.pointerId)) go(event);
  });
  stage.addEventListener("scroll", showMap, { passive: true });
  new ResizeObserver(showMap).observe(stage);

  setZoom(Math.max(OPENING, fitting()));
  toStart();
}
