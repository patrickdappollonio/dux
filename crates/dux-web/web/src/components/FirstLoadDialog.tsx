import { FolderGit2, ExternalLink } from "lucide-react"

import { Badge } from "@/components/ui/badge"
import { IconTile } from "@/components/IconTile"
import { ErrorLine } from "@/components/ErrorLine"
import { RetryButton } from "@/components/ui/retry-button"
import {
  Modal,
  useHeldWhileClosed,
  useModalLifetime,
  type ModalAction,
} from "@/components/modal"
import { useIsMobile } from "@/hooks/use-mobile"
import {
  WORKSPACE_UNREACHABLE_REASON,
  closeFirstLoad,
  isWorkspaceUnreachable,
  openAddProject,
  openReleaseNotes,
  useDux,
  type FirstLoadDialogState,
} from "@/lib/store"
import type { WelcomeScreenView } from "@/lib/bootstrapApi"
import { renderProse } from "@/lib/prose"
import { hasRenderableBody, NO_NOTES_EXPLANATION } from "@/lib/releaseNotes"

// Renders the first-run welcome and post-upgrade what's-new screens from server-projected plain prose.

const ART_COLUMN = "w-[152px]"
const DUCK_SIZE = "w-[118px]"

export function FirstLoadDialog() {
  const { firstLoad, standaloneEditor } = useDux()
  // Standalone editor tabs boot the same store; suppress onboarding there so it only opens in the main shell.
  const open = firstLoad !== null && !standaloneEditor
  const life = useModalLifetime(open)
  return life.mounted ? <FirstLoad key={life.epoch} open={open} onClosed={life.onClosed} /> : null
}

function FirstLoad({ open, onClosed }: { open: boolean; onClosed: () => void }) {
  const dux = useDux()
  const { firstLoad, bootstrap } = dux
  const workspaceUnreachable = isWorkspaceUnreachable(dux)
  const state = useHeldWhileClosed(open, firstLoad)
  const phone = useIsMobile()
  if (state === null) return null
  const isWelcome = state.screen === "welcome"
  const welcome = bootstrap?.welcome_screen
  const website = bootstrap?.website_url ?? ""
  const notesUrl = state.notes?.html_url ?? ""
  const title = isWelcome ? WELCOME_TITLE : whatsNewTitle(state)

  const actions: ModalAction[] = isWelcome
    ? [
        {
          label: "Visit the website",
          tone: "plain",
          icon: ExternalLink,
          // Following the link dismisses the screen so the version is recorded even if the user closes the tab.
          ...linkOrReason(website, "This server did not send the website's address."),
        },
        {
          label: "Add a project",
          tone: "primary",
          icon: FolderGit2,
          disabledReason: workspaceUnreachable ? WORKSPACE_UNREACHABLE_REASON : null,
          onSelect: () => {
            closeFirstLoad()
            openAddProject()
          },
        },
      ]
    : [
        { label: "Close", tone: "plain", onSelect: () => closeFirstLoad() },
        {
          label: "Open full notes",
          tone: "primary",
          icon: ExternalLink,
          ...linkOrReason(
            notesUrl,
            state.loading
              ? "The release notes are still loading."
              : "These release notes have no page to open.",
          ),
        },
      ]

  return (
    <Modal
      kind="report"
      open={open}
      onClose={() => closeFirstLoad()}
      onClosed={onClosed}
      // Auto-opened screens record dismissal on close, so browser Back should not close them.
      historyEntry={state.automatic !== true}
      // A corner close and only the screen's own buttons in the footer, where a
      // report would otherwise end with a Close.
      closeAt="corner"
      size="w700"
      title={
        phone ? (
          <span data-slot="first-load-masthead" className="flex items-center gap-3">
            <IconTile size="md" use="display">
              <img src="/dux-logo.png" alt="" aria-hidden className="size-7 object-contain" />
            </IconTile>
            <span className="min-w-0">{title}</span>
          </span>
        ) : (
          title
        )
      }
      description={
        isWelcome ? (
          welcome ? (
            <span className="font-medium text-foreground">{welcome.tagline}</span>
          ) : undefined
        ) : (
          <VersionChip state={state} />
        )
      }
      actions={actions}
      footerNote={
        (isWelcome ? website : notesUrl) === "" ? undefined : (
          <span className="break-all text-muted-foreground/70">{isWelcome ? website : notesUrl}</span>
        )
      }
    >
      <div className="flex gap-4">
        {phone ? null : (
          <div
            className={`flex shrink-0 items-center justify-center border-r border-border ${ART_COLUMN}`}
          >
            <img src="/dux-logo.png" alt="" aria-hidden className={`object-contain ${DUCK_SIZE}`} />
          </div>
        )}
        <div data-slot="first-load-body" className="flex min-w-0 flex-1 flex-col gap-3">
          {isWelcome ? <WelcomeContent welcome={welcome} /> : <WhatsNewContent state={state} />}
        </div>
      </div>
    </Modal>
  )
}

