/**
 * One line for a model coming down from the Hub, shared by the first-run
 * screen and the main window: a download can start from either, and the
 * local main agent's is 4.6 GB.
 */
import type { Download } from "./contract";
import { lang, tr } from "./i18n";

function size(bytes: number): string {
  const en = lang.value === "en";
  if (bytes >= 1e9) {
    const n = (bytes / 1e9).toFixed(1);
    return en ? `${n} GB` : `${n.replace(".", ",")} Go`;
  }
  return `${Math.round(bytes / 1e6)} ${en ? "MB" : "Mo"}`;
}

/** The line and the share done, from 0 to 1; `null` when nothing downloads. */
export function describeDownload(d: Download | null): { line: string; share: number } | null {
  if (!d) return null;
  const share = d.size > 0 ? Math.min(1, d.received / d.size) : 0;
  return {
    line:
      `${tr({ fr: "Téléchargement", en: "Download" })} ${d.count > 1 ? `${d.index}/${d.count} ` : ""}: ${d.file}` +
      (d.size > 0
        ? ` — ${size(d.received)} ${tr({ fr: "sur", en: "of" })} ${size(d.size)} (${Math.floor(share * 100)} %)`
        : ""),
    share,
  };
}
