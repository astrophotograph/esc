import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest'
import { useSchedulerStore, EMPTY_SCHEDULE } from '../schedulerStore'
import type { ScheduleTarget } from '../schedulerStore'
type SchedulerStoreState = ReturnType<typeof useSchedulerStore.getState>

const target = (id: number, startMin: number, name = `Target ${id}`): Omit<ScheduleTarget, 'id'> => ({
  targetName: name,
  aliasName: `alias-${name}`,
  raDec: [120.5, 41.2],
  startMin,
  durationMin: 30,
  lpFilter: false,
  mosaic: null,
})

const stored = (id: number, startMin: number, name?: string): ScheduleTarget => ({
  ...target(id, startMin, name),
  id,
})

describe('schedulerStore', () => {
  beforeEach(() => {
    localStorage.clear()
    useSchedulerStore.getState().clearSchedule()
  })

  describe('initial state', () => {
    it('starts with the plan name, no targets and nextId 1', () => {
      const state = useSchedulerStore.getState()
      expect(state.schedule.planName).toBe('New Plan')
      expect(state.schedule.targets).toEqual([])
      expect(state.nextId).toBe(1)
    })

    it('clearSchedule resets a used store to the initial state', () => {
      useSchedulerStore.getState().setPlanName('Night 1')
      useSchedulerStore.getState().addTarget(target(0, 10))
      useSchedulerStore.getState().clearSchedule()

      const state = useSchedulerStore.getState()
      expect(state.schedule.planName).toBe(EMPTY_SCHEDULE.planName)
      expect(state.schedule.targets).toEqual([])
      expect(state.nextId).toBe(1)
    })
  })

  describe('setPlanName', () => {
    it('sets the name and leaves targets alone', () => {
      useSchedulerStore.getState().addTarget(target(0, 10))
      useSchedulerStore.getState().setPlanName('M31 night')

      const state = useSchedulerStore.getState()
      expect(state.schedule.planName).toBe('M31 night')
      expect(state.schedule.targets.map((t) => t.id)).toEqual([1])
    })
  })

  describe('addTarget', () => {
    it('assigns ids 1, 2, 3 in call order and advances nextId', () => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'A'))
      useSchedulerStore.getState().addTarget(target(0, 20, 'B'))
      useSchedulerStore.getState().addTarget(target(0, 30, 'C'))

      const state = useSchedulerStore.getState()
      expect(state.schedule.targets.map((t) => t.targetName)).toEqual(['A', 'B', 'C'])
      expect(state.nextId).toBe(4)
    })

    it('keeps the list sorted by startMin whatever the call order', () => {
      useSchedulerStore.getState().addTarget(target(0, 300, 'late'))
      useSchedulerStore.getState().addTarget(target(0, 60, 'early'))
      useSchedulerStore.getState().addTarget(target(0, 150, 'mid'))

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual([
        'early',
        'mid',
        'late',
      ])
    })

    it('stores the fields passed in unchanged and adds the id', () => {
      const t = target(0, 45, 'M42')
      useSchedulerStore.getState().addTarget(t)

      expect(useSchedulerStore.getState().schedule.targets[0]).toEqual({ ...t, id: 1 })
    })
  })

  describe('updateTarget', () => {
    it('patches only the matching target and keeps its other fields', () => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'A'))
      useSchedulerStore.getState().addTarget(target(0, 20, 'B'))
      useSchedulerStore.getState().updateTarget(1, { durationMin: 90 })

      const state = useSchedulerStore.getState()
      expect(state.schedule.targets[0]).toEqual({ ...stored(1, 10, 'A'), durationMin: 90 })
      expect(state.schedule.targets[1]).toEqual(stored(2, 20, 'B'))
    })

    it('re-sorts the list when the patch changes startMin', () => {
      useSchedulerStore.getState().addTarget(target(0, 60, 'A'))
      useSchedulerStore.getState().addTarget(target(0, 120, 'B'))
      useSchedulerStore.getState().updateTarget(1, { startMin: 200 })

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual([
        'B',
        'A',
      ])
    })

    it('changes nothing on an unknown id', () => {
      const before = [stored(1, 60, 'A')]
      useSchedulerStore.getState().addTarget(target(0, 60, 'A'))
      useSchedulerStore.getState().updateTarget(99, { durationMin: 5 })

      expect(useSchedulerStore.getState().schedule.targets).toEqual(before)
    })
  })

  describe('removeTarget', () => {
    it('removes only the matching target', () => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'A'))
      useSchedulerStore.getState().addTarget(target(0, 20, 'B'))
      useSchedulerStore.getState().removeTarget(1)

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual(['B'])
    })

    it('changes nothing on an unknown id', () => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'A'))
      useSchedulerStore.getState().removeTarget(7)

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual(['A'])
    })

    it('does not reuse ids after a removal', () => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'A'))
      useSchedulerStore.getState().addTarget(target(0, 20, 'B'))
      useSchedulerStore.getState().removeTarget(2)
      useSchedulerStore.getState().addTarget(target(0, 15, 'C'))

      expect(useSchedulerStore.getState().schedule.targets.map((t) => [t.id, t.targetName])).toEqual([
        [1, 'A'],
        [3, 'C'],
      ])
    })
  })

  describe('reorderTargets', () => {
    const three = () => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'A'))
      useSchedulerStore.getState().addTarget(target(0, 20, 'B'))
      useSchedulerStore.getState().addTarget(target(0, 30, 'C'))
    }

    it('moves an item backward', () => {
      three()
      useSchedulerStore.getState().reorderTargets(0, 2)

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual([
        'B',
        'C',
        'A',
      ])
    })

    it('moves an item forward', () => {
      three()
      useSchedulerStore.getState().reorderTargets(2, 0)

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual([
        'C',
        'A',
        'B',
      ])
    })

    it('moves an item to an adjacent index', () => {
      three()
      useSchedulerStore.getState().reorderTargets(1, 2)

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual([
        'A',
        'C',
        'B',
      ])
    })

    it('does nothing when from equals to', () => {
      three()
      const before = useSchedulerStore.getState().schedule.targets
      useSchedulerStore.getState().reorderTargets(1, 1)

      expect(useSchedulerStore.getState().schedule.targets).toEqual(before)
    })

    it('clamps indices past the end to the last position', () => {
      three()
      useSchedulerStore.getState().reorderTargets(0, 50)

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual([
        'B',
        'C',
        'A',
      ])
    })

    it('leaves an empty schedule unchanged', () => {
      const before = useSchedulerStore.getState().schedule
      useSchedulerStore.getState().reorderTargets(0, 0)
      useSchedulerStore.getState().reorderTargets(2, 5)

      expect(useSchedulerStore.getState().schedule.targets).toEqual([])
      expect(useSchedulerStore.getState().schedule.updatedAt).toBe(before.updatedAt)
    })

    it('clamps indices below zero to the first position', () => {
      three()
      useSchedulerStore.getState().reorderTargets(2, -3)

      expect(useSchedulerStore.getState().schedule.targets.map((t) => t.targetName)).toEqual([
        'C',
        'A',
        'B',
      ])
    })
  })

  describe('importSchedule', () => {
    it('replaces the schedule and sets nextId to the largest id plus one', () => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'old'))
      const imported = {
        planName: 'Imported',
        targets: [stored(5, 30, 'X'), stored(2, 10, 'Y')],
        updatedAt: '2026-01-01T00:00:00.000Z',
      }
      useSchedulerStore.getState().importSchedule(imported)

      const state = useSchedulerStore.getState()
      expect(state.schedule).toEqual(imported)
      expect(state.nextId).toBe(6)
    })

    it('sets nextId to 1 for a schedule with no targets', () => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'old'))
      useSchedulerStore.getState().importSchedule({
        planName: 'Empty import',
        targets: [],
        updatedAt: '2026-01-01T00:00:00.000Z',
      })

      const state = useSchedulerStore.getState()
      expect(state.schedule.planName).toBe('Empty import')
      expect(state.nextId).toBe(1)
    })
  })

  describe('updatedAt', () => {
    beforeEach(() => {
      vi.useFakeTimers()
      vi.setSystemTime(new Date('2026-01-15T22:30:00.000Z'))
    })

    afterEach(() => {
      vi.useRealTimers()
    })

    it.each([
      ['setPlanName', (s: SchedulerStoreState) => s.setPlanName('named')],
      ['addTarget', (s: SchedulerStoreState) => s.addTarget(target(0, 10))],
      ['updateTarget', (s: SchedulerStoreState) => s.updateTarget(1, { durationMin: 5 })],
      ['removeTarget', (s: SchedulerStoreState) => s.removeTarget(1)],
      ['reorderTargets', (s: SchedulerStoreState) => s.reorderTargets(0, 1)],
    ] as const)('%s writes the current instant as an ISO string', (_name, act) => {
      useSchedulerStore.getState().addTarget(target(0, 10, 'A'))
      useSchedulerStore.getState().addTarget(target(0, 20, 'B'))
      act(useSchedulerStore.getState())

      expect(useSchedulerStore.getState().schedule.updatedAt).toBe(
        '2026-01-15T22:30:00.000Z'
      )
    })
  })

  describe('persistence', () => {
    it('persists the targets under scheduler-storage', () => {
      useSchedulerStore.getState().addTarget(target(0, 60, 'M31'))

      const parsed = JSON.parse(localStorage.getItem('scheduler-storage')!) as {
        state?: { schedule?: { targets?: ScheduleTarget[] } }
      }
      expect(parsed.state?.schedule?.targets).toEqual([stored(1, 60, 'M31')])
    })
  })
})
