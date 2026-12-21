import { describe, it, expect, vi, afterEach, beforeEach } from 'vitest'
import { render, screen, waitFor, cleanup, fireEvent } from '@testing-library/react'
import { PlateSolveDialog } from '../PlateSolveDialog'
import { useTelescopeStore, useImagingStore } from '../../stores'

// What `telescope_solve` answers (src-tauri/src/core/solve.rs)
const SOLVED = {
  success: true,
  status: 'success',
  solver: 'seestar',
  raHours: 8.0,
  ra: 120.0,
  dec: 19.5,
  fovDeg: [1.2, 2.13],
  orientation: 42.8,
  starCount: 711,
  durationMs: 2730,
}
const FAILED = {
  success: false,
  status: 'failed',
  solver: 'seestar',
  error: 'solve failed',
  code: 251,
  starCount: 723,
}

const accepted = (body: unknown) => ({ ok: true, json: async () => body })
const refused = (error: string) => ({
  ok: false,
  statusText: 'Bad Request',
  json: async () => ({ success: false, error }),
})

/** The requests sent so far: the command each went to, and its body. */
function sent(fetchMock: ReturnType<typeof vi.fn>) {
  return fetchMock.mock.calls.map(([url, init]) => ({
    url: url as string,
    body: JSON.parse((init as { body: string }).body),
  }))
}

const solveButton = () => screen.getByRole('button', { name: /^solve/i })
const syncButton = () => screen.getByRole('button', { name: /sync/i })

function open(props: Partial<Parameters<typeof PlateSolveDialog>[0]> = {}) {
  return render(<PlateSolveDialog open onOpenChange={() => {}} {...props} />)
}

beforeEach(() => {
  useTelescopeStore.setState({
    telescopes: [
      { id: 't1', name: 'Mock', host: '127.0.0.1', port: 4700, status: 'connected' },
    ] as never,
    currentTelescopeId: 't1',
  })
  useImagingStore.setState({ plateSolveResult: null, isPlateSolving: false })
})

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('PlateSolveDialog', () => {
  it('needs no API key: the Solve button is ready on a connected telescope', () => {
    open()
    expect(solveButton()).toBeEnabled()
    expect(screen.queryByText(/API Key Required/i)).toBeNull()
  })

  it('solves with the telescope and shows the position', async () => {
    const fetchMock = vi.fn().mockResolvedValueOnce(accepted(SOLVED))
    vi.stubGlobal('fetch', fetchMock)
    const onSolved = vi.fn()
    open({ onSolved })

    fireEvent.click(solveButton())

    expect(await screen.findByText('Solved!')).toBeInTheDocument()
    expect(sent(fetchMock)).toEqual([
      { url: '/api/telescope_solve', body: { telescopeId: 't1', timeoutSecs: 60 } },
    ])
    // 120 degrees is 8 hours
    expect(screen.getByText('8h 0m 0.0s')).toBeInTheDocument()
    expect(screen.getByText(`+19° 30' 0.0"`)).toBeInTheDocument()
    expect(screen.getByText('711')).toBeInTheDocument()
    expect(onSolved).toHaveBeenCalledWith(
      expect.objectContaining({ ra: 120, raHours: 8, dec: 19.5 }),
    )
  })

  it('syncs the mount to the solved position, in hours and degrees', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(accepted(SOLVED))
      .mockResolvedValueOnce(accepted({ success: true, response: {} }))
    vi.stubGlobal('fetch', fetchMock)
    const onSyncMount = vi.fn()
    open({ onSyncMount })

    fireEvent.click(solveButton())
    await screen.findByText('Solved!')
    fireEvent.click(syncButton())

    await waitFor(() => expect(screen.getByRole('button', { name: 'Mount Synced' })).toBeDisabled())
    expect(sent(fetchMock)[1]).toEqual({
      url: '/api/telescope_sync',
      body: { telescopeId: 't1', ra: 8.0, dec: 19.5 },
    })
    expect(onSyncMount).toHaveBeenCalledWith(120, 19.5)
  })

  it('says so when the telescope does not take the sync, and stays ready to retry', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(accepted(SOLVED))
      .mockResolvedValueOnce(accepted({ success: false, error: 'fail to operate' }))
    vi.stubGlobal('fetch', fetchMock)
    const onSyncMount = vi.fn()
    open({ onSyncMount })

    fireEvent.click(solveButton())
    await screen.findByText('Solved!')
    fireEvent.click(syncButton())

    expect(await screen.findByRole('alert')).toHaveTextContent('Sync failed: fail to operate')
    expect(onSyncMount).not.toHaveBeenCalled()
    expect(screen.getByRole('button', { name: 'Sync Mount' })).toBeEnabled()
  })

  it('shows why a solve failed and offers no sync', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(accepted(FAILED)))
    open()

    fireEvent.click(solveButton())

    expect(await screen.findByText('Failed')).toBeInTheDocument()
    expect(screen.getByText('solve failed')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /sync/i })).toBeNull()
  })

  it('shows the reason when the command cannot run', async () => {
    vi.stubGlobal('fetch', vi.fn().mockResolvedValueOnce(refused('Telescope not connected')))
    open()

    fireEvent.click(solveButton())

    expect(await screen.findByText('Telescope not connected')).toBeInTheDocument()
    expect(screen.queryByRole('button', { name: /sync/i })).toBeNull()
  })
})
