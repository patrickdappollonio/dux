/** Compile-time exhaustiveness check for discriminated unions; throws if reached at runtime. */
export function assertNever(value: never): never {
  throw new Error(`unhandled variant: ${JSON.stringify(value)}`)
}
