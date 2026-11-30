import { describe, it, expect, beforeEach } from 'vitest'
import { useSessionStore } from '../sessionStore'
import type {
  ObservationSession,
  ObservationLog,
  TonightTarget,
  ObserverLocation,
} from '../sessionStore'

const session = (id: string, name = `Session ${id}`): ObservationSession => ({
  id,
  name,
  startedAt: '2026-01-01T00:00:00Z',
})

const log = (id: string, sessionId = 's1'): ObservationLog => ({
  id,
  sessionId,
  targetName: `Target ${id}`,
  ra: 10.5,
  dec: 41.2,
  capturedAt: '2026-01-01T01:00:00Z',
})

const target = (id: string): TonightTarget => ({
  id,
  name: `Target ${id}`,
  objectType: 'galaxy',
  altitude: 30,
  azimuth: 180,
})

const location = (lat = 40.7): ObserverLocation => ({
  latitude: lat,
  longitude: -73.9,
  elevation: 100,
})

describe('sessionStore', () => {
  beforeEach(() => {
    localStorage.clear()
    useSessionStore.setState({
      sessions: [],
      currentSession: null,
      observationLogs: [],
      tonightTargets: [],
      location: null,
      // isLoadingTargets is deliberately not reset here: asserting its default
      // below is what pins the store's initial value.
    })
    expect(useSessionStore.getState().isLoadingTargets).toBe(false)
  })

  describe('setSessions', () => {
    it('replaces the session list', () => {
      useSessionStore.getState().setSessions([session('s1')])
      useSessionStore.getState().setSessions([session('s2'), session('s3')])

      const state = useSessionStore.getState()
      expect(state.sessions.map((s) => s.id)).toEqual(['s2', 's3'])
    })

    it('accepts an empty list to clear sessions', () => {
      useSessionStore.getState().setSessions([session('s1')])
      useSessionStore.getState().setSessions([])

      expect(useSessionStore.getState().sessions).toEqual([])
    })
  })

  describe('addSession', () => {
    it('prepends the new session and makes it current', () => {
      useSessionStore.getState().setSessions([session('old')])
      const created = session('new', 'Dark Sky Night')
      useSessionStore.getState().addSession(created)

      const state = useSessionStore.getState()
      expect(state.sessions).toEqual([created, session('old')])
      expect(state.currentSession).toEqual(created)
    })

    it('works on an empty list', () => {
      const created = session('first')
      useSessionStore.getState().addSession(created)

      const state = useSessionStore.getState()
      expect(state.sessions).toEqual([created])
      expect(state.currentSession).toEqual(created)
    })
  })

  describe('updateSession', () => {
    it('applies updates to the matching session and keeps its other fields', () => {
      useSessionStore.getState().setSessions([session('s1'), session('s2')])
      useSessionStore.getState().updateSession('s1', { notes: 'clear night' })

      const state = useSessionStore.getState()
      expect(state.sessions[0]).toEqual({ ...session('s1'), notes: 'clear night' })
      expect(state.sessions[1]).toEqual(session('s2'))
    })

    it('follows updates into currentSession when it is the updated one', () => {
      const current = session('s1')
      useSessionStore.getState().setSessions([current])
      useSessionStore.getState().setCurrentSession(current)
      useSessionStore.getState().updateSession('s1', { endedAt: '2026-01-01T02:00:00Z' })

      const state = useSessionStore.getState()
      expect(state.currentSession).toEqual({
        ...current,
        endedAt: '2026-01-01T02:00:00Z',
      })
      expect(state.sessions[0]).toEqual(state.currentSession)
    })

    it('leaves currentSession alone when it is a different session', () => {
      const current = session('s2')
      useSessionStore.getState().setSessions([session('s1')])
      useSessionStore.getState().setCurrentSession(current)
      useSessionStore.getState().updateSession('s1', { notes: 'changed' })

      const state = useSessionStore.getState()
      expect(state.currentSession).toEqual(current)
    })

    it('changes nothing on an unknown id', () => {
      const before = [session('s1'), session('s2')]
      useSessionStore.getState().setSessions(before)
      useSessionStore.getState().setCurrentSession(before[1])
      useSessionStore.getState().updateSession('nope', { notes: 'ghost' })

      const state = useSessionStore.getState()
      expect(state.sessions).toEqual(before)
      expect(state.currentSession).toEqual(before[1])
    })
  })

  describe('deleteSession', () => {
    it('removes the matching session and clears currentSession when it was current', () => {
      useSessionStore.getState().setSessions([session('s1'), session('s2')])
      useSessionStore.getState().setCurrentSession(session('s1'))
      useSessionStore.getState().deleteSession('s1')

      const state = useSessionStore.getState()
      expect(state.sessions.map((s) => s.id)).toEqual(['s2'])
      expect(state.currentSession).toBeNull()
    })

    it('keeps currentSession when a different session was deleted', () => {
      const current = session('s2')
      useSessionStore.getState().setSessions([session('s1'), session('s2')])
      useSessionStore.getState().setCurrentSession(current)
      useSessionStore.getState().deleteSession('s1')

      const state = useSessionStore.getState()
      expect(state.sessions.map((s) => s.id)).toEqual(['s2'])
      expect(state.currentSession).toEqual(current)
    })

    it('does nothing on an unknown id', () => {
      const before = [session('s1')]
      useSessionStore.getState().setSessions(before)
      useSessionStore.getState().deleteSession('nope')

      expect(useSessionStore.getState().sessions).toEqual(before)
    })
  })

  describe('setCurrentSession', () => {
    it('sets and clears the current session', () => {
      const s = session('s1')
      useSessionStore.getState().setCurrentSession(s)
      expect(useSessionStore.getState().currentSession).toEqual(s)

      useSessionStore.getState().setCurrentSession(null)
      expect(useSessionStore.getState().currentSession).toBeNull()
    })
  })

  describe('observation logs', () => {
    it('setObservationLogs replaces the list', () => {
      useSessionStore.getState().setObservationLogs([log('l1')])
      useSessionStore.getState().setObservationLogs([log('l2'), log('l3')])

      expect(useSessionStore.getState().observationLogs.map((l) => l.id)).toEqual([
        'l2',
        'l3',
      ])
    })

    it('addObservationLog prepends the new log', () => {
      useSessionStore.getState().setObservationLogs([log('old')])
      const added = log('new')
      useSessionStore.getState().addObservationLog(added)

      expect(useSessionStore.getState().observationLogs).toEqual([added, log('old')])
    })

    it('addObservationLog works on an empty list', () => {
      const added = log('first')
      useSessionStore.getState().addObservationLog(added)

      expect(useSessionStore.getState().observationLogs).toEqual([added])
    })

    it('deleteObservationLog removes only the matching log', () => {
      useSessionStore.getState().setObservationLogs([log('l1'), log('l2')])
      useSessionStore.getState().deleteObservationLog('l1')

      expect(useSessionStore.getState().observationLogs.map((l) => l.id)).toEqual(['l2'])
    })

    it('deleteObservationLog changes nothing on an unknown id', () => {
      const before = [log('l1'), log('l2')]
      useSessionStore.getState().setObservationLogs(before)
      useSessionStore.getState().deleteObservationLog('nope')

      expect(useSessionStore.getState().observationLogs).toEqual(before)
    })
  })

  describe('tonight targets and loading', () => {
    it('setTonightTargets replaces the list', () => {
      useSessionStore.getState().setTonightTargets([target('t1')])
      useSessionStore.getState().setTonightTargets([target('t2'), target('t3')])

      const state = useSessionStore.getState()
      expect(state.tonightTargets).toEqual([target('t2'), target('t3')])
    })

    it('setTonightTargets accepts an empty list', () => {
      useSessionStore.getState().setTonightTargets([target('t1')])
      useSessionStore.getState().setTonightTargets([])

      expect(useSessionStore.getState().tonightTargets).toEqual([])
    })

    it('setIsLoadingTargets flips the loading flag', () => {
      useSessionStore.getState().setIsLoadingTargets(true)
      expect(useSessionStore.getState().isLoadingTargets).toBe(true)

      useSessionStore.getState().setIsLoadingTargets(false)
      expect(useSessionStore.getState().isLoadingTargets).toBe(false)
    })
  })

  describe('setLocation', () => {
    it('sets a location', () => {
      const loc = location()
      useSessionStore.getState().setLocation(loc)
      expect(useSessionStore.getState().location).toEqual(loc)
    })

    it('clears the location with null', () => {
      useSessionStore.getState().setLocation(location())
      useSessionStore.getState().setLocation(null)
      expect(useSessionStore.getState().location).toBeNull()
    })
  })

  describe('persistence', () => {
    it('persists only the location under the session-storage key', () => {
      const loc = location()
      useSessionStore.getState().setLocation(loc)
      useSessionStore.getState().setIsLoadingTargets(true)
      useSessionStore.getState().setTonightTargets([target('t1')])
      useSessionStore.getState().addSession(session('s1'))
      useSessionStore.getState().addObservationLog(log('l1'))
      useSessionStore.getState().setIsLoadingTargets(false) // leave flag as found

      const raw = localStorage.getItem('session-storage')
      expect(raw).not.toBeNull()
      const parsed = JSON.parse(raw!) as { state?: Record<string, unknown>; version?: number }
      expect(parsed.state).toEqual({ location: loc })
      expect(parsed.state).not.toHaveProperty('isLoadingTargets')
      expect(parsed.state).not.toHaveProperty('tonightTargets')
      expect(parsed.state).not.toHaveProperty('sessions')
      expect(parsed.state).not.toHaveProperty('currentSession')
      expect(parsed.state).not.toHaveProperty('observationLogs')
    })

    it('updates the persisted location when it changes', () => {
      useSessionStore.getState().setLocation(location(10))
      useSessionStore.getState().setLocation(location(20))

      const parsed = JSON.parse(localStorage.getItem('session-storage')!) as {
        state?: { location?: ObserverLocation }
      }
      expect(parsed.state?.location?.latitude).toBe(20)
    })

    it('persists a cleared location as null', () => {
      useSessionStore.getState().setLocation(location())
      useSessionStore.getState().setLocation(null)

      const parsed = JSON.parse(localStorage.getItem('session-storage')!) as {
        state?: { location?: ObserverLocation | null }
      }
      expect(parsed.state?.location).toBeNull()
    })
  })
})
