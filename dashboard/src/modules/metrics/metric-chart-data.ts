import { scaleLinear } from "@tanstack/charts/scales/linear";
import { stepAt, steps, type TimeWindow } from "#/lib/time-range";
import type { Sample } from "./metrics-model";
import { bytesInUnitOf, bytesText } from "#/lib/size";

export function onGrid(samples: readonly Sample[], window: TimeWindow): (number | null)[] {
  const buckets = new Map<number, { sum: number; count: number }>();
  for (const sample of samples) {
    if (sample.at < window.from || sample.at > window.to) continue;
    const step = stepAt(window, sample.at);
    const bucket = buckets.get(step) ?? { sum: 0, count: 0 };
    buckets.set(step, { sum: bucket.sum + sample.value, count: bucket.count + 1 });
  }
  return steps(window).map((at) => {
    const bucket = buckets.get(at);
    return bucket ? bucket.sum / bucket.count : null;
  });
}

export const rateText = (bytesPerSecond: number) => `${bytesText(bytesPerSecond)}/s`;

export const rateIn = (top: number) => {
  const bytes = bytesInUnitOf(top);
  return (bytesPerSecond: number) => `${bytes(bytesPerSecond)}/s`;
};

/** A share of one core, so 0.5 vCPU says "50%", with the decimals a small value needs. */
export const cpuText = (vcpus: number) => {
  const percent = vcpus * 100;
  return `${Number(percent.toFixed(percent >= 10 ? 0 : percent >= 1 ? 1 : 2))}%`;
};

/** Says every CPU tick with the decimals the chart's tick step needs, so a quiet Service's axis never reads 0%, 0%, 0%. */
export function cpuIn(top: number) {
  const [first = 0, second = top] = scaleLinear().domain([0, top]).ticks(3);
  const step = (second - first) * 100;
  const decimals = step > 0 ? Math.max(0, -Math.floor(Math.log10(step) + 1e-9)) : 0;
  return (vcpus: number) => `${Number((vcpus * 100).toFixed(decimals))}%`;
}
