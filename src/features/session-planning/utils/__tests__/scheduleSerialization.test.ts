import { describe, it, expect, vi, beforeEach, afterEach } from 'vitest'
import {
  scheduleToWireFormat,
  scheduleToDevicePlan,
  exportScheduleToJson,
  importScheduleFromJson,
} from '../scheduleSerialization'
import type { Schedule, ScheduleTarget } from '../../../../stores/schedulerStore'

function makeTarget(overrides: Partial<ScheduleTarget> = {}): ScheduleTarget {
  return {
    id: 1,
    targetName: 'M 42',
    aliasName: 'Orion',
    raDec: [83.63, -5.39],
    startMin: 600,
    durationMin: 120,
    lpFilter: false,
    mosaic: null,
    ...overrides,
  }
}

function makeSchedule(overrides: Partial<Schedule> = {}): Schedule {
  return {
    planName: 'Winter night',
    targets: [],
    updatedAt: '2020-01-01T00:00:00.000Z',
    ...overrides,
  }
}

// setSystemTime with a local-time constructor so the expected strings do not
// depend on the machine's time zone
beforeEach(() => {
  vi.useFakeTimers()
  vi.setSystemTime(new Date(2026, 0, 5, 12))
})

afterEach(() => {
  vi.useRealTimers()
})

describe('scheduleToWireFormat', () => {
  it('maps one target field by field', () => {
    const wire = scheduleToWireFormat(
      makeSchedule({ targets: [makeTarget()] }),
    )
    expect(wire.plan_name).toBe('Winter night')
    expect(wire.update_time_seestar).toBe('2026.01.05')
    expect(wire.list).toEqual([
      {
        target_id: 1,
        target_name: 'M 42',
        target_ra_dec: [83.63, -5.39],
        alias_name: 'Orion',
        lp_filter: false,
        start_min: 600,
        duration_min: 120,
      },
    ])
  })

  it('sorts targets by start_min without reordering the input array', () => {
    const late = makeTarget({ id: 2, targetName: 'Late', startMin: 800 })
    const early = makeTarget({ id: 3, targetName: 'Early', startMin: 100 })
    const targets = [late, early]
    const wire = scheduleToWireFormat(makeSchedule({ targets }))
    expect(wire.list.map((t) => t.target_id)).toEqual([3, 2])
    expect(targets.map((t) => t.id)).toEqual([2, 3])
  })

  it('gives an empty list for an empty schedule', () => {
    const wire = scheduleToWireFormat(makeSchedule())
    expect(wire.list).toEqual([])
  })

  it('omits the mosaic key for a null mosaic and for the trivial mosaic', () => {
    const wire = scheduleToWireFormat(
      makeSchedule({
        targets: [
          makeTarget({ id: 1, mosaic: null }),
          makeTarget({
            id: 2,
            mosaic: { scale: 1.0, angle: 0.0, starMapAngle: 0.0, panX: 5, panY: 7, zoom: 2 },
          }),
        ],
      }),
    )
    expect('mosaic' in wire.list[0]).toBe(false)
    expect('mosaic' in wire.list[1]).toBe(false)
  })

  it.each([
    ['scale', { scale: 2, angle: 0.0, starMapAngle: 0.0 }, { scale: 2, angle: 0, star_map_angle: 0 }],
    ['angle', { scale: 1.0, angle: 30, starMapAngle: 0.0 }, { scale: 1, angle: 30, star_map_angle: 0 }],
    [
      'starMapAngle',
      { scale: 1.0, angle: 0.0, starMapAngle: 12 },
      { scale: 1, angle: 0, star_map_angle: 12 },
    ],
  ])('keeps a mosaic that differs in %s', (_field, mosaic, expected) => {
    const wire = scheduleToWireFormat(
      makeSchedule({ targets: [makeTarget({ mosaic: { ...mosaic, panX: 0, panY: 0, zoom: 4 } })] }),
    )
    expect(wire.list[0].mosaic).toEqual(expected)
  })
})

