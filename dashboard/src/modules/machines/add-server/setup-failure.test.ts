import { describe, expect, it } from "vitest";
import { type SetupFailure, shownFailure } from "./setup-failure";

const failure = (more: Partial<SetupFailure>): SetupFailure => ({
  at: "2026-12-18T01:00:00.000Z", step: "install", error: "", blockers: [], fix: null, ...more,
});

describe("shownFailure", () => {
  it("shortens an older CLI's report: a count for its blockers, each cut to its first clause, the rest under Details", () => {
    const shown = shownFailure(failure({
      error: "Ployz can't install on this Server until 2 problems are fixed:; 1. Docker 26.1.5+dfsg1 …",
      blockers: [
        { code: "docker_too_old", message: "Docker 26.1.5+dfsg1 from Debian's docker.io package is too old: Ployz needs Docker 29.2 or newer. Remove it." },
        { code: "docker_containerd_store_off", message: "Docker isn't using the containerd image store, which Ployz needs. Turn it on." },
      ],
      fix: "replace_docker",
    }));
    expect(shown).toEqual({
      headline: "2 things to fix before this server can join",
      summaries: ["Docker 26.1.5+dfsg1 from Debian's docker.io package is too old", "Docker isn't using the containerd image store, which Ployz needs"],
      details: [
        "Docker 26.1.5+dfsg1 from Debian's docker.io package is too old: Ployz needs Docker 29.2 or newer. Remove it.",
        "Docker isn't using the containerd image store, which Ployz needs. Turn it on.",
        "Ployz can't install on this Server until 2 problems are fixed:; 1. Docker 26.1.5+dfsg1 …",
      ],
      runAgain: false,
    });
  });

  it("heads an error with no blockers by its first line, with nothing under Details for a one-line error", () => {
    expect(shownFailure(failure({ error: "Could not download bootstrap release checksums." }))).toEqual({
      headline: "Could not download bootstrap release checksums.", summaries: [], details: [], runAgain: true,
    });
  });

  it("drops the rerun line when the server's own headline says what to do", () => {
    const shown = shownFailure(failure({ headline: "Couldn't reach GitHub. Run the command again (it resumes)", error: "cause: timed out" }));
    expect([shown.headline, shown.details, shown.runAgain]).toEqual(["Couldn't reach GitHub. Run the command again (it resumes)", ["cause: timed out"], false]);
  });
});
