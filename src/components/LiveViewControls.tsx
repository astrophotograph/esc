/**
 * How the live picture is shown: stretch and curve for each channel, the
 * master curve, saturation and green removal.
 *
 * Every change goes to the telescope's view on the server, so the OBS page
 * and any other tab follow.
 */
import { useMemo, useState } from 'react'
import { Link2, RotateCcw, X } from 'lucide-react'
import { defaultRgbView, stretchedHistogram, type Stretch, type View } from 'stretchinator'
import { CurveEditor } from 'stretchinator/react'
import { Button } from './ui/button'
import { Label } from './ui/label'
import { Slider } from './ui/slider'
import { Switch } from './ui/switch'
import { toast } from '../hooks/useToast'
import { obsLink } from '../pages/obsPath'
import { runtime } from '../services/api'
import {
  channelIds,
  stretchesFor,
  useLiveView,
  viewForFrame,
  withChannel,
  type LiveFrame,
} from '../hooks/useLiveView'

type Channel = View['channels'][number]

const NAMES: Record<string, string> = { R: 'Red', G: 'Green', B: 'Blue', L: 'Luminance' }
const STROKES: Record<string, string> = { R: '#f87171', G: '#4ade80', B: '#60a5fa', L: '#e5e7eb' }
const CURVE_SIZE = 240

interface LiveViewControlsProps {
  telescopeId: string
  onClose?: () => void
  className?: string
}

/** A labelled slider with its value beside it. */
function Setting({
  label,
  value,
  min,
  max,
  step,
  onChange,
}: {
  label: string
  value: number
  min: number
  max: number
  step: number
  onChange: (value: number) => void
}) {
  return (
    <div className="space-y-1">
      <div className="flex items-center justify-between text-xs">
        <span className="text-muted-foreground">{label}</span>
        <span className="font-mono tabular-nums">{value.toFixed(3)}</span>
      </div>
      <Slider
        aria-label={label}
        value={[value]}
        min={min}
        max={max}
        step={step}
        onValueChange={([v]) => onChange(v)}
      />
    </div>
  )
}

/** The histogram of a channel after its stretch: what the curve acts on. */
function useHistogram(frame: LiveFrame, id: string, stretch: Stretch): Float32Array | null {
  const plane = frame.planes[id]
  const { black, white, mid } = stretch
  return useMemo(
    () =>
      plane.data instanceof Uint16Array
        ? stretchedHistogram(plane.data, { black, white, mid })
        : null,
    // plane.version changes exactly when the pixels do
    // eslint-disable-next-line react-hooks/exhaustive-deps
    [plane.version, black, white, mid],
  )
}

/**
 * The controls of one channel, or, with several ids, of channels edited
 * together: what is shown is the first one's, and a change goes to all.
 */
function ChannelControls({
  ids,
  frame,
  view,
  stretches,
  setView,
}: {
  ids: string[]
  frame: LiveFrame
  view: View
  stretches: Record<string, Stretch>
  setView: (update: (view: View) => View) => void
}) {
  const shown = viewForFrame(view, frame).channels.find((c) => c.id === ids[0])!
  // The histogram behind a shared curve is green's, the reference channel
  const histogramId = ids.length > 1 ? ids[Math.min(1, ids.length - 1)] : ids[0]
  const histogram = useHistogram(frame, histogramId, stretches[histogramId])
  const name = ids.length > 1 ? 'All channels' : (NAMES[ids[0]] ?? ids[0])

  const change = (edit: (channel: Channel, id: string) => Channel) =>
    setView((v) => ids.reduce((next, id) => withChannel(next, id, (c) => edit(c, id)), v))

  const setAuto = (auto: boolean) =>
    change((channel, id) => {
      if (auto) return { ...channel, auto }
      // Start the sliders where the auto stretch was, so nothing jumps
      const { black, white, mid } = stretches[id]
      return { ...channel, auto, black, white, mid: Math.min(Math.max(mid, 0.001), 0.999) }
    })

  return (
    <div className="space-y-3">
      <div className="flex items-center justify-between">
        <Label htmlFor={`auto-${ids[0]}`} className="text-sm">
          Auto stretch
        </Label>
        <Switch id={`auto-${ids[0]}`} checked={shown.auto} onCheckedChange={setAuto} />
      </div>

      {shown.auto ? (
        <Setting
          label="Background"
          value={view.background}
          min={0.02}
          max={0.5}
          step={0.005}
          onChange={(background) => setView((v) => ({ ...v, background }))}
        />
      ) : (
        <>
          <Setting
            label="Black"
            value={shown.black}
            min={0}
            max={1}
            step={0.0005}
            onChange={(black) => change((c) => ({ ...c, black: Math.min(black, c.white - 0.001) }))}
          />
          <Setting
            label="White"
            value={shown.white}
            min={0}
            max={1}
            step={0.0005}
            onChange={(white) => change((c) => ({ ...c, white: Math.max(white, c.black + 0.001) }))}
          />
          <Setting
            label="Midtone"
            value={shown.mid}
            min={0.001}
            max={0.999}
            step={0.001}
            onChange={(mid) => change((c) => ({ ...c, mid }))}
          />
        </>
      )}

      <div className="flex justify-center">
        <CurveEditor
          label={name}
          points={shown.curve}
          histogram={histogram}
          stroke={ids.length > 1 ? STROKES.L : (STROKES[ids[0]] ?? STROKES.L)}
          size={CURVE_SIZE}
          onChange={(curve) => change((c) => ({ ...c, curve }))}
        />
      </div>
    </div>
  )
}

