// API abstraction layer
// Supports both Tauri (desktop) and Web modes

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
