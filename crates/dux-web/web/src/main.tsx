import { StrictMode } from 'react'
import { createRoot } from 'react-dom/client'
import './index.css'
import App from './App.tsx'
import { AuthGate } from './components/AuthGate.tsx'
import { RootErrorBoundary } from './components/RootErrorBoundary.tsx'
import { RowReasonContext } from './components/modal/rowReason.ts'
import { useRowChangeReason } from './hooks/use-agent-active-elsewhere.ts'
import { watchComposition } from './lib/clipboard.ts'
import { answerOpenedTabs } from './lib/openerPage.ts'
import { installShellLayoutAttribute } from './lib/shellLayout.ts'
import { registerServiceWorker } from './lib/sw.ts'

document.documentElement.classList.add('dark')
document.documentElement.style.colorScheme = 'dark'

// The `md:`/`max-md:` classes style for the layout this marks (lib/shellLayout.ts).
installShellLayoutAttribute(document)

// Tracks IME composition so clipboard copies do not steal focus mid-composition.
watchComposition(document)

// An editor tab opened from this page writes as this page (lib/openerPage.ts).
answerOpenedTabs()

// Offline-fallback PWA support (dormant on insecure origins; see lib/sw.ts).
registerServiceWorker()

createRoot(document.getElementById('root')!).render(
  <StrictMode>
    <RootErrorBoundary>
      {/* Every modal whose action changes a row asks this whether it may. */}
      <RowReasonContext.Provider value={useRowChangeReason}>
        <AuthGate>
          <App />
        </AuthGate>
      </RowReasonContext.Provider>
    </RootErrorBoundary>
  </StrictMode>,
)
