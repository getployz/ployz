import { Effect, Option, Result, Schema } from "effect";
import { asRecord } from "#/lib/json";
import {
  JoinApprovalRequired,
  ENROLLMENT_PROTOCOL_VERSION,
  enrollmentCallbackBodySchema,
  enrollmentIdentitySchema,
  setupReportSchema,
  setupStartedSchema,
} from "#/modules/machines/enrollment";
import {
  completeMachineEnrollment,
  enrollMachine,
  recordMachineSetupReport,
} from "#/modules/machines/enrollment.server";
import { serveInstallKey, tradeInstallCode } from "#/modules/machines/add-server/install-code.server";
import { recordSetupStarted } from "#/modules/machines/add-server/setup-failure.server";
import { bearerToken } from "#/server/bearer";
import { machineErrorResponse, machineRefusal, Unauthorized, Validation } from "#/server/public-error";

const noStore = { "cache-control": "no-store" };

const errorResponse = (cause: unknown) => machineErrorResponse(cause, { codeHeader: true });

const decodeRefusal = Schema.decodeUnknownOption(Schema.Struct({ reason: Schema.String }));

/**
 * A failure of the enrollment step itself. The answer names no internal failure, so the log does, with its route. A
 * named refusal logs its reason, so a wave of failed joins shows which refusal fired. A join waiting for its approval
 * asks every few seconds and hasn't failed, so it logs nothing.
 */
function failureResponse(cause: unknown, route: "join" | "completion" | "setup report") {
  const refusal = decodeRefusal(cause);
  if (Option.isSome(refusal) && !(cause instanceof JoinApprovalRequired)) {
    Effect.runFork(Effect.logWarning("Enrollment refused.").pipe(Effect.annotateLogs({ route, reason: refusal.value.reason })));
  }
  return machineErrorResponse(cause, {
    codeHeader: true,
    details: cause instanceof JoinApprovalRequired ? cause.details : undefined,
    report: (kind, logged) => {
      const log = kind === "interruption" ? Effect.logDebug : Effect.logError;
      Effect.runFork(log(`Enrollment ${route} ${kind}.`, logged));
    },
  });
}

const invalidTokenResponse = () => errorResponse(new Unauthorized());

const readJson = (request: Request) =>
  Effect.option(
    Effect.tryPromise({
      try: () => request.json(),
      catch: () => new Validation({ message: "Invalid JSON body." }),
    }),
  );

export const handleMachineEnrollmentJoin = Effect.fn("Enrollment.join")(function* (request: Request) {
  const token = bearerToken(request.headers);
  if (!token) return invalidTokenResponse();

  const body = Option.getOrNull(yield* readJson(request));
  if (asRecord(body)?.["protocolVersion"] !== ENROLLMENT_PROTOCOL_VERSION) {
    return machineRefusal(426, `Unsupported enrollment protocol version; Cloud accepts version ${ENROLLMENT_PROTOCOL_VERSION}.`);
  }
  const parsed = Schema.decodeUnknownOption(enrollmentIdentitySchema)(body);
  if (Option.isNone(parsed)) return errorResponse(new Validation({ message: "Invalid enrollment identity." }));

  const enrolled = yield* Effect.result(enrollMachine({ token, identity: parsed.value }));
  return Result.isFailure(enrolled) ? failureResponse(enrolled.failure, "join") : Response.json(enrolled.success, { headers: noStore });
});

export const handleMachineEnrollmentCallback = Effect.fn("Enrollment.callback")(function* (request: Request) {
  const token = bearerToken(request.headers);
  if (!token) return invalidTokenResponse();

  const parsed = Schema.decodeUnknownOption(enrollmentCallbackBodySchema)(
    Option.getOrNull(yield* readJson(request)),
    { onExcessProperty: "error" },
  );
  if (Option.isNone(parsed)) return errorResponse(new Validation({ message: "Invalid enrollment callback." }));

  const stored = yield* Effect.result(completeMachineEnrollment({ token, ...parsed.value }));
  return Result.isFailure(stored) ? failureResponse(stored.failure, "completion") : Response.json(stored.success, { headers: noStore });
});

export const handleMachineSetupReport = Effect.fn("Enrollment.setupReport")(function* (request: Request) {
  const token = bearerToken(request.headers);
  if (!token) return invalidTokenResponse();

  const body = Option.getOrNull(yield* readJson(request));
  const started = Schema.is(setupStartedSchema)(body);
  const parsed = Schema.decodeUnknownOption(setupReportSchema)(body);
  if (!started && Option.isNone(parsed)) return errorResponse(new Validation({ message: "Invalid setup report." }));

  const recorded = yield* Effect.result(Option.isSome(parsed) ? recordMachineSetupReport({ token, report: parsed.value }) : recordSetupStarted(token));
  return Result.isFailure(recorded)
    ? failureResponse(recorded.failure, "setup report")
    : new Response(null, { status: 204, headers: noStore });
});

const InstallKeyBody = Schema.Struct({ fingerprint: Schema.String.check(Schema.isMaxLength(64)) });
const InstallCodeBody = Schema.Struct({ code: Schema.String.check(Schema.isMaxLength(64)) });

/** The key a live install code names, by the code's fingerprint. The Server checks it hashes to that fingerprint. */
export const handleInstallKey = Effect.fn("Enrollment.installKey")(function* (request: Request) {
  const parsed = Schema.decodeUnknownOption(InstallKeyBody)(Option.getOrNull(yield* readJson(request)));
  if (Option.isNone(parsed)) return errorResponse(new Validation({ message: "Invalid install key request." }));
  const served = yield* Effect.result(serveInstallKey(parsed.value.fingerprint));
  return Result.isFailure(served) ? errorResponse(served.failure) : Response.json(served.success, { headers: noStore });
});

export const handleInstallCode = Effect.fn("Enrollment.installCode")(function* (request: Request) {
  const parsed = Schema.decodeUnknownOption(InstallCodeBody)(Option.getOrNull(yield* readJson(request)));
  if (Option.isNone(parsed)) return errorResponse(new Validation({ message: "Invalid install code request." }));
  const traded = yield* Effect.result(tradeInstallCode(parsed.value.code));
  return Result.isFailure(traded) ? errorResponse(traded.failure) : Response.json(traded.success, { headers: noStore });
});
