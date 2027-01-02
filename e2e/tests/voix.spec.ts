// P1-T25d (F-INBOX-11, ADR 0021) : parler à « Demander ». Un faux micro joue un son inventé, un faux serveur de voix le reçoit au format
// standard et rend une phrase. Rien ne se fait sans « Valider ». Clavier, français et arabe, clair et sombre, téléphone.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import os from "node:os";
import path from "node:path";
import AxeBuilder from "@axe-core/playwright";
import { type BrowserContext, type Page, type TestInfo, expect, test } from "@playwright/test";

const agent = "0190a8f0-0000-7000-8000-0000000000fa";
const token = randomBytes(32);
const origin = "http://localhost:8081";

function sql(input: string) {
  const args = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_formulaire"];
  return execFileSync("docker", args, { cwd: path.resolve(__dirname, "../.."), input }).toString().trim();
}

// Le son que le faux micro joue en boucle : une note de 440 Hz, 16 bits, un canal.
const tone = path.join(os.tmpdir(), "waqf_e2e-voix.wav");
const samples = Buffer.alloc(48_000 * 2);
for (let i = 0; i < 48_000; i++) samples.writeInt16LE(Math.round(9_000 * Math.sin((2 * Math.PI * 440 * i) / 48_000)), i * 2);
const head = Buffer.from("RIFF\0\0\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\0\0\0\0\0\0\0\0\x02\0\x10\0data\0\0\0\0", "latin1");
head.writeUInt32LE(36 + samples.length, 4);
head.writeUInt32LE(48_000, 24);
head.writeUInt32LE(96_000, 28);
head.writeUInt32LE(samples.length, 40);
fs.writeFileSync(tone, Buffer.concat([head, samples]));

// `answer` : la réponse du navigateur à « autoriser le micro ? », que Chromium sans écran ne pose pas.
const microphone = (answer: "" | "=deny") => ({
  ...(process.env.PW_CHROMIUM_PATH ? { executablePath: process.env.PW_CHROMIUM_PATH } : {}),
  args: ["--use-fake-device-for-media-stream", `--use-file-for-fake-audio-capture=${tone}`, `--use-fake-ui-for-media-stream${answer}`],
});
test.use({ launchOptions: microphone("") });
test.describe.configure({ mode: "serial" });

// Le faux serveur de voix : ce qu'il a reçu, et la phrase qu'il rend.
const received: { path: string; body: Buffer }[] = [];
let answer = "";
const ear = http.createServer((req, res) => {
  const parts: Buffer[] = [];
  req.on("data", (part: Buffer) => parts.push(part));
  req.on("end", () => {
    received.push({ path: req.url ?? "", body: Buffer.concat(parts) });
    res.writeHead(200, { "Content-Type": "application/json" }).end(JSON.stringify({ text: answer }));
  });
});

test.beforeAll(async () => {
  await new Promise<void>((done) => ear.listen(8098, "127.0.0.1", done));
  sql(`UPDATE service_settings SET ai_on = true;
    INSERT INTO agents (id, email, display_name, role) VALUES ('${agent}', 'voix@example.org', 'Khadija Voix', 'agent') ON CONFLICT (email) DO UPDATE SET disabled_at = NULL;
    INSERT INTO agents (email, display_name, role) VALUES ('sarah.voix@example.org', 'Sârah Voix', 'agent') ON CONFLICT (email) DO UPDATE SET disabled_at = NULL;
    INSERT INTO sessions (id_hash, agent_id, expires_at) VALUES (decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), '${agent}', now() + interval '1 day');`);
});
test.afterAll(async () => {
  sql(`UPDATE service_settings SET ai_on = false;
    DELETE FROM sessions WHERE agent_id = '${agent}'; UPDATE agents SET disabled_at = now() WHERE email LIKE '%voix@example.org';`);
  await new Promise((done) => ear.close(done));
});

const words = {
  fr: { talk: "Parler", stop: "Terminer", listening: "Je vous écoute", pass: "Passe à Sarah.", understood: "Compris : Passer à Sârah Voix", ok: "Valider", tags: "Ouvre la demande 1010.", go: "Compris :", silent: "Je n’ai rien entendu", denied: "Le navigateur refuse le micro" },
  ar: { talk: "تكلّم", stop: "إنهاء", listening: "أستمع إليك", pass: "إحالة إلى Sarah", understood: "فهمت: إحالة إلى Sârah Voix", ok: "تأكيد", tags: "افتح الطلب 1010", go: "فهمت:", silent: "لم أسمع شيئًا", denied: "المتصفح يرفض الميكروفون" },
} as const;

