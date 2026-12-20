import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import { defaultRgbView, type View } from 'stretchinator'
import {
  LiveViewClient,
  channelIds,
  stretchesFor,
  viewForFrame,
  withChannel,
  type LiveFrame,
} from '../useLiveView'
import { payload } from '../../test/livePayload'

class FakeEventSource {
  static instances: FakeEventSource[] = []
  listeners = new Map<string, Set<(e: MessageEvent) => void>>()
  closed = false
  constructor(public url: string) {
    FakeEventSource.instances.push(this)
  }
  addEventListener(name: string, listener: (e: MessageEvent) => void) {
    if (!this.listeners.has(name)) this.listeners.set(name, new Set())
    this.listeners.get(name)!.add(listener)
  }
  removeEventListener(name: string, listener: (e: MessageEvent) => void) {
    this.listeners.get(name)?.delete(listener)
  }
  close() {
    this.closed = true
  }
  /** The server says the stored view is now this. */
  view(version: number, view: View) {
    const data = JSON.stringify({ version, view })
    for (const listener of [...(this.listeners.get('view') ?? [])])
      listener({ data } as MessageEvent)
  }
}

interface Call {
  url: string
  method: string
  ifNoneMatch: string | null
  body: View | null
}

/** A server: frames by ETag, and a view store that counts versions. */
function fakeServer() {
  const calls: Call[] = []
  const server = {
    calls,
    /** What `/frame` answers next: a status, or a frame. */
    frame: { status: 204 } as {
      status: number
      etag?: string
      body?: ArrayBuffer
      source?: string
    },
    version: 0,
    putStatus: 200,
    /** PUTs wait here until the test lets them through. */
    hold: null as Promise<void> | null,
    puts: () => calls.filter((c) => c.method === 'PUT'),
    frames: () => calls.filter((c) => c.url.includes('/frame/')),
    fetch: (async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = String(input)
      const method = init?.method ?? 'GET'
      const headers = new Headers(init?.headers)
      const body = typeof init?.body === 'string' ? (JSON.parse(init.body) as View) : null
      calls.push({ url, method, ifNoneMatch: headers.get('If-None-Match'), body })
      if (url.includes('/frame/')) {
        const f = server.frame
        if (f.status === 200 && headers.get('If-None-Match') === f.etag) {
          return new Response(null, { status: 304, headers: { ETag: f.etag! } })
        }
        if (f.status !== 200) return new Response(null, { status: f.status })
        return new Response(f.body, {
          status: 200,
          headers: { ETag: f.etag!, 'X-Frame-Source': f.source ?? 'raw' },
        })
      }
      if (method === 'PUT') {
        if (server.hold) await server.hold
        if (server.putStatus !== 200)
          return new Response('{"error":"no"}', { status: server.putStatus })
        server.version++
        return Response.json({ version: server.version, view: body })
      }
      return Response.json({ version: server.version, view: defaultRgbView() })
    }) as typeof fetch,
  }
  return server
}

const saturated = (saturation: number): View => ({ ...defaultRgbView(), saturation })

