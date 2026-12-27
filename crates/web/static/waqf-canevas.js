// Dessin d'un parcours du bot (P5-T11) : pose chaque bloc à la place calculée par le serveur (`web::bot_canvas`), puis
// déplacement, zoom, « Tout voir », mini-carte, et les flèches du clavier qui suivent les liens. La page défile pour de vrai
// (`#toile`) : molette, doigts et barres de défilement marchent sans rien écrire ici. Rien n'est enregistré.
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
  // Gardés quand un geste remplace la page (`waqf-gestes.js`) : le zoom, et où se trouvait à l'écran le bloc que l'on regardait.
  let [kept, place, watching, stop] = [null, null, null, null];
  let remember = () => {};

  const mount = () => {
    const [stage, world, drawing, map, view] = ["toile", "monde", "dessin", "mini-carte", "mini-vue"].map(byId);
    const width = Number(drawing.dataset.width);
    const height = Number(drawing.dataset.height);
    let zoom = kept ?? 1;

    const size = (element, w, h) => {
      element.style.width = `${w}px`;
      element.style.height = `${h}px`;
    };
    const blocks = [...drawing.querySelectorAll(".bloc")];
    for (const block of blocks) {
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
      drawing.style.setProperty("--zoom", zoom);
      size(world, width * zoom, height * zoom);
      drawing.toggleAttribute("data-loin", zoom < FAR);
      const after = drawing.getBoundingClientRect();
      stage.scrollBy(after.x + x * zoom - px, after.y + y * zoom - py);
      byId("zoom").textContent = `${Math.round(zoom * 100)} %`;
      // Éteint sans `disabled`, qui ferait perdre sa place au clavier ; cliquer alors ne change rien.
      byId("zoom-out").setAttribute("aria-disabled", zoom <= least);
      byId("zoom-in").setAttribute("aria-disabled", zoom >= MAX);
      showMap();
    };
    const toStart = () => {
      const [start] = blocks;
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
    });
    stage.addEventListener("pointermove", (event) => {
      if (!held) return;
      const [x, y] = [held[0] - event.clientX, held[1] - event.clientY];
      if (!stage.hasPointerCapture(event.pointerId)) {
        // Relâché hors du dessin ; ou pas encore un glisser : un simple clic choisit le bloc (`waqf-editeur.js`).
        if (event.buttons === 0) held = null;
        if (!held || Math.hypot(x - stage.scrollLeft, y - stage.scrollTop) < 4) return;
        stage.setPointerCapture(event.pointerId);
        stage.dataset.tire = "";
      }
      stage.scrollTo(x, y);
    });
    const drop = () => {
      held = null;
      delete stage.dataset.tire;
    };
    stage.addEventListener("pointerup", drop);
    stage.addEventListener("lostpointercapture", drop);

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
    // Clavier : un seul arrêt de tabulation, le bloc courant. Vers l'avant, le bloc suivant ; vers l'arrière, celui d'où l'on
    // vient ; haut et bas, les autres sorties du même bloc. Un bloc que rien n'atteint se trouve à côté du Début.
    const nextOf = new Map(blocks.map((block) => [block, [...new Set(block.dataset.next.split(" "))].map((id) => byId(`bloc-${id}`)).filter(Boolean)]));
    const parentsOf = (block) => blocks.filter((other) => nextOf.get(other).includes(block));
    const roots = blocks.filter((block) => parentsOf(block).length === 0);
    // Par où l'on est passé : d'un bloc à celui d'où l'on vient, et d'un bloc à la dernière suite prise.
    const [cameFrom, took] = [new Map(), new Map()];
    const parentOf = (block) => cameFrom.get(block) ?? parentsOf(block)[0];
    const beside = (block, by) => {
      const row = nextOf.get(parentOf(block)) ?? roots;
      return row[row.indexOf(block) + by];
    };
    const [ahead, behind] = drawing.dir === "rtl" ? ["ArrowLeft", "ArrowRight"] : ["ArrowRight", "ArrowLeft"];
    const moves = {
      [ahead]: (block) => took.get(block) ?? nextOf.get(block)[0],
      [behind]: parentOf,
      ArrowUp: (block) => beside(block, -1),
      ArrowDown: (block) => beside(block, 1),
      Home: () => blocks[0],
    };
    // Avec ce rôle, un lecteur d'écran laisse passer les flèches ; le nom d'un bloc est tout ce qu'il contient ; en choisir un
    // est l'affaire de `waqf-editeur.js`.
    stage.setAttribute("role", "application");
    stage.setAttribute("aria-describedby", "aide-toile");
    stage.removeAttribute("tabindex");
    const list = drawing.querySelector("ol");
    list.setAttribute("role", "listbox");
    list.setAttribute("aria-labelledby", stage.id);
    for (const block of blocks) {
      block.tabIndex = block === (byId(stop) ?? blocks[0]) ? 0 : -1;
      block.setAttribute("role", "option");
      block.setAttribute("aria-selected", "false");
    }
    drawing.addEventListener("focusin", ({ target }) => {
      for (const block of blocks) block.tabIndex = block === target ? 0 : -1;
      // À la souris, le bloc est déjà sous les yeux : le déplacer gênerait un glisser.
      if (target.matches(":focus-visible")) target.scrollIntoView({ block: "nearest", inline: "nearest" });
    });
    drawing.addEventListener("keydown", (event) => {
      const move = moves[event.key];
      if (!move || event.ctrlKey || event.metaKey || event.altKey || event.shiftKey) return;
      event.preventDefault();
      const from = event.target;
      const to = move(from);
      if (!to) return;
      // Retenir le lien suivi, ou, d'une sortie à sa voisine, le bloc qui les porte.
      if (event.key === behind) took.set(to, from);
      const sideways = event.key === "ArrowUp" || event.key === "ArrowDown";
      const parent = event.key === ahead ? from : sideways && parentOf(from);
      if (parent) {
        cameFrom.set(to, parent);
        took.set(parent, to);
      }
      to.focus({ preventScroll: true });
    });

    // Le bloc choisi s'il est visible, sinon le plus proche du milieu.
    remember = () => {
      stop = blocks.find((block) => block.tabIndex === 0)?.id;
      if (!stage.clientWidth) {
        place = null;
        return;
      }
      kept = zoom;
      const outer = stage.getBoundingClientRect();
      const [midX, midY] = [outer.x + outer.width / 2, outer.y + outer.height / 2];
      const near = blocks.map((block) => {
        const { x, y, width: w, height: h } = block.getBoundingClientRect();
        const shown = x < outer.right && x + w > outer.x && y < outer.bottom && y + h > outer.y;
        const chosen = shown && block.getAttribute("aria-selected") === "true";
        return { id: block.id, x: x - outer.x, y: y - outer.y, far: chosen ? -1 : Math.hypot(x + w / 2 - midX, y + h / 2 - midY) };
      });
      near.sort((a, b) => a.far - b.far);
      place = near;
    };
    // Le même bloc au même endroit de l'écran : après un geste, tout le tracé peut avoir bougé.
    const putBack = () => {
      const same = place?.find(({ id }) => byId(id));
      if (!same) return false;
      const [outer, now] = [stage.getBoundingClientRect(), byId(same.id).getBoundingClientRect()];
      stage.scrollBy(now.x - outer.x - same.x, now.y - outer.y - same.y);
      return true;
    };

    stage.addEventListener("scroll", showMap, { passive: true });
    // Première fois que le dessin est montré : tout de suite, ou en quittant la vue Plan.
    let opened = false;
    watching?.disconnect();
    watching = new ResizeObserver(() => {
      if (!stage.clientWidth) return;
      if (!opened) {
        opened = true;
        setZoom(kept ?? Math.max(OPENING, fitting()));
        if (!putBack()) {
          toStart();
          // Choisi dans la liste avant que le dessin n'existe.
          drawing.querySelector("[aria-selected=true]")?.scrollIntoView({ block: "nearest", inline: "nearest" });
        }
      }
      showMap();
    });
    watching.observe(stage);
  };
  document.addEventListener("waqf:avant", () => remember());
  document.addEventListener("waqf:dessin", mount);
  mount();
}
