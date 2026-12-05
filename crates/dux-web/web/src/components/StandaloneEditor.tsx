import { Spinner } from "@/components/Spinner"
import { RouteNotFoundScreen } from "@/components/RouteNotFoundScreen"
import { EditorBody } from "@/components/EditorBody"
import { useIsMobile } from "@/hooks/use-mobile"
import { useVisualViewportHeight } from "@/hooks/use-visual-viewport"
import { swallowMissedFileDrop } from "@/lib/editorDrop"
import { useDux } from "@/lib/store"
import { rootKey } from "@/lib/editorRoot"
import { keyboardLikelyOpen } from "@/lib/viewport"
import { SHELL_SAFE_TOP, shellHeight } from "@/lib/appViewport"

// Full-tab editor surface (`#/editor/<root>[/<mode>/<encoded-path>]`); carries
// `MobileApp`'s safe-area padding and visual-viewport pin on phones.
export function StandaloneEditorShell() {
  const { editorTarget, routeNotFound } = useDux()
  const isMobile = useIsMobile()
  // The editor always holds a focusable input, so pin whenever the phone reports a viewport height.
  const viewportHeight = useVisualViewportHeight()
  const constrainToKeyboard = isMobile && viewportHeight !== null
  // Keep the bottom inset for the home indicator, except while pinned above an
  // open keyboard, where it leaves a dead strip between the editor and the keys.
  const dropBottomInset =
    constrainToKeyboard &&
    viewportHeight !== null &&
    keyboardLikelyOpen(viewportHeight, window.innerHeight)

  return (
    <div
      className="flex min-h-0 flex-col overflow-hidden bg-background"
      // Prevent missed file drops from navigating the tab and discarding unsaved buffers.
      onDragOver={swallowMissedFileDrop}
      onDrop={swallowMissedFileDrop}
      style={{
        height: shellHeight(
          constrainToKeyboard && viewportHeight !== null ? viewportHeight : null,
        ),
        paddingTop: SHELL_SAFE_TOP,
        paddingBottom: dropBottomInset ? 0 : "env(safe-area-inset-bottom)",
        paddingLeft: "env(safe-area-inset-left)",
        paddingRight: "env(safe-area-inset-right)",
      }}
    >
      {routeNotFound !== null ? (
        <RouteNotFoundScreen missing={routeNotFound} />
      ) : editorTarget === null ? (
        // Booting: the spine has not resolved the deep link yet.
        <div className="flex h-full items-center justify-center text-muted-foreground">
          <Spinner kind="ring" size="lg" />
        </div>
      ) : (
        <EditorBody
          key={rootKey(editorTarget.root)}
          root={editorTarget.root}
          standalone
        />
      )}
    </div>
  )
}
