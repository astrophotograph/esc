import { describe, it, expect, vi, beforeEach } from 'vitest'
import { initializeTauriEvents, cleanupTauriEvents, EventNames } from '../tauriEvents'
import { useTelescopeStore } from '../../stores/telescopeStore'
import { useImagingStore } from '../../stores/imagingStore'
import { useUIStore } from '../../stores/uiStore'
import { toast } from '../../hooks/useToast'

const handlers = new Map<string, (event: { payload: unknown }) => void>()
const unlisten = vi.fn()

vi.mock('@tauri-apps/api/event', () => ({
  listen: vi.fn(async (name: string, cb: (event: { payload: unknown }) => void) => {
    handlers.set(name, cb)
    return unlisten
  }),
}))

vi.mock('../../hooks/useToast', () => ({ toast: vi.fn() }))

const emit = (name: string, payload: Record<string, unknown>) => {
  const handler = handlers.get(name)
  if (!handler) throw new Error(`no handler registered for ${name}`)
  handler({ payload })
}

const lastActivity = () => {
  const log = useTelescopeStore.getState().activityLog
  return log.length > 0 ? log[0] : undefined
}

const resetTelescopeStore = () => {
  useTelescopeStore.setState({
    telescopes: [],
    sections: [],
    currentTelescopeId: null,
    telescopeStatus: {},
    telescopeSettings: {},
    activityLog: [],
    isDiscovering: false,
  })
}

const resetImagingStore = () => {
  useImagingStore.setState({ sessions: {} })
}

const resetUIStore = () => {
  useUIStore.setState({ toastsEnabled: true })
}

