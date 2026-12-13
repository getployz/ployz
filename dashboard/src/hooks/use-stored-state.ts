/** `localStorage` throws in a private window or when storage is full or blocked; the browser then just doesn't remember. */
export function readStored(key: string): string | null {
  try {
    return localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function writeStored(key: string, value: string) {
  try {
    localStorage.setItem(key, value);
  } catch {
    // Not remembered; the page works without it.
  }
}
