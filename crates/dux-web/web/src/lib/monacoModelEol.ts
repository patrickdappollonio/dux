// Breakless (1-line) Monaco models default to the browser OS EOL (CRLF on Windows), drifting from
// the editor's LF text; forcing LF on 1-line models leaves multi-line CRLF diff models and undo intact.

interface ModelLike {
  getEOL(): string
  getLineCount(): number
  setEOL(eol: number): void
}

export interface MonacoEolLike {
  editor: {
    EndOfLineSequence: { LF: number }
    onDidCreateModel(listener: (model: ModelLike) => void): unknown
  }
}

export function holdNewModelsInLf(mon: MonacoEolLike): void {
  mon.editor.onDidCreateModel((model) => {
    if (model.getEOL() !== "\n" && model.getLineCount() === 1) {
      model.setEOL(mon.editor.EndOfLineSequence.LF)
    }
  })
}
