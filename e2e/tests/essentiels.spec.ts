// Les parcours de TESTING §5 joués d'un bout à l'autre, sans rien écrire en base à la place d'un serveur : un email reçu, sa
// réponse et la suite dans la même demande (2) ; transmettre la gestion d'un compte mène à l'équipe (6) ; un bulletin publié se
// lit sur le site (8). Les emails passent par de vrais serveurs de test de cette machine : Dovecot (`deploy/dev/mail-up.sh`) à la
// réception, et le petit serveur SMTP de ce fichier à l'envoi. Adresses et textes inventés.
import { execFileSync } from "node:child_process";
import { createHash, randomBytes } from "node:crypto";
import { readFileSync } from "node:fs";
import { createServer as createSite } from "node:http";
import { type Server, type Socket, createServer } from "node:net";
import path from "node:path";
import { TLSSocket, connect } from "node:tls";
import { type Browser, type Page, expect, test } from "@playwright/test";

const root = path.resolve(__dirname, "../..");
const tool = "http://localhost:8082";
const box = "aide@example.org";
const password = "aaaa-bbbb"; // celui du Dovecot de test (compose.mail.yaml), sans valeur secrète
const tls = (name: string) => readFileSync(path.join(root, "target/dev-mail/tls", name));
const psql = ["compose", "-f", "deploy/dev/compose.yaml", "exec", "-T", "postgres", "psql", "-qAtX", "-v", "ON_ERROR_STOP=1", "-U", "postgres", "-d", "waqf_e2e_essentiels"];
const sql = (input: string) => execFileSync("docker", psql, { cwd: root, input }).toString().trim();

const token = randomBytes(32);
type Email = { to: string[]; headers: Map<string, string>; text: string };
const delivered: Email[] = [];
let smtp: Server;

/** En-têtes dépliés, et le premier texte simple décodé. */
function read(to: string[], raw: string): Email {
  const split = (part: string) => {
    const end = part.indexOf("\r\n\r\n");
    const lines = part.slice(0, end).replace(/\r\n[ \t]+/g, " ").split("\r\n");
    return { headers: new Map(lines.map((l) => [l.slice(0, l.indexOf(":")).toLowerCase(), l.slice(l.indexOf(":") + 1).trim()])), body: part.slice(end + 4) };
  };
  const whole = split(raw);
  const plain = ({ headers, body }: ReturnType<typeof split>): string => {
    const type = headers.get("content-type") ?? "text/plain";
    const boundary = /boundary="?([^";]+)"?/i.exec(type)?.[1];
    if (boundary) return body.split(`--${boundary}`).slice(1, -1).map((part) => plain(split(part.replace(/^\r\n/, "")))).find((text) => text !== "") ?? "";
    if (!type.toLowerCase().startsWith("text/plain")) return "";
    const coding = headers.get("content-transfer-encoding")?.toLowerCase();
    if (coding === "base64") return Buffer.from(body, "base64").toString("utf8");
    if (coding !== "quoted-printable") return Buffer.from(body, "latin1").toString("utf8");
    return Buffer.from(body.replace(/=\r\n/g, "").replace(/=([0-9A-F]{2})/gi, (_, hex: string) => String.fromCharCode(Number.parseInt(hex, 16))), "latin1").toString("utf8");
  };
  return { to, headers: whole.headers, text: plain(whole) };
}

