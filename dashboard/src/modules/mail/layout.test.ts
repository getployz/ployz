import { describe, expect, it } from "vitest";
import { renderMail } from "#/modules/mail/layout";
import { sampleMail } from "#/modules/mail/sample";

const ORIGIN = "https://cloud.example.com";

describe("renderMail", () => {
  it("writes the plain text from the same fields as the HTML", async () => {
    const content = sampleMail(ORIGIN);
    const mail = await renderMail(content, `${ORIGIN}/`);

    expect(mail.subject).toBe(content.subject);
    for (const field of [content.title, ...content.paragraphs, content.action.url, content.reason, content.unsubscribe?.url ?? ""]) {
      expect(mail.text).toContain(field);
    }
    for (const fact of content.facts ?? []) expect(mail.text).toContain(fact.value);
    expect(mail.text).toContain(`${ORIGIN}/cloud/account`);
    expect(mail.text).not.toContain(`${ORIGIN}//`);
  });

  it("links the action, the unsubscribe and the settings, and loads the logo from this Cloud", async () => {
    const { html } = await renderMail(sampleMail(ORIGIN), ORIGIN);

    expect(html).toContain(`href="${ORIGIN}/cloud/acme/shop/production/uptime"`);
    expect(html).toContain(`href="${ORIGIN}/api/mail/unsubscribe?token=sample"`);
    expect(html).toContain(`href="${ORIGIN}/cloud/account"`);
    expect(html).toContain(`src="${ORIGIN}/assets/logo-mark.png"`);
    expect(html).toContain("Checks have failed since 14:02 UTC.");
  });
});
