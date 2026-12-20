import { describe, it, expect, vi, afterEach } from 'vitest'
import { render, screen, waitFor, cleanup, act, fireEvent } from '@testing-library/react'
import { SolarConfirmDialog } from '../SolarConfirmDialog'
import {
  invokePointing,
  isSolarRefusal,
  SolarNotConfirmedError,
  setSolarConfirmHandler,
} from '../../services/api'

// What the backend answers (HTTP 400, `{ success: false, error }`)
const SUN_REFUSAL =
  'Refused by sun_avoidance: the target is 0.0° from the Sun, inside the 10° exclusion zone; ' +
  'a solar filter must be fitted (set confirmedSolar: true to override)'
const RANGE_REFUSAL = 'Refused by goto_range: right ascension 25 h is outside 0 to 24 hours'

const refused = (error: string) => ({
  ok: false,
  statusText: 'Bad Request',
  json: async () => ({ success: false, error }),
})
const accepted = (body: unknown = { success: true }) => ({ ok: true, json: async () => body })

/** The requests sent so far: the command each went to, and its body. */
function sent(fetchMock: ReturnType<typeof vi.fn>) {
  return fetchMock.mock.calls.map(([url, init]) => ({
    url: url as string,
    body: JSON.parse((init as { body: string }).body),
  }))
}

const GOTO = { telescopeId: 't1', params: { target_name: 'Sun', ra: 6.0, dec: 23.4 } }
const confirmButton = () => screen.getByRole('button', { name: /solar filter is fitted/i })
const cancelButton = () => screen.getByRole('button', { name: 'Cancel' })

afterEach(() => {
  cleanup()
  vi.restoreAllMocks()
  vi.unstubAllGlobals()
})

describe('isSolarRefusal', () => {
  it('is the Sun rule naming its override, as a string or an Error', () => {
    expect(isSolarRefusal(SUN_REFUSAL)).toBe(true)
    expect(isSolarRefusal(new Error(SUN_REFUSAL))).toBe(true)
    expect(isSolarRefusal(RANGE_REFUSAL)).toBe(false)
    expect(isSolarRefusal(new Error('API call failed: Bad Request'))).toBe(false)
    expect(isSolarRefusal(undefined)).toBe(false)
  })
})

describe('a goto the guard refuses for the Sun', () => {
  it('opens the dialog, and on confirm sends the same goto with confirmedSolar', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(refused(SUN_REFUSAL))
      .mockResolvedValueOnce(accepted())
    vi.stubGlobal('fetch', fetchMock)
    render(<SolarConfirmDialog />)
    expect(screen.queryByRole('alertdialog')).toBeNull()

    const result = invokePointing<{ success: boolean }>('goto_target', GOTO)

    const dialog = await screen.findByRole('alertdialog')
    expect(dialog).toHaveTextContent('This target is at or near the Sun')
    expect(dialog).toHaveTextContent(
      'Never point the telescope at the Sun without a proper solar filter',
    )
    // Nothing has been sent beyond the refused request, and Cancel has the focus
    expect(fetchMock).toHaveBeenCalledTimes(1)
    await waitFor(() => expect(cancelButton()).toHaveFocus())

    fireEvent.click(confirmButton())

    await expect(result).resolves.toEqual({ success: true })
    expect(sent(fetchMock)).toEqual([
      { url: '/api/goto_target', body: GOTO },
      { url: '/api/goto_target', body: { ...GOTO, confirmedSolar: true } },
    ])
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull())
  })

  it('on cancel sends nothing more', async () => {
    const fetchMock = vi.fn().mockResolvedValueOnce(refused(SUN_REFUSAL))
    vi.stubGlobal('fetch', fetchMock)
    render(<SolarConfirmDialog />)

    const outcome = expect(invokePointing('goto_target', GOTO)).rejects.toBeInstanceOf(
      SolarNotConfirmedError,
    )
    await screen.findByRole('alertdialog')
    fireEvent.click(cancelButton())

    await outcome
    expect(fetchMock).toHaveBeenCalledTimes(1)
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull())
  })

  it('treats Escape as a cancel', async () => {
    const fetchMock = vi.fn().mockResolvedValueOnce(refused(SUN_REFUSAL))
    vi.stubGlobal('fetch', fetchMock)
    render(<SolarConfirmDialog />)

    const outcome = expect(invokePointing('goto_target', GOTO)).rejects.toBeInstanceOf(
      SolarNotConfirmedError,
    )
    const dialog = await screen.findByRole('alertdialog')
    fireEvent.keyDown(dialog, { key: 'Escape', code: 'Escape' })

    await outcome
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('asks again when the next goto is refused: there is no "do not ask again"', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(refused(SUN_REFUSAL))
      .mockResolvedValueOnce(accepted())
      .mockResolvedValueOnce(refused(SUN_REFUSAL))
    vi.stubGlobal('fetch', fetchMock)
    render(<SolarConfirmDialog />)

    const first = invokePointing('goto_target', GOTO)
    await screen.findByRole('alertdialog')
    fireEvent.click(confirmButton())
    await first
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull())

    const outcome = expect(invokePointing('goto_target', GOTO)).rejects.toBeInstanceOf(
      SolarNotConfirmedError,
    )
    await screen.findByRole('alertdialog')
    // the second goto went out without the flag: the first answer was not kept
    expect(sent(fetchMock)[2].body).toEqual(GOTO)
    fireEvent.click(cancelButton())
    await outcome
  })
})

