import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'

/** Stands in for the browser's EventSource: records listeners, lets a test send. */
class FakeEventSource {
  static instances: FakeEventSource[] = []
  listeners = new Map<string, Set<(e: Event) => void>>()
  closed = false

  constructor(public url: string) {
    FakeEventSource.instances.push(this)
  }
  addEventListener(name: string, listener: (e: Event) => void) {
    if (!this.listeners.has(name)) this.listeners.set(name, new Set())
    this.listeners.get(name)!.add(listener)
  }
  removeEventListener(name: string, listener: (e: Event) => void) {
    this.listeners.get(name)?.delete(listener)
  }
  close() {
    this.closed = true
  }
  /** Deliver a message as the server would: `event: name`, `data: data`. */
  send(name: string, data: string) {
    for (const listener of [...(this.listeners.get(name) ?? [])]) {
      listener({ data } as MessageEvent)
    }
  }
  /** Names something is listening for, the connection's own (open, error) left out. */
  names() {
    return [...this.listeners.entries()]
      .filter(([name, set]) => set.size > 0 && name !== 'open' && name !== 'error')
      .map(([name]) => name)
      .sort()
  }
}

const tauriHandlers = new Map<string, (event: { payload: unknown }) => void>()
const tauriUnlisten = vi.fn()
const tauriListen = vi.fn(async (name: string, cb: (event: { payload: unknown }) => void) => {
  tauriHandlers.set(name, cb)
  return tauriUnlisten
})
vi.mock('@tauri-apps/api/event', () => ({ listen: tauriListen }))

/** A fresh copy of the module, which decides desktop or web when it loads. */
async function loadApi(desktop: boolean) {
  vi.resetModules()
  if (desktop) {
    ;(window as unknown as Record<string, unknown>).__TAURI_INTERNALS__ = {}
  } else {
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  }
  return import('../api')
}

const message = (telescopeId: string | null, payload: unknown) =>
  JSON.stringify({ telescopeId, payload })

