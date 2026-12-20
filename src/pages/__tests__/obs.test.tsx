import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { render, screen, cleanup, waitFor } from '@testing-library/react'
import { defaultRgbView } from 'stretchinator'
import type { StretchCanvasProps } from 'stretchinator/react'
import { matchObsPath, obsLink } from '../obsPath'
import { ObsPage, onlyConnected } from '../ObsPage'
import { liveFrame } from '../../test/livePayload'

const live = vi.hoisted(() => ({
  frame: null as unknown,
  ids: [] as (string | null)[],
  setView: null as unknown,
}))
vi.mock('../../hooks/useLiveView', async (original) => ({
  ...(await original<typeof import('../../hooks/useLiveView')>()),
  useLiveView: (id: string | null) => {
    live.ids.push(id)
    return { frame: live.frame, view: defaultRgbView(), version: 3, setView: live.setView }
  },
}))

const canvas = vi.hoisted(() => ({ props: null as unknown }))
vi.mock('stretchinator/react', async (original) => ({
  ...(await original<typeof import('stretchinator/react')>()),
  StretchCanvas: (props: StretchCanvasProps) => {
    canvas.props = props
    return <div data-testid="stretch-canvas" style={props.style} />
  },
}))
const canvasProps = () => canvas.props as StretchCanvasProps

describe('matchObsPath', () => {
  it('reads the telescope from the address', () => {
    expect(matchObsPath('/obs/abc')).toEqual({ telescopeId: 'abc' })
    expect(matchObsPath('/obs/abc/')).toEqual({ telescopeId: 'abc' })
    expect(matchObsPath('/obs/seestar%201')).toEqual({ telescopeId: 'seestar 1' })
    expect(matchObsPath('/obs/192.168.1.20:4700')).toEqual({ telescopeId: '192.168.1.20:4700' })
  })

  it('no telescope named', () => {
    expect(matchObsPath('/obs')).toEqual({ telescopeId: null })
    expect(matchObsPath('/obs/')).toEqual({ telescopeId: null })
  })

  it('anything else is the application', () => {
    for (const path of [
      '/',
      '',
      '/index.html',
      '/observe',
      '/obs/abc/def',
      '/x/obs/abc',
      '/OBS/abc',
    ]) {
      expect(matchObsPath(path), path).toBeNull()
    }
  })

  it('a badly encoded id is taken as written', () => {
    expect(matchObsPath('/obs/100%')).toEqual({ telescopeId: '100%' })
  })
})

describe('obsLink', () => {
  it('is on the page own origin in web mode, and on the web server port from the desktop app', () => {
    expect(obsLink('seestar 1', false, 'https://esc.example')).toBe(
      'https://esc.example/obs/seestar%201',
    )
    expect(obsLink('abc', true, 'tauri://localhost')).toBe('http://localhost:9846/obs/abc')
    expect(
      matchObsPath(new URL(obsLink('seestar 1', false, 'https://esc.example')).pathname),
    ).toEqual({
      telescopeId: 'seestar 1',
    })
  })
})

describe('onlyConnected', () => {
  it('is the telescope when exactly one is connected', () => {
    const t = (id: string, status: string) => ({ id, status })
    expect(onlyConnected([t('a', 'Disconnected'), t('b', 'Connected')])).toBe('b')
    expect(onlyConnected([t('a', 'connected')])).toBe('a')
    expect(onlyConnected([t('a', 'Connected'), t('b', 'Connected')])).toBeNull()
    expect(onlyConnected([t('a', 'Connecting'), t('b', 'Error("x")')])).toBeNull()
    expect(onlyConnected([])).toBeNull()
  })
})

describe('ObsPage', () => {
  let fetchMock: ReturnType<typeof vi.fn>

  beforeEach(() => {
    live.frame = null
    live.ids = []
    live.setView = vi.fn()
    canvas.props = null
    fetchMock = vi.fn(async () => Response.json([]))
    vi.stubGlobal('fetch', fetchMock)
  })
  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  it('is black and empty while there is no frame', () => {
    render(<ObsPage telescopeId="t1" />)
    const page = screen.getByTestId('obs-page')
    expect(page.style.background).toMatch(/#000|rgb\(0, 0, 0\)/)
    expect(page.style.cursor).toBe('none')
    expect(page.children).toHaveLength(0)
    expect(live.ids.at(-1)).toBe('t1')
  })

  it('shows only the picture: no controls, and nothing is ever sent', () => {
    live.frame = liveFrame(3)
    render(<ObsPage telescopeId="t1" />)

    const page = screen.getByTestId('obs-page')
    expect(page.children).toHaveLength(1)
    expect(screen.getByTestId('stretch-canvas').style.width).toBe('100vw')
    expect(screen.getByTestId('stretch-canvas').style.height).toBe('100vh')
    expect(
      document.querySelectorAll('button, input, [role="slider"], [role="switch"], svg'),
    ).toHaveLength(0)
    expect(document.documentElement.style.overflow).toBe('hidden')

    // OBS reads the canvas back
    expect(canvasProps().preserveDrawingBuffer).toBe(true)
    expect(canvasProps().view.channels.map((c) => c.id)).toEqual(['R', 'G', 'B'])

    expect(live.setView).not.toHaveBeenCalled()
    // a telescope was named: the server is not asked for anything here
    expect(fetchMock).not.toHaveBeenCalled()
  })

  it('goes black, without a message, when the picture cannot be drawn', async () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => {})
    live.frame = liveFrame(3)
    render(<ObsPage telescopeId="t1" />)
    canvasProps().onError!('WebGL2 is not available')
    await waitFor(() => expect(screen.getByTestId('obs-page').children).toHaveLength(0))
    expect(screen.getByTestId('obs-page').textContent).toBe('')
    error.mockRestore()
  })

  it('with no telescope named, shows the one that is connected', async () => {
    fetchMock.mockImplementation(async () =>
      Response.json([
        { id: 'a', status: 'Disconnected' },
        { id: 'b', status: 'Connected' },
      ]),
    )
    render(<ObsPage telescopeId={null} />)
    expect(live.ids.at(-1)).toBeNull()
    await waitFor(() => expect(live.ids.at(-1)).toBe('b'))
    expect(String(fetchMock.mock.calls[0][0])).toContain('get_telescopes')
    for (const [, init] of fetchMock.mock.calls) {
      expect((init as RequestInit | undefined)?.method ?? 'GET').not.toBe('PUT')
    }
  })

  it('with no telescope named and two connected, stays black', async () => {
    fetchMock.mockImplementation(async () =>
      Response.json([
        { id: 'a', status: 'Connected' },
        { id: 'b', status: 'Connected' },
      ]),
    )
    render(<ObsPage telescopeId={null} />)
    await waitFor(() => expect(fetchMock).toHaveBeenCalled())
    await new Promise((resolve) => setTimeout(resolve, 20))
    expect(live.ids.every((id) => id === null)).toBe(true)
  })
})