describe('other outcomes', () => {
  it('a refusal by another rule shows its message and no dialog', async () => {
    const fetchMock = vi.fn().mockResolvedValueOnce(refused(RANGE_REFUSAL))
    vi.stubGlobal('fetch', fetchMock)
    render(<SolarConfirmDialog />)

    await expect(invokePointing('goto_target', GOTO)).rejects.toThrow(RANGE_REFUSAL)
    expect(screen.queryByRole('alertdialog')).toBeNull()
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('a goto that is accepted asks nothing', async () => {
    const fetchMock = vi.fn().mockResolvedValueOnce(accepted({ success: true, response: {} }))
    vi.stubGlobal('fetch', fetchMock)
    render(<SolarConfirmDialog />)

    await expect(invokePointing('goto_target', GOTO)).resolves.toEqual({
      success: true,
      response: {},
    })
    expect(screen.queryByRole('alertdialog')).toBeNull()
    expect(sent(fetchMock)).toEqual([{ url: '/api/goto_target', body: GOTO }])
  })

  it('with no dialog mounted, the refusal stays a refusal and nothing is resent', async () => {
    const fetchMock = vi.fn().mockResolvedValueOnce(refused(SUN_REFUSAL))
    vi.stubGlobal('fetch', fetchMock)

    await expect(invokePointing('goto_target', GOTO)).rejects.toThrow(SUN_REFUSAL)
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })

  it('only an explicit true from the handler resends', async () => {
    const fetchMock = vi.fn().mockResolvedValue(refused(SUN_REFUSAL))
    vi.stubGlobal('fetch', fetchMock)
    // a handler that answers wrongly
    const remove = setSolarConfirmHandler(async () => 'yes' as unknown as boolean)
    await expect(invokePointing('goto_target', GOTO)).rejects.toBeInstanceOf(SolarNotConfirmedError)
    expect(fetchMock).toHaveBeenCalledTimes(1)
    remove()
  })

  it('a desktop refusal, which arrives as a string, is recognised too', async () => {
    const handler = vi.fn().mockResolvedValue(false)
    const remove = setSolarConfirmHandler(handler)
    vi.stubGlobal('fetch', vi.fn().mockRejectedValueOnce(SUN_REFUSAL))

    await expect(invokePointing('goto_target', GOTO)).rejects.toBeInstanceOf(SolarNotConfirmedError)
    expect(handler).toHaveBeenCalledWith(SUN_REFUSAL)
    remove()
  })
})

describe('a plan the guard refuses for the Sun', () => {
  const PLAN = {
    telescopeId: 't1',
    plan: {
      plan_name: 'day',
      list: [
        {
          target_id: 1,
          target_name: 'Sun',
          target_ra_dec: [6.0, 23.4],
          start_min: 700,
          duration_min: 30,
        },
      ],
    },
  }
  const PLAN_REFUSAL =
    'Refused by sun_avoidance: target 1 of the plan (Sun) comes within 0.0° of the Sun in the ' +
    'next 48 hours, inside the 10° exclusion zone; a solar filter must be fitted ' +
    '(set confirmedSolar: true to override)'

  it('behaves the same: confirm resends the plan with confirmedSolar at the top level', async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(refused(PLAN_REFUSAL))
      .mockResolvedValueOnce(accepted({ success: true, code: 0, message: 'ok' }))
    vi.stubGlobal('fetch', fetchMock)
    render(<SolarConfirmDialog />)

    const result = invokePointing('schedule_set_view_plan', PLAN)
    const dialog = await screen.findByRole('alertdialog')
    expect(dialog).toHaveTextContent('target 1 of the plan (Sun)')
    fireEvent.click(confirmButton())

    await expect(result).resolves.toEqual({ success: true, code: 0, message: 'ok' })
    expect(sent(fetchMock)).toEqual([
      { url: '/api/schedule_set_view_plan', body: PLAN },
      { url: '/api/schedule_set_view_plan', body: { ...PLAN, confirmedSolar: true } },
    ])
  })

  it('and cancel sends nothing more', async () => {
    const fetchMock = vi.fn().mockResolvedValueOnce(refused(PLAN_REFUSAL))
    vi.stubGlobal('fetch', fetchMock)
    render(<SolarConfirmDialog />)

    const outcome = expect(invokePointing('schedule_set_view_plan', PLAN)).rejects.toBeInstanceOf(
      SolarNotConfirmedError,
    )
    await screen.findByRole('alertdialog')
    fireEvent.click(cancelButton())
    await outcome
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })
})

describe('the dialog when it goes away', () => {
  it('answers no to a question left open', async () => {
    const fetchMock = vi.fn().mockResolvedValueOnce(refused(SUN_REFUSAL))
    vi.stubGlobal('fetch', fetchMock)
    const { unmount } = render(<SolarConfirmDialog />)

    const outcome = expect(invokePointing('goto_target', GOTO)).rejects.toBeInstanceOf(
      SolarNotConfirmedError,
    )
    await screen.findByRole('alertdialog')
    act(() => unmount())
    await outcome
    expect(fetchMock).toHaveBeenCalledTimes(1)
  })
})
