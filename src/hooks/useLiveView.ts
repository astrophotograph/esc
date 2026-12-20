/**
 * The live picture of a telescope, drawn in the browser.
 *
 * Two things come from the server: the newest frame, linear (`GET /frame/:id`,
 * polled, cheap when nothing changed), and the view, which says how that frame
 * is shown (`/view/:id`: read, written, and pushed to every page that shows
 * the telescope). `useLiveView` gives a component both, and a `setView` that
 * changes the picture at once and tells the server shortly after.
 */
import { useCallback, useSyncExternalStore } from 'react'
import {
  channelFor,
  computeMtfSolution,
  defaultRgbView,
  parseDisplayPayload,
  parseView,
  solutionToStretches,
  solverInput,
  stretchFor,
  type DisplayPayload,
  type Stretch,
  type View,
} from 'stretchinator'
import { planesFromPayload, type Plane } from 'stretchinator/react'
import { runtime } from '../services/api'

/** What the samples of a frame are (the server's `X-Frame-Source`). */
export type FrameSource = 'raw' | 'raw-sensor' | 'jpeg'

export interface LiveFrame {
  /** Changes with every frame. */
  etag: string
  source: FrameSource
  payload: DisplayPayload
  /** The payload's planes by channel id: R, G, B, or L for mono. */
  planes: Record<string, Plane>
}

export interface LiveViewState {
  /** The newest frame, or null before the first one (and after the telescope stops sending). */
  frame: LiveFrame | null
  view: View
  /** The version of `view` on the server; 0 for the default nobody changed. */
  version: number
}

export type ViewUpdate = View | ((view: View) => View)

/** The parts of the browser the client uses, replaceable in tests. */
export interface LiveViewOptions {
  /** Where the streaming routes are: '' for the same origin. */
  base?: string
  fetch?: typeof fetch
  EventSource?: new (url: string) => EventSource
  /** How often the frame is asked for. */
  pollMs?: number
  /** How long after the last change the view is sent. */
  debounceMs?: number
}

const POLL_MS = 1000
const DEBOUNCE_MS = 150
/** After this many failed polls in a row the frame is dropped, and the page falls back to snapshots. */
const MAX_FAILURES = 5
/** Sigma of the linked stretch: what ESC's server-side stretch uses. */
const LINKED_SIGMA = 3

/** Where the frame and view routes are served: the streaming port in the desktop app. */
export function liveBase(): string {
  return runtime.isTauri ? 'http://localhost:9847' : ''
}

/** One telescope's frame and view, kept current. Framework-free; `useLiveView` wraps it. */
export class LiveViewClient {
  private state: LiveViewState = { frame: null, view: defaultRgbView(), version: 0 }
  private listeners = new Set<() => void>()
  private running = false
  private pollTimer: ReturnType<typeof setTimeout> | null = null
  private putTimer: ReturnType<typeof setTimeout> | null = null
  private events: EventSource | null = null
  private failures = 0
  /** Changes made here that the server has not confirmed yet. */
  private unsent = false
  private sending = false
  /** The highest version the server gave one of our own PUTs. */
  private acked = 0

  private readonly base: string
  private readonly fetchFn: typeof fetch
  private readonly EventSourceCtor: (new (url: string) => EventSource) | undefined
  private readonly pollMs: number
  private readonly debounceMs: number

  constructor(
    readonly telescopeId: string,
    options: LiveViewOptions = {},
  ) {
    this.base = options.base ?? liveBase()
    this.fetchFn = options.fetch ?? ((...args) => fetch(...args))
    this.EventSourceCtor =
      options.EventSource ?? (typeof EventSource === 'undefined' ? undefined : EventSource)
    this.pollMs = options.pollMs ?? POLL_MS
    this.debounceMs = options.debounceMs ?? DEBOUNCE_MS
  }

  getState = (): LiveViewState => this.state

  subscribe = (listener: () => void): (() => void) => {
    this.listeners.add(listener)
    return () => this.listeners.delete(listener)
  }

  private set(patch: Partial<LiveViewState>) {
    this.state = { ...this.state, ...patch }
    for (const listener of [...this.listeners]) listener()
  }

  private url(path: string): string {
    return `${this.base}/${path}/${encodeURIComponent(this.telescopeId)}`
  }

  start() {
    if (this.running) return
    this.running = true
    this.failures = 0
    void this.poll()
    if (this.EventSourceCtor) {
      // The stream sends the view on connect, and again after a reconnect
      this.events = new this.EventSourceCtor(`${this.url('view')}/events`)
      this.events.addEventListener('view', this.onViewEvent as EventListener)
    } else {
      void this.fetchView()
    }
  }

