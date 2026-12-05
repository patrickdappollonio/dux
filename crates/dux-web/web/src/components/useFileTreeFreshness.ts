import { useEffect, useMemo, useRef, useState } from "react"
import type { RefObject } from "react"

import type { ChangesSliceView } from "@/lib/editorBuffers"
import { changedPathsFrom, dirsToRefetch } from "@/lib/fileTreeFreshness"
import { useRevisit } from "@/hooks/use-revisit"

/** Directories to refetch; `nonce` ensures identical repeats still trigger. */
export interface FileTreeRefresh {
  dirs: readonly string[]
  nonce: number
}

interface UseFileTreeFreshnessOptions {
  slice: ChangesSliceView | null
  loadedDirsRef: RefObject<readonly string[]>
  activeTabKey: string
  onRefreshRequested: () => void
}

interface FileTreeFreshness {
  refresh: FileTreeRefresh | null
  onRefreshSettled: (nonce: number) => void
  refreshAllLoadedDirs: () => void
}

/** Refreshes loaded tree directories on changed-files diffs, tab switches,
 * and window revisits (which catch ignored files git does not report). */
export function useFileTreeFreshness({
  slice,
  loadedDirsRef,
  activeTabKey,
  onRefreshRequested,
}: UseFileTreeFreshnessOptions): FileTreeFreshness {
  const [refresh, setRefresh] = useState<FileTreeRefresh | null>(null)
  const nonceRef = useRef(0)
  // In-flight gated refresh nonce; deduplicates overlapping revisits/tab switches.
  const revisitNonceRef = useRef<number | null>(null)
  // Null until the first loaded slice, which is treated as the baseline.
  const seenPathsRef = useRef<readonly string[] | null>(null)

  const onRefreshRequestedRef = useRef(onRefreshRequested)
  useEffect(() => {
    onRefreshRequestedRef.current = onRefreshRequested
  })

  function request(dirs: readonly string[]): number {
    nonceRef.current += 1
    const nonce = nonceRef.current
    // Replacing refresh state drops any older pending nonce, so clear the gate
    // before its missed settle can wedge future gated refreshes.
    revisitNonceRef.current = null
    setRefresh({ dirs: [...dirs], nonce })
    onRefreshRequestedRef.current()
    return nonce
  }

  function refreshLoadedDirs(gated: boolean): void {
    if (gated && revisitNonceRef.current !== null) return
    const dirs = loadedDirsRef.current ?? []
    if (dirs.length === 0) return
    const nonce = request(dirs)
    if (gated) revisitNonceRef.current = nonce
  }

  useRevisit(() => refreshLoadedDirs(true))

  // Skip mount: the tree already fetches its initial directories then.
  const seenTabKeyRef = useRef<string | null>(null)
  useEffect(() => {
    const previous = seenTabKeyRef.current
    seenTabKeyRef.current = activeTabKey
    if (previous !== null) refreshLoadedDirs(true)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeTabKey])

  const changedPathsKey = useMemo(
    () => JSON.stringify(changedPathsFrom(slice)),
    [slice],
  )

  useEffect(() => {
    if (!slice || slice.phase !== "loaded") return
    const next = JSON.parse(changedPathsKey) as string[]
    const previous = seenPathsRef.current
    seenPathsRef.current = next
    if (previous === null) return
    const dirs = dirsToRefetch(
      previous,
      next,
      new Set(loadedDirsRef.current ?? []),
    )
    if (dirs.length === 0) return
    request(dirs)
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [changedPathsKey, slice?.phase])

  return {
    refresh,
    onRefreshSettled: (nonce: number) => {
      if (revisitNonceRef.current === nonce) revisitNonceRef.current = null
    },
    refreshAllLoadedDirs: () => refreshLoadedDirs(false),
  }
}
