import { FolderGit2 } from "lucide-react"
import type { CSSProperties } from "react"

import { Spinner } from "@/components/Spinner"
import { ModalGroupHeading } from "@/components/modal"
import { PEEK, ScrollList } from "@/components/ui/scroll-list"
import { INSET_FOCUS_RING } from "@/lib/focusRing"
import type {
  ProjectShortcutListView,
  ProjectShortcutView,
} from "@/lib/types"

/** Render-only project shortcuts for the standalone agent picker; row order,
 * disabled reasons, and caption all come from `dux_core::standalone_shortcuts`. */
export function ProjectShortcutList({
  list,
  expectedRows = null,
  pickedProjectId,
  onPick,
}: {
  list: ProjectShortcutListView | null
  /** How many rows to hold room for while `list` is null; null when unknown. */
  expectedRows?: number | null
  /** The project whose folder the picker currently targets, so its row paints
   * as chosen; null when the target is not a project pick. */
  pickedProjectId: string | null
  onPick: (row: ProjectShortcutView) => void
}) {
  if (list === null) {
    return (
      <div data-project-shortcuts-pending="" className="flex shrink-0 flex-col gap-1.5">
        <div className="flex flex-col overflow-hidden rounded-md border">
          <ModalGroupHeading inset>Your projects</ModalGroupHeading>
          <div
            className={`flex items-center justify-center ${expectedRows === null ? PEEK.held : PEEK.heldForCount}`}
            style={expectedRows === null ? undefined : ({ "--rows": expectedRows } as CSSProperties)}
          >
            <Spinner kind="glyph" size="text" tone="muted" />
          </div>
        </div>
        {/* The caption's line, kept until the server's words arrive. */}
        <p aria-hidden="true" className="text-xs">
          &nbsp;
        </p>
      </div>
    )
  }
  return (
    <div className="flex shrink-0 flex-col gap-1.5">
      <div className="flex flex-col overflow-hidden rounded-md border">
        <ModalGroupHeading inset>Your projects</ModalGroupHeading>
        <ScrollList scroll="own" height="peek" scrollbar="native">
          {list.rows.map((row) => (
            <button
              key={row.project_id}
              type="button"
              data-project-shortcut={row.project_id}
              data-picked={pickedProjectId === row.project_id ? "" : undefined}
              disabled={row.reason !== null}
              onClick={() => onPick(row)}
              className={`flex shrink-0 items-center gap-2 px-3 py-2 text-left text-sm enabled:hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50 max-md:min-h-11 pointer-coarse:min-h-11 ${INSET_FOCUS_RING} ${
                pickedProjectId === row.project_id ? "bg-accent" : ""
              }`}
            >
              <FolderGit2 className="size-4 shrink-0 text-muted-foreground" />
              <span className="flex min-w-0 flex-1 flex-col md:flex-row md:items-center md:gap-2">
                <span className="flex min-w-0 items-center gap-2 md:flex-1">
                  <span className="max-w-[60%] shrink-0 truncate">
                    {row.name}
                  </span>
                  <span className="min-w-0 flex-1 truncate font-mono text-xs text-muted-foreground">
                    {row.folder_label}
                  </span>
                </span>
                {row.reason ? (
                  <span
                    data-shortcut-reason
                    className="text-xs text-muted-foreground md:shrink-0"
                  >
                    {row.reason}
                  </span>
                ) : null}
              </span>
            </button>
          ))}
        </ScrollList>
      </div>
      <p className="text-xs text-muted-foreground">{list.caption}</p>
    </div>
  )
}
