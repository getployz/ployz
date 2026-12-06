/** "Chrome on macOS", or "Ployz CLI 0.2.4". */
export function deviceLabel(row: { readonly userAgent: string | null; readonly cli: boolean }) {
  const agent = row.userAgent ?? "";
  if (row.cli) return `Ployz CLI ${agent.split(/[/\s]/)[1] ?? ""}`.trim();
  const browser = /Edg(iOS)?\//.test(agent) ? "Edge" : /F(irefox|xiOS)\//.test(agent) ? "Firefox" : /C(hrome|riOS)\//.test(agent) ? "Chrome" : /Safari\//.test(agent) ? "Safari" : null;
  const os = /iPhone|iPad/.test(agent) ? "iOS" : /Android/.test(agent) ? "Android" : /Mac OS X/.test(agent) ? "macOS" : /Windows/.test(agent) ? "Windows" : /Linux/.test(agent) ? "Linux" : null;
  if (browser && os) return `${browser} on ${os}`;
  return browser ?? os ?? "Unknown device";
}