/** Un serveur d'envoi qui exige STARTTLS et le mot de passe de la boîte, puis garde ce qu'il reçoit. */
function receive(socket: Socket, secure = false) {
  let [buffer, known, data] = ["", false, false];
  let to: string[] = [];
  const say = (line: string) => socket.write(`${line}\r\n`);
  if (!secure) say("220 localhost ESMTP");
  socket.on("error", () => {}).on("data", (chunk: Buffer) => {
    buffer += chunk.toString("latin1");
    for (;;) {
      const end = buffer.indexOf(data ? "\r\n.\r\n" : "\r\n");
      if (end < 0) return;
      const line = buffer.slice(0, end);
      buffer = buffer.slice(end + (data ? 5 : 2));
      if (data) {
        delivered.push(read(to, line.replace(/\r\n\.\./g, "\r\n.")));
        [data, to] = [false, []];
        say("250 2.0.0 Ok");
      } else if (/^EHLO/i.test(line)) {
        say("250-localhost");
        say(secure ? "250 AUTH PLAIN" : "250 STARTTLS");
      } else if (/^STARTTLS/i.test(line) && !secure) {
        socket.removeAllListeners("data");
        say("220 2.0.0 Go ahead");
        return receive(new TLSSocket(socket, { isServer: true, cert: tls("tls.crt"), key: tls("tls.key") }), true);
      } else if (/^AUTH PLAIN /i.test(line)) {
        known = Buffer.from(line.slice(11), "base64").toString() === `\0${box}\0${password}`;
        say(known ? "235 2.7.0 Ok" : "535 5.7.8 Refused");
      } else if (!known && /^(MAIL|RCPT|DATA)/i.test(line)) say("530 5.7.0 Authentication required");
      else if (/^RCPT TO:/i.test(line)) {
        to.push(/<([^>]*)>/.exec(line)?.[1] ?? "");
        say("250 2.1.5 Ok");
      } else if (/^DATA/i.test(line)) {
        data = true;
        say("354 Go ahead");
      } else if (/^QUIT/i.test(line)) socket.end("221 2.0.0 Bye\r\n");
      else say("250 2.0.0 Ok");
    }
  });
}

/** Dépose un email brut dans la boîte de réception, par IMAP. */
async function deposit(raw: Buffer) {
  const socket = connect({ host: "localhost", port: 31993, ca: tls("ca.crt") });
  socket.setTimeout(10_000, () => socket.destroy(new Error("IMAP muet")));
  let said = "";
  try {
    const until = (wanted: RegExp) =>
      new Promise<void>((done, fail) => {
        const look = () => { if (wanted.test(said)) { socket.off("data", add); done(); } };
        const add = (chunk: Buffer) => { said += chunk.toString("utf8"); look(); };
        socket.on("data", add).once("error", fail);
        look();
      });
    await until(/^\* OK/m);
    const ask = async (command: string, done: RegExp) => {
      socket.write(command);
      await until(done);
      expect(said, "refusé par le serveur IMAP").not.toMatch(/^a\d (NO|BAD)/m);
    };
    await ask(`a0 LOGIN ${box} ${password}\r\n`, /^a0 /m);
    await ask(`a1 APPEND INBOX {${raw.length}}\r\n`, /^(\+|a1) /m);
    socket.write(raw);
    await ask("\r\n", /^a1 /m);
  } finally {
    socket.destroy();
  }
}

/** Un email écrit par Nadia, déposé dans la boîte comme le fait son hébergeur. */
const write = (headers: Record<string, string>, text: string) =>
  deposit(Buffer.from(Object.entries({ From: "Nadia <nadia@example.net>", Date: new Date().toUTCString(), "MIME-Version": "1.0", "Content-Type": "text/plain; charset=utf-8", "Content-Transfer-Encoding": "8bit", ...headers })
    .map(([name, value]) => `${name}: ${value}\r\n`).join("") + `\r\n${text}\r\n`));

const encoded = (text: string) => `=?UTF-8?B?${Buffer.from(text).toString("base64")}?=`;
const decoded = (text = "") =>
  text.replace(/\?=\s+=\?/g, "?==?").replace(/=\?utf-8\?b\?([^?]*)\?=/gi, (_, b: string) => Buffer.from(b, "base64").toString("utf8"));

/** L'email arrivé chez `to` qui contient `text`. */
async function arrived(to: string, text: string) {
  const find = () => delivered.find((email) => email.to.includes(to) && email.text.includes(text));
  await expect.poll(() => !!find(), { timeout: 90_000, message: `email « ${text} » pour ${to}` }).toBe(true);
  return find() as Email;
}

