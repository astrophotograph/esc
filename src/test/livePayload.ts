import { parseDisplayPayload } from 'stretchinator'
import { planesFromPayload } from 'stretchinator/react'
import type { FrameSource, LiveFrame } from '../hooks/useLiveView'

/** A display payload as the server builds it: f16, with histograms. */
export function payload(channels: 1 | 3, level: number, width = 4, height = 2): ArrayBuffer {
  const histBins = 16
  const stats = Array.from({ length: channels }, () => ({
    median: level,
    p25: level * 0.9,
    mad: 0.001,
    count: width * height,
  }))
  const header = {
    version: 2,
    width,
    height,
    channels,
    fullWidth: width,
    fullHeight: height,
    histBins,
    pixelFormat: 'f16',
    stats,
    linkedStats: channels === 3 ? stats : [],
    refChannel: Math.min(1, channels - 1),
    greenRemoval: 0,
    saturation: 1,
  }
  let json = JSON.stringify(header)
  while (json.length % 4 !== 0) json += ' '
  const bytes = new Uint8Array(
    4 + json.length + channels * histBins * 4 + channels * width * height * 2,
  )
  new DataView(bytes.buffer).setUint32(0, json.length, true)
  bytes.set(new TextEncoder().encode(json), 4)
  return bytes.buffer
}

/** A frame as `useLiveView` gives it. */
export function liveFrame(channels: 1 | 3, source: FrameSource = 'raw', etag = '"f-1"'): LiveFrame {
  const parsed = parseDisplayPayload(payload(channels, 0.1))
  return { etag, source, payload: parsed, planes: planesFromPayload(parsed, etag) }
}
