// API abstraction layer
// Supports both Tauri (desktop) and Web modes

import { z } from 'zod'

const isTauri = '__TAURI_INTERNALS__' in window

// Tauri API
async function invokeTauri<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const { invoke: tauriInvoke } = await import('@tauri-apps/api/core')
  return tauriInvoke<T>(command, args)
}

// Web API fallback
async function invokeWeb<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  const response = await fetch(`/api/${command}`, {
    method: 'POST',
    headers: {
      'Content-Type': 'application/json',
    },
    body: JSON.stringify(args || {}),
  })

  if (!response.ok) {
    // The server says why in the body (`{ success: false, error }`). Without
    // it a refusal by the guard would read as a bare "Bad Request".
    const reason = await response
      .json()
      .then((body: unknown) =>
        body && typeof body === 'object' && typeof (body as { error?: unknown }).error === 'string'
          ? (body as { error: string }).error
          : null,
      )
      .catch(() => null)
    throw new Error(reason ?? `API call failed: ${response.statusText}`)
  }

  return response.json()
}

// Main invoke function that automatically selects the right backend
export async function invoke<T>(command: string, args?: Record<string, unknown>): Promise<T> {
  if (isTauri) {
    return invokeTauri<T>(command, args)
  } else {
    return invokeWeb<T>(command, args)
  }
}

// Runtime environment check
export const runtime = {
  isTauri,
  isWeb: !isTauri,
}

// ---------------------------------------------------------------------------
// Commands the guard may refuse near the Sun
// ---------------------------------------------------------------------------

/**
 * The backend refuses a goto, or a plan, that points within ten degrees of
 * the Sun, unless the request says a solar filter is fitted
 * (`confirmedSolar: true`). The frontend does not work out what is near the
 * Sun: the refusal is what opens the question, so a catalog pick and
 * coordinates typed by hand behave the same.
 */
const SOLAR_RULE = 'sun_avoidance'
const SOLAR_FLAG = 'confirmedSolar'

/** What an error from `invoke` says: desktop rejects with a string, web with an Error. */
export function errorMessage(error: unknown): string {
  if (typeof error === 'string') return error
  if (error instanceof Error) return error.message
  return String(error)
}

/** Whether an error is the guard refusing for the Sun, in a way a confirmation lifts. */
export function isSolarRefusal(error: unknown): boolean {
  const message = errorMessage(error)
  return message.includes(SOLAR_RULE) && message.includes(SOLAR_FLAG)
}

/** Thrown when the user is asked about a solar filter and does not confirm. */
export class SolarNotConfirmedError extends Error {
  constructor() {
    super('Cancelled: no solar filter confirmed, the telescope was not moved')
    this.name = 'SolarNotConfirmedError'
  }
}

/** Asks the user; resolves true only on an explicit confirmation. */
export type SolarConfirmHandler = (refusal: string) => Promise<boolean>

let solarConfirmHandler: SolarConfirmHandler | null = null

/**
 * Register what asks the user (the `SolarConfirmDialog` mounted in `App`).
 * Returns a function that removes it. With nothing registered there is no
 * way to ask, and a refusal stays a refusal.
 */
export function setSolarConfirmHandler(handler: SolarConfirmHandler): () => void {
  solarConfirmHandler = handler
  return () => {
    if (solarConfirmHandler === handler) solarConfirmHandler = null
  }
}

/**
 * `invoke` for a command that points the telescope (`goto_target`,
 * `schedule_set_view_plan`). If the guard refuses it for the Sun, the user
 * is asked whether a solar filter is fitted; on a yes the same command is
 * sent again with `confirmedSolar: true`. On anything else nothing more is
 * sent and `SolarNotConfirmedError` is thrown. Every other error passes
 * through untouched.
 */
export async function invokePointing<T>(
  command: string,
  args: Record<string, unknown>,
): Promise<T> {
  try {
    return await invoke<T>(command, args)
  } catch (error) {
    if (!isSolarRefusal(error)) throw error
    if (!solarConfirmHandler) throw error
    const confirmed = await solarConfirmHandler(errorMessage(error))
    if (confirmed !== true) throw new SolarNotConfirmedError()
    return invoke<T>(command, { ...args, [SOLAR_FLAG]: true })
  }
}

