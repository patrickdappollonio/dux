// Keys and order mirror `EDITOR_SPECS` in `crates/dux-core/src/editor.rs`
// (pinned by its cross-language test) and match `EditorIcon`.
export interface EditorChoice {
  key: string
  label: string
}

export const OPEN_IN_EDITORS: EditorChoice[] = [
  { key: "cursor", label: "Cursor" },
  { key: "vscode", label: "VS Code" },
  { key: "zed", label: "Zed" },
  { key: "vscodium", label: "VSCodium" },
  { key: "sublime", label: "Sublime Text" },
]
