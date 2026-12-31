// Dessin d'un parcours du bot (P5-T11, P5-T7f) : pose chaque bloc à la place calculée par le serveur (`web::bot_canvas`), puis
// déplacement, zoom, « Tout voir », mini-carte, et les flèches du clavier qui suivent les liens. La page défile pour de vrai
// (`#toile`) : molette, doigts et barres de défilement marchent sans rien écrire ici. Seule la place d'un bloc déplacé se garde, par
// `waqf-gestes.js`.
"use strict";
{
  const MIN = 0.25;
  const MAX = 2;
  const STEP = 1.25;
  // En dessous, un texte de 14 px ne se lit plus : `data-loin` n'en garde que l'essentiel, en grand.
  const FAR = 0.5;
  // « Tout voir » s'arrête là : plus petit, même l'essentiel ne se lit plus. La mini-carte montre le reste.
  const READABLE = 0.4;
  // Zoom d'ouverture au moins : un grand parcours s'ouvre sur son Début, lisible, plutôt qu'en entier.
  const OPENING = 0.9;
  // Place des outils et de la mini-carte, sous le dessin.
  const UNDER = 72;

  const byId = (id) => document.getElementById(id);
  // Gardés quand un geste remplace la page (`waqf-gestes.js`) : le zoom, et où se trouvait à l'écran le bloc que l'on regardait.
  let [kept, place, watching, stop] = [null, null, null, null];
  let [remember, follow, abandon, push, near] = [() => {}, () => {}, () => {}, () => {}, () => {}];
  // Blocs déplacés, en attente de la réponse du serveur : leur écart avec la place calculée, dans le sens de lecture, en pixels.
  const [GRID, NUDGE, FARTHEST] = [8, 40, 20_000];
  const wish = new Map();
  // Défilement au bord pendant un glisser : à quelle distance du bord, combien par milliseconde, et jusqu'où après le dessin.
  const [EDGE, PACE, BEYOND] = [28, 0.7, 240];
  // À quelle distance de la souris vient le « + » d'une flèche.
  const ASIDE = 26;
  // À quelle distance d'un bloc, en pixels de l'écran, celui que l'on glisse s'aligne sur lui.
  const REACH = 6;
  let [nudged, timer] = [null, null];
  // `moves` : `[bloc, écart voulu, écart d'avant]` ; `back` défera d'un seul « Annuler ».
  const hope = (moves) => {
    for (const [block, to] of moves) wish.set(block, to);
    return () => {
      for (const [block, to] of moves) if (wish.get(block) === to) wish.delete(block);
    };
  };
  const send = (id, moves, then) => {
    const written = (at) => moves.map((move) => `${move[0]}:${move[at].x}:${move[at].y}`).join(" ");
    const kept = hope(moves);
    document.dispatchEvent(new CustomEvent("waqf:geste", { detail: { id, body: { gesture: "place", places: written(1) }, back: { gesture: "place", places: written(2) }, kept, then, refused: () => "annuler" } }));
  };
  const flush = () => {
    clearTimeout(timer);
    const moves = nudged?.moves ?? [];
    nudged = null;
    const here = moves.filter(([block]) => byId(`bloc-${block}`));
    for (const move of moves) if (!here.includes(move)) wish.delete(move[0]);
    if (here.length) send(`bloc-${here[0][0]}`, here.map(([block, from]) => [block, wish.get(block), from]));
  };

  // Les flèches du panneau, pour qui ne peut ni glisser ni taper : le même pas que le clavier.
  document.addEventListener("click", ({ target }) => {
    const button = target.closest("[data-pousse]");
    const block = button && byId(`bloc-${button.dataset.de}`);
    if (block) push(block, button.dataset.pousse);
  });
  // « Annuler » arrive : ce déplacement est le dernier geste, il doit partir avant.
  document.addEventListener("waqf:recule", flush);
  document.addEventListener("focusout", ({ target }) => {
    if (target.matches("[data-pousse]")) flush();
  });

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
    const [movable, flip] = ["deplace" in drawing.dataset, drawing.dir === "rtl" ? -1 : 1];
    const idOf = (block) => block.id.slice("bloc-".length);
    // La place gardée ; et celle que l'on voit, ailleurs si elle aurait caché un autre bloc.
    const asked = (block) => wish.get(idOf(block)) ?? { x: Number(block.dataset.gx), y: Number(block.dataset.gy) };
    const offset = (block) => wish.get(idOf(block)) ?? { x: Number(block.dataset.dx), y: Number(block.dataset.dy) };
    const spot = (block) => {
      const { x, y } = offset(block);
      return [Number(block.dataset.x) + flip * (x - block.dataset.dx), Number(block.dataset.y) + y - block.dataset.dy];
    };
    // Un bloc d'un groupe (`waqf-groupe.js`) bouge avec les autres.
    const team = (block) => ("groupe" in block.dataset ? [block, ...blocks.filter((other) => other !== block && "groupe" in other.dataset)] : [block]);
    const lay = (block) => {
      const [x, y] = spot(block);
      [block.style.left, block.style.top] = [`${x}px`, `${y}px`];
    };
    const wires = drawing.querySelector(".liens");
    const curve = (x1, y1, x2, y2) => {
      const bend = flip * Math.max(44, Math.min(160, Math.abs(x2 - x1) / 2));
      return `M${x1} ${y1}C${x1 + bend} ${y1} ${x2 - bend} ${y2} ${x2} ${y2}`;
    };
    // Une flèche fait un trait et demi de large : une prise invisible, plus épaisse, la suit pour la souris et le doigt (P5-T18c).
    const grips = new Map(movable ? [...wires.querySelectorAll("[data-rang]")].map((wire) => {
      const grip = document.createElementNS("http://www.w3.org/2000/svg", "path");
      grip.setAttribute("d", wire.getAttribute("d"));
      Object.assign(grip.dataset, { priseDe: wire.dataset.de, priseRang: wire.dataset.rang });
      return [wire, grip];
    }) : []);
    wires.append(...grips.values());
    // Un bloc bouge : ses liens le suivent tout droit, comme le serveur les tracera (`web::bot_canvas`).
    const move = (block) => {
      lay(block);
      const id = idOf(block);
      for (const wire of wires.querySelectorAll(`[data-de="${id}"], [data-vers="${id}"]`)) {
        const [[x1, y1], [x2, y2]] = [wire.dataset.de, wire.dataset.vers].map((end) => spot(byId(`bloc-${end}`)));
        const wide = block.offsetWidth;
        const [start, end] = flip > 0 ? [x1 + wide, x2] : [x1, x2 + wide];
        const [from, to] = [y1 + Number(wire.dataset.depart), y2 + Number(wires.dataset.arrivee)];
        wire.setAttribute("d", curve(start, from, end, to));
        grips.get(wire)?.setAttribute("d", wire.getAttribute("d"));
      }
    };
    for (const block of blocks) {
      block.style.height = `${block.dataset.height}px`;
      lay(block);
    }
    follow = () => {
      for (const id of wish.keys()) if (byId(`bloc-${id}`)) move(byId(`bloc-${id}`));
    };
    follow();
    size(drawing, width, height);
    // Aux proportions du dessin.
    const small = Math.min(152 / width, 132 / height);
    size(map, Math.max(40, width * small), Math.max(24, height * small));
    drawing.dataset.pose = "";
    document.querySelector(".outils").hidden = false;

    // La partie visible du dessin, en pixels à 100 %.
    const seen = () => {
      const [outer, inner] = [stage.getBoundingClientRect(), drawing.getBoundingClientRect()];
      return { x: (outer.x - inner.x) / zoom, y: (outer.y - inner.y) / zoom, w: stage.clientWidth / zoom, h: stage.clientHeight / zoom };
    };
    // Le « + » d'une flèche, en son milieu visible : ajouter un bloc entre les deux qu'elle relie, sans rien défaire d'abord.
    if (grips.size) {
      const plus = document.createElement("span");
      [plus.className, plus.title] = ["bloc-plus lien-plus", drawing.querySelector(".bloc-plus")?.title ?? ""];
      plus.setAttribute("aria-hidden", "true");
      wires.after(plus);
      wires.addEventListener("pointerover", ({ target, clientX, clientY }) => {
        if (!target.dataset.priseDe || dragged || pulled) return;
        const inside = drawing.getBoundingClientRect();
        const wanted = [(clientX - inside.x) / zoom, (clientY - inside.y) / zoom];
        // Sur la flèche, juste à côté de la souris : à portée, sans couvrir l'endroit que l'on allait cliquer.
        const [long, away] = [target.getTotalLength(), ({ x, y }) => Math.abs(Math.hypot(x - wanted[0], y - wanted[1]) - ASIDE)];
        const count = Math.min(200, Math.ceil(long / 8));
        const points = Array.from({ length: count + 1 }, (_, i) => target.getPointAtLength((long * i) / count));
        const at = points.reduce((best, point) => (away(point) < away(best) ? point : best));
        Object.assign(plus.dataset, { ajoute: "", de: target.dataset.priseDe, rang: target.dataset.priseRang });
        [plus.style.left, plus.style.top] = [`${at.x - 10}px`, `${at.y - 10}px`];
        plus.dataset.montre = "";
      });
      drawing.addEventListener("pointerover", ({ target }) => {
        if (target !== plus && !target.dataset.priseDe) delete plus.dataset.montre;
      });
      stage.addEventListener("pointerover", ({ target }) => {
        if (target === stage || target === world) delete plus.dataset.montre;
      });
    }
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
    const fitting = () => Math.min(1, stage.clientWidth / width, (stage.clientHeight - UNDER) / height);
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
      world.style.translate = "";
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

    // Écrire sur un bloc vu de trop loin : le dessin s'approche d'abord de lui.
    near = (block) => {
      if (zoom < OPENING) {
        const { x, y, width: w, height: h } = block.getBoundingClientRect();
        setZoom(1, x + w / 2, y + h / 2);
      }
      block.scrollIntoView({ block: "nearest", inline: "nearest" });
    };

    byId("zoom-in").addEventListener("click", () => setZoom(zoom * STEP));
    byId("zoom-out").addEventListener("click", () => setZoom(zoom / STEP));
    byId("zoom-fit").addEventListener("click", () => {
      setZoom(Math.max(READABLE, fitting()));
      toStart();
    });
    // Ctrl et molette, ou pincer sur un pavé tactile ; la molette seule fait défiler.
    stage.addEventListener("wheel", (event) => {
      if (!event.ctrlKey && !event.metaKey) return;
      event.preventDefault();
      if (dragged || pulled) return;
      const turn = Math.max(-50, Math.min(50, event.deltaY));
      setZoom(zoom * Math.exp(-turn / 200), event.clientX, event.clientY);
    }, { passive: false });

    // Glisser à la souris ; au doigt, le défilement du navigateur suffit.
    const onScrollbar = (event) => event.offsetX > stage.clientWidth || event.offsetY > stage.clientHeight;
    let [held, dragged, pulled] = [null, null, null];
    const within = (n) => Math.max(-FARTHEST, Math.min(FARTHEST, n));
    const step = (n) => Math.round(n / GRID) * GRID;
    // Où s'aligner : le bord le plus proche de `wanted` parmi ceux des autres blocs ; `undefined` : aucun assez près.
    const nearest = (edges, wanted) => edges.filter((edge) => Math.abs(edge - wanted) <= REACH / zoom).sort((a, b) => Math.abs(a - wanted) - Math.abs(b - wanted))[0];
    // Un trait d'un bloc à l'autre, le long du bord qu'ils partagent.
    const guide = (block, [column, row]) => {
      const line = wires.querySelector("[data-guide]") ?? document.createElementNS("http://www.w3.org/2000/svg", "path");
      const shared = (rank, edge) => [spot(block), ...dragged.others.map(({ at }) => at)].filter((at) => at[rank] === edge);
      const [wide, tall] = [block.offsetWidth, block.offsetHeight];
      const side = flip > 0 ? 0 : wide;
      const down = column === undefined ? [] : shared(0, column).map(([, y]) => y);
      const across = row === undefined ? [] : shared(1, row).map(([x]) => x);
      line.dataset.guide = "";
      line.setAttribute("d", (down.length ? `M${column + side} ${Math.min(...down) - 16}V${Math.max(...down) + tall + 16}` : "") + (across.length ? `M${Math.min(...across) - 16} ${row}H${Math.max(...across) + wide + 16}` : ""));
      wires.append(line);
    };
    stage.addEventListener("pointerdown", (event) => {
      if (event.button !== 0 || event.pointerType !== "mouse" || (event.target === stage && onScrollbar(event))) return;
      const block = movable && event.target.closest(".bloc");
      const plus = block && event.target.closest("[data-ajoute]");
      if (plus) {
        // Le « + » disparaît quand la souris quitte le bloc : sa place se lit maintenant.
        const [at, inside] = [plus.getBoundingClientRect(), drawing.getBoundingClientRect()];
        // Un clic qui tremble sur le « + » reste un clic : le lien ne commence qu'en le quittant.
        const from = [spot(block)[0] + (flip > 0 ? block.offsetWidth : 0), (at.y + at.height / 2 - inside.y) / zoom];
        pulled = { block, plus, from, at, start: [event.clientX, event.clientY] };
        return;
      }
      if (block) {
        flush();
        const all = team(block).map((one) => ({ block: one, id: idOf(one), seen: offset(one), from: asked(one), before: wish.get(idOf(one)) }));
        // Les autres ne bougent pas pendant ce temps : le bord de chacun, une fois.
        const others = blocks.filter((other) => !all.some(({ block: one }) => one === other)).map((other) => ({ at: spot(other) }));
        dragged = { all, others, from: spot(block), start: [event.clientX, event.clientY], x: event.clientX + stage.scrollLeft, y: event.clientY + stage.scrollTop };
        return;
      }
      held = [event.clientX + stage.scrollLeft, event.clientY + stage.scrollTop];
    });
    const drag = (event) => {
      const [x, y] = [event.clientX + stage.scrollLeft - dragged.x, event.clientY + stage.scrollTop - dragged.y];
      if (!stage.hasPointerCapture(event.pointerId)) {
        if (event.buttons === 0) dragged = null;
        if (!dragged || Math.hypot(x, y) < 4) return;
        stage.setPointerCapture(event.pointerId);
        stage.dataset.tire = "";
        dragged.moved = true;
        for (const { block } of dragged.all) block.dataset.tire = "";
      }
      // Le bloc tenu revient sur la grille. Le même pas pour tous : ils gardent leur place les uns par rapport aux autres.
      const { all, others, from } = dragged;
      const [{ seen }] = all;
      const [column, row] = [nearest(others.map(({ at }) => at[0]), from[0] + x / zoom), nearest(others.map(({ at }) => at[1]), from[1] + y / zoom)];
      const right = column === undefined ? step(seen.x + (flip * x) / zoom) - seen.x : flip * (column - from[0]);
      const down = row === undefined ? step(seen.y + y / zoom) - seen.y : row - from[1];
      for (const { id, seen: at } of all) wish.set(id, { x: within(at.x + right), y: within(at.y + down) });
      for (const { block } of all) move(block);
      guide(all[0].block, [column, row]);
    };
    // Glisser le « + » d'une sortie jusqu'à un bloc la relie (P5-T7g) ; où elle peut mener, `waqf-blocs.js` le sait déjà. Rien n'est
    // demandé si on lâche ailleurs.
    const pull = (event) => {
      const { block, plus } = pulled;
      const inside = drawing.getBoundingClientRect();
      const [x, y] = [(event.clientX - inside.x) / zoom, (event.clientY - inside.y) / zoom];
      if (!pulled.wire) {
        if (event.buttons === 0) pulled = null;
        if (!pulled) return;
        const { left, right, top, bottom } = pulled.at;
        if (event.clientX >= left && event.clientX <= right && event.clientY >= top && event.clientY <= bottom) return;
        pulled.wire = document.createElementNS("http://www.w3.org/2000/svg", "path");
        pulled.wire.dataset.neuf = "";
        document.dispatchEvent(new CustomEvent("waqf:relier", { detail: { ...plus.dataset, offer: (ids) => { pulled.ids = ids; } } }));
        for (const other of blocks) other.toggleAttribute("data-refuse", other !== block && !pulled.ids.includes(idOf(other)));
        wires.append(pulled.wire);
        stage.setPointerCapture(event.pointerId);
        stage.dataset.tire = "";
      }
      const under = document.elementFromPoint(event.clientX, event.clientY)?.closest(".bloc:not([data-refuse])") ?? null;
      const over = under === block ? null : under;
      if (over !== pulled.over) {
        pulled.over?.removeAttribute("data-vise");
        over?.setAttribute("data-vise", "");
        pulled.over = over;
      }
      const [[x1, y1], x2, y2] = [pulled.from, over ? spot(over)[0] + (flip > 0 ? 0 : over.offsetWidth) : x, over ? spot(over)[1] + Number(wires.dataset.arrivee) : y];
      pulled.wire.setAttribute("d", curve(x1, y1, x2, y2));
    };
    const plug = (keep) => {
      const [{ wire, over, plus }, there] = [pulled, blocks];
      pulled = null;
      if (!wire) return;
      wire.remove();
      for (const block of there) for (const name of ["data-refuse", "data-vise"]) block.removeAttribute(name);
      if (keep && over) document.dispatchEvent(new CustomEvent("waqf:relier", { detail: { ...plus.dataset, vers: idOf(over) } }));
    };
    // Près d'un bord, le dessin défile vers lui tant que l'on tient un bloc ou un lien.
    let [last, rolling, then] = [null, 0, 0];
    const holding = () => last && (dragged || pulled) && stage.hasPointerCapture(last.pointerId);
    const roll = (now) => {
      rolling = 0;
      if (!holding()) return;
      const [outer, { start }] = [stage.getBoundingClientRect(), dragged ?? pulled];
      const stride = Math.round(PACE * Math.min(32, now - then));
      then = now;
      // Vers le bord que l'on approche seulement : un bloc pris tout près et ramené vers le milieu ne fait rien défiler.
      const push = (at, began, from, to) => (at < from + EDGE && at < began ? -1 : at > to - EDGE && at > began ? 1 : 0);
      const [x, y] = [push(last.clientX, start[0], outer.left, outer.right), push(last.clientY, start[1], outer.top, outer.bottom)];
      if (!x && !y) return;
      // Un bloc tenu hors du dessin l'agrandit : on s'arrête un peu après son bord.
      const [farX, farY] = [world.offsetWidth - stage.clientWidth + BEYOND, world.offsetHeight - stage.clientHeight + BEYOND];
      stage.scrollBy(x > 0 && stage.scrollLeft >= farX ? 0 : x * stride, y > 0 && stage.scrollTop >= farY ? 0 : y * stride);
      rolling = requestAnimationFrame(roll);
    };
    // Posé, ou remis d'où il vient par Échap.
    const release = (keep) => {
      if (!dragged) return;
      const { all, moved } = dragged;
      dragged = null;
      wires.querySelector("[data-guide]")?.remove();
      if (!moved) return;
      for (const { block } of all) delete block.dataset.tire;
      const gone = all.map(({ block, id, from }) => [id, offset(block), from]);
      if (keep && all.some(({ seen: at }, i) => gone[i][1].x !== at.x || gone[i][1].y !== at.y)) {
        send(all[0].block.id, gone);
        return;
      }
      for (const { id, before } of all) {
        if (before) wish.set(id, before);
        else wish.delete(id);
      }
      for (const { block } of all) move(block);
    };
    // La page va être remplacée : ce que l'on tenait n'y sera plus.
    abandon = () => {
      if (pulled) plug(false);
      release(false);
    };
    stage.addEventListener("keydown", (event) => {
      if (event.key !== "Escape" || !(dragged || pulled)) return;
      event.stopPropagation();
      if (pulled) plug(false);
      release(false);
      delete stage.dataset.tire;
    });
    stage.addEventListener("pointermove", (event) => {
      if (dragged || pulled) {
        (dragged ? drag : pull)(event);
        last = event;
        if (rolling) return;
        then = performance.now();
        rolling = requestAnimationFrame(roll);
        return;
      }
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
    // Seul un vrai relâchement pose ou relie ; interrompu par le système, le geste est abandonné.
    const drop = ({ type }) => {
      const keep = type === "pointerup";
      if (pulled) plug(keep);
      release(keep);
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
    if (movable) list.setAttribute("aria-multiselectable", "true");
    for (const block of blocks) {
      block.tabIndex = block === (byId(stop) ?? blocks[0]) ? 0 : -1;
      block.setAttribute("role", "option");
      block.setAttribute("aria-selected", "false");
    }
    // L'aide du clavier prend plus ou moins de lignes selon la largeur et la langue : le bloc s'arrête au-dessus d'elle.
    const uncover = (block) => {
      stage.style.scrollPaddingBlockEnd = `${stage.getBoundingClientRect().bottom - document.querySelector(".outils").getBoundingClientRect().top + 16}px`;
      block.scrollIntoView({ block: "nearest", inline: "nearest" });
    };
    drawing.addEventListener("focusin", ({ target }) => {
      for (const block of blocks) block.tabIndex = block === target ? 0 : -1;
      // À la souris, le bloc est déjà sous les yeux : le déplacer gênerait un glisser.
      if (target.matches(":focus-visible")) uncover(target);
    });
    // Alt et une flèche : le bloc lui-même bouge, d'une case ; il part quand la main s'arrête.
    const sides = { ArrowLeft: [-flip, 0], ArrowRight: [flip, 0], ArrowUp: [0, -1], ArrowDown: [0, 1] };
    push = (block, key) => {
      const side = sides[key];
      const all = team(block);
      const who = all.map(idOf).join(" ");
      if (nudged?.who !== who) {
        flush();
        nudged = { who, moves: all.map((one) => [idOf(one), asked(one)]) };
      }
      for (const one of all) {
        const from = asked(one);
        wish.set(idOf(one), { x: within(from.x + side[0] * NUDGE), y: within(from.y + side[1] * NUDGE) });
      }
      for (const one of all) move(one);
      uncover(block);
      clearTimeout(timer);
      timer = setTimeout(flush, 600);
    };
    drawing.addEventListener("keydown", (event) => {
      const side = event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey && event.key in sides;
      const block = event.target.closest(".bloc");
      if (!movable || !side || !block) {
        if (event.key !== "Alt") flush();
        return;
      }
      event.preventDefault();
      push(block, event.key);
    });
    drawing.addEventListener("focusout", flush);
    byId("ranger")?.addEventListener("click", () => {
      flush();
      const moved = blocks.filter((block) => asked(block).x || asked(block).y);
      if (moved.length) send("ranger", moved.map((block) => [idOf(block), { x: 0, y: 0 }, asked(block)]), (calm) => {
        if (calm) byId("zoom-fit").focus();
      });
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
      const seen = blocks.map((block) => {
        const { x, y, width: w, height: h } = block.getBoundingClientRect();
        const shown = x < outer.right && x + w > outer.x && y < outer.bottom && y + h > outer.y;
        const chosen = shown && block.getAttribute("aria-selected") === "true";
        return { id: block.id, x: x - outer.x, y: y - outer.y, far: chosen ? -1 : Math.hypot(x + w / 2 - midX, y + h / 2 - midY) };
      });
      seen.sort((a, b) => a.far - b.far);
      place = seen;
    };
    // Le même bloc au même endroit de l'écran : après un geste, tout le tracé peut avoir bougé.
    const putBack = () => {
      const same = place?.find(({ id }) => byId(id));
      if (!same) return false;
      const [outer, now] = [stage.getBoundingClientRect(), byId(same.id).getBoundingClientRect()];
      stage.scrollBy(now.x - outer.x - same.x, now.y - outer.y - same.y);
      // Un dessin plus petit que l'écran ne défile pas, il se centre : il glisse d'autant, sans jamais sortir de l'écran.
      const [got, all] = [byId(same.id).getBoundingClientRect(), world.getBoundingClientRect()];
      const slide = (by, room) => Math.max(-Math.max(0, room), Math.min(Math.max(0, room), by));
      const x = slide(same.x - got.x + outer.x, (stage.clientWidth - all.width) / 2);
      const y = slide(same.y - got.y + outer.y, (stage.clientHeight - all.height) / 2);
      world.style.translate = `${x}px ${y}px`;
      return true;
    };

    stage.addEventListener("scroll", () => {
      showMap();
      // À la molette ou au bord, ce que l'on tient reste sous la souris.
      if (holding()) (dragged ? drag : pull)(last);
    }, { passive: true });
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
      // Le bouton ne promet pas de tout montrer quand rien ne se lirait.
      const fit = byId("zoom-fit");
      fit.textContent = fitting() < READABLE ? fit.dataset.large : fit.dataset.tout;
      showMap();
    });
    watching.observe(stage);
  };
  document.addEventListener("waqf:avant", () => {
    abandon();
    remember();
  });
  document.addEventListener("waqf:dessin", mount);
  document.addEventListener("waqf:lisible", ({ detail }) => near(detail));
  // « Annuler » rend des places : les blocs y vont tout de suite, sans attendre la réponse.
  document.addEventListener("waqf:places", ({ detail }) => {
    detail.kept = hope(detail.body.places.split(" ").map((one) => {
      const [block, x, y] = one.split(":");
      return [block, { x: Number(x), y: Number(y) }];
    }));
    follow();
  });
  mount();
}
