import { describe, expect, it } from "vitest";
import { cpuIn, cpuText, onGrid, rateIn, rateText } from "./metric-chart-data";
import { bytesInUnitOf, bytesText } from "#/lib/size";

const MINUTE = 60_000;

describe("onGrid", () => {
  const window = { from: 0, to: 4 * MINUTE, stepMs: MINUTE };

  it("averages the samples in each step and leaves a step without one null", () => {
    const samples = [
      { at: 0, value: 2 },
      { at: 30_000, value: 4 },
      { at: 2 * MINUTE, value: 0 },
      { at: 3 * MINUTE + 10_000, value: 7 },
    ];
    expect(onGrid(samples, window)).toEqual([3, null, 0, 7]);
  });

  it("drops samples outside the window and counts one at its end in the last step", () => {
    expect(onGrid([{ at: -1, value: 9 }, { at: 4 * MINUTE, value: 5 }, { at: 5 * MINUTE, value: 9 }], window))
      .toEqual([null, null, null, 5]);
  });
});

describe("formatters", () => {
  it("says bytes in decimal units, as the CLI does, with at most one decimal", () => {
    expect([0, 812, 1500, 318e6, 1.44e9, 2e9, 47.36e9, 3.2e12].map(bytesText))
      .toEqual(["0 B", "812 B", "1.5 KB", "318 MB", "1.4 GB", "2 GB", "47.4 GB", "3.2 TB"]);
    expect(rateText(885e3)).toBe("885 KB/s");
  });

  it("says every tick on an axis in the unit of its top", () => {
    expect([0, 500e6, 1e9].map(bytesInUnitOf(1.15e9))).toEqual(["0 GB", "0.5 GB", "1 GB"]);
    expect([0, 512e3, 2e6].map(rateIn(2.3e6))).toEqual(["0 MB/s", "0.5 MB/s", "2 MB/s"]);
  });

  it("says CPU as a share of one core", () => {
    expect([0, 0.0003, 0.012, 0.125, 0.5, 1.999].map(cpuText)).toEqual(["0%", "0.03%", "1.2%", "13%", "50%", "200%"]);
  });

  it("says every CPU tick with the decimals its axis needs", () => {
    expect([0, 0.002, 0.004].map(cpuIn(0.0046))).toEqual(["0%", "0.2%", "0.4%"]);
    expect([0, 0.0002, 0.0004].map(cpuIn(0.00046))).toEqual(["0%", "0.02%", "0.04%"]);
    expect([0, 0.5, 1].map(cpuIn(1.15))).toEqual(["0%", "50%", "100%"]);
    expect([0, 0.00005, 0.0001].map(cpuIn(0.00012))).toEqual(["0%", "0.005%", "0.01%"]);
  });
});
