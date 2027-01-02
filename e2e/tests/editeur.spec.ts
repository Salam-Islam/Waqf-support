// P5-T11 : le dessin du bot (`/bot`) dans un vrai navigateur, sous la CSP du site : blocs posés à leur place, liens en face de
// leur sortie, zoom, « Tout voir », déplacement à la souris et au clavier, mini-carte ; bot d'exemple puis 150 blocs.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000e5";
const token = randomBytes(32);

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

test.describe.configure({ mode: "serial" });

test.beforeAll(() => {
  sql(`INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'dessin@example.org', 'Dessin', 'agent');
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');`);
});

test.beforeEach(async ({ context }) => {
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" }]);
});

const speak = (context: BrowserContext, lang: string) =>
  context.addCookies([{ name: "__Host-waqf-lang", value: lang, url: "https://localhost:8081", secure: true }]);

function listen(page: Page) {
  const problems: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (error) => problems.push(String(error)));
  return problems;
}

const box = async (page: Page, selector: string) => (await page.locator(selector).boundingBox())!;
const zoom = (page: Page) => page.locator("#zoom").textContent().then((text) => Number.parseInt(text!, 10) / 100);
/** Un geste enregistré remplace le dessin : le bloc n'a alors un instant pas de place. À lire avec `expect.poll` après un geste. */
const inside = async (page: Page, selector: string) => {
  const [a, b] = [await page.locator("#toile").boundingBox(), await page.locator(selector).boundingBox()];
  return !!a && !!b && b.x >= a.x - 1 && b.y >= a.y - 1 && b.x + b.width <= a.x + a.width + 1 && b.y + b.height <= a.y + a.height + 1;
};

/** Chaque lien part du bord d'un bloc, en face d'une ligne, et arrive au bord d'un autre. */
const loose = (page: Page) => page.evaluate(() => {
  const near = (a: number, b: number) => Math.abs(a - b) < 2;
  const scale = document.querySelector<HTMLElement>("#dessin")!.getBoundingClientRect().width / Number(document.querySelector<HTMLElement>("#dessin")!.dataset.width);
  const rects = (selector: string) => [...document.querySelectorAll(selector)].map((e) => e.getBoundingClientRect());
  const [heads, rows] = [rects(".bloc-tete"), rects(".bloc li")];
  const ends = (list: DOMRect[], x: number, y: number) => list.some((r) => near(y, r.y + r.height / 2) && (near(x, r.left) || near(x, r.right)));
  return [...document.querySelectorAll<SVGPathElement>(".liens path")].filter((p) => {
    const at = p.getScreenCTM()!;
    const [from, to] = [p.getPointAtLength(0), p.getPointAtLength(p.getTotalLength())].map((q) => q.matrixTransform(at));
    return !(ends([...heads, ...rows], from.x, from.y) && ends(heads, to.x, to.y));
  }).length + (scale > 0 ? 0 : 1);
});

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`editeur-${name}.png`) });
}

async function drawn(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const problems = listen(page);
  await speak(context, lang);
  for (const [width, height] of [[1440, 900], [390, 740]] as const) {
    for (const colorScheme of ["light", "dark"] as const) {
      await page.setViewportSize({ width, height });
      await page.emulateMedia({ colorScheme });
      await page.goto("/bot?version=example");
      await expect(page.locator("html")).toHaveAttribute("dir", lang === "ar" ? "rtl" : "ltr");
      // Sous 60 rem, la liste s'ouvre d'office.
      await page.locator("[data-vue=dessin]").click();
      await expect.poll(() => inside(page, "#bloc-1"), "le Début est visible à l'ouverture").toBe(true);
      expect(await zoom(page)).toBeGreaterThanOrEqual(0.75);
      expect(await loose(page)).toBe(0);
      const [start, next] = [await box(page, "#bloc-1"), await box(page, "#bloc-2")];
      expect(next.x > start.x).toBe(lang === "fr");
      await look(page, info, `${lang}-${width}-${colorScheme}`);
    }
  }
  expect(problems).toEqual([]);
}

test("ac_p5_t11_example_drawn_fr_e2e", ({ page, context }, info) => drawn(page, context, info, "fr"));
test("ac_p5_t11_example_drawn_ar_e2e", ({ page, context }, info) => drawn(page, context, info, "ar"));

