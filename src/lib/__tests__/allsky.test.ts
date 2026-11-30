import { describe, it, expect } from 'vitest'
import { allskyImageUrl, withCacheBust } from '../allsky'
import type { AllskyCameraType, AllskySettings } from '../../stores/uiStore'

function settings(partial: Partial<AllskySettings>): AllskySettings {
  return {
    cameraType: 'custom',
    hostname: '',
    customUrl: '',
    defaultSize: 'medium',
    autoShow: false,
    showStatusByDefault: false,
    minimizedByDefault: true,
    ...partial,
  }
}

describe('allskyImageUrl', () => {
  it.each([
    ['teamallsky', 'skybox.example', 'http://skybox.example/current/tmp/image.jpg'],
    ['teamallsky', 'skybox.example:8080', 'http://skybox.example:8080/current/tmp/image.jpg'],
    ['indi', 'indi.example', 'http://indi.example/indi-allsky/latestimage'],
    ['indi', 'indi.example:8617', 'http://indi.example:8617/indi-allsky/latestimage'],
  ] as [AllskyCameraType, string, string][])('builds the %s URL for hostname %s', (cameraType, hostname, expected) => {
    expect(allskyImageUrl(settings({ cameraType, hostname }))).toBe(expected)
  })

  it('returns "" for an empty hostname (teamallsky and indi)', () => {
    expect(allskyImageUrl(settings({ cameraType: 'teamallsky', hostname: '' }))).toBe('')
    expect(allskyImageUrl(settings({ cameraType: 'indi', hostname: '' }))).toBe('')
  })

  it('trims spaces from the hostname and returns "" for a whitespace-only one', () => {
    expect(allskyImageUrl(settings({ cameraType: 'teamallsky', hostname: ' allsky.local ' }))).toBe(
      'http://allsky.local/current/tmp/image.jpg'
    )
    expect(allskyImageUrl(settings({ cameraType: 'indi', hostname: ' allsky.local ' }))).toBe(
      'http://allsky.local/indi-allsky/latestimage'
    )
    expect(allskyImageUrl(settings({ cameraType: 'teamallsky', hostname: '   ' }))).toBe('')
    expect(allskyImageUrl(settings({ cameraType: 'indi', hostname: '   ' }))).toBe('')
  })

  it('returns the custom URL trimmed and ignores the hostname', () => {
    expect(
      allskyImageUrl(settings({ cameraType: 'custom', customUrl: '  http://cam/img.jpg  ', hostname: 'ignored.example' }))
    ).toBe('http://cam/img.jpg')
    expect(allskyImageUrl(settings({ cameraType: 'custom', customUrl: 'http://a/b' }))).toBe('http://a/b')
  })

  it('returns "" for a custom URL that is empty or whitespace only', () => {
    expect(allskyImageUrl(settings({ cameraType: 'custom', customUrl: '' }))).toBe('')
    expect(allskyImageUrl(settings({ cameraType: 'custom', customUrl: '   ' }))).toBe('')
  })

  it('returns "" for a custom type with no custom URL even when a hostname is set', () => {
    expect(allskyImageUrl(settings({ cameraType: 'custom', customUrl: '', hostname: 'host.example' }))).toBe('')
  })

  it('returns "" for a teamallsky type with no hostname even when a custom URL is set', () => {
    expect(allskyImageUrl(settings({ cameraType: 'teamallsky', hostname: '', customUrl: 'http://x/y' }))).toBe('')
  })

  it('returns "" for a camera type outside the known three', () => {
    const bogus = settings({ cameraType: 'zwo' as AllskySettings['cameraType'] })
    expect(allskyImageUrl(bogus)).toBe('')
  })
})

describe('withCacheBust', () => {
  it('returns an empty URL unchanged', () => {
    expect(withCacheBust('', 1)).toBe('')
  })

  it('appends ?_t= to a URL with no query', () => {
    expect(withCacheBust('http://cam/img.jpg', 42)).toBe('http://cam/img.jpg?_t=42')
  })

  it('appends &_t= to a URL that already has a query', () => {
    expect(withCacheBust('http://cam/img.jpg?w=800', 'abc')).toBe('http://cam/img.jpg?w=800&_t=abc')
  })

  it('accepts a numeric and a string token', () => {
    expect(withCacheBust('http://cam/a.jpg', 7)).toBe('http://cam/a.jpg?_t=7')
    expect(withCacheBust('http://cam/a.jpg', 'tok')).toBe('http://cam/a.jpg?_t=tok')
  })

  it('treats a URL ending in ? as already having a query', () => {
    expect(withCacheBust('http://cam/img.jpg?', 3)).toBe('http://cam/img.jpg?&_t=3')
  })

  it('inserts the token before the fragment when there is one and no query', () => {
    expect(withCacheBust('http://cam/image.jpg#latest', 5)).toBe('http://cam/image.jpg?_t=5#latest')
  })

  it('inserts the token before the fragment when there is a query and a fragment', () => {
    expect(withCacheBust('http://cam/image.jpg?w=800#latest', 5)).toBe('http://cam/image.jpg?w=800&_t=5#latest')
  })
})
