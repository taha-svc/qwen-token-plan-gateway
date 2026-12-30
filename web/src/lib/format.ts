/** Display formatting shared by the pages. */

/** Unix seconds as local date and time; "—" when absent. */
export function dateTime(unix: number | null | undefined): string {
  return unix ? new Date(unix * 1000).toLocaleString() : "—";
}

/** Unix seconds as the UTC day, yyyy-mm-dd. */
export function utcDay(unix: number): string {
  return new Date(unix * 1000).toISOString().slice(0, 10);
}

/** Bytes with a binary unit: 0 B, 1.5 KB, 2.0 MB. */
export function bytes(n: number): string {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = n;
  let i = 0;
  while (value >= 1024 && i < units.length - 1) {
    value /= 1024;
    i++;
  }
  return `${value.toFixed(i ? 1 : 0)} ${units[i]}`;
}

/** A number with grouping and at most one decimal. */
export function number(n: number): string {
  return Number(n).toLocaleString(undefined, { maximumFractionDigits: 1 });
}

/** Milliseconds as "450 ms" or "1.2 s". */
export function duration(ms: number): string {
  return ms < 1000 ? `${Math.round(ms)} ms` : `${(ms / 1000).toFixed(1)} s`;
}
