/** Whether Bun.sql describes a result's columns and hands over their raw values, as Bun 1.4.4 and later do. */
export function describesColumns(): boolean {
  const [major = 0, minor = 0, patch = 0] = ((globalThis as { Bun?: { version?: string } }).Bun?.version ?? "0").split(".").map((n) => parseInt(n, 10));
  return major * 1e6 + minor * 1e3 + patch >= 1_004_004;
}