// A link while there is somewhere to go, and otherwise a button that takes no
// press and says why: an anchor cannot be disabled.
function linkOrReason(
  href: string,
  reason: string,
): { href: string; onSelect: () => void } | { onSelect: () => void; disabledReason: string } {
  return href === ""
    ? { onSelect: () => {}, disabledReason: reason }
    : { href, onSelect: () => closeFirstLoad() }
}

const WELCOME_TITLE = "Welcome to dux"

function WelcomeContent({ welcome }: { welcome: WelcomeScreenView | undefined }) {
  if (!welcome) {
    return (
      <p className="text-sm text-muted-foreground">
        This server did not send the welcome text.
      </p>
    )
  }
  return (
    <>
      {welcome.paragraphs.map((p, i) => (
        <p key={i} className="text-sm text-muted-foreground">
          {p}
        </p>
      ))}

      <ol className="mt-1 flex flex-col gap-3">
        {welcome.steps.map((step) => (
          <li key={step.number} className="flex gap-3">
            <IconTile size="sm" use="display">
              {step.number}
            </IconTile>
            <span className="flex min-w-0 flex-col gap-0.5">
              <span className="text-sm font-medium text-foreground">
                {step.title}
              </span>
              <span className="text-sm text-muted-foreground">
                {step.detail}
              </span>
            </span>
          </li>
        ))}
      </ol>
    </>
  )
}

function whatsNewTitle(state: FirstLoadDialogState): string {
  return state.notes?.headline || (state.loading ? "Loading…" : "Release notes")
}

function VersionChip({ state }: { state: FirstLoadDialogState }) {
  return (
    <span className="flex items-center gap-2 text-xs text-muted-foreground">
      <Badge variant="secondary">What&apos;s new in</Badge>
      <span className="font-mono">{state.notes?.version ?? ""}</span>
    </span>
  )
}

function WhatsNewContent({ state }: { state: FirstLoadDialogState }) {
  const notes = state.notes
  return (
    <>
      {state.loading ? (
        <p className="text-sm text-muted-foreground">
          Fetching the release notes from GitHub…
        </p>
      ) : state.error !== null ? (
        state.errorKind === "missing" ? (
          <p data-testid="whats-new-missing" className="text-sm text-muted-foreground">
            {typeof state.error === "string" ? state.error : renderProse(state.error)}
          </p>
        ) : (
          <>
            <ErrorLine shape="block" data-testid="whats-new-error">
              {typeof state.error === "string" ? state.error : renderProse(state.error)}
            </ErrorLine>
            {state.errorKind === "retryable" ? (
              <div className="self-start">
                <RetryButton onRetry={() => openReleaseNotes()} />
              </div>
            ) : null}
          </>
        )
      ) : notes && !hasRenderableBody(notes) ? (
        <p className="text-sm text-muted-foreground">{NO_NOTES_EXPLANATION}</p>
      ) : notes ? (
        <>
          {notes.paragraphs.map((p, i) => (
            <p key={i} className="text-sm text-muted-foreground">
              {p}
            </p>
          ))}
          {notes.sections.length > 0 ? (
            <>
              <p className="mt-1 text-sm font-medium text-foreground">
                In this release
              </p>
              <ul className="flex flex-col gap-1.5">
                {notes.sections.map((s, i) => (
                  <li
                    key={i}
                    className="flex gap-2 text-sm text-muted-foreground"
                  >
                    <span aria-hidden className="text-muted-foreground/60">
                      –
                    </span>
                    <span className="min-w-0">{s}</span>
                  </li>
                ))}
              </ul>
            </>
          ) : null}
        </>
      ) : null}
    </>
  )
}
