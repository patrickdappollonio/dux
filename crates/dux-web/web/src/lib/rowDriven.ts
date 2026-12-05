/// HTTP 423 when another device drives a row, or while `apiFetch` holds a take-over.
export const ROW_DRIVEN_STATUS = 423

export function isRowDriven(error: unknown): error is Error & { status: number } {
  return error instanceof Error && (error as { status?: unknown }).status === ROW_DRIVEN_STATUS
}
