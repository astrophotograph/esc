import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { render, screen, cleanup, waitFor, act } from '@testing-library/react'
import { defaultRgbView } from 'stretchinator'
import type { StretchCanvasProps } from 'stretchinator/react'
import { VideoFeed } from '../VideoFeed'
import { useTelescopeStore } from '../../stores/telescopeStore'
import { liveFrame } from '../../test/livePayload'
import type { LiveFrame } from '../../hooks/useLiveView'

const live = vi.hoisted(() => ({ frame: null as unknown, enabled: [] as boolean[] }))
vi.mock('../../hooks/useLiveView', async (original) => ({
  ...(await original<typeof import('../../hooks/useLiveView')>()),
  useLiveView: (_id: string, enabled: boolean) => {
    live.enabled.push(enabled)
    return { frame: live.frame, view: defaultRgbView(), version: 0, setView: () => {} }
  },
}))

// jsdom has no WebGL: the canvas is stood in for, and its props kept
const canvas = vi.hoisted(() => ({ props: null as unknown }))
vi.mock('stretchinator/react', async (original) => ({
  ...(await original<typeof import('stretchinator/react')>()),
  StretchCanvas: (props: StretchCanvasProps) => {
    canvas.props = props
    return <div data-testid="stretch-canvas" style={props.style} />
  },
}))
const canvasProps = () => canvas.props as StretchCanvasProps

function connected(stage: string | null) {
  useTelescopeStore.setState({
    telescopes: [{ id: 't1', name: 'mock', host: '127.0.0.1', port: 4700, status: 'connected' }],
    currentTelescopeId: 't1',
    telescopeStatus: stage ? { t1: { stage } } : {},
  } as never)
}

describe('VideoFeed', () => {
  let fetchMock: ReturnType<typeof vi.fn>

  beforeEach(() => {
    live.frame = null
    live.enabled = []
    canvas.props = null
    fetchMock = vi.fn(async () => new Response(new Blob(['jpeg']), { status: 200 }))
    vi.stubGlobal('fetch', fetchMock)
    URL.createObjectURL = vi.fn(() => 'blob:snapshot')
    URL.revokeObjectURL = vi.fn()
  })
  afterEach(() => {
    cleanup()
    vi.unstubAllGlobals()
  })

  const snapshots = () => fetchMock.mock.calls.filter(([url]) => String(url).includes('/snapshot/'))

  it('says so when the telescope is connected but the imaging connection is down', async () => {
    connected('Stack')
    useTelescopeStore.setState({
      telescopeStatus: { t1: { stage: 'Stack', imagingConnected: false } },
    } as never)
    render(<VideoFeed telescopeId="t1" />)
    expect(await screen.findByRole('alert')).toHaveTextContent('No imaging connection')
  })

  it('says nothing about the imaging connection when it is up or not reported', async () => {
    connected('Stack')
    const { unmount } = render(<VideoFeed telescopeId="t1" />)
    await waitFor(() => expect(screen.getByAltText('Telescope live feed')).toBeTruthy())
    expect(screen.queryByRole('alert')).toBeNull()
    unmount()

    useTelescopeStore.setState({
      telescopeStatus: { t1: { stage: 'Stack', imagingConnected: true } },
    } as never)
    render(<VideoFeed telescopeId="t1" />)
    await waitFor(() => expect(screen.getByAltText('Telescope live feed')).toBeTruthy())
    expect(screen.queryByRole('alert')).toBeNull()
  })

  it('shows server snapshots while there is no linear frame', async () => {
    connected('Stack')
    render(<VideoFeed telescopeId="t1" />)
    await waitFor(() => expect(screen.getByAltText('Telescope live feed')).toBeTruthy())
    expect(screen.queryByTestId('stretch-canvas')).toBeNull()
    expect(snapshots().length).toBeGreaterThan(0)
    expect(live.enabled.at(-1)).toBe(true)
  })

  it('draws the linear frame on the canvas, through the view, and stops asking for snapshots', async () => {
    connected('Stack')
    live.frame = liveFrame(3)
    render(<VideoFeed telescopeId="t1" zoom={2} rotation={90} panPosition={{ x: 5, y: -3 }} />)

    const shown = screen.getByTestId('stretch-canvas')
    expect(screen.queryByAltText('Telescope live feed')).toBeNull()
    expect(screen.getByText('LIVE')).toBeTruthy()
    // zoom, rotation and pan apply to the canvas as they do to the image
    expect(shown.style.transform).toBe('scale(2) rotate(90deg) translate(5px, -3px)')

    const props = canvasProps()
    expect(props.planes).toBe((live.frame as LiveFrame).planes)
    expect(props.view.channels.map((c) => c.id)).toEqual(['R', 'G', 'B'])
    expect(Object.keys(props.stretches!)).toEqual(['R', 'G', 'B'])

    await act(() => new Promise((resolve) => setTimeout(resolve, 50)))
    expect(snapshots()).toHaveLength(0)
  })

  it('a mono frame is drawn through one channel', () => {
    connected('Stack')
    live.frame = liveFrame(1)
    render(<VideoFeed telescopeId="t1" />)
    expect(canvasProps().view.channels.map((c) => c.id)).toEqual(['L'])
    expect(Object.keys(canvasProps().planes)).toEqual(['L'])
  })

  it('falls back to snapshots when the canvas cannot be drawn', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    connected('Stack')
    live.frame = liveFrame(3)
    render(<VideoFeed telescopeId="t1" />)
    expect(screen.getByTestId('stretch-canvas')).toBeTruthy()

    act(() => canvasProps().onError!('WebGL2 is not available'))
    await waitFor(() => expect(screen.getByAltText('Telescope live feed')).toBeTruthy())
    expect(screen.queryByTestId('stretch-canvas')).toBeNull()
    expect(snapshots().length).toBeGreaterThan(0)
    warn.mockRestore()
  })

  it('does not follow the frame while the telescope is idle', () => {
    connected('Idle')
    live.frame = liveFrame(3)
    render(<VideoFeed telescopeId="t1" />)
    expect(live.enabled.at(-1)).toBe(false)
    expect(screen.queryByTestId('stretch-canvas')).toBeNull()
  })
})
