import { useEffect, useState } from "react"

/** Mints a Blob object URL for `content` and revokes it on change, null, or unmount. */
export function useObjectUrl(
  content: string | null,
  type: string,
): string | null {
  const [url, setUrl] = useState<string | null>(null)
  useEffect(() => {
    // Keeps URL lifetime synchronized with content; cleanup revokes the prior URL.
    if (content === null) {
      // eslint-disable-next-line react-hooks/set-state-in-effect
      setUrl(null)
      return
    }
    const next = URL.createObjectURL(new Blob([content], { type }))
    setUrl(next)
    return () => URL.revokeObjectURL(next)
  }, [content, type])
  return url
}