function watch(page: Page, problems: string[]) {
  page.on("console", (msg) => { if (["error", "warning"].includes(msg.type())) problems.push(`${msg.type()}: ${msg.text()}`); });
  page.on("pageerror", (error) => problems.push(String(error)));
  return page;
}

/** Un administrateur connecté. */
async function team(browser: Browser, problems: string[]) {
  const context = await browser.newContext({ baseURL: tool, locale: "fr", viewport: { width: 1440, height: 900 } });
  await context.addCookies([{ name: "__Host-sid", value: token.toString("base64url"), url: "https://localhost:8082", secure: true, httpOnly: true, sameSite: "Strict" }]);
  return watch(await context.newPage(), problems);
}

async function reply(desk: Page, text: string) {
  await desk.getByLabel("Répondre au contact").fill(text);
  await desk.getByRole("button", { name: "Envoyer", exact: true }).click();
}

test.beforeAll(async () => {
  sql(`WITH a AS (INSERT INTO agents (email, display_name, role) VALUES ('amina@example.org', 'Amina', 'admin')
             ON CONFLICT (email) DO UPDATE SET role = EXCLUDED.role RETURNING id)
       INSERT INTO sessions (id_hash, agent_id, expires_at) SELECT decode('${createHash("sha256").update(token).digest("hex")}', 'hex'), id, now() + interval '1 day' FROM a`);
  smtp = createServer((socket) => receive(socket));
  await new Promise<void>((ready) => smtp.listen(31587, "127.0.0.1", ready));
});
test.afterAll(() => smtp?.close());

test("ac_p2_t2_email_and_answers_in_one_request_e2e", async ({ browser }) => {
  test.setTimeout(240_000);
  const problems: string[] = [];
  const desk = await team(browser, problems);
  const live = desk.waitForResponse((response) => response.url().endsWith("/events"));
  await desk.goto("/inbox?view=open");
  await live;
  const subject = "Écran noir الشاشة";
  await write({ To: box, Subject: encoded(subject), "Message-ID": "<premier@example.net>" }, "Salam, l’écran est noir. الشاشة سوداء");
  // La liste déjà ouverte le montre, sans être rechargée.
  const row = desk.getByRole("listitem").filter({ hasText: subject });
  await expect(row).toBeVisible({ timeout: 90_000 });
  await row.getByRole("link").click();
  await expect(desk.locator(".message", { hasText: "الشاشة سوداء" })).toBeVisible();

  await reply(desk, "Débranchez-le une minute. افصلوا الجهاز");
  const sent = await arrived("nadia@example.net", "Débranchez-le une minute. افصلوا الجهاز");
  // Rangé sous son premier message par la messagerie de Nadia.
  expect(sent.headers.get("in-reply-to")).toBe("<premier@example.net>");
  expect(sent.headers.get("references")).toContain("<premier@example.net>");
  expect(decoded(sent.headers.get("subject"))).toContain(subject);
  await expect(desk.locator(".message", { hasText: "Débranchez-le" }).getByText("envoyée", { exact: true })).toBeVisible({ timeout: 30_000 });

  // Nadia répond depuis sa messagerie : même demande, sans recharger la page.
  await write(
    { To: sent.headers.get("reply-to") ?? box, Subject: encoded(`Re: ${subject}`), "Message-ID": "<second@example.net>", "In-Reply-To": sent.headers.get("message-id") as string, References: `<premier@example.net> ${sent.headers.get("message-id")}` },
    "Merci, il marche.",
  );
  await expect(desk.locator(".message", { hasText: "Merci, il marche." })).toBeVisible({ timeout: 90_000 });
  const thread = sql(`SELECT count(DISTINCT c.id), string_agg(m.kind::text, ',' ORDER BY m.created_at) FROM conversations c JOIN messages m ON m.conversation_id = c.id WHERE c.channel = 'email'`);
  expect(thread).toBe("1|inbound,public_reply,inbound");
  expect(problems).toEqual([]);
  await desk.context().close();
});