describe('scheduleToDevicePlan', () => {
  it('divides right ascension by 15 and leaves declination untouched', () => {
    const wire = scheduleToDevicePlan(
      makeSchedule({
        targets: [
          makeTarget({ raDec: [180, -45.5] }),
          makeTarget({ id: 2, raDec: [0, 0], startMin: 100 }),
        ],
      }),
    )
    // the list comes out sorted by start_min, so the second target is first
    expect(wire.list[0].target_ra_dec).toEqual([0, 0])
    expect(wire.list[1].target_ra_dec).toEqual([12, -45.5])
  })

  it('otherwise equals the wire format', () => {
    const schedule = makeSchedule({ targets: [makeTarget()] })
    const device = scheduleToDevicePlan(schedule)
    const plain = scheduleToWireFormat(schedule)
    const { target_ra_dec: _ra, ...deviceTarget } = device.list[0]
    const { target_ra_dec: _ra2, ...plainTarget } = plain.list[0]
    expect(device.plan_name).toBe(plain.plan_name)
    expect(device.update_time_seestar).toBe(plain.update_time_seestar)
    expect(deviceTarget).toEqual(plainTarget)
  })
})

describe('exportScheduleToJson', () => {
  it('round-trips to a file with version, export time and plan', () => {
    const file: unknown = JSON.parse(exportScheduleToJson(makeSchedule({ targets: [makeTarget()] })))
    expect(file).toEqual({
      esc_schedule_version: 1,
      exported_at: new Date(2026, 0, 5, 12).toISOString(),
      plan: {
        plan_name: 'Winter night',
        update_time_seestar: '2026.01.05',
        list: [
          {
            target_id: 1,
            target_name: 'M 42',
            target_ra_dec: [83.63, -5.39],
            alias_name: 'Orion',
            lp_filter: false,
            start_min: 600,
            duration_min: 120,
          },
        ],
      },
    })
  })
})