test("ac_p5_t11_zoom_move_and_map_e2e", async ({ page }, info) => {
  const problems = listen(page);
  await page.goto("/bot?version=example");
  const stage = await box(page, "#toile");
  const [x, y] = [stage.x + 500, stage.y + 300];

  // Le point sous la souris ne bouge pas quand on zoome dessus.
  await page.mouse.move(x, y);
  const under = () => page.evaluate(([x, y]) => {
    const drawing = document.querySelector<HTMLElement>("#dessin")!;
    const [r, w] = [drawing.getBoundingClientRect(), Number(drawing.dataset.width)];
    return [(x! - r.x) * w / r.width, (y! - r.y) * w / r.width];
  }, [x, y]);
  // La molette seule fait défiler : elle ne zoome qu'avec Ctrl.
  const untouched = await zoom(page);
  await page.mouse.wheel(0, -40);
  await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  expect(await zoom(page)).toBe(untouched);
  const [before, size] = [await under(), await zoom(page)];
  await page.keyboard.down("Control");
  await page.mouse.wheel(0, -40);
  await page.mouse.wheel(0, -40);
  await page.keyboard.up("Control");
  await expect.poll(() => zoom(page)).toBeGreaterThan(size * 1.4);
  const after = await under();
  expect(Math.hypot(after[0]! - before[0]!, after[1]! - before[1]!)).toBeLessThan(3);

  // Glisser : le dessin suit la souris, sans rien sélectionner.
  const held = await box(page, "#bloc-2");
  await page.mouse.down();
  await page.mouse.move(x - 120, y - 30, { steps: 4 });
  await page.mouse.up();
  const moved = await box(page, "#bloc-2");
  expect(Math.hypot(moved.x - held.x + 120, moved.y - held.y + 30)).toBeLessThan(2);
  await page.mouse.move(x, y);
  expect((await box(page, "#bloc-2")).x).toBeCloseTo(moved.x, 0);

  // Bornes, dites par le bouton éteint, qui garde le clavier et ne fait plus rien.
  const out = page.getByRole("button", { name: "Dézoomer" });
  while (await out.isEnabled()) await out.click();
  await expect(out).toBeFocused();
  await page.keyboard.press("Enter");
  expect(await zoom(page)).toBe(0.25);
  await expect(page.locator("#dessin")).toHaveAttribute("data-loin");
  await look(page, info, "loin");
  const into = page.getByRole("button", { name: "Zoomer", exact: true });
  while (await into.isEnabled()) await into.click();
  expect(await zoom(page)).toBe(2);

  // La carte mène où l'on clique ; elle s'efface quand tout est visible.
  const map = page.locator("#mini-carte");
  const last = await box(page, "#mini-carte rect:nth-last-child(2)");
  await page.mouse.click(last.x + last.width / 2, last.y + last.height / 2);
  const target = await page.locator(".bloc").last().getAttribute("id");
  await expect.poll(async () => {
    const [a, b] = [await box(page, "#toile"), await box(page, `#${target}`)];
    return b.x < a.x + a.width && b.x + b.width > a.x && b.y < a.y + a.height && b.y + b.height > a.y;
  }).toBe(true);
  await page.setViewportSize({ width: 2400, height: 1600 });
  await page.getByRole("button", { name: "Tout voir" }).click();
  for (const block of await page.locator(".bloc").all()) expect(await inside(page, `#${await block.getAttribute("id")}`)).toBe(true);
  await expect(map).toBeHidden();
  expect(problems).toEqual([]);
});

/** Le bloc qui a le clavier après chaque touche ; il est toujours sous les yeux. */
async function walk(page: Page, keys: string[]) {
  const seen: string[] = [];
  for (const key of keys) {
    await page.keyboard.press(key);
    const id = await page.evaluate(() => document.activeElement!.id);
    expect(await inside(page, `#${id}`), `${id} est visible`).toBe(true);
    // Ni la mini-carte ni la barre ne le recouvrent.
    const covered = await page.evaluate(() => {
      const [block, r] = [document.activeElement!, document.activeElement!.getBoundingClientRect()];
      return [[r.left + 4, r.top + 4], [r.right - 4, r.top + 4], [r.left + 4, r.bottom - 4], [r.right - 4, r.bottom - 4]].some(([x, y]) => !block.contains(document.elementFromPoint(x!, y!)));
    });
    expect(covered, `${id} est découvert`).toBe(false);
    seen.push(id.replace("bloc-", ""));
  }
  return seen.join(" ");
}

// Deux boutons mènent au bloc 3, un nulle part, un au bloc 4 ; tout finit au bloc 6. Rien ne mène au 7.
const linked = [
  { id: 1, type: "start", next: 2 },
  { id: 2, type: "buttons", text: { fr: "Quel souci ?" }, buttons: [{ label: { fr: "Accès" }, next: 3 }, { label: { fr: "Encore" }, next: 3 }, { label: { fr: "Vide" }, next: null }, { label: { fr: "Autre" }, next: 4 }] },
  { id: 3, type: "message", text: { fr: "Un instant." }, next: 5 },
  { id: 4, type: "message", text: { fr: "Bien reçu." }, next: 5 },
  { id: 5, type: "message", text: { fr: "Merci." }, next: 6 },
  { id: 6, type: "team" },
  { id: 7, type: "message", text: { fr: "Oublié." }, next: null },
];

