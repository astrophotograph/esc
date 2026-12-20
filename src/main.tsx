import React from 'react'
import ReactDOM from 'react-dom/client'
import './styles/globals.css'
import { matchObsPath } from './pages/obsPath'

const root = ReactDOM.createRoot(document.getElementById('root')!)
const obs = matchObsPath(window.location.pathname)

if (obs) {
  // /obs/<telescope id>: the picture alone, for an OBS browser source. The
  // application (its stores, events and toasts) is not loaded at all.
  void import('./pages/ObsPage').then(({ ObsPage }) => {
    root.render(
      <React.StrictMode>
        <ObsPage telescopeId={obs.telescopeId} />
      </React.StrictMode>,
    )
  })
} else {
  void Promise.all([
    import('./App'),
    import('./contexts/ThemeContext'),
    import('./hooks/useFontScaling'),
  ]).then(([{ default: App }, { ThemeProvider }, { initializeFontScaling }]) => {
    // Initialize font scaling early to prevent flash of unstyled content
    initializeFontScaling()
    root.render(
      <React.StrictMode>
        <ThemeProvider>
          <App />
        </ThemeProvider>
      </React.StrictMode>,
    )
  })
}
