import { act, render, screen } from '@testing-library/react'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'

vi.mock('../../hooks', () => ({ useTelescope: () => ({ stopGoto: vi.fn() }) }))

import { GOTO_SETTLE_MS, GotoProgressOverlay } from '../GotoProgressOverlay'
import { useTelescopeStore } from '../../stores'

const ID = 't1'

function setSlewing(slewing: boolean | undefined) {
  act(() => {
    useTelescopeStore.getState().updateTelescopeStatus(ID, { slewing })
  })
}

describe('GotoProgressOverlay', () => {
  beforeEach(() => {
    vi.useFakeTimers()
    useTelescopeStore.setState({ currentTelescopeId: ID, telescopeStatus: {} })
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('does not believe "not slewing" right after the goto starts', () => {
    const onComplete = vi.fn()
    setSlewing(true)
    render(<GotoProgressOverlay targetName="M 42" onComplete={onComplete} />)

    // A status read before the mount began to move arrives late.
    setSlewing(false)
    act(() => vi.advanceTimersByTime(GOTO_SETTLE_MS - 100))

    expect(screen.getByText('Slewing to Target')).toBeInTheDocument()
    expect(onComplete).not.toHaveBeenCalled()

    // The mount is now moving, and stays so past the settle time.
    setSlewing(true)
    act(() => vi.advanceTimersByTime(1000))
    expect(screen.getByText('Slewing to Target')).toBeInTheDocument()
    expect(onComplete).not.toHaveBeenCalled()
  })

  it('completes when the status says the slew is over', () => {
    const onComplete = vi.fn()
    setSlewing(true)
    render(<GotoProgressOverlay targetName="M 42" onComplete={onComplete} />)
    act(() => vi.advanceTimersByTime(GOTO_SETTLE_MS + 100))
    expect(onComplete).not.toHaveBeenCalled()

    setSlewing(false)

    expect(screen.getByText('GOTO Complete')).toBeInTheDocument()
    expect(onComplete).toHaveBeenCalled()
  })

  it('completes after the settle time when the mount never reports a slew', () => {
    const onComplete = vi.fn()
    setSlewing(false)
    render(<GotoProgressOverlay targetName="M 42" onComplete={onComplete} />)
    expect(onComplete).not.toHaveBeenCalled()

    act(() => vi.advanceTimersByTime(GOTO_SETTLE_MS + 100))

    expect(screen.getByText('GOTO Complete')).toBeInTheDocument()
    expect(onComplete).toHaveBeenCalled()
  })
})
