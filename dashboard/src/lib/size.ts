const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB"] as const;

const unitOf = (top: number) => {
  let unit = 0;
  while (Math.abs(top) >= 1000 ** (unit + 1) && unit < BYTE_UNITS.length - 1) unit += 1;
  return unit;
};

const inUnit = (bytes: number, unit: number) => Number((bytes / 1000 ** unit).toFixed(1));

/**
 * Formats every value in the unit `top` reads in, so one axis never mixes MB and GB. Decimal units, as storage limits
 * are written, with at most one decimal, as `ployz_core::Bytes` says them in the CLI and daemon.
 */
export function bytesIn(top: number) {
  const unit = unitOf(top);
  return (bytes: number) => `${inUnit(bytes, unit)} ${BYTE_UNITS[unit]}`;
}

/** Every size a person reads: `812 B`, `8.2 KB`, `459.2 GB`; 999,960 bytes is `1 MB`, not `1000 KB`. */
export function bytesText(bytes: number) {
  const unit = unitOf(bytes);
  return bytesIn(inUnit(bytes, unit) * 1000 ** unit)(bytes);
}