describe('LiveViewClient', () => {
  let server: ReturnType<typeof fakeServer>
  let client: LiveViewClient
  const events = () => FakeEventSource.instances[FakeEventSource.instances.length - 1]

  beforeEach(() => {
    vi.useFakeTimers()
    FakeEventSource.instances = []
    server = fakeServer()
    client = new LiveViewClient('scope 1', {
      base: '',
      fetch: server.fetch,
      EventSource: FakeEventSource as unknown as new (url: string) => EventSource,
    })
  })

  afterEach(() => {
    client.stop()
    vi.useRealTimers()
  })

  it('asks for the frame about once a second, by the telescope id', async () => {
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    expect(server.frames()).toHaveLength(1)
    expect(server.frames()[0].url).toBe('/frame/scope%201')
    expect(client.getState().frame).toBeNull() // 204: no frame yet

    await vi.advanceTimersByTimeAsync(3000)
    expect(server.frames()).toHaveLength(4)
    expect(events().url).toBe('/view/scope%201/events')
  })

  it('keeps the current frame on 304 and replaces it when the ETag changes', async () => {
    server.frame = { status: 200, etag: '"a-1"', body: payload(3, 0.1), source: 'raw-sensor' }
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    const first = client.getState().frame!
    expect(first.etag).toBe('"a-1"')
    expect(first.source).toBe('raw-sensor')
    expect(Object.keys(first.planes)).toEqual(['R', 'G', 'B'])
    expect(first.planes.R.version).toBe('"a-1"')

    // The next poll names the frame it has, and gets 304
    await vi.advanceTimersByTimeAsync(1000)
    expect(server.frames()[1].ifNoneMatch).toBe('"a-1"')
    expect(client.getState().frame).toBe(first)

    server.frame = { status: 200, etag: '"a-2"', body: payload(1, 0.2) }
    await vi.advanceTimersByTimeAsync(1000)
    const second = client.getState().frame!
    expect(second.etag).toBe('"a-2"')
    expect(second.source).toBe('raw')
    expect(Object.keys(second.planes)).toEqual(['L'])
  })

  it('drops the frame when the server no longer has one, and takes the next', async () => {
    server.frame = { status: 200, etag: '"a-1"', body: payload(3, 0.1) }
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    expect(client.getState().frame).not.toBeNull()

    // The server restarted: no frame yet
    server.frame = { status: 204 }
    await vi.advanceTimersByTimeAsync(1000)
    expect(client.getState().frame).toBeNull()

    // Its first frame, with an ETag from the new run
    server.frame = { status: 200, etag: '"b-1"', body: payload(3, 0.1) }
    await vi.advanceTimersByTimeAsync(1000)
    expect(client.getState().frame!.etag).toBe('"b-1"')
    // asked without If-None-Match: there was nothing to compare with
    expect(server.frames().at(-1)!.ifNoneMatch).toBeNull()
  })

  it('drops the frame after the server has failed five times in a row', async () => {
    server.frame = { status: 200, etag: '"a-1"', body: payload(3, 0.1) }
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    expect(client.getState().frame).not.toBeNull()

    server.frame = { status: 500 }
    await vi.advanceTimersByTimeAsync(4000)
    expect(client.getState().frame).not.toBeNull()
    await vi.advanceTimersByTimeAsync(1000)
    expect(client.getState().frame).toBeNull()
  })

  it('tells its listeners, and stops asking when stopped', async () => {
    const listener = vi.fn()
    const unsubscribe = client.subscribe(listener)
    server.frame = { status: 200, etag: '"a-1"', body: payload(3, 0.1) }
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    expect(listener).toHaveBeenCalledTimes(1)

    unsubscribe()
    client.stop()
    expect(events().closed).toBe(true)
    const asked = server.frames().length
    await vi.advanceTimersByTimeAsync(5000)
    expect(server.frames()).toHaveLength(asked)
  })

  it('applies a change at once and sends it once, 150 ms after the last one', async () => {
    client.start()
    await vi.advanceTimersByTimeAsync(0)

    // A drag: many changes, 20 ms apart
    for (let i = 1; i <= 10; i++) {
      client.setView(saturated(1 + i / 10))
      expect(client.getState().view.saturation).toBe(1 + i / 10)
      await vi.advanceTimersByTimeAsync(20)
    }
    expect(server.puts()).toHaveLength(0)

    await vi.advanceTimersByTimeAsync(150)
    expect(server.puts()).toHaveLength(1)
    expect(server.puts()[0].url).toBe('/view/scope%201')
    expect(server.puts()[0].body!.saturation).toBe(2)
    expect(client.getState().version).toBe(1)

    // A function sees the current view
    client.setView((view) => ({ ...view, greenRemoval: 0.5 }))
    await vi.advanceTimersByTimeAsync(150)
    expect(server.puts()[1].body).toMatchObject({ saturation: 2, greenRemoval: 0.5 })
  })

  it('applies a view another tab stored', async () => {
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    events().view(0, defaultRgbView())
    expect(client.getState().version).toBe(0)

    events().view(3, saturated(2.5))
    expect(client.getState()).toMatchObject({ version: 3, view: { saturation: 2.5 } })
    expect(server.puts()).toHaveLength(0)
  })

  it('ignores the server while a change of its own is on the way', async () => {
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    events().view(4, saturated(1.2))

    // Mid-drag: not sent yet
    client.setView(saturated(2))
    events().view(5, saturated(0.3))
    expect(client.getState().view.saturation).toBe(2)

    // Sent, not answered yet
    let release = () => {}
    server.hold = new Promise((resolve) => (release = resolve))
    server.version = 5
    await vi.advanceTimersByTimeAsync(150)
    expect(server.puts()).toHaveLength(1)
    events().view(5, saturated(0.3))
    expect(client.getState().view.saturation).toBe(2)

    release()
    await vi.advanceTimersByTimeAsync(0)
    expect(client.getState()).toMatchObject({ version: 6, view: { saturation: 2 } })
  })

  it('ignores a version that is not newer than its own last PUT', async () => {
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    server.version = 4
    client.setView(saturated(2))
    await vi.advanceTimersByTimeAsync(150)
    expect(client.getState().version).toBe(5)

    // Its own PUT coming back, and one from before it
    events().view(5, saturated(2))
    events().view(4, saturated(0.3))
    expect(client.getState()).toMatchObject({ version: 5, view: { saturation: 2 } })

    // A newer one is someone else's
    events().view(6, saturated(0.7))
    expect(client.getState()).toMatchObject({ version: 6, view: { saturation: 0.7 } })
  })

  it('sends a change made while a PUT was out once that PUT is back', async () => {
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    let release = () => {}
    server.hold = new Promise((resolve) => (release = resolve))
    client.setView(saturated(2))
    await vi.advanceTimersByTimeAsync(150)
    client.setView(saturated(2.5))
    await vi.advanceTimersByTimeAsync(150)
    expect(server.puts()).toHaveLength(1)

    server.hold = null
    release()
    await vi.advanceTimersByTimeAsync(0)
    expect(server.puts()).toHaveLength(2)
    expect(server.puts()[1].body!.saturation).toBe(2.5)
    expect(client.getState()).toMatchObject({ version: 2, view: { saturation: 2.5 } })
  })

  it('keeps the local view when the server refuses it, and listens again', async () => {
    const warn = vi.spyOn(console, 'warn').mockImplementation(() => {})
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    server.putStatus = 400
    client.setView(saturated(2))
    await vi.advanceTimersByTimeAsync(150)
    expect(client.getState().view.saturation).toBe(2)
    expect(warn).toHaveBeenCalled()

    events().view(1, saturated(0.7))
    expect(client.getState().view.saturation).toBe(0.7)
    warn.mockRestore()
  })

  it('ignores something that is not a view', async () => {
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    events().view(2, { ...defaultRgbView(), saturation: 99 })
    events().view(2, { nonsense: true } as unknown as View)
    for (const listener of events().listeners.get('view')!)
      listener({ data: '{not json' } as MessageEvent)
    expect(client.getState().version).toBe(0)
  })

  it('sends a waiting change when stopped rather than losing it', async () => {
    client.start()
    await vi.advanceTimersByTimeAsync(0)
    client.setView(saturated(2))
    client.stop()
    await vi.advanceTimersByTimeAsync(0)
    expect(server.puts()).toHaveLength(1)
  })

  it('reads the view once when there is no EventSource', async () => {
    server.version = 7
    const plain = new LiveViewClient('t', {
      base: 'http://localhost:9847',
      fetch: server.fetch,
      EventSource: undefined,
    })
    // jsdom has no EventSource either
    plain.start()
    await vi.advanceTimersByTimeAsync(0)
    expect(
      server.calls.some((c) => c.url === 'http://localhost:9847/view/t' && c.method === 'GET'),
    ).toBe(true)
    expect(plain.getState().version).toBe(7)
    plain.stop()
  })
})