describe('listen', () => {
  beforeEach(() => {
    FakeEventSource.instances = []
    tauriHandlers.clear()
    tauriListen.mockClear()
    tauriUnlisten.mockClear()
    vi.stubGlobal('EventSource', FakeEventSource)
    vi.spyOn(console, 'warn').mockImplementation(() => {})
  })

  afterEach(() => {
    vi.unstubAllGlobals()
    vi.restoreAllMocks()
    delete (window as unknown as Record<string, unknown>).__TAURI_INTERNALS__
  })

  describe('in a browser', () => {
    it('opens no connection until something listens', async () => {
      await loadApi(false)
      expect(FakeEventSource.instances).toHaveLength(0)
    })

    it('gives a handler the payload and the telescope', async () => {
      const { listen } = await loadApi(false)
      const handler = vi.fn()
      listen('guard:refused', handler)

      const [source] = FakeEventSource.instances
      expect(source.url).toBe('/events')
      source.send('guard:refused', message('t1', { rule: 'sun_avoidance' }))
      source.send('guard:refused', message(null, 'no telescope'))

      expect(handler.mock.calls).toEqual([
        [{ rule: 'sun_avoidance' }, 't1'],
        ['no telescope', null],
      ])
    })

    it('shares one connection between handlers on different names', async () => {
      const { listen } = await loadApi(false)
      const connected = vi.fn()
      const responded = vi.fn()
      listen('telescope:connected', connected)
      listen('command:response', responded)

      expect(FakeEventSource.instances).toHaveLength(1)
      const [source] = FakeEventSource.instances
      expect(source.names()).toEqual(['command:response', 'telescope:connected'])

      source.send('telescope:connected', message('t1', { id: 't1' }))
      expect(connected).toHaveBeenCalledTimes(1)
      expect(responded).not.toHaveBeenCalled()
    })

    it('feeds two handlers on one name through one listener', async () => {
      const { listen } = await loadApi(false)
      const first = vi.fn()
      const second = vi.fn()
      const stopFirst = listen('device:event', first)
      listen('device:event', second)

      const [source] = FakeEventSource.instances
      expect(source.listeners.get('device:event')!.size).toBe(1)
      source.send('device:event', message('t1', { Event: 'PiStatus' }))
      stopFirst()
      source.send('device:event', message('t1', { Event: 'Stack' }))

      expect(first).toHaveBeenCalledTimes(1)
      expect(second).toHaveBeenCalledTimes(2)
      expect(source.closed).toBe(false)
    })

    it('closes the connection when the last handler stops, and opens a new one later', async () => {
      const { listen } = await loadApi(false)
      const stopA = listen('telescope:connected', vi.fn())
      const stopB = listen('command:response', vi.fn())
      const [source] = FakeEventSource.instances

      stopA()
      expect(source.closed).toBe(false)
      expect(source.names()).toEqual(['command:response'])
      stopB()
      expect(source.closed).toBe(true)
      expect(source.names()).toEqual([])
      // Stopping twice does nothing
      stopA()
      stopB()

      listen('telescope:connected', vi.fn())
      expect(FakeEventSource.instances).toHaveLength(2)
      expect(FakeEventSource.instances[1].closed).toBe(false)
    })

    it('drops a message that is not JSON or not the right shape', async () => {
      const { listen } = await loadApi(false)
      const handler = vi.fn()
      listen('command:response', handler)
      const [source] = FakeEventSource.instances

      source.send('command:response', 'not json {')
      source.send('command:response', JSON.stringify({ payload: 1 }))
      source.send('command:response', JSON.stringify({ telescopeId: 7, payload: 1 }))
      source.send('command:response', JSON.stringify('a string'))
      expect(handler).not.toHaveBeenCalled()
      expect(console.warn).toHaveBeenCalledTimes(4)

      source.send('command:response', message('t1', 1))
      expect(handler).toHaveBeenCalledWith(1, 't1')
    })

    it('hands a resync to its handler with how many were missed', async () => {
      const { listen, RESYNC_EVENT } = await loadApi(false)
      const handler = vi.fn()
      listen(RESYNC_EVENT, handler)

      FakeEventSource.instances[0].send('resync', JSON.stringify({ missed: 6 }))
      expect(handler).toHaveBeenCalledWith({ missed: 6 }, null)
    })

    it('says once that the stream is lost, however often the browser retries', async () => {
      const { listen } = await loadApi(false)
      listen('command:response', vi.fn())
      const [source] = FakeEventSource.instances

      source.send('error', '')
      source.send('error', '')
      source.send('error', '')
      expect(console.warn).toHaveBeenCalledTimes(1)

      // Back, then lost again: a new outage is said again
      source.send('open', '')
      source.send('error', '')
      expect(console.warn).toHaveBeenCalledTimes(2)
    })
  })

  describe('on the desktop', () => {
    it('listens through Tauri and unwraps the payload', async () => {
      const { listen } = await loadApi(true)
      const handler = vi.fn()
      listen('telescope:connected', handler)
      await vi.waitFor(() => expect(tauriHandlers.has('telescope:connected')).toBe(true))

      expect(FakeEventSource.instances).toHaveLength(0)
      tauriHandlers.get('telescope:connected')!({ payload: { id: 't1' } })
      tauriHandlers.get('telescope:connected')!({ payload: { telescope_id: 't2', n: 1 } })
      tauriHandlers.get('telescope:connected')!({ payload: 'bare' })

      expect(handler.mock.calls).toEqual([
        [{ id: 't1' }, 't1'],
        [{ telescope_id: 't2', n: 1 }, 't2'],
        ['bare', null],
      ])
    })

    it('stops listening, even when asked before Tauri has answered', async () => {
      const { listen } = await loadApi(true)
      const handler = vi.fn()
      const stop = listen('command:response', handler)
      stop()

      await vi.waitFor(() => expect(tauriUnlisten).toHaveBeenCalledTimes(1))
      tauriHandlers.get('command:response')?.({ payload: {} })
      expect(handler).not.toHaveBeenCalled()
    })
  })
})
