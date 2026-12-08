import { describe, expect, it } from "vitest";
import { DATABASE_PRESETS, isDatabaseTemplate, templateLabel } from "./database-presets";

describe("isDatabaseTemplate", () => {
  it.each(DATABASE_PRESETS.map((preset) => preset.id))("recognizes %s as a database template", (id) => {
    expect(isDatabaseTemplate({ id })).toBe(true);
  });

  it("distinguishes composed database services from app template services", () => {
    // n8n-postgres is stamped { id: "postgres", version: 1 } while n8n is stamped { id: "n8n", version: 1 }.
    expect(isDatabaseTemplate({ id: "postgres" })).toBe(true);
    expect(isDatabaseTemplate({ id: "n8n" })).toBe(false);
    expect(isDatabaseTemplate({ id: "umami" })).toBe(false);
    expect(isDatabaseTemplate(null)).toBe(false);
    expect(isDatabaseTemplate(undefined)).toBe(false);
  });
});

describe("templateLabel", () => {
  it("uses catalog name when given, else preset label, else template id", () => {
    expect(templateLabel({ id: "postgres" })).toBe("PostgreSQL");
    expect(templateLabel({ id: "n8n" })).toBe("n8n");
    expect(templateLabel({ id: "umami" }, [{ id: "umami", name: "Umami" }])).toBe("Umami");
  });
});
