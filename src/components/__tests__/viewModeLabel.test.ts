import { describe, expect, it } from 'vitest'
import { viewModeLabel } from '../TelescopeStatusOverlay'

describe('viewModeLabel', () => {
  it('names what a working view is doing', () => {
    expect(viewModeLabel('working', 'ContinuousExposure')).toBe('Live View')
    expect(viewModeLabel('working', 'Stack')).toBe('Stacking')
    expect(viewModeLabel('working', 'AutoGoto')).toBe('Auto Goto')
    // a stage with no name of its own is shown as it is
    expect(viewModeLabel('working', 'DarkLibrary')).toBe('DarkLibrary')
  })

  it('shows the state when no stage is running', () => {
    expect(viewModeLabel('working', undefined)).toBe('working')
    expect(viewModeLabel('cancel', 'Stack')).toBe('cancel')
    expect(viewModeLabel(undefined, undefined)).toBe('—')
  })
})
