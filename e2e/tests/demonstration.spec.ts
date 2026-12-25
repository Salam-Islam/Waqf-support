// P3-T4 : la page de démonstration du dépôt, telle quelle, servie depuis une autre origine. Aucune demande n'est envoyée.
import { readFileSync } from "node:fs";
import { createServer } from "node:http";
import { join } from "node:path";
import { expect, test } from "@playwright/test";

const demo = readFileSync(join(__dirname, "../../docs/demo/formulaire.html"));

test("ac_p3_t4_demo_page_opens_the_form", async ({ page }) => {
  const problems: string[] = [];
  page.on("pageerror", (error) => problems.push(String(error)));
  const server = createServer((_, answer) => answer.setHeader("content-type", "text/html; charset=utf-8").end(demo)).listen(8095, "127.0.0.1");
  await page.goto("http://localhost:8095/formulaire.html");
  server.close();
  await page.getByRole("button", { name: "Aide" }).click();
  await page.frameLocator("iframe").getByRole("link", { name: "Écrire à l’équipe" }).click();
  await expect(page.frameLocator("iframe").getByRole("heading", { name: "Écrire au support" })).toBeVisible();
  await expect(page.frameLocator("iframe").getByLabel("Votre message", { exact: true })).toBeVisible();
  expect(problems).toEqual([]);
});