test("ac_p5_t11_keyboard_follows_links_e2e", async ({ page, context }, info) => {
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Clavier", kind: "default", blocks: linked }], responses: [] });
  sql(`INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 2, $plan$${plan}$plan$, '${agent}', now());`);
  const problems = listen(page);
  try {
    // Fenêtre étroite : chaque bloc atteint doit venir sous les yeux.
    // 500 px de haut : à 460, la navigation étirait la page à 492 ; plus courte depuis P1-T26, elle n'agrandit plus la toile.
    await page.setViewportSize({ width: 980, height: 500 });
    for (const [lang, ahead, back] of [["fr", "ArrowRight", "ArrowLeft"], ["ar", "ArrowLeft", "ArrowRight"]] as const) {
      await speak(context, lang);
      await page.goto("/bot");
      await page.locator("#bloc-1").focus();
      // Deux boutons vers le même bloc comptent pour un ; sans suite, on reste.
      expect(await walk(page, [ahead, ahead, "ArrowUp", "ArrowDown", "ArrowDown", ahead, ahead, ahead])).toBe("2 3 3 4 4 5 6 6");
      // Le retour reprend le chemin suivi, et l'aller aussi.
      expect(await walk(page, [back, back, back, ahead, back, back, back])).toBe("5 4 2 4 2 1 1");
      expect(await walk(page, ["ArrowDown", "ArrowDown", "Home"])).toBe("7 7 1");
      expect(await walk(page, [`Control+${ahead}`, `Shift+${ahead}`])).toBe("1 1");
    }
    await speak(context, "fr");
    await page.goto("/bot");
    // Un seul arrêt de tabulation, là où l'on était.
    await page.locator("#bloc-2").click();
    await page.keyboard.press("Tab");
    await expect(page.getByRole("button", { name: "Dézoomer" })).toBeFocused();
    await page.keyboard.press("Shift+Tab");
    await expect(page.locator("#bloc-2")).toBeFocused();
    // Les touches ne couvrent plus le dessin : « ? » les montre (P5-T18b).
    await page.keyboard.press("?");
    await expect(page.getByRole("dialog", { name: "Touches et gestes" })).toBeVisible();
    await look(page, info, "touches");
    await page.keyboard.press("Escape");
    await expect(page.locator("#bloc-2")).toBeFocused();
    // Le nom d'un bloc dit tout ce qu'il montre, et où il mène.
    await expect(page.locator("#bloc-1")).toHaveAccessibleName("Début mène à Boutons : Quel souci ?");
    await expect(page.locator("#bloc-2")).toHaveAccessibleName(/^Boutons Quel souci \? À corriger : Une sortie ne mène nulle part \+2 Accès : mène à Message : Un instant\. .* Vide : à relier Autre : mène à Message : Bien reçu\.$/);
    await expect(page.getByRole("application", { name: "Dessin du parcours" })).toBeVisible();
    await look(page, info, "clavier");
    expect(problems).toEqual([]);
  } finally {
    sql("DELETE FROM bot_draft;");
  }
});

/** Le parcours fait de ces blocs, le temps de `body`. */
async function withFlow(blocks: unknown[], body: () => Promise<void>) {
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Essai", kind: "default", blocks }], responses: [] });
  sql(`INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 2, $plan$${plan}$plan$, '${agent}', now());`);
  try {
    await body();
  } finally {
    // L'agent modifie le bot (P2-T39) : un bloc glissé garde sa place, que le parcours suivant ne doit pas reprendre.
    sql("DELETE FROM bot_layout; DELETE FROM bot_notes; DELETE FROM bot_draft_ops; DELETE FROM bot_draft;");
  }
}

test("ac_p5_t5_chosen_block_opens_its_panel_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  await withFlow(linked, async () => {
    for (const [lang, close] of [["fr", "Fermer"], ["ar", "إغلاق"]] as const) {
      await speak(context, lang);
      await page.goto("/bot");
      const panel = page.locator("#reglage");
      await expect(panel).toBeHidden();
      // Glisser ne choisit rien ; un clic ouvre le panneau et laisse le clavier sur le bloc.
      const at = await box(page, "#bloc-3");
      await page.mouse.move(at.x + 20, at.y + 20);
      await page.mouse.down();
      await page.mouse.move(at.x + 60, at.y + 50, { steps: 3 });
      await page.mouse.up();
      await expect(panel).toBeHidden();
      await page.locator("#bloc-2").click();
      await expect(page.locator("#fiche-2")).toBeVisible();
      await expect(page.locator("#bloc-2")).toBeFocused();
      await expect(page.locator("#bloc-2")).toHaveAttribute("aria-selected", "true");
      await expect.poll(() => inside(page, "#bloc-2"), "le bloc choisi reste visible à côté du panneau").toBe(true);
      await look(page, info, `panneau-${lang}`);
      // Échap ferme aussi depuis le bloc.
      await page.keyboard.press("Escape");
      await expect(panel).toBeHidden();
      await expect(page.locator("#bloc-2")).toBeFocused();
      await page.locator("#bloc-2").click();
      // D'un bloc à son voisin, puis retour sur le dessin.
      await panel.locator("#fiche-2 [data-vers='4']").click();
      await expect(page.locator("#fiche-4")).toBeFocused();
      await expect(page.locator("#fiche-2")).toBeHidden();
      await page.keyboard.press("Escape");
      await expect(panel).toBeHidden();
      await expect(page.locator("#bloc-4")).toBeFocused();
      for (const key of ["Enter", "Space"]) {
        await page.keyboard.press(key);
        await expect(page.locator("#fiche-4")).toBeFocused();
        await page.getByRole("button", { name: close, exact: true }).click();
        await expect(page.locator("#bloc-4")).toBeFocused();
      }
      await expect(page.locator(".bloc[aria-selected=true]")).toHaveCount(1);
    }
    // Petit écran : le panneau remplace le dessin, le clavier le suit, et Échap ramène au bloc.
    await speak(context, "fr");
    await page.setViewportSize({ width: 390, height: 760 });
    await page.goto("/bot");
    await page.locator("[data-vue=dessin]").click();
    await page.locator("#bloc-1").click();
    await expect(page.locator("#toile")).toBeHidden();
    await expect(page.locator("#fiche-1")).toBeFocused();
    await look(page, info, "panneau-390");
    await page.keyboard.press("Escape");
    await expect(page.locator("#bloc-1")).toBeFocused();
  });
  expect(problems).toEqual([]);
});

