/**
 * The frontend's side of the contract corpus (tests/contract/README.md):
 * the status poller is given the status the backends are recorded to send,
 * and the fields it reads without getting them must be exactly the ones
 * listed in allowed-differences.json.
 */
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { renderHook } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { z } from 'zod'

const invoke = vi.hoisted(() => vi.fn())
vi.mock('../../services/api', () => ({ invoke }))

import { useTelescopeStatusPoller } from '../useTelescopeStatusPoller'
import { useTelescopeStore } from '../../stores/telescopeStore'
import { useUIStore } from '../../stores/uiStore'
import { formatCoordinate } from '../../lib/coordinates'

const contractDir = resolve(__dirname, '../../../tests/contract')

const Corpus = z.object({
  command: z.literal('get_telescope_status'),
  request: z.object({ telescopeId: z.string() }),
  cases: z.array(
    z.object({
      name: z.string(),
      expect: z.object({
        web: z.object({ status: z.number(), body: z.record(z.string(), z.unknown()) }),
        tauri: z.union([
          z.object({ ok: z.record(z.string(), z.unknown()) }),
          z.object({ err: z.string() }),
        ]),
      }),
    }),
  ),
})

const Allowed = z.object({
  frontend_reads_but_no_backend_sends: z.object({
    get_telescope_status: z.array(z.string()),
  }),
})

function readJson(name: string): unknown {
  return JSON.parse(readFileSync(resolve(contractDir, name), 'utf8'))
}

const corpus = Corpus.parse(readJson('get_telescope_status.json'))
const allowed = Allowed.parse(readJson('allowed-differences.json'))
const telescopeId = corpus.request.telescopeId

/** The statuses a backend answers with: every 200 from web, every ok from tauri. */
const statuses = corpus.cases.flatMap((c) => {
  const found: Array<{ name: string; status: Record<string, unknown> }> = []
  if (c.expect.web.status === 200)
    found.push({ name: `${c.name} / web`, status: c.expect.web.body })
  if ('ok' in c.expect.tauri) found.push({ name: `${c.name} / tauri`, status: c.expect.tauri.ok })
  return found
})

describe('get_telescope_status contract', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    invoke.mockReset()
    useTelescopeStore.setState({ currentTelescopeId: telescopeId, telescopeStatus: {} })
    useUIStore.setState({ isManuallyMoving: false })
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('has recorded statuses to check', () => {
    expect(statuses.length).toBeGreaterThan(0)
  })

  it.each(statuses)('$name: the poller misses exactly the listed fields', async ({ status }) => {
    const read = new Set<string>()
    const watched = new Proxy(status, {
      get(target, key) {
        if (typeof key === 'string') read.add(key)
        return Reflect.get(target, key)
      },
    })
    invoke.mockResolvedValue(watched)

    const { unmount } = renderHook(() => useTelescopeStatusPoller())
    await vi.advanceTimersByTimeAsync(600)
    unmount()

    expect(invoke).toHaveBeenCalledWith(corpus.command, corpus.request)
    // `then` is the promise machinery looking at the value, not the poller.
    const missing = [...read].filter((key) => key !== 'then' && !(key in status)).sort()
    expect(missing).toEqual(
      [...allowed.frontend_reads_but_no_backend_sends.get_telescope_status].sort(),
    )

    // What reaches the store: the recorded connection state, and nothing for
    // the fields no backend sends.
    const stored = useTelescopeStore.getState().telescopeStatus[telescopeId] as
      | Record<string, unknown>
      | undefined
    expect(stored?.connected).toBe(status.connected)
    // The store's older names carry the backend's facts.
    expect(stored?.slewing).toBe(status.isGoto)
    expect(stored?.tracking).toBe(status.isTracking)
    expect(stored?.parked).toBe(status.parked)
    expect(stored?.gainMode).toBe(status.gainMode)
    for (const field of missing) expect(stored?.[field]).toBeUndefined()
  })

  it('stores the right ascension in degrees: the backend sends hours', async () => {
    // Aldebaran as `scope_get_equ_coord` read it on the hardware
    invoke.mockResolvedValue({ ...statuses[0].status, connected: true, ra: 4.624444, dec: 16.5625 })

    const { unmount } = renderHook(() => useTelescopeStatusPoller())
    await vi.advanceTimersByTimeAsync(600)
    unmount()

    const stored = useTelescopeStore.getState().telescopeStatus[telescopeId]
    expect(stored?.ra).toBeCloseTo(69.36666, 5)
    expect(stored?.dec).toBe(16.5625)
    expect(formatCoordinate(stored?.ra, 'ra')).toBe('4h 37m 28.0s')
  })

  it('has no right ascension when the backend has none', async () => {
    invoke.mockResolvedValue({ ...statuses[0].status, connected: true, ra: null, dec: null })

    const { unmount } = renderHook(() => useTelescopeStatusPoller())
    await vi.advanceTimersByTimeAsync(600)
    unmount()

    expect(useTelescopeStore.getState().telescopeStatus[telescopeId]?.ra).toBeUndefined()
  })

  it('every field a backend sends is read by the poller', async () => {
    const { status } = statuses[0]
    const read = new Set<string>()
    invoke.mockResolvedValue(
      new Proxy(status, {
        get(target, key) {
          if (typeof key === 'string') read.add(key)
          return Reflect.get(target, key)
        },
      }),
    )

    const { unmount } = renderHook(() => useTelescopeStatusPoller())
    await vi.advanceTimersByTimeAsync(600)
    unmount()

    expect(Object.keys(status).filter((key) => !read.has(key))).toEqual([])
  })
})
