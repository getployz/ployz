import { expect, it } from "vitest";
import { containerEventsOf, crashEventsOf, MAX_CRASH_RECORDS } from "#/modules/observe-ingest/crash-logs";

const record = (index: number, code: string | number = "137", oom = true) => ({
  timeUnixNano: "1760000000000000000",
  attributes: [
    { key: "event.name", value: { stringValue: "ployz.container.exit" } },
    { key: "ployz.event.id", value: { stringValue: `${"b".repeat(64)}:${index}` } },
    { key: "ployz.namespace", value: { stringValue: "prod" } },
    { key: "ployz.service.name", value: { stringValue: "web" } },
    { key: "ployz.service.id", value: { stringValue: "c".repeat(32) } },
    { key: "container.id", value: { stringValue: "b".repeat(64) } },
    { key: "ployz.replica", value: { stringValue: "1" } },
    { key: "ployz.exit.code", value: { intValue: code } },
    { key: "ployz.exit.oom", value: { boolValue: oom } },
  ],
});

const body = (records: ReadonlyArray<unknown>) => JSON.stringify({ resourceLogs: [{ scopeLogs: [{ logRecords: records }] }] });

it("reads an exit code sent as a decimal string or a number, and the time as unix nanos", () => {
  const [fromString, fromNumber] = crashEventsOf(body([record(1, "137"), record(2, 1)]));
  expect(fromString).toMatchObject({ exitCode: 137, oom: true, serviceName: "prod/web", occurredAt: new Date(1_760_000_000_000) });
  expect(fromNumber?.exitCode).toBe(1);
});

it("handles at most 1000 records of a body", () => {
  const records = Array.from({ length: MAX_CRASH_RECORDS + 5 }, (_, index) => record(index));
  expect(crashEventsOf(body(records))).toHaveLength(MAX_CRASH_RECORDS);
});

it("counts the records that are crashes toward the cap, not every log in the body", () => {
  const ordinary = Array.from({ length: MAX_CRASH_RECORDS }, () => ({ timeUnixNano: "1760000000000000000", body: { stringValue: "hello" } }));
  expect(crashEventsOf(body([...ordinary, record(1)]))).toHaveLength(1);
});

it("keeps an exit that was a crash and skips one that was a clean exit", () => {
  const events = crashEventsOf(body([record(1, "0", false), record(2, "0", true), record(3, "1", false), record(4, "10000000000", false)]));
  expect(events.map((event) => event.eventId.split(":")[1])).toEqual(["2", "3", "4"]);
});

it("finds nothing in a body that is not OTLP logs", () => {
  for (const json of ["null", "x", "[]", '{"resourceLogs":"no"}', '{"resourceLogs":[{"scopeLogs":[{"logRecords":"no"}]}]}']) {
    expect(crashEventsOf(json)).toEqual([]);
  }
});

const healthRecord = (index: number, health: string) => ({
  timeUnixNano: "1760000000000000000",
  attributes: [
    ...record(index).attributes.filter(({ key }) => !key.startsWith("ployz.exit") && key !== "event.name"),
    { key: "event.name", value: { stringValue: "ployz.container.health" } },
    { key: "ployz.health", value: { stringValue: health } },
  ],
});

it("reads health changes beside crashes and skips a state it does not know", () => {
  const events = containerEventsOf(body([record(1), healthRecord(2, "failing"), healthRecord(3, "starting")]));
  expect(events.crashes.map((event) => event.eventId.split(":")[1])).toEqual(["1"]);
  expect(events.health).toEqual([expect.objectContaining({ health: "failing", serviceName: "prod/web", replica: "1" })]);
});