  stop() {
    this.running = false
    if (this.pollTimer) clearTimeout(this.pollTimer)
    this.pollTimer = null
    this.events?.removeEventListener('view', this.onViewEvent as EventListener)
    this.events?.close()
    this.events = null
    // A change still waiting is sent now rather than lost
    if (this.putTimer) {
      clearTimeout(this.putTimer)
      this.putTimer = null
      void this.send()
    }
  }

  // --- the frame -----------------------------------------------------------

  private async poll() {
    if (!this.running) return
    try {
      await this.fetchFrame()
      this.failures = 0
    } catch {
      this.failures++
      if (this.failures >= MAX_FAILURES && this.state.frame) this.set({ frame: null })
    }
    if (this.running) this.pollTimer = setTimeout(() => void this.poll(), this.pollMs)
  }

  private async fetchFrame() {
    const current = this.state.frame
    const response = await this.fetchFn(this.url('frame'), {
      cache: 'no-store',
      headers: current ? { 'If-None-Match': current.etag } : undefined,
    })
    // 304: nothing new
    if (response.status === 304) return
    // 204: the server has no frame (yet, or again after a restart)
    if (response.status === 204) {
      if (current) this.set({ frame: null })
      return
    }
    if (!response.ok) throw new Error(`frame: ${response.status}`)
    const etag = response.headers.get('ETag') ?? `${Date.now()}`
    if (current && current.etag === etag) return
    const payload = parseDisplayPayload(await response.arrayBuffer())
    const named = response.headers.get('X-Frame-Source')
    const source: FrameSource = named === 'raw-sensor' || named === 'jpeg' ? named : 'raw'
    if (!this.running) return
    this.set({ frame: { etag, source, payload, planes: planesFromPayload(payload, etag) } })
  }

  // --- the view ------------------------------------------------------------

  private onViewEvent = (event: MessageEvent) => {
    try {
      this.receive(JSON.parse(event.data))
    } catch {
      // not JSON: nothing to apply
    }
  }

  private async fetchView() {
    try {
      const response = await this.fetchFn(this.url('view'))
      if (response.ok) this.receive(await response.json())
    } catch {
      // the default view stays
    }
  }

  /** A `{version, view}` from the server: the one stored now. */
  private receive(message: unknown) {
    const { version, view: raw } = (message ?? {}) as { version?: unknown; view?: unknown }
    const view = parseView(raw)
    if (typeof version !== 'number' || !view) return
    // Our own changes are newer than anything the server can know about
    // until it has them: taking this would undo a drag in progress.
    if (this.unsent || this.sending) return
    // Our own PUT coming back, or something older than it
    if (version <= this.acked) return
    this.set({ view, version })
  }

  /** Change the view: the picture follows at once, the server a moment later. */
  setView = (update: ViewUpdate) => {
    const view = typeof update === 'function' ? update(this.state.view) : update
    if (view === this.state.view) return
    this.unsent = true
    this.set({ view })
    if (this.putTimer) clearTimeout(this.putTimer)
    this.putTimer = setTimeout(() => {
      this.putTimer = null
      void this.send()
    }, this.debounceMs)
  }

  private async send() {
    // One at a time: a change made meanwhile goes out when this one is back
    if (this.sending || !this.unsent) return
    this.sending = true
    this.unsent = false
    const sent = this.state.view
    try {
      const response = await this.fetchFn(this.url('view'), {
        method: 'PUT',
        headers: { 'Content-Type': 'application/json' },
        body: JSON.stringify(sent),
      })
      if (response.ok) {
        const { version } = (await response.json()) as { version?: number }
        if (typeof version === 'number') {
          this.acked = Math.max(this.acked, version)
          if (this.state.view === sent) this.set({ version })
        }
      } else {
        console.warn(`The view was not stored: ${response.status} ${await response.text()}`)
      }
    } catch (error) {
      console.warn('The view was not stored:', error)
    } finally {
      this.sending = false
      if (this.unsent && !this.putTimer) void this.send()
    }
  }
}

// One client per telescope, shared by every component that shows it.
const clients = new Map<string, { client: LiveViewClient; users: number }>()

function acquire(telescopeId: string): LiveViewClient {
  let entry = clients.get(telescopeId)
  if (!entry) {
    entry = { client: new LiveViewClient(telescopeId), users: 0 }
    clients.set(telescopeId, entry)
  }
  entry.users++
  if (entry.users === 1) entry.client.start()
  return entry.client
}

