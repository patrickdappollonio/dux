/** Reveals hover-only `⋯` triggers on coarse pointers (pointer query, not width,
 * for landscape tablets); `pointer-coarse:` emits after bare/hover utilities in Tailwind. */
export const ALWAYS_REVEALED_ON_TOUCH =
  "pointer-coarse:max-w-none pointer-coarse:opacity-100"