describe('tauriEvents', () => {
  beforeEach(() => {
    handlers.clear()
    unlisten.mockClear()
    vi.mocked(toast).mockClear()
    vi.spyOn(console, 'log').mockImplementation(() => {})
    vi.spyOn(console, 'error').mockImplementation(() => {})
    localStorage.clear()
    resetTelescopeStore()
    resetImagingStore()
    resetUIStore()
  })

  describe('initializeTauriEvents', () => {
    it('registers a handler for every event it handles and returns one unlisten per handler', async () => {
      const unlisteners = await initializeTauriEvents()

      const expectedNames = [
        EventNames.TELESCOPE_DISCOVERED,
        EventNames.TELESCOPE_CONNECTED,
        EventNames.TELESCOPE_DISCONNECTED,
        EventNames.TELESCOPE_STATUS,
        EventNames.TELESCOPE_ERROR,
        EventNames.TELESCOPE_GOTO_STARTED,
        EventNames.TELESCOPE_GOTO_COMPLETE,
        EventNames.IMAGING_STARTED,
        EventNames.IMAGING_STOPPED,
        EventNames.IMAGING_PROGRESS,
        EventNames.IMAGING_FRAME,
        EventNames.FOCUS_STARTED,
        EventNames.FOCUS_COMPLETE,
        EventNames.GUARD_REFUSED,
        EventNames.ERROR,
      ]

      expect(handlers.size).toBe(expectedNames.length)
      for (const name of expectedNames) {
        expect(handlers.has(name)).toBe(true)
      }
      expect(unlisteners).toHaveLength(expectedNames.length)
      for (const fn of unlisteners) {
        expect(fn).toBe(unlisten)
      }
    })

    it('emits an error when firing an unregistered event name (test helper guard)', async () => {
      await initializeTauriEvents()
      expect(() => emit('no:such:event', {})).toThrow('no handler registered for no:such:event')
    })
  })

  describe('telescope:discovered', () => {
    const fullPayload = {
      id: 'tele-1',
      host: '10.0.0.5',
      port: 4700,
      name: 'Seestar S50',
      serial_number: 'SN-001',
      product_model: 'S50',
    }

    it('adds the telescope with the payload id and discovery fields', async () => {
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCOVERED, fullPayload)

      const telescopes = useTelescopeStore.getState().telescopes
      expect(telescopes).toHaveLength(1)
      expect(telescopes[0]).toEqual({
        id: 'tele-1',
        host: '10.0.0.5',
        port: 4700,
        name: 'Seestar S50',
        serial_number: 'SN-001',
        product_model: 'S50',
        status: 'disconnected',
        discovery_method: 'auto',
      })
    })

    it('logs an info activity with the telescope name', async () => {
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCOVERED, fullPayload)

      expect(lastActivity()?.telescopeId).toBe('tele-1')
      expect(lastActivity()?.type).toBe('info')
      expect(lastActivity()?.message).toBe('Discovered: Seestar S50')
    })

    it('falls back to host:port as the id when the payload has no id', async () => {
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCOVERED, {
        host: '10.0.0.5',
        port: 4700,
        name: 'Seestar S50',
      })

      const telescopes = useTelescopeStore.getState().telescopes
      expect(telescopes[0]?.id).toBe('10.0.0.5:4700')
    })

    it('uses the host in the activity message and toast when there is no name', async () => {
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCOVERED, { id: 'tele-1', host: '10.0.0.5', port: 4700 })

      expect(lastActivity()?.message).toBe('Discovered: 10.0.0.5')
      expect(toast).toHaveBeenCalledWith({
        title: 'Telescope Discovered',
        description: '10.0.0.5',
        variant: 'info',
      })
    })

    it('shows a toast with the name when toasts are enabled', async () => {
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCOVERED, fullPayload)

      expect(toast).toHaveBeenCalledTimes(1)
      expect(toast).toHaveBeenCalledWith({
        title: 'Telescope Discovered',
        description: 'Seestar S50',
        variant: 'info',
      })
    })

    it('does not show a toast when toasts are disabled', async () => {
      useUIStore.getState().setToastsEnabled(false)
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCOVERED, fullPayload)

      expect(toast).not.toHaveBeenCalled()
      // the store change still happens
      expect(useTelescopeStore.getState().telescopes).toHaveLength(1)
    })
  })

  describe('telescope:connected', () => {
    const seed = () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'disconnected',
      })
    }

    it('marks the telescope connected and logs success activity', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_CONNECTED, { id: 'tele-1', name: 'Seestar S50' })

      expect(useTelescopeStore.getState().telescopes[0]?.status).toBe('connected')
      expect(lastActivity()?.type).toBe('success')
      expect(lastActivity()?.message).toBe('Connected')
      expect(toast).toHaveBeenCalledWith({
        title: 'Connected',
        description: 'Connected to Seestar S50',
        variant: 'success',
      })
    })

    it('uses the id in the toast description when no name is given', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_CONNECTED, { id: 'tele-1' })

      expect(toast).toHaveBeenCalledWith({
        title: 'Connected',
        description: 'Connected to tele-1',
        variant: 'success',
      })
    })

    it('changes nothing and shows no toast when the payload has no id', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_CONNECTED, { name: 'ghost' })

      expect(useTelescopeStore.getState().telescopes[0]?.status).toBe('disconnected')
      expect(lastActivity()).toBeUndefined()
      expect(toast).not.toHaveBeenCalled()
    })

    it('does not toast when toasts are disabled', async () => {
      seed()
      useUIStore.getState().setToastsEnabled(false)
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_CONNECTED, { id: 'tele-1' })

      expect(useTelescopeStore.getState().telescopes[0]?.status).toBe('connected')
      expect(toast).not.toHaveBeenCalled()
    })
  })

  describe('telescope:disconnected', () => {
    const seed = () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
    }

    it('marks the telescope disconnected and logs info activity', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCONNECTED, { id: 'tele-1', name: 'Seestar S50' })

      expect(useTelescopeStore.getState().telescopes[0]?.status).toBe('disconnected')
      expect(lastActivity()?.type).toBe('info')
      expect(lastActivity()?.message).toBe('Disconnected')
      expect(toast).toHaveBeenCalledWith({
        title: 'Disconnected',
        description: 'Seestar S50',
        variant: 'default',
      })
    })

    it('does nothing when the payload has no id', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCONNECTED, { name: 'ghost' })

      expect(useTelescopeStore.getState().telescopes[0]?.status).toBe('connected')
      expect(toast).not.toHaveBeenCalled()
    })

    it('does not toast when toasts are disabled', async () => {
      seed()
      useUIStore.getState().setToastsEnabled(false)
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_DISCONNECTED, { id: 'tele-1' })

      expect(useTelescopeStore.getState().telescopes[0]?.status).toBe('disconnected')
      expect(toast).not.toHaveBeenCalled()
    })
  })

  describe('telescope:status', () => {
    const seed = () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
    }

    it('writes every status field from the payload', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_STATUS, {
        telescope_id: 'tele-1',
        ra: 5.5,
        dec: 41.2,
        alt: 30.5,
        az: 180.0,
        tracking: true,
        slewing: false,
        parked: false,
        focuser_position: 4210,
      })

      expect(useTelescopeStore.getState().telescopeStatus['tele-1']).toEqual({
        ra: 5.5,
        dec: 41.2,
        alt: 30.5,
        az: 180.0,
        tracking: true,
        slewing: false,
        parked: false,
        focuserPosition: 4210,
      })
    })

    it('writes nothing when the payload has no telescope_id', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_STATUS, { ra: 5.5 })

      expect(useTelescopeStore.getState().telescopeStatus).toEqual({})
    })
  })

  describe('telescope:error', () => {
    const seed = () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
    }

    it('sets the telescope to error status with the error message and logs error activity', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_ERROR, { telescope_id: 'tele-1', error: 'driver crashed' })

      const telescope = useTelescopeStore.getState().telescopes[0]
      expect(telescope?.status).toBe('error')
      expect(telescope?.error).toBe('driver crashed')
      expect(lastActivity()?.type).toBe('error')
      expect(lastActivity()?.message).toBe('driver crashed')
      expect(toast).toHaveBeenCalledWith({
        title: 'Telescope Error',
        description: 'driver crashed',
        variant: 'destructive',
      })
    })

    it('does nothing when the payload has no telescope_id', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_ERROR, { error: 'driver crashed' })

      expect(useTelescopeStore.getState().telescopes[0]?.status).toBe('connected')
      expect(lastActivity()).toBeUndefined()
      expect(toast).not.toHaveBeenCalled()
    })

    it('does not toast when toasts are disabled', async () => {
      seed()
      useUIStore.getState().setToastsEnabled(false)
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_ERROR, { telescope_id: 'tele-1', error: 'driver crashed' })

      expect(useTelescopeStore.getState().telescopes[0]?.status).toBe('error')
      expect(toast).not.toHaveBeenCalled()
    })
  })

  describe('telescope:goto:started', () => {
    const seed = () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
    }

    it('sets slewing true and logs the target', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_GOTO_STARTED, {
        telescope_id: 'tele-1',
        target_name: 'M31',
        ra: 0.7,
        dec: 41.2,
      })

      expect(useTelescopeStore.getState().telescopeStatus['tele-1']?.slewing).toBe(true)
      expect(lastActivity()?.type).toBe('info')
      expect(lastActivity()?.message).toBe('Slewing to M31')
    })

    it('does nothing when the payload has no telescope_id', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_GOTO_STARTED, { target_name: 'M31' })

      expect(useTelescopeStore.getState().telescopeStatus).toEqual({})
      expect(lastActivity()).toBeUndefined()
    })
  })

  describe('telescope:goto:complete', () => {
    const seed = () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
      useTelescopeStore.getState().updateTelescopeStatus('tele-1', { slewing: true })
    }

    it('sets slewing false, logs success and toasts', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_GOTO_COMPLETE, { telescope_id: 'tele-1', target_name: 'M31' })

      expect(useTelescopeStore.getState().telescopeStatus['tele-1']?.slewing).toBe(false)
      expect(lastActivity()?.type).toBe('success')
      expect(lastActivity()?.message).toBe('Arrived at M31')
      expect(toast).toHaveBeenCalledWith({
        title: 'GOTO Complete',
        description: 'Arrived at M31',
        variant: 'success',
      })
    })

    it('does nothing when the payload has no telescope_id', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_GOTO_COMPLETE, { target_name: 'M31' })

      expect(useTelescopeStore.getState().telescopeStatus['tele-1']?.slewing).toBe(true)
      expect(toast).not.toHaveBeenCalled()
    })

    it('does not toast when toasts are disabled', async () => {
      seed()
      useUIStore.getState().setToastsEnabled(false)
      await initializeTauriEvents()
      emit(EventNames.TELESCOPE_GOTO_COMPLETE, { telescope_id: 'tele-1', target_name: 'M31' })

      expect(useTelescopeStore.getState().telescopeStatus['tele-1']?.slewing).toBe(false)
      expect(toast).not.toHaveBeenCalled()
    })
  })

  describe('imaging:started', () => {
    it('starts a session with the payload settings', async () => {
      await initializeTauriEvents()
      emit(EventNames.IMAGING_STARTED, {
        telescope_id: 'tele-1',
        frame_count: 0,
        exposure_ms: 30000,
        gain: 80,
        target_name: 'M42',
      })

      const session = useImagingStore.getState().sessions['tele-1']
      expect(session?.exposure).toBe(30000)
      expect(session?.gain).toBe(80)
      expect(session?.frameCount).toBe(0)
      expect(session?.targetName).toBe('M42')
      expect(session?.isActive).toBe(true)
      expect(session?.telescopeId).toBe('tele-1')
      expect(toast).toHaveBeenCalledWith({
        title: 'Imaging Started',
        description: 'Capturing M42',
        variant: 'info',
      })
    })

    it('describes the exposure and gain in the toast when there is no target name', async () => {
      await initializeTauriEvents()
      emit(EventNames.IMAGING_STARTED, {
        telescope_id: 'tele-1',
        frame_count: 0,
        exposure_ms: 30000,
        gain: 80,
      })

      expect(useImagingStore.getState().sessions['tele-1']?.targetName).toBeUndefined()
      expect(toast).toHaveBeenCalledWith({
        title: 'Imaging Started',
        description: '30000ms @ gain 80',
        variant: 'info',
      })
    })

    it('does nothing when the payload has no telescope_id', async () => {
      await initializeTauriEvents()
      emit(EventNames.IMAGING_STARTED, { exposure_ms: 30000, gain: 80 })

      expect(useImagingStore.getState().sessions).toEqual({})
      expect(toast).not.toHaveBeenCalled()
    })

    it('does not toast when toasts are disabled', async () => {
      useUIStore.getState().setToastsEnabled(false)
      await initializeTauriEvents()
      emit(EventNames.IMAGING_STARTED, {
        telescope_id: 'tele-1',
        exposure_ms: 30000,
        gain: 80,
        target_name: 'M42',
      })

      expect(useImagingStore.getState().sessions['tele-1']?.isActive).toBe(true)
      expect(toast).not.toHaveBeenCalled()
    })
  })

  describe('imaging:stopped', () => {
    const start = () => {
      useImagingStore.getState().startSession('tele-1', {
        exposure: 30000,
        gain: 80,
        frameCount: 12,
        isActive: true,
      })
    }

    it('marks the session inactive and toasts the frame count', async () => {
      start()
      await initializeTauriEvents()
      emit(EventNames.IMAGING_STOPPED, { telescope_id: 'tele-1', frame_count: 12 })

      expect(useImagingStore.getState().sessions['tele-1']?.isActive).toBe(false)
      expect(toast).toHaveBeenCalledWith({
        title: 'Imaging Stopped',
        description: 'Captured 12 frames',
        variant: 'default',
      })
    })

    it('uses the generic message when the payload has no frame_count', async () => {
      start()
      await initializeTauriEvents()
      emit(EventNames.IMAGING_STOPPED, { telescope_id: 'tele-1' })

      expect(useImagingStore.getState().sessions['tele-1']?.isActive).toBe(false)
      expect(toast).toHaveBeenCalledWith({
        title: 'Imaging Stopped',
        description: 'Imaging session ended',
        variant: 'default',
      })
    })

    it('does nothing when the payload has no telescope_id', async () => {
      start()
      await initializeTauriEvents()
      emit(EventNames.IMAGING_STOPPED, {})

      expect(useImagingStore.getState().sessions['tele-1']?.isActive).toBe(true)
      expect(toast).not.toHaveBeenCalled()
    })

    it('does not toast when toasts are disabled', async () => {
      start()
      useUIStore.getState().setToastsEnabled(false)
      await initializeTauriEvents()
      emit(EventNames.IMAGING_STOPPED, { telescope_id: 'tele-1', frame_count: 12 })

      expect(useImagingStore.getState().sessions['tele-1']?.isActive).toBe(false)
      expect(toast).not.toHaveBeenCalled()
    })
  })

  describe('imaging:progress', () => {
    it('updates the session frame count', async () => {
      useImagingStore.getState().startSession('tele-1', {
        exposure: 30000,
        gain: 80,
        frameCount: 0,
        isActive: true,
      })
      await initializeTauriEvents()
      emit(EventNames.IMAGING_PROGRESS, {
        telescope_id: 'tele-1',
        frame_count: 7,
        exposure_ms: 30000,
        gain: 80,
      })

      expect(useImagingStore.getState().sessions['tele-1']?.frameCount).toBe(7)
    })

    it('does nothing when the payload has no telescope_id', async () => {
      useImagingStore.getState().startSession('tele-1', {
        exposure: 30000,
        gain: 80,
        frameCount: 0,
        isActive: true,
      })
      await initializeTauriEvents()
      emit(EventNames.IMAGING_PROGRESS, { frame_count: 7 })

      expect(useImagingStore.getState().sessions['tele-1']?.frameCount).toBe(0)
    })
  })

  describe('imaging:frame', () => {
    it('increments the session frame count by one per frame event', async () => {
      useImagingStore.getState().startSession('tele-1', {
        exposure: 30000,
        gain: 80,
        frameCount: 0,
        isActive: true,
      })
      await initializeTauriEvents()
      emit(EventNames.IMAGING_FRAME, { telescope_id: 'tele-1' })
      emit(EventNames.IMAGING_FRAME, { telescope_id: 'tele-1' })

      expect(useImagingStore.getState().sessions['tele-1']?.frameCount).toBe(2)
    })

    it('does nothing when the payload has no telescope_id', async () => {
      useImagingStore.getState().startSession('tele-1', {
        exposure: 30000,
        gain: 80,
        frameCount: 3,
        isActive: true,
      })
      await initializeTauriEvents()
      emit(EventNames.IMAGING_FRAME, {})

      expect(useImagingStore.getState().sessions['tele-1']?.frameCount).toBe(3)
    })
  })

  describe('focus:started', () => {
    it('logs an info activity for the telescope', async () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
      await initializeTauriEvents()
      emit(EventNames.FOCUS_STARTED, { telescope_id: 'tele-1' })

      expect(lastActivity()?.type).toBe('info')
      expect(lastActivity()?.message).toBe('Auto-focus started')
    })

    it('does nothing when the payload has no telescope_id', async () => {
      await initializeTauriEvents()
      emit(EventNames.FOCUS_STARTED, {})

      expect(lastActivity()).toBeUndefined()
    })
  })

  describe('focus:complete', () => {
    const seed = () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
    }

    it('writes the focuser position, logs success and toasts', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.FOCUS_COMPLETE, { telescope_id: 'tele-1', position: 4210 })

      expect(useTelescopeStore.getState().telescopeStatus['tele-1']?.focuserPosition).toBe(4210)
      expect(lastActivity()?.type).toBe('success')
      expect(lastActivity()?.message).toBe('Auto-focus complete: position 4210')
      expect(toast).toHaveBeenCalledWith({
        title: 'Auto-focus Complete',
        description: 'Position: 4210',
        variant: 'success',
      })
    })

    it('does nothing when the payload has no telescope_id', async () => {
      seed()
      await initializeTauriEvents()
      emit(EventNames.FOCUS_COMPLETE, { position: 4210 })

      expect(useTelescopeStore.getState().telescopeStatus).toEqual({})
      expect(toast).not.toHaveBeenCalled()
    })

    it('does not toast when toasts are disabled', async () => {
      seed()
      useUIStore.getState().setToastsEnabled(false)
      await initializeTauriEvents()
      emit(EventNames.FOCUS_COMPLETE, { telescope_id: 'tele-1', position: 4210 })

      expect(useTelescopeStore.getState().telescopeStatus['tele-1']?.focuserPosition).toBe(4210)
      expect(toast).not.toHaveBeenCalled()
    })
  })

  describe('error', () => {
    it('logs an error activity with the payload message', async () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
      await initializeTauriEvents()
      emit(EventNames.ERROR, { telescope_id: 'tele-1', message: 'boom' })

      expect(lastActivity()?.telescopeId).toBe('tele-1')
      expect(lastActivity()?.type).toBe('error')
      expect(lastActivity()?.message).toBe('boom')
    })

    it('uses "Unknown error" when the payload has no message', async () => {
      useTelescopeStore.getState().addTelescope({
        id: 'tele-1',
        host: 'h',
        port: 1,
        status: 'connected',
      })
      await initializeTauriEvents()
      emit(EventNames.ERROR, { telescope_id: 'tele-1' })

      expect(lastActivity()?.message).toBe('Unknown error')
    })

    it('does nothing when the payload has no telescope_id', async () => {
      await initializeTauriEvents()
      emit(EventNames.ERROR, { message: 'boom' })

      expect(lastActivity()).toBeUndefined()
    })
  })

  describe('cleanupTauriEvents', () => {
    it('calls each unlisten function exactly once', () => {
      const fns = [vi.fn(), vi.fn(), vi.fn()]
      cleanupTauriEvents(fns)
      for (const fn of fns) {
        expect(fn).toHaveBeenCalledTimes(1)
      }
    })

    it('does nothing for an empty array', () => {
      expect(() => cleanupTauriEvents([])).not.toThrow()
      expect(unlisten).not.toHaveBeenCalled()
    })
  })

  describe('guard:refused', () => {
    it('logs the refusal against the telescope and shows it', async () => {
      await initializeTauriEvents()
      emit(EventNames.GUARD_REFUSED, {
        command: 'goto_target',
        rule: 'goto_range',
        message: 'Refused by goto_range: ra 30 is outside 0 to 24 hours',
        telescopeId: 't1',
      })

      expect(lastActivity()).toMatchObject({
        telescopeId: 't1',
        type: 'error',
        message: 'Refused: Refused by goto_range: ra 30 is outside 0 to 24 hours',
      })
      expect(toast).toHaveBeenCalledWith(
        expect.objectContaining({
          variant: 'destructive',
          description: 'Refused by goto_range: ra 30 is outside 0 to 24 hours',
        }),
      )
    })

    it('leaves a refusal for the Sun to the dialog that asks about the filter', async () => {
      await initializeTauriEvents()
      emit(EventNames.GUARD_REFUSED, {
        command: 'goto_target',
        rule: 'sun_avoidance',
        message: 'Refused by sun_avoidance: 3.0 degrees from the Sun',
        telescopeId: 't1',
      })

      expect(lastActivity()?.message).toContain('sun_avoidance')
      expect(toast).not.toHaveBeenCalled()
    })

    it('shows nothing when toasts are off', async () => {
      useUIStore.setState({ toastsEnabled: false })
      await initializeTauriEvents()
      emit(EventNames.GUARD_REFUSED, { rule: 'jog_limits', message: 'no', telescopeId: null })
      expect(toast).not.toHaveBeenCalled()
    })
  })
})
