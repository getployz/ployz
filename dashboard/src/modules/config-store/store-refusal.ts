import { Effect, Option, Schema } from "effect";
import { StoreRefused } from "#/lib/refusal";
import { BuildGrantUnavailable, Conflict, Forbidden, NotFound, statusForRefusal, Unavailable, Validation } from "#/server/public-error";

/**
 * A Store refusal as a user's request answers it: the public error of the status `statusForRefusal` gives the CLI, in its fixed
 * copy, since a Store message can name an ID. A 401 stays a 500, since the user's session already passed and the Store
 * means Cloud's own credential, and so does a 501, which has no public error.
 */
export function publicRefusal(error: StoreRefused) {
  const { message } = error;
  switch (statusForRefusal(error.code)) {
    case 422:
      return new Validation({ message });
    case 404:
      return new NotFound({ message });
    case 409:
      return new Conflict({ message });
    case 403:
      return new Forbidden({ message });
    case 503:
      return new Unavailable({ message });
    default:
      return error;
  }
}

/** `effect`, answering a Store refusal with its own status rather than a 500. */
export const refusedPublicly = <A, E, R>(effect: Effect.Effect<A, E, R>) =>
  effect.pipe(Effect.mapError((error) => error instanceof StoreRefused ? publicRefusal(error) : error));

/**
 * The Store's refusal as a GitHub build runner's API answers it. The runner holds no session, so `unauthenticated` is
 * its own credential refused (403), and any code it has no answer for reads as the grant being unavailable.
 */
export const runnerRefusal = (error: StoreRefused) => {
  const { message } = error;
  const reason = Option.getOrUndefined(decodeRunnerReason(error.details))?.reason;
  const shown = reason === undefined || !isRunnerReason(reason) ? { message } : { message: RUNNER_REASONS[reason], reason, userFacing: true as const };
  switch (error.code) {
    case "unauthenticated": return new Forbidden(shown);
    case "not_found": return new NotFound(shown);
    case "conflict": return new Conflict(shown);
    case "invalid_argument": return new Validation({ message });
    case "unavailable": return reason === undefined || !isRunnerReason(reason) ? new BuildGrantUnavailable({ cause: error }) : new Unavailable(shown);
    default: return new BuildGrantUnavailable({ cause: error });
  }
};

/** What a build runner reads for each reason the Store gives a refusal of its run. */
export const RUNNER_REASONS = {
  no_build: "Ployz isn't waiting for a build from this run. A push builds only while an automatic deploy rule for its branch is on and approved.",
  not_wanted: "This build already checked in or is no longer wanted.",
  no_rule: "This build runs under no automatic deploy rule.",
  rule_ended: "Automatic deploys from this branch were revoked, so this push deploys nothing. Your next deploy signs a new rule.",
  other_commit: "This run checked out another commit than the one its build pins.",
  starting: "Ployz was still starting this push's builds when the run stopped waiting for them. Deploy again to build it.",
  servers_lack: "Your servers can't seal this build's secrets yet: they're missing the Cluster's Sealing Key. Give them access to it, or recover it.",
  other_service: "The grant asks for another Service than its build's.",
  other_repository: "The token is for another repository",
  other_workflow: "The token is for another workflow or branch",
  other_run: "The token is for another run",
  not_dispatched: "The run was not dispatched by Ployz",
} as const;

const decodeRunnerReason = Schema.decodeUnknownOption(Schema.Struct({ reason: Schema.String }));
const isRunnerReason = (reason: string): reason is keyof typeof RUNNER_REASONS => Object.hasOwn(RUNNER_REASONS, reason);
