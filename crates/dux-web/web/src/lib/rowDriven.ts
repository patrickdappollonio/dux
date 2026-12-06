/// HTTP 423 when another device drives a row, or while `apiFetch` holds a take-over.
export const ROW_DRIVEN_STATUS = 423

/** True when the reader read the refusal as another device driving the row. */
export function isRowDriven(error: unknown): error is Error & { reason: "driven" } {
  return error instanceof Error && (error as { reason?: unknown }).reason === "driven"
}
