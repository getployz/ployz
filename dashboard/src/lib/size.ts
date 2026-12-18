const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

const unitOf = (top: number) => {
  let unit = 0;
  while (Math.abs(top) >= 1000 ** (unit + 1) && unit < BYTE_UNITS.length - 1) unit += 1;
  return unit;
};

const inUnit = (bytes: number, unit: number) => Number((bytes / 1000 ** unit).toFixed(1));

export function bytesInUnitOf(top: number) {
  const unit = unitOf(top);
  return (bytes: number) => `${inUnit(bytes, unit)} ${BYTE_UNITS[unit]}`;
}

export function bytesText(bytes: number) {
  const unit = unitOf(bytes);
  return bytesInUnitOf(inUnit(bytes, unit) * 1000 ** unit)(bytes);
}
