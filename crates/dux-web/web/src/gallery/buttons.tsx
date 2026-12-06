import { StrictMode } from "react"
import { createRoot } from "react-dom/client"

import "../index.css"
import { ButtonGallery } from "./ButtonGallery"
import { installShellLayoutAttribute } from "@/lib/shellLayout"

document.documentElement.classList.add("dark")
document.documentElement.style.colorScheme = "dark"
// A narrow window shows the phone layout, touch floors included.
installShellLayoutAttribute(document)

createRoot(document.getElementById("root")!).render(
  <StrictMode>
    <ButtonGallery />
  </StrictMode>,
)
