import type { RegisteredLanguage } from "@/lib/editorLanguage"

// Dynamically imports Monaco to keep it out of the main bundle; isolated in its own
// module so Vitest tests can mock it statically instead of relying on dynamic-import interception.
export function loadRegisteredLanguages(): Promise<RegisteredLanguage[]> {
  return import("@/lib/monacoSetup").then((m) => m.monaco.languages.getLanguages())
}