test("ac_p5_t5_plan_at_the_keyboard_and_on_a_phone_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const row = (id: number) => page.locator(`#plan [data-bloc="${id}"][data-montre]`).first();
  const press = async (...keys: string[]) => {
    for (const key of keys) await page.keyboard.press(key);
  };
  await withFlow(linked, async () => {
    for (const [lang, ahead, back, list] of [["fr", "ArrowRight", "ArrowLeft", "Liste"], ["ar", "ArrowLeft", "ArrowRight", "القائمة"]] as const) {
      await speak(context, lang);
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto("/bot");
      await expect(page.locator("#plan")).toBeHidden();
      await page.getByRole("button", { name: list, exact: true }).click();
      await expect(page.locator(".canevas")).toBeHidden();
      await look(page, info, `plan-${lang}`);
      // Un seul arrêt de tabulation ; vers l'avant, le premier dedans ; vers l'arrière, ce qui contient.
      // Après elle, « Aperçu ».
      await press("Tab", "Tab");
      await expect(row(1)).toBeFocused();
      await press(ahead, "ArrowDown", ahead, ahead);
      await expect(row(3)).toBeFocused();
      await press(back, back);
      await expect(row(2)).toBeFocused();
      await press("End");
      await expect(row(7)).toBeFocused();
      await press("ArrowDown", "Home", "ArrowUp");
      await expect(row(1)).toBeFocused();
      await press("ArrowDown", "Enter");
      await expect(page.locator("#fiche-2")).toBeFocused();
      await expect(row(2)).toHaveAttribute("aria-selected", "true");
      await press("Escape");
      await expect(row(2)).toBeFocused();
      await page.reload();
      await expect(page.locator("#plan"), "le choix est gardé").toBeVisible();
      // Un téléphone ouvre la liste d'office, une zone à la fois, sans rien qui dépasse.
      await page.evaluate(() => localStorage.clear());
      await page.setViewportSize({ width: 320, height: 700 });
      await page.reload();
      await expect(page.locator("#plan")).toBeVisible();
      await look(page, info, `plan-${lang}-320`);
      await row(4).click();
      await expect(page.locator("#fiche-4")).toBeFocused();
      await expect(page.locator("#plan")).toBeHidden();
      await look(page, info, `panneau-${lang}-320`);
      await page.locator("#reglage-ferme").click();
      await expect(row(4)).toBeFocused();
      // Le dessin, jamais montré jusqu'ici, s'ouvre quand même lisible.
      await page.locator("[data-vue=dessin]").click();
      await expect.poll(() => zoom(page)).toBe(0.9);
      await expect.poll(() => inside(page, "#bloc-4"), "le bloc choisi en liste").toBe(true);
      await page.evaluate(() => localStorage.clear());
    }
  });
  expect(problems).toEqual([]);
});

test("ac_p5_t5_search_in_every_language_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const texts = [
    { id: 7, type: "message", text: { fr: "Écran éteint", ar: "شَاشَةٌ سوداء" }, next: null },
    { id: 8, type: "message", text: { fr: "Un écran" }, next: null },
  ];
  await withFlow([...linked.slice(0, 6), ...texts], async () => {
    await speak(context, "fr");
    await page.goto("/bot");
    const field = page.getByRole("searchbox", { name: "Chercher dans ce parcours" });
    const said = page.locator("#bot-trouve");
    await field.fill("ECRAN");
    await expect(said).toHaveText("Blocs trouvés : 2");
    await expect(page.locator(".bloc:not([data-hors])")).toHaveCount(2);
    // Entrée passe au suivant, le clavier reste dans le champ.
    for (const [id, says] of [[7, "1/2, Message : Écran éteint"], [8, "2/2, Message : Un écran"], [7, "1/2, Message : Écran éteint"]] as const) {
      await field.press("Enter");
      await expect(said).toHaveText(`Blocs trouvés : ${says}`);
      await expect(page.locator(`#fiche-${id}`)).toBeVisible();
      await expect(field).toBeFocused();
    }
    await look(page, info, "recherche");
    // Sur un petit écran aussi, où le panneau remplace le dessin.
    await page.setViewportSize({ width: 390, height: 760 });
    await field.press("Enter");
    await expect(page.locator("#fiche-8")).toBeVisible();
    await expect(field).toBeFocused();
    // Chercher de nouveau referme le panneau, qui cacherait ce qu'on trouve.
    await field.fill("oui");
    await expect(said).toHaveText("Aucun bloc trouvé");
    await expect(page.locator("#toile")).toBeVisible();
    await page.setViewportSize({ width: 1440, height: 900 });
    // Le bloc choisi n'est plus dans la liste : « Fermer » ramène au champ.
    await page.locator("[data-vue=plan]").click();
    await field.fill("equipe");
    await expect(said).toHaveText("Blocs trouvés : 1");
    await field.press("Enter");
    await field.fill("ecran");
    await page.locator("#reglage-ferme").click();
    await expect(field).toBeFocused();
    await page.locator("[data-vue=dessin]").click();
    // Sans voyelles brèves, dans une autre langue que celle de l'écran.
    await field.fill("شاشة");
    await expect(said).toHaveText("Blocs trouvés : 1");
    await page.locator("[data-vue=plan]").click();
    await expect(page.locator("#plan li:visible")).toHaveCount(1);
    await field.fill("introuvable ici");
    await expect(said).toHaveText("Aucun bloc trouvé");
    await expect(page.locator("#plan li:visible")).toHaveCount(0);
    await field.fill("");
    await expect(said).toHaveText("");
    await expect(page.locator("#plan li:visible")).toHaveCount(await page.locator("#plan li").count());
  });
  expect(problems).toEqual([]);
});