// Les libellés viennent du bot d'exemple, qui appelle ce sujet « Transmettre la gestion du compte ».
const example = JSON.parse(readFileSync(path.join(root, "docs/bot-exemple.json"), "utf8"));
const blocks = example.flows[0].blocks as { id: number; type: string; response?: string; buttons?: { next: number; label: Record<string, string> }[] }[];
const block = (id: number) => blocks.find((one) => one.id === id)!;
const words = {
  fr: { form: "Écrire au support", team: "Écrire à l’équipe", email: "Votre adresse email", message: "Votre message", send: "Envoyer", sent: "Votre demande est envoyée", confirm: "Oui, c'est ma demande" },
  ar: { form: "راسلوا فريق الدعم", team: "راسلوا الفريق", email: "عنوان بريدكم الإلكتروني", message: "رسالتكم", send: "إرسال", sent: "أُرسل طلبكم", confirm: "نعم، هذا طلبي" },
} as const;

test("ac_p2_t2_account_handover_goes_to_the_team_e2e", async ({ browser }) => {
  test.setTimeout(240_000);
  for (const lang of ["fr", "ar"] as const) {
    const w = words[lang];
    const problems: string[] = [];
    const page = watch(await browser.newPage({ baseURL: tool, locale: lang }), problems);
    const shown = page.locator(".ecran:visible");
    const press = (name: string) => shown.getByRole("link", { name, exact: true }).click();
    const [account, handover, signIn] = [block(2).buttons![0]!, block(3).buttons![1]!, block(3).buttons![2]!];
    expect([block(handover.next).type, block(signIn.next).type]).toEqual(["team", "answer"]);

    // « Je n'arrive pas à me connecter » : la procédure officielle, et l'équipe juste après.
    await page.goto(`/w/v1/bot?lang=${lang}#e0`);
    await press(account.label[lang]!);
    await press(signIn.label[lang]!);
    const official = example.responses.find((one: { id: string }) => one.id === block(signIn.next).response);
    expect(official.official).toBe(true);
    await expect(shown).toContainText(official.texts[lang]);
    await expect(shown.getByRole("link", { name: w.team, exact: true })).toBeVisible();

    // « Transmettre la gestion du compte » : l'équipe tout de suite, sans aucune réponse du bot.
    await page.goBack();
    await press(handover.label[lang]!);
    await expect(shown.getByRole("heading", { name: w.form })).toBeVisible();
    for (const { texts } of example.responses) await expect(shown).not.toContainText(texts[lang]);
    const [email, text] = [`imam-${lang}@example.net`, `Je passe la gestion à un collègue (${lang})`];
    await shown.getByLabel(w.email).fill(email);
    await shown.getByLabel(w.message, { exact: true }).fill(text);
    await shown.getByRole("button", { name: w.send, exact: true }).click();
    await expect(page.getByRole("heading", { name: w.sent })).toBeVisible();

    // Le lien reçu par email confirme que l'adresse est bien la sienne.
    const receipt = await arrived(email, "/w/v1/track/");
    await page.goto(new URL(/https?:\S+\/w\/v1\/track\/\S+/.exec(receipt.text)![0]).pathname);
    await page.getByRole("button", { name: w.confirm }).click();
    await expect(page.getByRole("status")).toBeVisible();

    // Personne n'a rien répondu avant l'équipe, qui lit la demande et répond elle-même.
    const desk = await team(browser, problems);
    await desk.goto("/inbox?view=open");
    const number = sql(`SELECT c.number FROM conversations c JOIN messages m ON m.conversation_id = c.id WHERE m.body_text = '${text}'`);
    await desk.locator(`a[href^="/c/WS-${number}"]`).first().click();
    await expect(desk.locator(".message")).toHaveCount(1);
    await expect(desk.locator(".message")).toContainText(text);
    const answer = `Quelle preuve pouvez-vous donner ? (${lang})`;
    await reply(desk, answer);
    expect((await arrived(email, answer)).to).toEqual([email]);
    // La page ne montre une réponse qu'une fois notée « envoyée », un instant après son arrivée dans la boîte.
    await expect(async () => {
      await page.reload();
      await expect(page.getByRole("listitem")).toContainText([text, answer], { timeout: 1000 });
    }).toPass({ timeout: 20_000 });
    expect(problems).toEqual([]);
    await Promise.all([desk.context().close(), page.close()]);
  }
});

