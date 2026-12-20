import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { render, screen, cleanup, fireEvent } from '@testing-library/react'
import { defaultRgbView, type View } from 'stretchinator'
import { LiveViewControls } from '../LiveViewControls'
import { stretchesFor, type LiveFrame, type ViewUpdate } from '../../hooks/useLiveView'
import { liveFrame } from '../../test/livePayload'

// The hook is replaced by a view held here; the rest of the module is real
const live = vi.hoisted(() => ({
  frame: null as unknown,
  view: null as unknown,
  setView: null as unknown,
}))
vi.mock('../../hooks/useLiveView', async (original) => ({
  ...(await original<typeof import('../../hooks/useLiveView')>()),
  useLiveView: () => ({ frame: live.frame, view: live.view, version: 0, setView: live.setView }),
}))

/** Render with this frame and view; `current()` is the view after the changes made. */
function show(frame: LiveFrame | null, view: View = defaultRgbView()) {
  let current = view
  let rerender: () => void = () => {}
  live.frame = frame
  live.view = current
  live.setView = (update: ViewUpdate) => {
    current = typeof update === 'function' ? update(current) : update
    live.view = current
    rerender()
  }
  const rendered = render(<LiveViewControls telescopeId="t1" />)
  rerender = () => rendered.rerender(<LiveViewControls telescopeId="t1" />)
  return { current: () => current }
}

const tabs = () => screen.queryAllByRole('tab').map((t) => t.textContent)
const slider = (name: string) => screen.queryByRole('slider', { name })

describe('LiveViewControls', () => {
  beforeEach(() => {
    // Radix measures its sliders
    globalThis.ResizeObserver ??= class {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver
  })
  afterEach(cleanup)

  it('says so when there is no frame yet', () => {
    show(null)
    expect(screen.getByText(/No frame from the telescope yet/)).toBeTruthy()
    expect(screen.queryByLabelText('Auto stretch')).toBeNull()
  })

  it('a colour frame has a tab per channel, a link switch and the colour controls', () => {
    show(liveFrame(3))
    expect(tabs()).toEqual(['Red', 'Green', 'Blue'])
    expect(screen.getByLabelText('Link channels')).toBeTruthy()
    expect(screen.getByRole('application', { name: /Red curve/ })).toBeTruthy()
    expect(screen.getByRole('application', { name: /Master curve/ })).toBeTruthy()
    expect(slider('Saturation')).toBeTruthy()
    expect(slider('Green removal')).toBeTruthy()
    // on auto: the background level, not black / white / midtone
    expect(slider('Background')).toBeTruthy()
    expect(slider('Midtone')).toBeNull()
  })

  it('a mono frame has one channel and no colour controls', () => {
    show(liveFrame(1))
    expect(tabs()).toEqual([])
    expect(screen.queryByLabelText('Link channels')).toBeNull()
    expect(screen.getByRole('application', { name: /Luminance curve/ })).toBeTruthy()
    expect(slider('Saturation')).toBeNull()
    expect(slider('Green removal')).toBeNull()
  })

  it('turning auto off starts the sliders where the auto stretch was, for that channel only', () => {
    const frame = liveFrame(3)
    const auto = stretchesFor(defaultRgbView(), frame)
    const { current } = show(frame)
    fireEvent.click(screen.getByRole('tab', { name: 'Green' }))
    fireEvent.click(screen.getByLabelText('Auto stretch'))

    const [r, g, b] = current().channels
    expect(g.auto).toBe(false)
    expect(g.black).toBeCloseTo(auto.G.black, 12)
    expect(g.mid).toBeCloseTo(auto.G.mid, 12)
    expect(g.white).toBe(1)
    expect(r.auto).toBe(true)
    expect(b.auto).toBe(true)
    // the picture does not move
    expect(stretchesFor(current(), frame).G).toEqual(auto.G)
    expect(slider('Black')).toBeTruthy()
    expect(slider('White')).toBeTruthy()
    expect(slider('Midtone')).toBeTruthy()
    expect(slider('Background')).toBeNull()
  })

  it('a slider changes its own channel', () => {
    const view = defaultRgbView()
    view.channels[2] = { ...view.channels[2], auto: false, black: 0.1, white: 0.9, mid: 0.5 }
    const { current } = show(liveFrame(3), view)
    fireEvent.click(screen.getByRole('tab', { name: 'Blue' }))
    fireEvent.keyDown(slider('Midtone')!, { key: 'ArrowRight' })
    expect(current().channels[2].mid).toBeCloseTo(0.501, 6)
    expect(current().channels[0]).toEqual(view.channels[0])
    expect(current().channels[1]).toEqual(view.channels[1])

    fireEvent.keyDown(slider('Saturation')!, { key: 'ArrowRight' })
    expect(current().saturation).toBeCloseTo(1.01, 6)
  })

  it('black cannot pass white', () => {
    const view = defaultRgbView()
    view.channels[0] = { ...view.channels[0], auto: false, black: 0.2, white: 0.2005, mid: 0.5 }
    const { current } = show(liveFrame(3), view)
    for (let i = 0; i < 5; i++) fireEvent.keyDown(slider('Black')!, { key: 'ArrowRight' })
    expect(current().channels[0].black).toBeLessThan(current().channels[0].white)
  })

  it('linking gives all three the first channel settings, and edits go to all', () => {
    const view = defaultRgbView()
    view.channels[0] = {
      ...view.channels[0],
      auto: false,
      black: 0.1,
      white: 0.8,
      mid: 0.3,
      curve: [
        [0, 0],
        [0.5, 0.7],
        [1, 1],
      ],
    }
    const { current } = show(liveFrame(3), view)
    fireEvent.click(screen.getByLabelText('Link channels'))

    expect(current().linked).toBe(true)
    for (const channel of current().channels) {
      expect(channel).toMatchObject({ auto: false, black: 0.1, white: 0.8, mid: 0.3 })
      expect(channel.curve).toEqual(view.channels[0].curve)
    }
    // colours are each channel's own
    expect(current().channels.map((c) => c.color)).toEqual(view.channels.map((c) => c.color))
    // one set of controls
    expect(tabs()).toEqual([])
    expect(screen.getByRole('application', { name: /All channels curve/ })).toBeTruthy()

    fireEvent.keyDown(slider('Midtone')!, { key: 'ArrowRight' })
    expect(current().channels.map((c) => c.mid)).toEqual(
      [0.301, 0.301, 0.301].map((v) => expect.closeTo(v, 6)),
    )

    fireEvent.click(screen.getByLabelText('Link channels'))
    expect(current().linked).toBe(false)
    expect(tabs()).toEqual(['Red', 'Green', 'Blue'])
  })

  it('a mono channel is added to the view when it is first changed', () => {
    const { current } = show(liveFrame(1))
    fireEvent.click(screen.getByLabelText('Auto stretch'))
    expect(current().channels.map((c) => c.id)).toEqual(['R', 'G', 'B', 'L'])
    expect(current().channels[3]).toMatchObject({ id: 'L', auto: false, color: [1, 1, 1] })
  })

  it('reset goes back to the default view', () => {
    const view = { ...defaultRgbView(), saturation: 2.5, linked: true }
    const { current } = show(liveFrame(3), view)
    fireEvent.click(screen.getByTitle('Reset to the default view'))
    expect(current()).toEqual(defaultRgbView())
  })

  it('says that a JPEG preview is already stretched', () => {
    show(liveFrame(3, 'jpeg'))
    expect(screen.getByText(/already stretched/)).toBeTruthy()
  })
})