describe('importScheduleFromJson', () => {
  it('reads back the plan name and targets from an exported file', () => {
    const schedule = makeSchedule({
      targets: [
        makeTarget(),
        makeTarget({ id: 2, targetName: 'M 31', aliasName: 'Andromeda', raDec: [10.68, 41.27], startMin: 60 }),
      ],
    })
    const imported = importScheduleFromJson(exportScheduleToJson(schedule))
    expect(imported.planName).toBe('Winter night')
    // imports come out sorted by start_min
    expect(imported.targets).toEqual([schedule.targets[1], schedule.targets[0]])
    expect(imported.updatedAt).toBe(new Date(2026, 0, 5, 12).toISOString())
  })

  it('gives an imported mosaic panX 0, panY 0 and zoom 4', () => {
    const json = JSON.stringify({
      esc_schedule_version: 1,
      exported_at: '2026-01-05T12:00:00.000Z',
      plan: {
        plan_name: 'P',
        update_time_seestar: '2026.01.05',
        list: [
          {
            target_id: 1,
            target_name: 'M 42',
            target_ra_dec: [83.63, -5.39],
            alias_name: 'Orion',
            lp_filter: false,
            start_min: 600,
            duration_min: 120,
            mosaic: { scale: 2, angle: 30, star_map_angle: 0 },
          },
        ],
      },
    })
    const imported = importScheduleFromJson(json)
    expect(imported.targets[0].mosaic).toEqual({
      scale: 2,
      angle: 30,
      starMapAngle: 0,
      panX: 0,
      panY: 0,
      zoom: 4.0,
    })
  })

  it('gives mosaic null for a null mosaic and for a missing mosaic', () => {
    const target = {
      target_id: 1,
      target_name: 'M 42',
      target_ra_dec: [83.63, -5.39],
      alias_name: 'Orion',
      lp_filter: false,
      start_min: 600,
      duration_min: 120,
    }
    const file = {
      esc_schedule_version: 1,
      exported_at: '2026-01-05T12:00:00.000Z',
      plan: { plan_name: 'P', update_time_seestar: '2026.01.05', list: [] },
    }
    const withNull = importScheduleFromJson(
      JSON.stringify({ ...file, plan: { ...file.plan, list: [{ ...target, mosaic: null }] } }),
    )
    const withoutKey = importScheduleFromJson(
      JSON.stringify({ ...file, plan: { ...file.plan, list: [target] } }),
    )
    expect(withNull.targets[0].mosaic).toBeNull()
    expect(withoutKey.targets[0].mosaic).toBeNull()
  })

  it('rejects text that is not JSON', () => {
    expect(() => importScheduleFromJson('not json {')).toThrow(
      'Invalid JSON: the file could not be parsed',
    )
  })

  it('names the path of a schema failure', () => {
    const file = {
      esc_schedule_version: 1,
      exported_at: '2026-01-05T12:00:00.000Z',
      plan: {
        plan_name: 'P',
        update_time_seestar: '2026.01.05',
        list: [
          {
            target_id: 1,
            target_name: 'M 42',
            target_ra_dec: [83.63, -5.39],
            alias_name: 'Orion',
            lp_filter: false,
            start_min: 2000,
            duration_min: 120,
          },
        ],
      },
    }
    expect(() => importScheduleFromJson(JSON.stringify(file))).toThrow(
      'Invalid schedule file at "plan.list.0.start_min"',
    )
  })

  it('reports root for a non-object root', () => {
    expect(() => importScheduleFromJson('[1, 2]')).toThrow(
      'Invalid schedule file at "root"',
    )
  })

  it('rejects an unsupported version', () => {
    const file = {
      esc_schedule_version: 2,
      exported_at: '2026-01-05T12:00:00.000Z',
      plan: { plan_name: 'P', update_time_seestar: '2026.01.05', list: [] },
    }
    expect(() => importScheduleFromJson(JSON.stringify(file))).toThrow(
      'Unsupported schedule version: 2',
    )
  })

  describe('schema boundaries', () => {
    const target = {
      target_id: 1,
      target_name: 'M 42',
      target_ra_dec: [83.63, -5.39],
      alias_name: 'Orion',
      lp_filter: false,
      start_min: 600,
      duration_min: 120,
    }
    const file = {
      esc_schedule_version: 1,
      exported_at: '2026-01-05T12:00:00.000Z',
      plan: { plan_name: 'P', update_time_seestar: '2026.01.05', list: [target] },
    }

    function patchList(patch: Record<string, unknown>): string {
      return JSON.stringify({ ...file, plan: { ...file.plan, list: [{ ...target, ...patch }] } })
    }

    function patchPlan(patch: Record<string, unknown>): string {
      return JSON.stringify({ ...file, plan: { ...file.plan, ...patch } })
    }

    function patchMosaic(patch: Record<string, unknown>): string {
      return patchList({ mosaic: { scale: 1, angle: 0, star_map_angle: 0, ...patch } })
    }

    it.each([
      ['start_min 0', patchList({ start_min: 0 }), true],
      ['start_min 1440', patchList({ start_min: 1440 }), true],
      ['start_min -1', patchList({ start_min: -1 }), false],
      ['start_min 1441', patchList({ start_min: 1441 }), false],
      ['duration_min 1', patchList({ duration_min: 1 }), true],
      ['duration_min 0', patchList({ duration_min: 0 }), false],
      ['mosaic scale 1', patchMosaic({ scale: 1 }), true],
      ['mosaic scale 3', patchMosaic({ scale: 3 }), true],
      ['mosaic scale 0.9', patchMosaic({ scale: 0.9 }), false],
      ['mosaic scale 3.1', patchMosaic({ scale: 3.1 }), false],
      ['mosaic angle 90', patchMosaic({ angle: 90 }), true],
      ['mosaic angle -90', patchMosaic({ angle: -90 }), true],
      ['mosaic angle 91', patchMosaic({ angle: 91 }), false],
      ['empty plan_name', patchPlan({ plan_name: '' }), false],
    ])('%s', (_name, json, accepted) => {
      if (accepted) {
        expect(importScheduleFromJson(json).planName).toBe('P')
      } else {
        // a target-level failure names the target field; the plan_name case
        // names plan.plan_name
        const path = _name === 'empty plan_name' ? 'plan.plan_name' : 'plan.list.0.'
        expect(() => importScheduleFromJson(json)).toThrow(
          `Invalid schedule file at "${path}`,
        )
      }
    })
  })
})