describe('what is drawn', () => {
  async function frameOf(channels: 1 | 3, source: LiveFrame['source'] = 'raw'): Promise<LiveFrame> {
    const server = fakeServer()
    server.frame = { status: 200, etag: '"f"', body: payload(channels, 0.1), source }
    const client = new LiveViewClient('t', {
      base: '',
      fetch: server.fetch,
      EventSource: undefined,
    })
    client.start()
    await vi.waitFor(() => expect(client.getState().frame).not.toBeNull())
    client.stop()
    return client.getState().frame!
  }

  it('a mono frame is drawn through channel L, a colour frame through R, G and B', async () => {
    const mono = await frameOf(1)
    const color = await frameOf(3)
    expect(channelIds(mono)).toEqual(['L'])
    expect(channelIds(color)).toEqual(['R', 'G', 'B'])

    const view = defaultRgbView()
    expect(viewForFrame(view, color).channels.map((c) => c.id)).toEqual(['R', 'G', 'B'])
    const shown = viewForFrame(view, mono)
    expect(shown.channels).toHaveLength(1)
    expect(shown.channels[0]).toMatchObject({ id: 'L', color: [1, 1, 1], auto: true })
    expect(shown.master).toBe(view.master)
  })

  it('changing a channel the view lacks adds it, and leaves the others', () => {
    const view = defaultRgbView()
    const changed = withChannel(view, 'L', (c) => ({ ...c, auto: false, mid: 0.3 }))
    expect(changed.channels.map((c) => c.id)).toEqual(['R', 'G', 'B', 'L'])
    expect(changed.channels[3]).toMatchObject({ auto: false, mid: 0.3 })

    const again = withChannel(changed, 'G', (c) => ({ ...c, black: 0.1 }))
    expect(again.channels.map((c) => c.id)).toEqual(['R', 'G', 'B', 'L'])
    expect(again.channels[1].black).toBe(0.1)
    expect(again.channels[0]).toBe(changed.channels[0])
  })

  it('a channel off auto gets its own numbers; a JPEG on auto is left alone', async () => {
    const color = await frameOf(3)
    const view = withChannel(defaultRgbView(), 'R', (c) => ({
      ...c,
      auto: false,
      black: 0.05,
      white: 0.8,
      mid: 0.2,
    }))
    const stretches = stretchesFor(view, color)
    expect(stretches.R).toEqual({ black: 0.05, white: 0.8, mid: 0.2 })
    // auto: black below the median, midtone well under a half
    expect(stretches.G.black).toBeGreaterThan(0)
    expect(stretches.G.black).toBeLessThan(0.1)
    expect(stretches.G.mid).toBeLessThan(0.5)

    const jpeg = await frameOf(3, 'jpeg')
    const identity = { black: 0, white: 1, mid: 0.5 }
    expect(stretchesFor(defaultRgbView(), jpeg)).toEqual({ R: identity, G: identity, B: identity })
    expect(stretchesFor(view, jpeg).R).toEqual({ black: 0.05, white: 0.8, mid: 0.2 })
  })

  it('linked channels share one transfer function', async () => {
    const color = await frameOf(3)
    const linked = stretchesFor({ ...defaultRgbView(), linked: true }, color)
    expect(linked.R.mid).toBe(linked.G.mid)
    expect(linked.G.mid).toBe(linked.B.mid)
    expect(linked.R.white - linked.R.black).toBeCloseTo(linked.B.white - linked.B.black, 12)
  })
})
