import { relative } from "node:path";
import { BaseSequencer, type TestSpecification } from "vitest/node";
import durations from "./durations.json";

const seconds: Record<string, number> = durations;
const known = Object.values(seconds).sort((a, b) => a - b);
// A file with no recorded time, such as a new one, counts as a typical file.
const typical = known[Math.floor(known.length / 2)] ?? 1;

// `--shard` splits files by how long each took in CI (durations.json), longest first onto the least loaded
// shard, so Cloud's test legs finish together. Vitest's own split counts files, and one shard got the slow
// Postgres files. Every shard computes the same split, so each file runs exactly once.
export class DurationSequencer extends BaseSequencer {
  override async shard(files: TestSpecification[]): Promise<TestSpecification[]> {
    const { config } = this.ctx;
    if (!config.shard) return files;
    const { index, count } = config.shard;
    const weighed = files
      .map((spec) => {
        const file = relative(config.root, spec.moduleId);
        return { spec, file, seconds: seconds[file] ?? typical };
      })
      .sort((a, b) => b.seconds - a.seconds || a.file.localeCompare(b.file));
    const load = Array.from({ length: count }, () => 0);
    return weighed
      .filter(({ seconds }) => {
        const lightest = load.indexOf(Math.min(...load));
        load[lightest] = (load[lightest] ?? 0) + seconds;
        return lightest === index - 1;
      })
      .map(({ spec }) => spec);
  }
}