/** Les traits qui passent sur un bloc : aucun ne doit disparaître derrière. */
const behind = (page: Page) => page.evaluate(() => {
  const blocks = [...document.querySelectorAll(".bloc")].map((block) => block.getBoundingClientRect());
  return [...document.querySelectorAll<SVGPathElement>(".liens path")].filter((path) => {
    const [at, length] = [path.getScreenCTM()!, path.getTotalLength()];
    return Array.from({ length: 200 }, (_, i) => path.getPointAtLength((length * i) / 199).matrixTransform(at))
      .some(({ x, y }) => blocks.some((r) => x > r.left + 2 && x < r.right - 2 && y > r.top && y < r.bottom));
  }).length;
});

test("ac_p5_t11_errors_and_long_links_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  // Le bouton « Tout de suite » saute trois colonnes, dont une où un bloc est sur son chemin.
  const said = (text: string) => ({ fr: text, ar: "نص", en: "Text" });
  const blocks = [
    { id: 1, type: "start", next: 2 },
    { id: 2, type: "buttons", text: said("Quel souci ?"), buttons: [{ label: said("Accès"), next: 3 }, { label: said("Tout de suite"), next: 6 }, { label: said("Lent"), next: 7 }] },
    { id: 3, type: "message", text: { fr: "Un instant." }, next: 4 },
    { id: 4, type: "message", text: said("Encore un peu."), next: 5 },
    { id: 5, type: "message", text: said("Merci."), next: 6 },
    { id: 6, type: "team" },
    { id: 7, type: "message", text: said("Patience."), next: 5 },
  ];
  await withFlow(blocks, async () => {
    for (const [lang, title] of [["fr", "À corriger : 1"], ["ar", "للتصحيح: 1"]] as const) {
      await speak(context, lang);
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.goto("/bot");
      expect(await loose(page)).toBe(0);
      expect(await behind(page)).toBe(0);
      await expect(page.locator(".bloc-faute")).toHaveCount(1);
      await expect(page.locator("#bloc-3 .bloc-faute")).toBeVisible();
      await look(page, info, `erreurs-${lang}`);
      // De l'annonce en tête de page au bloc, au clavier.
      await page.locator("#a-corriger summary", { hasText: title }).focus();
      await page.keyboard.press("Enter");
      await look(page, info, `erreurs-liste-${lang}`);
      await page.keyboard.press("Tab");
      await page.keyboard.press("Enter");
      await expect(page.locator("#fiche-3")).toBeFocused();
      await expect(page.locator("#fiche-3 .fautes li")).toHaveCount(1);
      expect(await inside(page, "#bloc-3")).toBe(true);
      await look(page, info, `erreurs-panneau-${lang}`);
      await page.keyboard.press("Escape");
      await expect(page.locator("#bloc-3")).toBeFocused();
      // De loin, le bloc à corriger se voit encore.
      while (await page.locator("#zoom-out").isEnabled()) await page.locator("#zoom-out").click();
      await expect(page.locator("#dessin")).toHaveAttribute("data-loin");
      await look(page, info, `erreurs-loin-${lang}`);
      await page.setViewportSize({ width: 320, height: 700 });
      await page.goto("/bot");
      await expect(page.locator("#plan .plan-faute")).toHaveCount(1);
      await page.locator("#a-corriger summary").click();
      await look(page, info, `erreurs-${lang}-320`);
      await page.locator("#a-corriger [data-vers]").click();
      await expect(page.locator("#fiche-3")).toBeFocused();
    }
  });
  expect(problems).toEqual([]);
});

// AC-BOT-18 : la liste des parcours, le dessin, la liste des blocs et le panneau, dans chaque langue de l'outil, en clair et en sombre.
async function everyView(page: Page, context: BrowserContext, info: TestInfo, lang: string) {
  test.setTimeout(60_000);
  const problems = listen(page);
  await speak(context, lang);
  await withFlow(linked, async () => {
    for (const colorScheme of ["light", "dark"] as const) {
      await page.emulateMedia({ colorScheme });
      await page.goto("/bot/flows");
      await expect(page.locator("html")).toHaveAttribute("lang", lang);
      await look(page, info, `vues-${lang}-${colorScheme}-parcours`);
      await page.goto("/bot");
      await expect(page.locator("#dessin")).toHaveAttribute("data-pose", "");
      await look(page, info, `vues-${lang}-${colorScheme}-dessin`);
      await page.locator("#bloc-2").click();
      await expect(page.locator("#fiche-2")).toBeVisible();
      await look(page, info, `vues-${lang}-${colorScheme}-panneau`);
      await page.locator("[data-vue=plan]").click();
      await expect(page.locator("#plan")).toBeVisible();
      await look(page, info, `vues-${lang}-${colorScheme}-liste`);
      // La page garde la vue choisie.
      await page.locator("[data-vue=dessin]").click();
    }
  });
  expect(problems).toEqual([]);
}

