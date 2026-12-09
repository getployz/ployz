export type Box = { x: number; y: number; width: number; height: number };
export type Point = { x: number; y: number };

const overlap = (startA: number, lengthA: number, startB: number, lengthB: number) => {
  const from = Math.max(startA, startB);
  const to = Math.min(startA + lengthA, startB + lengthB);
  return from < to ? (from + to) / 2 : null;
};

/**
 * The line from `source` to `target`, Railway style: straight across where the cards face each other, otherwise out of
 * the side of `source` that faces `target` and into the top or bottom of `target` with one turn. It ignores other cards.
 */
export function elbowPoints(source: Box, target: Box): Point[] {
  const sourceCentre = { x: source.x + source.width / 2, y: source.y + source.height / 2 };
  const targetCentre = { x: target.x + target.width / 2, y: target.y + target.height / 2 };
  const below = targetCentre.y >= sourceCentre.y;
  const right = targetCentre.x >= sourceCentre.x;
  const sharedX = overlap(source.x, source.width, target.x, target.width);
  if (sharedX !== null) {
    return [
      { x: sharedX, y: below ? source.y + source.height : source.y },
      { x: sharedX, y: below ? target.y : target.y + target.height },
    ];
  }
  const sharedY = overlap(source.y, source.height, target.y, target.height);
  if (sharedY !== null) {
    return [
      { x: right ? source.x + source.width : source.x, y: sharedY },
      { x: right ? target.x : target.x + target.width, y: sharedY },
    ];
  }
  return [
    { x: right ? source.x + source.width : source.x, y: sourceCentre.y },
    { x: targetCentre.x, y: sourceCentre.y },
    { x: targetCentre.x, y: below ? target.y : target.y + target.height },
  ];
}

export function svgPath(points: readonly Point[]): string {
  return points.map(({ x, y }, index) => `${index ? "L" : "M"}${x},${y}`).join(" ");
}

export function midpoint(points: readonly Point[]): Point {
  const lengths = points.slice(1).map((point, index) => {
    const before = points[index] ?? point;
    return Math.abs(point.x - before.x) + Math.abs(point.y - before.y);
  });
  let left = lengths.reduce((sum, length) => sum + length, 0) / 2;
  for (const [index, length] of lengths.entries()) {
    const a = points[index];
    const b = points[index + 1];
    if (!a || !b) break;
    if (left <= length) {
      const share = length ? left / length : 0;
      return { x: a.x + (b.x - a.x) * share, y: a.y + (b.y - a.y) * share };
    }
    left -= length;
  }
  return points[0] ?? { x: 0, y: 0 };
}