// ---------------------------------------------------------------------------
// Events from the backend
// ---------------------------------------------------------------------------

/** Called with an event's payload and the telescope it concerns, if any. */
export type EventHandler = (payload: unknown, telescopeId: string | null) => void

/**
 * The name of the event the web server sends when this page fell behind and
 * events were dropped (`{ missed }`): whatever is shown should be fetched
 * again. It never happens on the desktop.
 */
export const RESYNC_EVENT = 'resync'

/** The `data:` of a message on the web server's `/events` stream. */
const webEventSchema = z.object({
  telescopeId: z.string().nullable(),
  payload: z.unknown(),
})

/** The telescope a desktop event's payload names; it has been spelled three ways. */
function telescopeIdIn(payload: unknown): string | null {
  if (!payload || typeof payload !== 'object') return null
  const members = payload as Record<string, unknown>
  for (const key of ['telescope_id', 'telescopeId', 'id']) {
    if (typeof members[key] === 'string') return members[key] as string
  }
  return null
}

// One connection for the page, open while anything listens.
let eventSource: EventSource | null = null
let eventSourceDown = false
/** Per event name: the handlers, and the one listener on the connection that feeds them. */
const webListeners = new Map<
  string,
  { handlers: Set<EventHandler>; onMessage: (e: Event) => void }
>()

function openEventSource(): EventSource {
  if (eventSource) return eventSource
  const source = new EventSource('/events')
  // The browser reconnects by itself. Say so once per outage, not per retry.
  source.addEventListener('error', () => {
    if (!eventSourceDown) console.warn('Event stream lost; the browser will reconnect')
    eventSourceDown = true
  })
  source.addEventListener('open', () => {
    eventSourceDown = false
  })
  eventSource = source
  return source
}

function listenWeb(name: string, handler: EventHandler): () => void {
  const source = openEventSource()
  let entry = webListeners.get(name)
  if (!entry) {
    const handlers = new Set<EventHandler>()
    const onMessage = (e: Event) => {
      let parsed: unknown
      try {
        parsed = JSON.parse((e as MessageEvent).data)
      } catch {
        console.warn(`Dropped a "${name}" event that is not JSON`)
        return
      }
      // A resync says how many were missed and names no telescope
      const message =
        name === RESYNC_EVENT
          ? { success: true as const, data: { telescopeId: null, payload: parsed } }
          : webEventSchema.safeParse(parsed)
      if (!message.success) {
        console.warn(`Dropped a "${name}" event of the wrong shape`)
        return
      }
      // A copy: a handler may unsubscribe while it runs
      for (const h of [...handlers]) h(message.data.payload, message.data.telescopeId)
    }
    entry = { handlers, onMessage }
    webListeners.set(name, entry)
    source.addEventListener(name, onMessage)
  }
  entry.handlers.add(handler)
  const registered = entry

  return () => {
    if (!registered.handlers.delete(handler)) return
    if (registered.handlers.size === 0 && webListeners.get(name) === registered) {
      webListeners.delete(name)
      source.removeEventListener(name, registered.onMessage)
    }
    if (webListeners.size === 0 && eventSource === source) {
      source.close()
      eventSource = null
      eventSourceDown = false
    }
  }
}

function listenTauri(name: string, handler: EventHandler): () => void {
  let stopped = false
  const unlisten = import('@tauri-apps/api/event').then(({ listen: tauriListen }) =>
    tauriListen(name, (event) => {
      if (!stopped) handler(event.payload, telescopeIdIn(event.payload))
    }),
  )
  return () => {
    stopped = true
    void unlisten.then((stop) => stop()).catch(() => {})
  }
}

/**
 * Listen for an event from the backend, on the desktop and on the web alike.
 * Returns the function that stops listening.
 *
 * The names are the backend's (`telescope:connected`, `command:response`,
 * `guard:refused`, `device:event`, ...). On the web they arrive over one
 * shared connection to `/events`, opened by the first listener and closed
 * when the last one stops; there `RESYNC_EVENT` is also a name to listen for.
 */
export function listen(name: string, handler: EventHandler): () => void {
  return isTauri ? listenTauri(name, handler) : listenWeb(name, handler)
}
