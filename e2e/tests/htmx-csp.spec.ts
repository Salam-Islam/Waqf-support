// P0-T7 : un échange htmx fonctionne sous la CSP stricte, sans aucune violation CSP ni Trusted Types dans la console.
import { expect, test } from "@playwright/test";

test("ac_p0_t7_htmx_works_under_csp", async ({ page }) => {
  const problems: string[] = [];
  page.on("console", (msg) => {
    if (msg.type() === "error" || msg.type() === "warning") problems.push(`${msg.type()}: ${msg.text()}`);
  });
  page.on("pageerror", (err) => problems.push(`exception: ${err.message}`));
  await page.addInitScript(() => {
    document.addEventListener("securitypolicyviolation", (e) => {
      console.error(`violation CSP : ${e.violatedDirective} (${e.blockedURI})`);
    });
  });

  const response = await page.goto("/");
  expect(response?.headers()["content-security-policy"]).toContain("require-trusted-types-for 'script'; trusted-types htmx");
  await expect(page.locator("html")).toHaveAttribute("dir", "ltr");

  const ping = page.waitForResponse((r) => r.url().endsWith("/ping"));
  await page.getByRole("button").click();
  const answer = await ping;
  expect(answer.status()).toBe(200);
  expect(answer.request().headers()["hx-csrf"]).toBeTruthy();
  await expect(page.locator("#pong")).toHaveText("pong : le serveur répond.");

  expect(problems).toEqual([]);

  // Aucun autre script ne peut créer sa propre politique Trusted Types (directive `trusted-types htmx`).
  const other = await page.evaluate(() => {
    try {
      window.trustedTypes?.createPolicy("autre", {});
      return "créée";
    } catch {
      return "refusée";
    }
  });
  expect(other).toBe("refusée");
});