function release(telescopeId: string) {
  const entry = clients.get(telescopeId)
  if (!entry) return
  entry.users--
  if (entry.users <= 0) {
    entry.client.stop()
    clients.delete(telescopeId)
  }
}

const IDLE: LiveViewState = { frame: null, view: defaultRgbView(), version: 0 }
const noSubscription = () => () => {}
const idleState = () => IDLE

export interface LiveView extends LiveViewState {
  setView: (update: ViewUpdate) => void
}

/**
 * The frame and the view of a telescope. While `enabled`, the frame is polled
 * and the view followed; components asking about the same telescope share one
 * connection.
 */
export function useLiveView(telescopeId: string | null | undefined, enabled = true): LiveView {
  const active = enabled && telescopeId ? telescopeId : null
  const subscribe = useCallback(
    (listener: () => void) => {
      if (!active) return noSubscription()
      const unsubscribe = acquire(active).subscribe(listener)
      return () => {
        unsubscribe()
        release(active)
      }
    },
    [active],
  )
  const getState = useCallback(
    () => (active ? (clients.get(active)?.client.getState() ?? IDLE) : IDLE),
    [active],
  )
  const state = useSyncExternalStore(subscribe, getState, idleState)

  const setView = useCallback(
    (update: ViewUpdate) => {
      if (active) clients.get(active)?.client.setView(update)
    },
    [active],
  )
  return { ...state, setView }
}

// --- what is drawn ---------------------------------------------------------

/** The ids of the channels a frame has: R, G, B, or L for mono. */
export function channelIds(frame: Pick<LiveFrame, 'payload'>): string[] {
  return frame.payload.channels === 1 ? ['L'] : ['R', 'G', 'B']
}

const MIX: Record<string, [number, number, number]> = {
  R: [1, 0, 0],
  G: [0, 1, 0],
  B: [0, 0, 1],
  L: [1, 1, 1],
}

/**
 * The view as it applies to this frame: exactly the frame's channels, each
 * with the stored settings or, when the view has none for it, defaults. A
 * mono frame is drawn through channel L even though the stored view starts
 * out with R, G and B.
 */
export function viewForFrame(view: View, frame: Pick<LiveFrame, 'payload'>): View {
  return { ...view, channels: channelIds(frame).map((id) => channelFor(view, id, MIX[id])) }
}

/** `view` with channel `id` changed, added if the view did not have it. */
export function withChannel(
  view: View,
  id: string,
  change: (channel: View['channels'][number]) => View['channels'][number],
): View {
  const changed = change(channelFor(view, id, MIX[id]))
  return view.channels.some((c) => c.id === id)
    ? { ...view, channels: view.channels.map((c) => (c.id === id ? changed : c)) }
    : { ...view, channels: [...view.channels, changed] }
}

const IDENTITY: Stretch = { black: 0, white: 1, mid: 0.5 }

/**
 * The stretch each channel of the frame gets, by channel id.
 *
 * - A channel not on auto: its own black, white and midtone.
 * - On auto, channels not linked: each from its own statistics.
 * - On auto and linked (colour only): one transfer function for all three,
 *   solved as the server-side stretch solves it, so colour ratios survive.
 * - A JPEG preview was stretched by the telescope: auto leaves it alone.
 */
export function stretchesFor(view: View, frame: LiveFrame): Record<string, Stretch> {
  const ids = channelIds(frame)
  const shown = viewForFrame(view, frame)
  const color = ids.length === 3
  let linked: Stretch[] | null = null
  if (color && view.linked && frame.source !== 'jpeg') {
    const rule = frame.source === 'raw-sensor' ? 'noisiest' : 'quietest'
    const solution = computeMtfSolution(
      solverInput(frame.payload),
      view.background,
      LINKED_SIGMA,
      rule,
    )
    linked = solutionToStretches(solution, 3)
  }
  const stretches: Record<string, Stretch> = {}
  shown.channels.forEach((channel, i) => {
    const stats = frame.planes[channel.id].stats
    if (!channel.auto) {
      stretches[channel.id] = stretchFor(channel, stats, view.background)
    } else if (frame.source === 'jpeg') {
      stretches[channel.id] = IDENTITY
    } else if (linked) {
      stretches[channel.id] = linked[i]
    } else {
      stretches[channel.id] = stretchFor(channel, stats, view.background)
    }
  })
  return stretches
}