test("ac_p5_t12_axe_clean_all_views_fr_e2e", ({ page, context }, info) => everyView(page, context, info, "fr"));
test("ac_p5_t12_axe_clean_all_views_ar_e2e", ({ page, context }, info) => everyView(page, context, info, "ar"));
test("ac_p5_t12_axe_clean_all_views_en_e2e", ({ page, context }, info) => everyView(page, context, info, "en"));

test("ac_p5_t11_layers_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const said = (text: string) => ({ fr: text, ar: "نص" });
  const choices = (next: number) => [{ label: said("Accès"), next: 3 }, { label: said("Autre"), next }];
  const start = { id: 1, type: "start", next: 2 };
  const rest = [{ id: 3, type: "message", text: said("Un instant."), next: 4 }, { id: 4, type: "team" }];
  const before = [start, { id: 2, type: "buttons", text: said("Quel souci ?"), buttons: choices(4) }, ...rest];
  const after = [
    start,
    { id: 2, type: "buttons", text: said("Quel est votre besoin ?"), buttons: choices(5) },
    ...rest,
    { id: 5, type: "message", text: { fr: "Une personne vous répond." }, next: 4 },
  ];
  const live = sql("SELECT coalesce(version::text, 'NULL') FROM bot_live;");
  // Numéro à part, comme dans `historique.spec.ts` : la base est commune.
  const texts = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Essai", kind: "default", blocks: before }], responses: [] });
  sql(`INSERT INTO bot_versions (number, origin, languages, plan, texts, content_digest, record_digest, note, author_id, created_at)
    SELECT 31, 'publish', '{fr,ar}', '', t, c, sha256(convert_to('waqf-bot-version/1' || chr(10) || '31' || chr(10) || 'publish' || chr(10), 'UTF8') || c), '', '${agent}'::uuid, '2026-12-20 10:05:00Z'
    FROM (SELECT t, sha256(convert_to('waqf-bot-content/format-3' || chr(10) || 'fr,ar,' || chr(10) || t, 'UTF8')) AS c FROM (SELECT '${texts}'::text AS t) AS a) AS b;
    UPDATE bot_live SET version = 31;`);
  try {
    await withFlow(after, async () => {
      for (const [lang, translations, changes] of [["fr", "Traductions", "Changements"], ["ar", "الترجمات", "التغييرات"]] as const) {
        await speak(context, lang);
        await page.setViewportSize({ width: 1440, height: 900 });
        await page.goto("/bot");
        await expect(page.locator(".bloc-couche")).toHaveCount(0);
        await page.getByRole("link", { name: translations, exact: true }).click();
        await expect(page.locator(".bloc-couche")).toHaveCount(3);
        await expect(page.locator(".bloc-couche[data-reste]")).toHaveCount(1);
        await expect(page.locator("#bloc-5 .bloc-couche[data-reste]")).toBeVisible();
        expect(await loose(page)).toBe(0);
        expect(await behind(page)).toBe(0);
        await look(page, info, `traductions-${lang}`);
        await page.getByRole("link", { name: changes, exact: true }).click();
        await expect(page.locator(".bloc-couche")).toHaveCount(2);
        await expect(page.locator("#bloc-3 .bloc-couche")).toHaveCount(0);
        expect(await loose(page)).toBe(0);
        await page.locator("#bloc-2").click();
        await expect(page.locator("#fiche-2 ins").first()).toContainText("est votre besoin");
        await look(page, info, `changements-${lang}`);
        while (await page.locator("#zoom-out").isEnabled()) await page.locator("#zoom-out").click();
        await expect(page.locator("#dessin")).toHaveAttribute("data-loin");
        await look(page, info, `changements-loin-${lang}`);
        await page.setViewportSize({ width: 320, height: 700 });
        for (const layer of ["translations", "changes"]) {
          await page.goto(`/bot?layer=${layer}`);
          await expect(page.locator("#plan li small").first()).toBeVisible();
          await look(page, info, `${layer}-${lang}-320`);
        }
      }
    });
  } finally {
    sql(`UPDATE bot_live SET version = ${live};`);
  }
  expect(problems).toEqual([]);
});

