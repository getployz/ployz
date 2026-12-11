export type Box = { x: number; y: number; width: number; height: number };
export type Point = { x: number; y: number };

const overlap = (startA: number, lengthA: number, startB: number, lengthB: number) => {
  const from = Math.max(startA, startB);
  const to = Math.min(startA + lengthA, startB + lengthB);
  return from < to ? (from + to) / 2 : null;
};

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

export type ElbowRoute = { points: readonly Point[]; path: string };

const MAX_ROUTE_CACHE = 2048;
const routeCache = new Map<string, ElbowRoute>();

export function elbowRoute(source: Box, target: Box): ElbowRoute {
  const key = `${source.x},${source.y},${source.width},${source.height}|${target.x},${target.y},${target.width},${target.height}`;
  const cached = routeCache.get(key);
  if (cached !== undefined) return cached;
  const points = elbowPoints(source, target);
  const entry: ElbowRoute = { points, path: svgPath(points) };
  if (routeCache.size >= MAX_ROUTE_CACHE) routeCache.clear();
  routeCache.set(key, entry);
  return entry;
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
