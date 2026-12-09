import type { ResearchReport } from './api/types.ts';

/** What one reading of the day selects that the other does not. */
export function selectionDifference(
  report: ResearchReport,
  baseline: ResearchReport,
): { added: string[]; dropped: string[] } {
  const mine = new Set(Object.keys(report.selection));
  const theirs = new Set(Object.keys(baseline.selection));
  return {
    added: [...mine].filter((t) => !theirs.has(t)).toSorted(),
    dropped: [...theirs].filter((t) => !mine.has(t)).toSorted(),
  };
}