// P5-T5d : « À faire » dit ce que le bot en préparation demande ; titre long, deux langues, téléphone.
test("ac_p5_t5_todo_needs_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const [late, old] = ["0190a8f0-0000-7000-8000-0000000000d1", "0190a8f0-0000-7000-8000-0000000000d2"];
  sql(`INSERT INTO responses (id, title, scope, owner_id, source_lang, verified_at, created_at) VALUES
      ('${late}', 'Retrouver l’accès à son compte quand on a perdu son adresse', 'public', '${agent}', 'fr', now(), now()),
      ('${old}', 'Changer d’adresse', 'public', '${agent}', 'fr', now() - interval '200 days', now()) ON CONFLICT DO NOTHING;
    INSERT INTO response_revisions (response_id, lang, revision, body, source_fr_revision, author_id, created_at) VALUES
      ('${late}', 'fr', 1, 'Écrivez-nous.', NULL, '${agent}', now() - interval '40 days'), ('${late}', 'ar', 1, 'اكتبوا لنا.', 1, '${agent}', now() - interval '39 days'),
      ('${late}', 'fr', 2, 'Écrivez-nous depuis le formulaire.', NULL, '${agent}', now() - interval '20 days'),
      ('${old}', 'fr', 1, 'Ouvrez votre compte.', NULL, '${agent}', now()), ('${old}', 'ar', 1, 'افتحوا حسابكم.', 1, '${agent}', now()) ON CONFLICT DO NOTHING;`);
  const blocks = [
    { id: 1, type: "start", next: 2 },
    { id: 2, type: "buttons", text: { fr: "Quel est votre besoin ?" }, buttons: [{ label: { fr: "Accès" }, next: 3 }, { label: { fr: "Autre" }, next: 5 }] },
    { id: 3, type: "article", article: "0193b5f0-0000-7000-8000-0000000000d3", next: 4 },
    { id: 4, type: "answer", response: late },
    { id: 5, type: "answer", response: old },
  ];
  await withFlow(blocks, async () => {
    for (const lang of ["fr", "ar"]) {
      await speak(context, lang);
      await page.goto("/bot/todo");
      await expect(page.locator(`a[href="/responses/${late}"]`)).toHaveCount(1);
      await expect(page.locator(".badge-alerte")).toHaveCount(1);
      await expect(page.locator(`a[href="/responses/${old}"]`)).toHaveCount(1);
      for (const [width, colorScheme] of [[1440, "light"], [1440, "dark"], [320, "light"]] as const) {
        await page.setViewportSize({ width, height: 900 });
        await page.emulateMedia({ colorScheme });
        await look(page, info, `a-faire-${lang}-${width}-${colorScheme}`);
      }
      // Changements, signalements, écrans à regarder, articles (centre d'aide éteint ici), traductions, réponses, revue.
      await expect(page.locator("#main h2")).toHaveCount(7);
      await page.setViewportSize({ width: 1440, height: 900 });
      await page.locator('a[href="/bot?layer=changes"]').click();
      await expect(page.locator('a[href$="layer=translations"]')).toBeVisible();
      await expect(page.locator('a[href$="layer=changes"]')).toHaveCount(0);
    }
  });
  expect(problems).toEqual([]);
});

test("ac_p5_t11_150_blocks_stay_fluid_e2e", async ({ page }, info) => {
  const buttons = Array.from({ length: 18 }, (_, i) => ({
    id: i + 2, type: "buttons", text: { fr: `Question ${i + 2} : que voulez-vous faire avec votre compte aujourd'hui ?` },
    buttons: Array.from({ length: 8 }, (_, k) => ({ label: { fr: `Choix ${k + 1}` }, next: i * 8 + 3 + k })),
  }));
  const ends = Array.from({ length: 131 }, (_, i) => ({ id: i + 20, type: "team" }));
  const blocks = [{ id: 1, type: "start", next: 2 }, ...buttons, ...ends];
  const plan = JSON.stringify({ format: 3, flows: [{ id: 1, name: "Grand", kind: "default", blocks }], responses: [] });
  sql(`INSERT INTO bot_draft (id, format, revision, next_id, next_flow, plan, updated_by, updated_at) VALUES (1, 3, 0, 200, 2, $plan$${plan}$plan$, '${agent}', now());`);
  const problems = listen(page);
  try {
    await page.goto("/bot");
    await expect(page.locator(".bloc")).toHaveCount(150);
    expect(await loose(page)).toBe(0);
    expect(await inside(page, "#bloc-1")).toBe(true);
    await look(page, info, "150");
    // Trop grand pour se lire en entier : le bouton s'arrête avant et ne promet plus « Tout voir » ; dézoomer montre vraiment tout.
    await expect(page.getByRole("button", { name: "Tout voir" })).toHaveCount(0);
    await page.getByRole("button", { name: "Vue large" }).click();
    expect(await zoom(page)).toBe(0.4);
    const out = page.getByRole("button", { name: "Dézoomer" });
    while (await out.isEnabled()) await out.click();
    expect(await zoom(page)).toBeLessThan(0.25);
    for (const id of ["#bloc-1", "#bloc-20", "#bloc-150"]) expect(await inside(page, id)).toBe(true);
    await look(page, info, "150-tout");
    await page.reload();
    // Temps entre deux images pendant un déplacement puis un zoom ; borne large, pour une machine de CI chargée.
    const median = await page.evaluate(async () => {
      const stage = document.querySelector("#toile")!;
      const { x, y } = stage.getBoundingClientRect();
      const times: number[] = [];
      let last = performance.now();
      for (let i = 0; i < 90; i++) {
        const now = await new Promise<number>(requestAnimationFrame);
        times.push(now - last);
        last = now;
        if (i < 45) stage.scrollBy(14, 6);
        else stage.dispatchEvent(new WheelEvent("wheel", { ctrlKey: true, deltaY: i % 30 < 15 ? 12 : -12, clientX: x + 300, clientY: y + 200, cancelable: true }));
      }
      return times.sort((a, b) => a - b)[45]!;
    });
    console.log(`150 blocs : ${median.toFixed(1)} ms par image (médiane)`);
    expect(median).toBeLessThan(50);
    expect(problems).toEqual([]);
  } finally {
    sql("DELETE FROM bot_draft;");
  }
});