async function look(page: Page, info: TestInfo, name: string) {
  expect((await new AxeBuilder({ page }).analyze()).violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.html).join(" ")}`)).toEqual([]);
  expect(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth)).toBe(true);
  await page.screenshot({ path: info.outputPath(`voix-${name}.png`) });
}

async function enter(page: Page, context: BrowserContext) {
  await context.addCookies([
    { name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8081", secure: true, httpOnly: true, sameSite: "Strict" },
  ]);
  const number = sql(`WITH c AS (INSERT INTO contacts (display_name) VALUES ('Idris') RETURNING id)
    INSERT INTO conversations (contact_id, mailbox_id, channel, subject, status, status_since)
    SELECT c.id, b.id, 'email', 'Écran noir', 'open', now() FROM c, mailboxes b RETURNING number;`);
  await page.goto(`/c/WS-${number}`);
  await page.keyboard.press("Control+j");
  await expect(page.locator("#parole-texte")).toBeFocused();
  return number;
}

async function journey(page: Page, context: BrowserContext, info: TestInfo, lang: "fr" | "ar") {
  const t = words[lang];
  const problems: string[] = [];
  const outside: string[] = [];
  page.on("console", (msg) => problems.push(`${msg.type()}: ${msg.text()}`));
  page.on("pageerror", (err) => problems.push(`exception: ${err.message}`));
  page.on("request", (r) => void (r.url().startsWith(origin) || outside.push(r.url())));
  const number = await enter(page, context);
  const field = page.locator("#parole-texte");
  const state = page.locator("#parole-etat");
  const talk = page.locator("#parole-parler");
  const say = async (text: string) => {
    answer = text;
    await talk.click();
    await expect(talk).toHaveAccessibleName(t.stop);
    await expect(state).toContainText(t.listening);
    await page.waitForTimeout(700); // le temps de parler
    await talk.click();
  };
  const assigned = () => sql(`SELECT coalesce(a.display_name, '') FROM conversations c LEFT JOIN agents a ON a.id = c.assignee_id WHERE number = ${number}`);

  // Au clavier : Tab va au bouton, Entrée commence, Entrée termine. La phrase arrive dans le champ, et attend.
  received.length = 0;
  answer = t.pass;
  await expect(talk).toHaveAccessibleName(t.talk);
  await page.keyboard.press("Tab");
  await expect(talk).toBeFocused();
  await page.keyboard.press("Enter");
  await expect(talk).toHaveAccessibleName(t.stop);
  await expect(state).toContainText(t.listening);
  await page.waitForTimeout(700);
  await look(page, info, `${lang}-ecoute`);
  await page.keyboard.press("Enter");
  await expect(field).toHaveValue(t.pass.replace(".", ""));
  await expect(state).toHaveText(t.understood);
  await expect(talk).toHaveAccessibleName(t.talk);
  await look(page, info, `${lang}-compris`);
  expect(assigned()).toBe("");
  expect(received.map((r) => r.path)).toEqual(["/v1/audio/transcriptions"]);
  const body = received[0].body.toString("latin1");
  expect(body).toContain("RIFF");
  expect(body).toMatch(new RegExp(`name="language"\\r\\n\\r\\n${lang}\\r\\n`));
  expect(body).toContain("essai-voix");
  expect(received[0].body.length).toBeGreaterThan(16_000); // au moins une demi-seconde de son
  await page.getByRole("button", { name: t.ok, exact: true }).click();
  await expect.poll(assigned).toBe("Sârah Voix");
  await expect(field).toHaveValue("");

  // Aller quelque part attend aussi : un numéro peut être mal entendu.
  await say(t.tags);
  await expect(state).toContainText(t.go);
  await expect(page.getByRole("button", { name: t.ok, exact: true })).toBeVisible();
  await expect(page).toHaveURL(new RegExp(`/c/WS-${number}(\\?|$)`));

  // Échap abandonne sans rien envoyer et laisse le panneau ouvert ; taper reprend la main.
  const before = received.length;
  await talk.click();
  await expect(talk).toHaveAccessibleName(t.stop);
  await page.keyboard.press("Escape");
  await expect(talk).toHaveAccessibleName(t.talk);
  await expect(page.locator("#parole")).toBeVisible();
  await talk.click();
  await expect(talk).toHaveAccessibleName(t.stop);
  await field.pressSequentially("x");
  await expect(talk).toHaveAccessibleName(t.talk);
  expect(received.length).toBe(before);

  // Rien entendu : c'est dit.
  await say("[Musique]");
  await expect(state).toContainText(t.silent);

  await page.emulateMedia({ colorScheme: "dark", reducedMotion: "reduce" });
  for (const width of [390, 320]) {
    await page.setViewportSize({ width, height: 800 });
    await talk.click();
    await expect(state).toContainText(t.listening);
    await look(page, info, `${lang}-${width}-sombre`);
    await page.keyboard.press("Escape");
  }
  expect(problems).toEqual([]);
  expect(outside).toEqual([]);
}

test("ac_p1_t25_voice_fr_e2e", ({ page, context }, info) => journey(page, context, info, "fr"));
test.describe(() => {
  test.use({ locale: "ar" });
  test("ac_p1_t25_voice_ar_e2e", ({ page, context }, info) => journey(page, context, info, "ar"));
});

// Une réponse dictée et une réponse type sont écrites dans la réponse : dites à voix haute, elles attendent aussi « Valider ».
test("ac_p1_t25_voice_writes_nothing_before_validation_e2e", async ({ page, context }) => {
  sql(`WITH r AS (INSERT INTO responses (title, scope, owner_id, source_lang, verified_at, created_at)
      VALUES ('Horloge murale', 'public', '${agent}', 'fr', now(), now()) RETURNING id)
    INSERT INTO response_revisions (response_id, lang, revision, body, author_id, created_at) SELECT id, 'fr', 1, 'Débranchez l''horloge.', '${agent}', now() FROM r;`);
  await enter(page, context);
  const talk = page.locator("#parole-parler");
  const state = page.locator("#parole-etat");
  const field = page.locator("#reply-body");
  const validate = page.locator("#parole-valider");
  const say = async (text: string) => {
    answer = text;
    await talk.click();
    await expect(talk).toHaveAccessibleName(words.fr.stop);
    await page.waitForTimeout(500);
    await talk.click();
  };
  await say("Réponse horloge murale.");
  await expect(state).toHaveText("Compris : Horloge murale");
  await expect(field).toHaveValue("");
  await validate.click();
  await expect(field).toHaveValue(/Débranchez l'horloge/);

  await page.reload();
  await page.keyboard.press("Control+j");
  await page.route("**/parole", (route) => route.fulfill({ json: { kind: "tell" } }));
  await page.route("**/parole/ecrire", (route) => route.fulfill({ json: { kind: "told", text: "Bonjour, c'est réparé." } }));
  await field.fill("");
  await page.locator("#parole-texte").focus();
  await say("Dis-lui que c'est réparé.");
  await expect(state).toContainText("Bonjour, c'est réparé.");
  await expect(field).toHaveValue("");
  await validate.click();
  await expect(field).toHaveValue(/c'est réparé/);

  // La phrase dite, renvoyée telle quelle par Entrée, attend encore ; parler de nouveau efface la proposition.
  await page.unroute("**/parole");
  await say("Ouvre la demande 110.");
  await expect(validate).toBeVisible();
  await page.locator("#parole-texte").press("Enter");
  await expect(state).toContainText("110");
  await expect(validate).toBeVisible();
  await expect(page).toHaveURL(/\/c\/WS-/);
  await talk.click();
  await expect(talk).toHaveAccessibleName(words.fr.stop);
  await expect(validate).toBeHidden();
  await page.locator("#parole-fermer").click();
  await expect(talk).toBeHidden();
  await expect(talk).not.toHaveClass(/ecoute/);
});

test("ac_p1_t25_voice_microphone_refused_e2e", async ({ playwright }, info) => {
  const browser = await playwright.chromium.launch(microphone("=deny"));
  const context = await browser.newContext({ baseURL: origin, locale: "fr-FR" });
  const page = await context.newPage();
  await enter(page, context);
  await page.locator("#parole-parler").click();
  await expect(page.locator("#parole-etat")).toContainText(words.fr.denied);
  await expect(page.locator("#parole-parler")).toHaveAccessibleName(words.fr.talk);
  await look(page, info, "fr-refus");
  await browser.close();
});
