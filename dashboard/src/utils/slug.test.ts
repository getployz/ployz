import { describe, expect, it } from "vitest";
import { Effect } from "effect";
import { allocateUnique, getSlugWithSuffix 
} from "#/utils/slug";



describe("allocateUnique", () => {

  it("retries with a suffix when the first insert collides", async () => {
    const slugs: string[] = [];
    const results = [null, { id: "project-2" }];

    await expect(
      Effect.runPromise(
        allocateUnique({
          tryAttempt: (attempt) =>
            Effect.sync(() => {
              slugs.push(getSlugWithSuffix("api", attempt));
              return results.shift() ?? null;
            }),
          exhausted: new Error("exhausted"),
        }),
      ),
    ).resolves.toEqual({ id: "project-2" });

    expect(slugs[0]).toBe("api");
    expect(slugs[1]).toMatch(/^api-[a-z0-9]+$/);
  });

  it("fails when every attempt collides", async () => {
    await expect(
      Effect.runPromise(
        allocateUnique({
          tryAttempt: () => Effect.succeed(null),
          exhausted: new Error("Failed to create a unique project slug"),
        }),
      ),
    ).rejects.toThrow("Failed to create a unique project slug");
  });
});
