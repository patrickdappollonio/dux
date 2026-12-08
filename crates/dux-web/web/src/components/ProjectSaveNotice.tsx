import { CircleAlert, TriangleAlert } from "lucide-react"
import { renderNotice } from "@/components/renderNotice"

import { Notice } from "@/components/Notice"
import { type Prose } from "@/lib/prose"

/** dux's sentence for a settings save it stopped, shown in the form that sent
 * it, with its names as chips; a warning when part of the save was applied. */
export function ProjectSaveNotice({
  tone,
  said,
}: {
  tone: "error" | "warning"
  said: string | Prose
}) {
  const danger = tone === "error"
  return (
    <Notice
      shape="box"
      tone={danger ? "danger" : "warning"}
      icon={danger ? CircleAlert : TriangleAlert}
    >
      <div className="wrap-break-word">
        {renderNotice(said)}
      </div>
    </Notice>
  )
}
