/**
 * The picture and nothing else, for an OBS browser source: the telescope's
 * linear frame drawn through the view the control page set up, filling the
 * window on black. It only reads: nothing here changes the view.
 *
 * It is meant to be left running. No telescope, no frame or no server is a
 * black page that fills in by itself when they come back.
 */
import { useEffect, useMemo, useState } from 'react'
import { StretchCanvas } from 'stretchinator/react'
import { stretchesFor, useLiveView, viewForFrame } from '../hooks/useLiveView'
import { invoke } from '../services/api'

const TELESCOPE_POLL_MS = 5000

interface ListedTelescope {
  id: string
  status: unknown
}

/** The one telescope that is connected; null when there is none, or more than one. */
export function onlyConnected(telescopes: ListedTelescope[]): string | null {
  const connected = telescopes.filter((t) => String(t.status).toLowerCase() === 'connected')
  return connected.length === 1 ? connected[0].id : null
}

/** The telescope to show: the one named, or else the single connected one, looked for again every few seconds. */
function useObsTelescope(named: string | null): string | null {
  const [found, setFound] = useState<string | null>(null)
  useEffect(() => {
    if (named) return
    let stopped = false
    const look = async () => {
      try {
        const telescopes = await invoke<ListedTelescope[]>('get_telescopes')
        if (!stopped) setFound(onlyConnected(Array.isArray(telescopes) ? telescopes : []))
      } catch {
        // The server is away: keep what is showing and ask again
      }
    }
    void look()
    const timer = setInterval(() => void look(), TELESCOPE_POLL_MS)
    return () => {
      stopped = true
      clearInterval(timer)
    }
  }, [named])
  return named ?? found
}

export function ObsPage({ telescopeId }: { telescopeId: string | null }) {
  const id = useObsTelescope(telescopeId)
  const { frame, view } = useLiveView(id)
  const [failed, setFailed] = useState(false)

  const shownView = useMemo(() => (frame ? viewForFrame(view, frame) : null), [view, frame])
  const stretches = useMemo(() => (frame ? stretchesFor(view, frame) : undefined), [view, frame])

  // The page is the picture: no margins, no scrollbars, no cursor
  useEffect(() => {
    const { body, documentElement } = document
    const before = {
      margin: body.style.margin,
      background: body.style.background,
      overflow: documentElement.style.overflow,
    }
    body.style.margin = '0'
    body.style.background = '#000'
    documentElement.style.overflow = 'hidden'
    return () => {
      body.style.margin = before.margin
      body.style.background = before.background
      documentElement.style.overflow = before.overflow
    }
  }, [])

  return (
    <div
      data-testid="obs-page"
      style={{
        position: 'fixed',
        inset: 0,
        background: '#000',
        overflow: 'hidden',
        cursor: 'none',
      }}
    >
      {frame && shownView && !failed && (
        <StretchCanvas
          view={shownView}
          planes={frame.planes}
          stretches={stretches}
          preserveDrawingBuffer
          onError={(message) => {
            console.error(`The picture cannot be drawn: ${message}`)
            setFailed(true)
          }}
          style={{ width: '100vw', height: '100vh' }}
        />
      )}
    </div>
  )
}