export function LiveViewControls({ telescopeId, onClose, className = '' }: LiveViewControlsProps) {
  const { frame, view, setView } = useLiveView(telescopeId)
  const [selected, setSelected] = useState('R')
  const stretches = useMemo(() => (frame ? stretchesFor(view, frame) : {}), [view, frame])

  const ids = frame ? channelIds(frame) : []
  const color = ids.length === 3
  const current = ids.includes(selected) ? selected : ids[0]

  // Linking gives all three the first channel's settings, so that what the
  // shared controls show is what every channel has
  const setLinked = (linked: boolean) =>
    setView((v) => {
      if (!linked || !frame) return { ...v, linked }
      const [first] = viewForFrame(v, frame).channels
      const shared = ids.reduce(
        (next, id) =>
          withChannel(next, id, (c) => ({
            ...c,
            auto: first.auto,
            black: first.black,
            white: first.white,
            mid: first.mid,
            curve: first.curve,
          })),
        v,
      )
      return { ...shared, linked }
    })

  // The address of the page that shows only this picture, for an OBS browser source
  const copyObsLink = async () => {
    const link = obsLink(telescopeId, runtime.isTauri, window.location.origin)
    try {
      await navigator.clipboard.writeText(link)
      toast({ title: 'OBS link copied', description: link })
    } catch {
      toast({ title: 'Could not copy', description: link })
    }
  }

  return (
    <div
      className={`flex flex-col bg-card/90 backdrop-blur border border-border rounded-lg text-foreground ${className}`}
      // The feed underneath pans on drag; a slider must not move it
      onMouseDown={(e) => e.stopPropagation()}
      onTouchStart={(e) => e.stopPropagation()}
    >
      <div className="flex items-center justify-between px-3 py-2 border-b border-border">
        <span className="text-sm font-medium">Stretch and curves</span>
        <div className="flex items-center gap-1">
          <Button
            variant="ghost"
            size="icon"
            className="h-7 w-7"
            title="Copy OBS link"
            onClick={copyObsLink}
          >
            <Link2 className="h-4 w-4" />
          </Button>
          <Button
            variant="ghost"
            size="icon"
            className="h-7 w-7"
            title="Reset to the default view"
            onClick={() => setView(defaultRgbView())}
          >
            <RotateCcw className="h-4 w-4" />
          </Button>
          {onClose && (
            <Button variant="ghost" size="icon" className="h-7 w-7" title="Close" onClick={onClose}>
              <X className="h-4 w-4" />
            </Button>
          )}
        </div>
      </div>

      {!frame ? (
        <p className="p-3 text-sm text-muted-foreground">
          No frame from the telescope yet. The controls appear with the first one.
        </p>
      ) : (
        <div className="flex-1 overflow-y-auto p-3 space-y-4">
          {frame.source === 'jpeg' && (
            <p className="text-xs text-muted-foreground">
              The telescope is sending a preview it has already stretched. Auto leaves it as it is.
            </p>
          )}

          {color && (
            <div className="flex items-center justify-between">
              <Label htmlFor="link-channels" className="text-sm">
                Link channels
              </Label>
              <Switch id="link-channels" checked={view.linked} onCheckedChange={setLinked} />
            </div>
          )}

          {color && !view.linked && (
            <div className="grid grid-cols-3 gap-1" role="tablist" aria-label="Channel">
              {ids.map((id) => (
                <Button
                  key={id}
                  role="tab"
                  aria-selected={id === current}
                  variant={id === current ? 'secondary' : 'ghost'}
                  size="sm"
                  className="h-7"
                  style={{ color: STROKES[id] }}
                  onClick={() => setSelected(id)}
                >
                  {NAMES[id]}
                </Button>
              ))}
            </div>
          )}

          <ChannelControls
            key={color && view.linked ? 'linked' : current}
            ids={color && view.linked ? ids : [current]}
            frame={frame}
            view={view}
            stretches={stretches}
            setView={setView}
          />

          <div className="space-y-2 border-t border-border pt-3">
            <span className="text-sm">Master curve</span>
            <div className="flex justify-center">
              <CurveEditor
                label="Master"
                points={view.master}
                stroke={STROKES.L}
                size={CURVE_SIZE}
                onChange={(master) => setView((v) => ({ ...v, master }))}
              />
            </div>
          </div>

          {color && (
            <div className="space-y-3 border-t border-border pt-3">
              <Setting
                label="Saturation"
                value={view.saturation}
                min={0}
                max={3}
                step={0.01}
                onChange={(saturation) => setView((v) => ({ ...v, saturation }))}
              />
              <Setting
                label="Green removal"
                value={view.greenRemoval}
                min={0}
                max={1}
                step={0.01}
                onChange={(greenRemoval) => setView((v) => ({ ...v, greenRemoval }))}
              />
            </div>
          )}
        </div>
      )}
    </div>
  )
}
