import { CornerLeftUp, Folder, FolderGit2, FolderOpen } from "lucide-react"

import { Spinner } from "@/components/Spinner"
import { ModalGroupHeading } from "@/components/modal"
import { Badge } from "@/components/ui/badge"
import { InlineCode } from "@/components/ui/inline-code"
import { ScrollArea } from "@/components/ui/scroll-area"
import { INSET_FOCUS_RING } from "@/lib/focusRing"
import { baseName } from "@/lib/paths"
import type { DirEntryView } from "@/lib/types"

/** The folder name as a monospace pill: the row's actual target, told apart
 * from the surrounding prose. */
export function FolderPill({ name }: { name: string }) {
  return (
    <Badge variant="framed" mono className="min-w-0 shrink">
      <Folder className="size-3 shrink-0 text-muted-foreground" />
      <span className="truncate">{name}</span>
    </Badge>
  )
}

/** Directory browser list with a pinned commit row for `path` above navigable entries.
 * Stateless: the caller owns navigation state and commit handling. */
export function FolderBrowseList({
  path,
  entries,
  loading,
  commitLabel,
  committed,
  onCommit,
  onOpen,
  shrinkable = false,
}: {
  path: string
  entries: DirEntryView[]
  loading: boolean
  commitLabel: string
  /** True while the pinned row's folder is the caller's current target, so the
   * row paints as chosen. */
  committed: boolean
  onCommit: (path: string) => void
  onOpen: (entry: DirEntryView) => void
  /** Lets the list shrink to a minimum floor in tight flex columns instead of
   * keeping its fixed height. */
  shrinkable?: boolean
}) {
  return (
    <ScrollArea
      className={`h-[50dvh] rounded-md border md:h-80 ${
        shrinkable ? "min-h-32 shrink" : ""
      }`}
    >
      {loading ? (
        <div
          className={`flex items-center justify-center ${
            shrinkable ? "h-full min-h-32" : "h-[50dvh] md:h-80"
          }`}
        >
          <Spinner size="lg" tone="muted" />
        </div>
      ) : (
        <div className="flex flex-col">
          {/* Pinned commit row for the current directory; browsing alone does not commit. */}
          <button
            type="button"
            onClick={() => onCommit(path)}
            className={`flex min-h-11 items-center gap-2 border-l-2 border-primary/60 px-3 py-2 text-left text-sm enabled:hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50 md:pointer-coarse:min-h-10 md:not-pointer-coarse:min-h-0 ${INSET_FOCUS_RING} ${
              committed ? "bg-accent" : "bg-muted/40"
            }`}
          >
            <FolderOpen className="size-4 shrink-0 text-muted-foreground" />
            <span className="min-w-0 truncate">
              {commitLabel} <InlineCode>{baseName(path)}</InlineCode>
            </span>
          </button>
          <ModalGroupHeading inset>Browse</ModalGroupHeading>
          {entries.map((entry) => {
            if (entry.is_parent) {
              return (
                <button
                  key={entry.path}
                  type="button"
                  onClick={() => onOpen(entry)}
                  // The words sit in separate boxes with no space between,
                  // which a screen reader would join into one.
                  aria-label={`Up to ${baseName(entry.path)}`}
                  className={`flex min-h-11 items-center gap-2 px-3 py-2 text-left text-sm enabled:hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50 md:pointer-coarse:min-h-10 md:not-pointer-coarse:min-h-0 ${INSET_FOCUS_RING}`}
                >
                  <CornerLeftUp className="size-4 shrink-0 text-muted-foreground" />
                  <span className="shrink-0">Up to</span>
                  <FolderPill name={baseName(entry.path)} />
                </button>
              )
            }
            // Git repositories navigate inward like plain folders rather than selecting.
            const Icon = entry.is_git_repo ? FolderGit2 : Folder
            return (
              <button
                key={entry.path}
                type="button"
                onClick={() => onOpen(entry)}
                aria-label={entry.is_git_repo ? `${entry.label}, git repository` : undefined}
                className={`flex min-h-11 items-center gap-2 px-3 py-2 text-left text-sm enabled:hover:bg-accent disabled:cursor-not-allowed disabled:opacity-50 md:pointer-coarse:min-h-10 md:not-pointer-coarse:min-h-0 ${INSET_FOCUS_RING}`}
              >
                <Icon className="size-4 shrink-0 text-muted-foreground" />
                <span className="flex-1 truncate">{entry.label}</span>
                {entry.is_git_repo ? (
                  <Badge variant="secondary" className="shrink-0">
                    git
                  </Badge>
                ) : null}
              </button>
            )
          })}
        </div>
      )}
    </ScrollArea>
  )
}
