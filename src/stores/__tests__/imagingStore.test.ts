import { describe, it, expect, beforeEach } from 'vitest'
import { useImagingStore, type ImagingSession, type ProcessedImage, type SavedImage } from '../imagingStore'

const initialState = useImagingStore.getState()

function makeSession(overrides: Partial<ImagingSession> = {}): Omit<ImagingSession, 'telescopeId'> {
  return {
    targetName: 'M42',
    exposure: 30,
    gain: 120,
    frameCount: 0,
    isActive: false,
    ...overrides,
  }
}

function makeProcessedImage(id: string, overrides: Partial<ProcessedImage> = {}): ProcessedImage {
  return {
    id,
    originalFilename: `${id}.fits`,
    processedAt: '2024-01-01T00:00:00Z',
    width: 100,
    height: 100,
    format: 'tiff',
    stretchMode: 'linear',
    metadata: {},
    ...overrides,
  }
}

function makeSavedImage(id: string, overrides: Partial<SavedImage> = {}): SavedImage {
  return {
    id,
    filePath: `/data/${id}.fits`,
    capturedAt: '2024-01-01T00:00:00Z',
    plateSolved: false,
    ...overrides,
  }
}

describe('imagingStore', () => {
  beforeEach(() => {
    useImagingStore.setState(initialState, true)
  })

  describe('initial state', () => {
    it('starts with empty lists, no image, no plate solve result and all flags false', () => {
      const state = useImagingStore.getState()
      expect(state.sessions).toEqual({})
      expect(state.processedImages).toEqual([])
      expect(state.savedImages).toEqual([])
      expect(state.currentImage).toBeNull()
      expect(state.stretchModes).toEqual([])
      expect(state.enhancementMethods).toBeNull()
      expect(state.currentStretchMode).toBe('15% Bg, 3 sigma')
      expect(state.plateSolveResult).toBeNull()
      expect(state.isProcessing).toBe(false)
      expect(state.isPlateSolving).toBe(false)
    })

    it('starts with the documented default enhancement settings', () => {
      expect(useImagingStore.getState().enhancementSettings).toEqual({
        upscaleEnabled: false,
        upscaleFactor: 2.0,
        upscaleMethod: 'LANCZOS',
        denoiseEnabled: false,
        denoiseMethod: 'TV_CHAMBOLLE',
        denoiseStrength: 0.1,
        sharpenEnabled: false,
        sharpenMethod: 'UNSHARP_MASK',
        sharpenStrength: 0.5,
        deconvolutionEnabled: false,
        deconvolutionStrength: 0.5,
        psfSize: 5,
      })
    })
  })

  describe('startSession', () => {
    it('stores the session under the telescope id with isActive true and a startedAt timestamp', () => {
      useImagingStore.getState().startSession('scope-1', makeSession())

      const state = useImagingStore.getState()
      const session = state.sessions['scope-1']
      expect(session).toEqual({
        telescopeId: 'scope-1',
        targetName: 'M42',
        exposure: 30,
        gain: 120,
        frameCount: 0,
        isActive: true,
        startedAt: expect.any(String),
      })
      expect(() => new Date(session.startedAt!).toISOString()).not.toThrow()
    })

    it('forces isActive to true even if the passed session says inactive', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ isActive: false }))
      expect(useImagingStore.getState().sessions['scope-1'].isActive).toBe(true)
    })

    it('gives each telescope its own entry, leaving the first untouched', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ targetName: 'M42' }))
      const first = useImagingStore.getState().sessions['scope-1']
      useImagingStore.getState().startSession('scope-2', makeSession({ targetName: 'M31' }))

      const state = useImagingStore.getState()
      expect(state.sessions['scope-1']).toEqual(first)
      expect(state.sessions['scope-2'].targetName).toBe('M31')
      expect(state.sessions['scope-2'].telescopeId).toBe('scope-2')
    })

    it('replaces an existing session when the same telescope starts again', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ targetName: 'M42', frameCount: 5 }))
      useImagingStore.getState().startSession('scope-1', makeSession({ targetName: 'M31', frameCount: 0 }))

      const state = useImagingStore.getState()
      expect(Object.keys(state.sessions)).toEqual(['scope-1'])
      expect(state.sessions['scope-1'].targetName).toBe('M31')
      expect(state.sessions['scope-1'].frameCount).toBe(0)
    })
  })

  describe('stopSession', () => {
    it('marks the session inactive but keeps the entry', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ frameCount: 3 }))
      useImagingStore.getState().stopSession('scope-1')

      const state = useImagingStore.getState()
      expect(state.sessions['scope-1'].isActive).toBe(false)
      expect(state.sessions['scope-1'].frameCount).toBe(3)
      expect(state.sessions['scope-1'].telescopeId).toBe('scope-1')
    })

    it('leaves another telescope\'s session active', () => {
      useImagingStore.getState().startSession('scope-1', makeSession())
      useImagingStore.getState().startSession('scope-2', makeSession())
      useImagingStore.getState().stopSession('scope-1')

      expect(useImagingStore.getState().sessions['scope-2'].isActive).toBe(true)
    })
  })

  describe('updateSession', () => {
    it('merges the given fields into the existing session', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ exposure: 30, gain: 120 }))
      useImagingStore.getState().updateSession('scope-1', { exposure: 60 })

      const state = useImagingStore.getState()
      expect(state.sessions['scope-1'].exposure).toBe(60)
      expect(state.sessions['scope-1'].gain).toBe(120)
      expect(state.sessions['scope-1'].targetName).toBe('M42')
      expect(state.sessions['scope-1'].telescopeId).toBe('scope-1')
    })

    it('can update several fields at once, including isActive', () => {
      useImagingStore.getState().startSession('scope-1', makeSession())
      useImagingStore.getState().updateSession('scope-1', { isActive: false, targetName: 'M31' })

      const state = useImagingStore.getState()
      expect(state.sessions['scope-1'].isActive).toBe(false)
      expect(state.sessions['scope-1'].targetName).toBe('M31')
    })

    it('leaves other telescopes untouched', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ exposure: 30 }))
      useImagingStore.getState().startSession('scope-2', makeSession({ exposure: 10 }))
      useImagingStore.getState().updateSession('scope-1', { exposure: 90 })

      expect(useImagingStore.getState().sessions['scope-2'].exposure).toBe(10)
    })
  })

  describe('incrementFrameCount', () => {
    it('adds exactly one frame per call, starting from zero', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ frameCount: 0 }))
      useImagingStore.getState().incrementFrameCount('scope-1')

      expect(useImagingStore.getState().sessions['scope-1'].frameCount).toBe(1)

      useImagingStore.getState().incrementFrameCount('scope-1')
      expect(useImagingStore.getState().sessions['scope-1'].frameCount).toBe(2)
    })

    it('counts up from a non-zero start', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ frameCount: 41 }))
      useImagingStore.getState().incrementFrameCount('scope-1')

      expect(useImagingStore.getState().sessions['scope-1'].frameCount).toBe(42)
    })

    it('leaves another telescope\'s count untouched', () => {
      useImagingStore.getState().startSession('scope-1', makeSession({ frameCount: 1 }))
      useImagingStore.getState().startSession('scope-2', makeSession({ frameCount: 7 }))
      useImagingStore.getState().incrementFrameCount('scope-1')

      expect(useImagingStore.getState().sessions['scope-2'].frameCount).toBe(7)
    })
  })

  describe('missing telescope', () => {
    it.each([
      ['stopSession', () => useImagingStore.getState().stopSession('scope-unknown')],
      ['updateSession', () => useImagingStore.getState().updateSession('scope-unknown', { exposure: 5 })],
      ['incrementFrameCount', () => useImagingStore.getState().incrementFrameCount('scope-unknown')],
    ])('%s for a telescope with no session leaves sessions unchanged', (_, action) => {
      useImagingStore.getState().startSession('scope-1', makeSession({ frameCount: 2 }))
      const before = useImagingStore.getState().sessions

      action()

      expect(useImagingStore.getState().sessions).toEqual(before)
      expect(Object.keys(useImagingStore.getState().sessions)).toEqual(['scope-1'])
    })
  })

  describe('processed images', () => {
    it('setProcessedImages replaces the whole list', () => {
      useImagingStore.getState().addProcessedImage(makeProcessedImage('a'))
      const list = [makeProcessedImage('x'), makeProcessedImage('y')]
      useImagingStore.getState().setProcessedImages(list)

      expect(useImagingStore.getState().processedImages).toEqual(list)
    })

    it('setProcessedImages accepts an empty list to clear', () => {
      useImagingStore.getState().setProcessedImages([makeProcessedImage('x')])
      useImagingStore.getState().setProcessedImages([])

      expect(useImagingStore.getState().processedImages).toEqual([])
    })

    it('addProcessedImage puts the newest image first', () => {
      useImagingStore.getState().addProcessedImage(makeProcessedImage('first'))
      useImagingStore.getState().addProcessedImage(makeProcessedImage('second'))

      const ids = useImagingStore.getState().processedImages.map((i) => i.id)
      expect(ids).toEqual(['second', 'first'])
    })

    it('removeProcessedImage removes only the image with that id', () => {
      useImagingStore.getState().setProcessedImages([makeProcessedImage('a'), makeProcessedImage('b')])
      useImagingStore.getState().removeProcessedImage('a')

      const ids = useImagingStore.getState().processedImages.map((i) => i.id)
      expect(ids).toEqual(['b'])
    })

    it('removeProcessedImage clears currentImage when it was the removed one', () => {
      const removed = makeProcessedImage('a')
      useImagingStore.getState().setProcessedImages([removed, makeProcessedImage('b')])
      useImagingStore.getState().setCurrentImage(removed)
      useImagingStore.getState().removeProcessedImage('a')

      expect(useImagingStore.getState().currentImage).toBeNull()
    })

    it('removeProcessedImage keeps currentImage when a different image was removed', () => {
      const kept = makeProcessedImage('b')
      useImagingStore.getState().setProcessedImages([makeProcessedImage('a'), kept])
      useImagingStore.getState().setCurrentImage(kept)
      useImagingStore.getState().removeProcessedImage('a')

      expect(useImagingStore.getState().currentImage).toEqual(kept)
    })

    it('setCurrentImage stores the image and can clear it with null', () => {
      const image = makeProcessedImage('a')
      useImagingStore.getState().setCurrentImage(image)
      expect(useImagingStore.getState().currentImage).toEqual(image)

      useImagingStore.getState().setCurrentImage(null)
      expect(useImagingStore.getState().currentImage).toBeNull()
    })
  })

  describe('saved images', () => {
    it('setSavedImages replaces the whole list', () => {
      useImagingStore.getState().addSavedImage(makeSavedImage('a'))
      const list = [makeSavedImage('x')]
      useImagingStore.getState().setSavedImages(list)

      expect(useImagingStore.getState().savedImages).toEqual(list)
    })

    it('addSavedImage puts the newest image first', () => {
      useImagingStore.getState().addSavedImage(makeSavedImage('first'))
      useImagingStore.getState().addSavedImage(makeSavedImage('second'))

      const ids = useImagingStore.getState().savedImages.map((i) => i.id)
      expect(ids).toEqual(['second', 'first'])
    })

    it('removeSavedImage removes only the image with that id', () => {
      useImagingStore.getState().setSavedImages([makeSavedImage('a'), makeSavedImage('b')])
      useImagingStore.getState().removeSavedImage('b')

      const ids = useImagingStore.getState().savedImages.map((i) => i.id)
      expect(ids).toEqual(['a'])
    })

    it('removeSavedImage leaves the list alone when the id is unknown', () => {
      const list = [makeSavedImage('a')]
      useImagingStore.getState().setSavedImages(list)
      useImagingStore.getState().removeSavedImage('nope')

      expect(useImagingStore.getState().savedImages).toEqual(list)
    })
  })

  describe('enhancement settings', () => {
    it('setStretchModes stores the given modes', () => {
      const modes = [
        { id: 'linear', name: 'Linear', description: 'no stretch' },
        { id: 'auto', name: 'Auto', description: 'auto stretch' },
      ]
      useImagingStore.getState().setStretchModes(modes)

      expect(useImagingStore.getState().stretchModes).toEqual(modes)
    })

    it('setEnhancementMethods stores the given methods', () => {
      const methods = {
        upscale: [{ id: 'LANCZOS', name: 'Lanczos', description: 'best' }],
        denoise: [],
        sharpen: [],
      }
      useImagingStore.getState().setEnhancementMethods(methods)

      expect(useImagingStore.getState().enhancementMethods).toEqual(methods)
    })

    it('setCurrentStretchMode stores the given mode', () => {
      useImagingStore.getState().setCurrentStretchMode('log')
      expect(useImagingStore.getState().currentStretchMode).toBe('log')
    })

    it('updateEnhancementSettings changes only the named fields', () => {
      const before = useImagingStore.getState().enhancementSettings
      useImagingStore.getState().updateEnhancementSettings({ denoiseStrength: 0.9, upscaleFactor: 4 })

      const after = useImagingStore.getState().enhancementSettings
      expect(after).toEqual({ ...before, denoiseStrength: 0.9, upscaleFactor: 4 })
    })

    it('updateEnhancementSettings can toggle flags', () => {
      useImagingStore.getState().updateEnhancementSettings({ sharpenEnabled: true })

      expect(useImagingStore.getState().enhancementSettings.sharpenEnabled).toBe(true)
    })

    it('resetEnhancementSettings restores every field to the initial defaults', () => {
      const defaults = initialState.enhancementSettings
      useImagingStore.getState().updateEnhancementSettings({
        upscaleEnabled: true,
        upscaleFactor: 8,
        upscaleMethod: 'NEAREST',
        denoiseEnabled: true,
        denoiseMethod: 'BM3D',
        denoiseStrength: 1,
        sharpenEnabled: true,
        sharpenMethod: 'CAS',
        sharpenStrength: 2,
        deconvolutionEnabled: true,
        deconvolutionStrength: 1.5,
        psfSize: 11,
      })
      useImagingStore.getState().resetEnhancementSettings()

      expect(useImagingStore.getState().enhancementSettings).toEqual(defaults)
    })
  })

  describe('plate solving', () => {
    it('setPlateSolveResult stores a result', () => {
      const result = {
        status: 'success' as const,
        ra: 10.68,
        dec: 41.27,
        orientation: 12.5,
        pixscale: 1.2,
        objectsInField: ['M31'],
      }
      useImagingStore.getState().setPlateSolveResult(result)

      expect(useImagingStore.getState().plateSolveResult).toEqual(result)
    })

    it('setPlateSolveResult(null) clears the result', () => {
      useImagingStore.getState().setPlateSolveResult({ status: 'failed', error: 'no stars' })
      useImagingStore.getState().setPlateSolveResult(null)

      expect(useImagingStore.getState().plateSolveResult).toBeNull()
    })

    it('setIsPlateSolving toggles the flag', () => {
      useImagingStore.getState().setIsPlateSolving(true)
      expect(useImagingStore.getState().isPlateSolving).toBe(true)

      useImagingStore.getState().setIsPlateSolving(false)
      expect(useImagingStore.getState().isPlateSolving).toBe(false)
    })
  })

  describe('processing state', () => {
    it('setIsProcessing toggles the flag', () => {
      useImagingStore.getState().setIsProcessing(true)
      expect(useImagingStore.getState().isProcessing).toBe(true)

      useImagingStore.getState().setIsProcessing(false)
      expect(useImagingStore.getState().isProcessing).toBe(false)
    })
  })
})
