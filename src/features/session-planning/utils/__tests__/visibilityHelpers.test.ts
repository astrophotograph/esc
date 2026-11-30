import { describe, it, expect } from 'vitest'
import {
  altitudeColor,
  sortedCurve,
  chartXTicks,
  toChartData,
  eventLabels,
  twilightIndices,
  type CurvePoint,
} from '../visibilityHelpers'

function pt(fields: Partial<CurvePoint> = {}): CurvePoint {
  return {
    time_local: '2026-01-05T00:00:00',
    time_label: '00:00',
    altitude_deg: 0,
    azimuth_deg: 180,
    sun_altitude_deg: -20,
    ...fields,
  }
}

describe('altitudeColor', () => {
  it('is green at exactly the minimum and above', () => {
    expect(altitudeColor(30, 30)).toBe('green')
    expect(altitudeColor(30.1, 30)).toBe('green')
    expect(altitudeColor(90, 30)).toBe('green')
  })

  it('is amber from exactly five degrees below the minimum up to just under it', () => {
    expect(altitudeColor(25, 30)).toBe('amber')
    expect(altitudeColor(29.9, 30)).toBe('amber')
  })

  it('is grey below five degrees under the minimum', () => {
    expect(altitudeColor(24.9, 30)).toBe('grey')
    expect(altitudeColor(-10, 30)).toBe('grey')
  })
})

describe('sortedCurve', () => {
  it('sorts points by time_local', () => {
    const unsorted = [
      pt({ time_local: '2026-01-05T20:00:00' }),
      pt({ time_local: '2026-01-05T10:00:00' }),
      pt({ time_local: '2026-01-05T15:00:00' }),
    ]
    const sorted = sortedCurve(unsorted)
    expect(sorted.map((p) => p.time_local)).toEqual([
      '2026-01-05T10:00:00',
      '2026-01-05T15:00:00',
      '2026-01-05T20:00:00',
    ])
  })

  it('does not reorder the input array', () => {
    const input = [
      pt({ time_local: '2026-01-05T20:00:00' }),
      pt({ time_local: '2026-01-05T10:00:00' }),
    ]
    sortedCurve(input)
    expect(input.map((p) => p.time_local)).toEqual([
      '2026-01-05T20:00:00',
      '2026-01-05T10:00:00',
    ])
  })

  it('returns an empty array for empty input', () => {
    expect(sortedCurve([])).toEqual([])
  })
})

describe('chartXTicks', () => {
  it('with 25 points labels points 0, 12 and 24', () => {
    const points = Array.from({ length: 25 }, (_, i) =>
      pt({ time_label: `${String(Math.floor(i * 10 / 60)).padStart(2, '0')}:${String((i * 10) % 60).padStart(2, '0')}` })
    )
    expect(chartXTicks(points)).toEqual([points[0].time_label, points[12].time_label, points[24].time_label])
  })

  it('with 12 points labels only the first', () => {
    const points = Array.from({ length: 12 }, (_, i) => pt({ time_label: `t${i}` }))
    expect(chartXTicks(points)).toEqual(['t0'])
  })

  it('returns an empty array for no points', () => {
    expect(chartXTicks([])).toEqual([])
  })
})

describe('toChartData', () => {
  it('keeps every original field and adds the color', () => {
    const point = pt({
      time_local: '2026-01-05T12:00:00',
      time_label: '12:00',
      altitude_deg: 40,
      azimuth_deg: 135,
      sun_altitude_deg: -15,
    })
    expect(toChartData([point], 30)).toEqual([
      {
        time_local: '2026-01-05T12:00:00',
        time_label: '12:00',
        altitude_deg: 40,
        azimuth_deg: 135,
        sun_altitude_deg: -15,
        color: 'green',
        altDisplay: 40,
      },
    ])
  })

  it('clamps negative altitude to 0 for altDisplay', () => {
    expect(toChartData([pt({ altitude_deg: -12.5 })], 0)[0].altDisplay).toBe(0)
  })

  it('keeps an altitude of exactly 0', () => {
    expect(toChartData([pt({ altitude_deg: 0 })], 0)[0].altDisplay).toBe(0)
  })

  it('keeps a positive altitude unchanged', () => {
    expect(toChartData([pt({ altitude_deg: 5.5 })], 0)[0].altDisplay).toBe(5.5)
  })

  it('colors each point by its own altitude against the minimum', () => {
    const points = [pt({ altitude_deg: 30 }), pt({ altitude_deg: 27 }), pt({ altitude_deg: 10 })]
    expect(toChartData(points, 30).map((d) => d.color)).toEqual(['green', 'amber', 'grey'])
  })
})

describe('eventLabels', () => {
  it('returns null for null and empty-string times', () => {
    const events = {
      rise_time_local: null,
      set_time_local: null,
      transit_time_local: null,
      max_altitude_deg: 40,
    }
    expect(eventLabels(events)).toEqual({ rise: null, transit: null, set: null })
    expect(eventLabels({
      rise_time_local: '',
      set_time_local: '',
      transit_time_local: '',
      max_altitude_deg: 40,
    })).toEqual({ rise: null, transit: null, set: null })
  })

  it('returns null for a string that is not a date', () => {
    // Empty string is falsy; use whitespace so the Date constructor runs.
    const bad = { rise_time_local: 'not-a-date', set_time_local: null, transit_time_local: null, max_altitude_deg: 40 }
    expect(eventLabels(bad).rise).toBeNull()
  })

  it.each([
    ['rise_time_local', 'rise'],
    ['transit_time_local', 'transit'],
    ['set_time_local', 'set'],
  ] as const)('formats %s as zero-padded HH:MM', (field, key) => {
    const events = {
      rise_time_local: null,
      set_time_local: null,
      transit_time_local: null,
      max_altitude_deg: 40,
      [field]: '2026-01-05T04:07:00',
    }
    expect(eventLabels(events)[key]).toBe('04:07')
  })
})

describe('twilightIndices', () => {
  const points = [
    pt({ time_local: '2026-01-05T16:00:00' }),
    pt({ time_local: '2026-01-05T18:23:00' }),
    pt({ time_local: '2026-01-05T20:00:00' }),
  ]

  it('finds the first point whose time_local starts with the twilight minute', () => {
    const result = twilightIndices(points, {
      astro_dark_start: '2026-01-05T18:23:45',
      astro_dark_end: '2026-01-05T20:00:10',
    })
    expect(result).toEqual({ darkStart: 1, darkEnd: 2 })
  })

  it('returns null indices for null twilight times', () => {
    expect(twilightIndices(points, { astro_dark_start: null, astro_dark_end: null })).toEqual({
      darkStart: null,
      darkEnd: null,
    })
  })

  it('returns null when no point matches the twilight time', () => {
    expect(twilightIndices(points, {
      astro_dark_start: '2026-01-05T21:00:00',
      astro_dark_end: '2026-01-05T19:00:00',
    })).toEqual({ darkStart: null, darkEnd: null })
  })

  it('returns 0 for a match at the first point, not null', () => {
    const result = twilightIndices(points, {
      astro_dark_start: '2026-01-05T16:00:00',
      astro_dark_end: null,
    })
    expect(result.darkStart).toBe(0)
  })

  it('finds start and end independently', () => {
    const result = twilightIndices(points, {
      astro_dark_start: null,
      astro_dark_end: '2026-01-05T18:23:00',
    })
    expect(result).toEqual({ darkStart: null, darkEnd: 1 })
  })
})