test("ac_p2_t2_bulletin_reaches_the_site_e2e", async ({ browser }) => {
  test.setTimeout(150_000);
  const problems: string[] = [];
  const desk = await team(browser, problems);
  // Le site de l'association, avec le bouton de l'outil.
  const site = createSite((request, answer) =>
    answer.setHeader("content-type", "text/html").end(`<!doctype html><html lang="${request.url === "/ar" ? "ar" : "fr"}"><meta charset="utf-8"><title>Site</title><script src="${tool}/w/v1/button.js" defer></script><h1>Site</h1></html>`),
  ).listen(8093, "127.0.0.1");
  const visitors = await Promise.all((["fr", "ar"] as const).map(async (lang) => {
    const page = watch(await browser.newPage({ locale: lang }), problems);
    await page.goto(`http://localhost:8093/${lang}`);
    return { lang, page, help: { fr: "Aide", ar: "المساعدة" }[lang], title: { fr: "Écran noir", ar: "شاشة سوداء" }[lang] };
  }));
  const incident = (page: Page, title: string) => page.frameLocator("iframe").getByRole("heading", { name: title });
  /** Ouvre l'aide du site, comme une personne qui arrive, et la referme. */
  const open = async ({ page, help, title }: (typeof visitors)[number], look: (page: Page, title: string) => Promise<void>) => {
    await page.reload();
    await page.getByRole("button", { name: help, exact: true }).click();
    await expect(page.frameLocator("iframe").getByRole("heading", { name: help, exact: true })).toBeVisible();
    await look(page, title);
  };

  await desk.goto("/kb/bulletins");
  for (const { lang, title } of visitors) {
    const field = desk.locator(`[name="title-${lang}"]`);
    if (!(await field.isVisible())) await desk.locator("details", { has: field }).locator("summary").first().click();
    await field.fill(title);
    await desk.locator(`[name="message-${lang}"]`).fill(`${title}.`);
  }
  await desk.locator('form[action="/kb/bulletins"] button').click();
  // Un brouillon ne se voit pas. Premier accueil ouvert de l'essai : aucune copie gardée ne peut répondre à sa place.
  await expect(desk.locator('form[action$="/publish"] button')).toBeVisible();
  for (const visitor of visitors) await open(visitor, (page, title) => expect(incident(page, title)).toHaveCount(0));
  await desk.locator('form[action$="/publish"] button').click();
  await expect(desk.locator('form[action$="/resolve"] button')).toBeVisible();
  const published = Date.now();
  // Moins de 60 s après (F-BULLETIN-2), à l'ouverture suivante de l'aide : son accueil est gardé quelques secondes.
  for (const visitor of visitors) await expect(() => open(visitor, (page, title) => expect(incident(page, title)).toBeVisible({ timeout: 1_000 }))).toPass({ timeout: 60_000 - (Date.now() - published) });
  await desk.locator('form[action$="/resolve"] button').click();
  await expect(desk.locator('form[action$="/resolve"] button')).toHaveCount(0);
  for (const visitor of visitors) await expect(() => open(visitor, (page, title) => expect(incident(page, title)).toHaveCount(0, { timeout: 1_000 }))).toPass({ timeout: 60_000 });
  expect(problems).toEqual([]);
  site.close();
  await Promise.all([desk.context().close(), ...visitors.map(({ page }) => page.close())]);
});
