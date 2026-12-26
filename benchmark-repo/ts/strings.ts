// Task B: Repair normalizeSlug() so the unit test passes.
export function normalizeSlug(input: string): string {
  // BUG: leaves spaces instead of converting whitespace runs to single hyphens
  return input.trim().toLowerCase();
}