// P5-T3f : un administrateur importe un fichier avec une vraie clé d'accès (authentificateur virtuel). Le fichier est l'exemple :
// `apercu.spec.ts`, qui tourne en même temps sur la même base, retrouve les mêmes écrans.
test("ac_p5_t3_import_screen_e2e", async ({ page, context }, info) => {
  const problems = listen(page);
  const invitation = randomBytes(32);
  sql(`INSERT INTO agents (email, display_name, role) VALUES ('import-owner@example.org', 'Import', 'owner');
    INSERT INTO agent_invitations (token_hash, email, role, created_by, expires_at)
      SELECT decode('${createHash("sha256").update(invitation).digest("hex")}', 'hex'), 'import@example.org', 'admin', id, now() + interval '1 hour' FROM agents WHERE email = 'import-owner@example.org';`);
  await context.clearCookies();
  const cdp = await context.newCDPSession(page);
  await cdp.send("WebAuthn.enable");
  await cdp.send("WebAuthn.addVirtualAuthenticator", { options: { protocol: "ctap2", transport: "internal", hasResidentKey: true, hasUserVerification: true, isUserVerified: true, automaticPresenceSimulation: true } });
  await page.goto(`/invitation/${invitation.toString("base64url")}`);
  await page.getByLabel("Votre nom affiché").fill("Khadija Import");
  await page.getByRole("button", { name: "Créer ma passkey" }).click();
  await expect(page.locator("#enrol-status")).toHaveText("Votre passkey est enregistrée.");
  sql("UPDATE agents SET security_changed_at = now() - interval '2 days' WHERE email = 'import@example.org';");
  await page.goto("/login");
  await page.getByLabel("Adresse email", { exact: true }).fill("import@example.org");
  await page.getByRole("button", { name: "Se connecter" }).click();
  await expect(page.locator("#login-status")).toContainText("Vous êtes connecté");
  const [confirm, go, status, choice] = [page.locator("#reauth button"), page.locator("#bot-import button"), page.locator("#enrol-status"), page.locator("#bot-file")];
  const file = (name: string, text: string) => ({ name, mimeType: "application/json", buffer: Buffer.from(text) });
  const check = async (name: string) => {
    expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
    expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
    await page.screenshot({ path: info.outputPath(`import-${name}.png`), fullPage: true });
  };
  try {
    await page.goto("/bot");
    await page.getByText("Gérer le bot", { exact: true }).click();
    await page.getByRole("link", { name: "Importer un fichier" }).click();
    await expect(confirm).toBeHidden();
    await check("fr");
    await choice.setInputFiles(file("trop.json", " ".repeat(4 * 1024 * 1024 + 1)));
    await expect(status).toContainText("trop gros");
    await expect(confirm).toBeHidden();
    await choice.setInputFiles(file("faux.json", "pas un bot"));
    await confirm.click();
    await go.click();
    await expect(status).toContainText("ce n’est pas un fichier de bot");
    // Un autre fichier demande une autre signature, même choisi pendant celle du premier.
    await choice.setInputFiles(file("faux.json", "pas un bot"));
    await page.route("**/reauth", async (route) => {
      await choice.setInputFiles(file("trop.json", " ".repeat(4 * 1024 * 1024 + 1)));
      await route.continue();
    }, { times: 1 });
    const signed = page.waitForResponse("**/reauth");
    await confirm.click();
    await signed;
    await expect(status).toContainText("trop gros");
    await expect(go).toBeHidden();
    await choice.setInputFiles(path.resolve(__dirname, "../../docs/bot-exemple.json"));
    await expect(go).toBeHidden();
    await confirm.click();
    await expect(go).toBeFocused();
    await check("pret");
    await go.click();
    await expect(page.locator("#bot-imported")).toBeFocused();
    await expect(page.getByText("À régler à la main")).toBeHidden();
    await expect(page.locator("#bot-import-key")).toBeHidden();
    await check("fait");
    await page.getByRole("link", { name: "Le voir dans l’éditeur" }).click();
    await expect(page.locator(".page-tete")).not.toContainText("Ceci est un exemple");
    // P5-T3g : ce qui vient d'entrer ressort en un fichier, avec une autre signature.
    await page.getByText("Gérer le bot", { exact: true }).click();
    await page.getByRole("link", { name: "Exporter dans un fichier" }).click();
    const take = page.locator("#bot-export button");
    await expect(take).toBeHidden();
    await check("export-fr");
    await confirm.click();
    await expect(take).toBeFocused();
    await check("export-pret");
    const [download] = await Promise.all([page.waitForEvent("download"), page.keyboard.press("Enter")]);
    expect(download.suggestedFilename()).toBe("bot-en-attente.json");
    expect(JSON.parse(readFileSync(await download.path(), "utf8")).flows.length).toBeGreaterThan(0);
    await expect(status).toBeFocused();
    await expect(status).toContainText("dans vos téléchargements");
    await expect(take).toBeHidden();
    await check("export-fait");
    await speak(context, "ar");
    await page.goto("/bot/export");
    await check("export-ar-1440");
    await page.setViewportSize({ width: 320, height: 640 });
    for (const [name, address] of [["ar-320", "/bot/import"], ["export-ar-320", "/bot/export"]]) {
      await page.goto(address);
      await expect(page.locator("html")).toHaveAttribute("dir", "rtl");
      await check(name);
    }
    // Le refus du serveur (422) est écrit par le navigateur dans sa console, rien d'autre.
    expect(problems.filter((line) => !line.includes("422"))).toEqual([]);
  } finally {
    sql("DELETE FROM bot_draft;");
  }
});
