import { useState, useEffect, useRef, useCallback, useMemo } from 'react'
import { StretchCanvas } from 'stretchinator/react'
import { useTelescopeStore } from '@/stores/telescopeStore'
import { VideoOverlays, defaultOverlaySettings, type OverlaySettings } from './VideoOverlays'
import { RandomTestPattern } from './RandomTestPattern'
import { runtime } from '../services/api'
import { stretchesFor, useLiveView, viewForFrame } from '../hooks/useLiveView'

const SNAPSHOT_POLL_MS = 500

interface VideoFeedProps {
  telescopeId?: string
  className?: string
  zoom?: number
  rotation?: number
  panPosition?: { x: number; y: number }
  onPanChange?: (pan: { x: number; y: number }) => void
}

export function VideoFeed({
  telescopeId,
  className = '',
  zoom = 1,
  rotation = 0,
  panPosition = { x: 0, y: 0 },
  onPanChange
}: VideoFeedProps) {
  const [isStreaming, setIsStreaming] = useState(false)
  const [error, setError] = useState<string | null>(null)
  const [overlaySettings] = useState<OverlaySettings>(defaultOverlaySettings)
  const [dimensions, setDimensions] = useState({ width: 0, height: 0 })
  const [imageAspectRatio, setImageAspectRatio] = useState<number | null>(null)
  const [isDragging, setIsDragging] = useState(false)
  const [dragStart, setDragStart] = useState({ x: 0, y: 0 })
  const [frameUrl, setFrameUrl] = useState<string | null>(null)
  const containerRef = useRef<HTMLDivElement>(null)
  const imgRef = useRef<HTMLImageElement>(null)
  const prevFrameUrlRef = useRef<string | null>(null)
  const pollActiveRef = useRef(false)
  const consecutiveErrorsRef = useRef(0)
  const currentTelescopeId = useTelescopeStore(state => state.currentTelescopeId)
  const telescopes = useTelescopeStore(state => state.telescopes)

  // Update dimensions on resize
  useEffect(() => {
    const updateDimensions = () => {
      if (containerRef.current) {
        setDimensions({
          width: containerRef.current.clientWidth,
          height: containerRef.current.clientHeight
        })
      }
    }

    updateDimensions()
    window.addEventListener('resize', updateDimensions)
    return () => window.removeEventListener('resize', updateDimensions)
  }, [])

  const activeTelescopeId = telescopeId || currentTelescopeId

  // Read status from centralized store (populated by useTelescopeStatusPoller)
  const streamStatus = useTelescopeStore((s) =>
    activeTelescopeId ? s.telescopeStatus[activeTelescopeId] ?? null : null
  )

  // Get connection status of the active telescope
  const activeTelescope = telescopes.find(t => t.id === activeTelescopeId)
  const isConnected = activeTelescope?.status === 'connected'
  const isConnecting = activeTelescope?.status === 'connecting'
  // Connected, and the backend says the connection the picture uses is down
  const imagingDown = isConnected && streamStatus?.imagingConnected === false

  // Idle = connected but not actively imaging. The backend reports stage:
  // "Idle" in that case; we also treat "status not loaded yet" (stage
  // undefined) as idle so a fresh page load goes straight to the test pattern
  // instead of briefly polling and flashing the placeholder JPEG before the
  // first status poll lands. We show the test pattern and skip frame polling.
  const isIdle = streamStatus?.stage == null || streamStatus.stage === 'Idle'

  // The linear frame and the view it is shown through. When there is one and
  // WebGL2 works, the picture is drawn here in the browser; otherwise the
  // snapshots below, stretched on the server, are shown as before.
  const live = useLiveView(activeTelescopeId, isConnected && !isIdle)
  const [canvasError, setCanvasError] = useState<string | null>(null)
  const liveFrame = canvasError ? null : live.frame
  const showCanvas = liveFrame !== null
  const shownView = useMemo(
    () => (liveFrame ? viewForFrame(live.view, liveFrame) : null),
    [live.view, liveFrame]
  )
  const stretches = useMemo(
    () => (liveFrame ? stretchesFor(live.view, liveFrame) : undefined),
    [live.view, liveFrame]
  )
  const frameWidth = liveFrame?.payload.width
  const frameHeight = liveFrame?.payload.height
  useEffect(() => {
    if (frameWidth && frameHeight) setImageAspectRatio(frameWidth / frameHeight)
  }, [frameWidth, frameHeight])

  // Poll-based frame fetcher — keeps last frame visible while loading next
  const fetchFrame = useCallback(async (tid: string) => {
    const url = runtime.isTauri
      ? `http://localhost:9847/snapshot/${encodeURIComponent(tid)}`
      : `/snapshot/${encodeURIComponent(tid)}`
    try {
      const res = await fetch(url)
      if (!res.ok) {
        throw new Error(`${res.status}`)
      }
      const blob = await res.blob()
      const objectUrl = URL.createObjectURL(blob)

      // Revoke previous blob URL to avoid memory leaks
      if (prevFrameUrlRef.current) {
        URL.revokeObjectURL(prevFrameUrlRef.current)
      }
      prevFrameUrlRef.current = objectUrl

      setFrameUrl(objectUrl)
      setIsStreaming(true)
      setError(null)
      consecutiveErrorsRef.current = 0
    } catch {
      consecutiveErrorsRef.current++
      // Only show error after several consecutive failures
      if (consecutiveErrorsRef.current > 10) {
        setError('Video stream unavailable')
        setIsStreaming(false)
      }
    }
  }, [])

  useEffect(() => {
    if (!activeTelescopeId || !isConnected || isIdle) {
      pollActiveRef.current = false
      setIsStreaming(false)
      if (isConnecting) {
        setError(null)
      }
      // Clean up frame
      if (prevFrameUrlRef.current) {
        URL.revokeObjectURL(prevFrameUrlRef.current)
        prevFrameUrlRef.current = null
      }
      setFrameUrl(null)
      return
    }

    // The canvas has the picture: no snapshots needed
    if (showCanvas) {
      pollActiveRef.current = false
      setError(null)
      return
    }

    setError(null)
    pollActiveRef.current = true
    consecutiveErrorsRef.current = 0
    const tid = activeTelescopeId

    let timeoutId: ReturnType<typeof setTimeout>

    const poll = async () => {
      if (!pollActiveRef.current) return
      await fetchFrame(tid)
      if (pollActiveRef.current) {
        timeoutId = setTimeout(poll, SNAPSHOT_POLL_MS)
      }
    }

    poll()

    return () => {
      pollActiveRef.current = false
      clearTimeout(timeoutId)
    }
  }, [activeTelescopeId, isConnected, isConnecting, isIdle, showCanvas, fetchFrame])

  // Clean up blob URL on unmount
  useEffect(() => {
    return () => {
      if (prevFrameUrlRef.current) {
        URL.revokeObjectURL(prevFrameUrlRef.current)
        prevFrameUrlRef.current = null
      }
    }
  }, [])

  const handleImageLoad = (e: React.SyntheticEvent<HTMLImageElement>) => {
    const img = e.currentTarget
    if (img.naturalWidth && img.naturalHeight) {
      const ratio = img.naturalWidth / img.naturalHeight
      setImageAspectRatio(ratio)
    }
  }

  if (!activeTelescopeId) {
    return (
      <div className={`flex items-center justify-center bg-gray-900 rounded-lg ${className}`}>
        <div className="text-center text-gray-400">
          <p className="text-lg">No telescope selected</p>
          <p className="text-sm mt-2">Please add and connect a telescope to view live feed</p>
        </div>
      </div>
    )
  }

  // Show connecting state
  if (isConnecting) {
    return (
      <div className={`flex items-center justify-center bg-gray-900 rounded-lg ${className}`}>
        <div className="text-center text-gray-400">
          <div className="animate-spin w-8 h-8 border-2 border-yellow-500 border-t-transparent rounded-full mx-auto mb-4" />
          <p className="text-lg">Connecting to telescope...</p>
          <p className="text-sm mt-2 font-mono">{activeTelescopeId}</p>
        </div>
      </div>
    )
  }

  // Show not connected state
  if (!isConnected) {
    return (
      <div className={`flex items-center justify-center bg-gray-900 rounded-lg ${className}`}>
        <div className="text-center text-gray-400">
          <p className="text-lg">Telescope not connected</p>
          <p className="text-sm mt-2">Select the telescope and click to connect</p>
        </div>
      </div>
    )
  }

  if (error && !frameUrl && !showCanvas) {
    return (
      <div className={`flex items-center justify-center bg-gray-900 rounded-lg ${className}`}>
        <div className="text-center text-red-400">
          <p className="text-lg">Stream Error</p>
          <p className="text-sm mt-2">{error}</p>
        </div>
      </div>
    )
  }

  // Get status text for test pattern
  const getStatusText = () => {
    if (streamStatus?.stage === 'Idle') {
      return 'Telescope is idle - waiting for imaging to start'
    }
    return undefined
  }

  // Calculate pan boundaries based on zoom level
  const calculateBoundaries = () => {
    if (!containerRef.current) return { minX: 0, maxX: 0, minY: 0, maxY: 0 }
    const containerWidth = containerRef.current.clientWidth
    const containerHeight = containerRef.current.clientHeight
    const maxPanX = (containerWidth / 2) * (zoom - 1)
    const maxPanY = (containerHeight / 2) * (zoom - 1)
    return {
      minX: -maxPanX,
      maxX: maxPanX,
      minY: -maxPanY,
      maxY: maxPanY
    }
  }

  // Constrain pan position within boundaries
  const constrainPan = (x: number, y: number) => {
    const boundaries = calculateBoundaries()
    return {
      x: Math.max(boundaries.minX, Math.min(boundaries.maxX, x)),
      y: Math.max(boundaries.minY, Math.min(boundaries.maxY, y))
    }
  }

  // Transform delta coordinates based on rotation angle
  const transformDeltaForRotation = (dx: number, dy: number) => {
    const angleRad = (rotation * Math.PI) / 180
    const cos = Math.cos(angleRad)
    const sin = Math.sin(angleRad)
    return {
      x: dx * cos + dy * sin,
      y: -dx * sin + dy * cos
    }
  }

  // Handle mouse down for panning
  const handleMouseDown = (e: React.MouseEvent) => {
    if (zoom <= 1) return
    e.preventDefault()
    setIsDragging(true)
    setDragStart({ x: e.clientX, y: e.clientY })
  }

  // Handle mouse move for panning
  const handleMouseMove = (e: React.MouseEvent) => {
    if (!isDragging || zoom <= 1) return
    e.preventDefault()

    const dx = e.clientX - dragStart.x
    const dy = e.clientY - dragStart.y
    const transformedDelta = transformDeltaForRotation(dx, dy)

    const newPan = constrainPan(
      panPosition.x + transformedDelta.x / zoom,
      panPosition.y + transformedDelta.y / zoom
    )

    onPanChange?.(newPan)
    setDragStart({ x: e.clientX, y: e.clientY })
  }

  // Handle mouse up for panning
  const handleMouseUp = () => {
    setIsDragging(false)
  }

  // Handle touch events for mobile panning
  const handleTouchStart = (e: React.TouchEvent) => {
    if (zoom <= 1 || e.touches.length !== 1) return
    e.preventDefault()
    setIsDragging(true)
    setDragStart({ x: e.touches[0].clientX, y: e.touches[0].clientY })
  }

  const handleTouchMove = (e: React.TouchEvent) => {
    if (!isDragging || zoom <= 1 || e.touches.length !== 1) return
    e.preventDefault()

    const dx = e.touches[0].clientX - dragStart.x
    const dy = e.touches[0].clientY - dragStart.y
    const transformedDelta = transformDeltaForRotation(dx, dy)

    const newPan = constrainPan(
      panPosition.x + transformedDelta.x / zoom,
      panPosition.y + transformedDelta.y / zoom
    )

    onPanChange?.(newPan)
    setDragStart({ x: e.touches[0].clientX, y: e.touches[0].clientY })
  }

  const handleTouchEnd = () => {
    setIsDragging(false)
  }

  return (
    <div
      ref={containerRef}
      className={`bg-black rounded-lg overflow-hidden ${className}`}
      style={{
        display: 'flex',
        alignItems: 'center',
        justifyContent: 'center',
        position: 'relative',
        cursor: zoom > 1 ? (isDragging ? 'grabbing' : 'grab') : 'default'
      }}
      onMouseDown={handleMouseDown}
      onMouseMove={handleMouseMove}
      onMouseUp={handleMouseUp}
      onMouseLeave={handleMouseUp}
      onTouchStart={handleTouchStart}
      onTouchMove={handleTouchMove}
      onTouchEnd={handleTouchEnd}
      onTouchCancel={handleTouchEnd}
    >
      {/* Show test pattern when idle, otherwise show video stream */}
      {isIdle ? (
        <RandomTestPattern
          width={dimensions.width || 800}
          height={dimensions.height || 600}
          className="w-full h-full"
          statusText={getStatusText()}
        />
      ) : (
        <>
          {/* The linear frame, stretched here through the telescope's view */}
          {liveFrame && shownView && (
            <StretchCanvas
              view={shownView}
              planes={liveFrame.planes}
              stretches={stretches}
              onError={(message) => {
                console.warn(`Live canvas unavailable, showing snapshots: ${message}`)
                setCanvasError(message)
              }}
              style={{
                width: '100%',
                height: '100%',
                transform: `scale(${zoom}) rotate(${rotation}deg) translate(${panPosition.x}px, ${panPosition.y}px)`,
                transformOrigin: 'center center',
                transition: isDragging ? 'none' : 'transform 0.1s ease-out',
                userSelect: 'none'
              }}
            />
          )}

          {/* Video feed — poll-based snapshots keep last frame visible */}
          {!showCanvas && frameUrl && (
            <img
              ref={imgRef}
              src={frameUrl}
              alt="Telescope live feed"
              draggable={false}
              style={{
                maxWidth: '100%',
                maxHeight: '100%',
                objectFit: 'contain',
                transform: `scale(${zoom}) rotate(${rotation}deg) translate(${panPosition.x}px, ${panPosition.y}px)`,
                transformOrigin: 'center center',
                transition: isDragging ? 'none' : 'transform 0.1s ease-out',
                userSelect: 'none'
              }}
              onLoad={handleImageLoad}
            />
          )}

          {/* Loading state before first frame */}
          {!frameUrl && !showCanvas && (
            <div className="text-center text-gray-400">
              <div className="animate-spin w-8 h-8 border-2 border-blue-500 border-t-transparent rounded-full mx-auto mb-4" />
              <p className="text-sm">Waiting for first frame...</p>
            </div>
          )}

          {/* Video Overlays - positioned over the image area */}
          {imageAspectRatio && dimensions.width > 0 && dimensions.height > 0 && (
            <div style={{ position: 'absolute', inset: 0, display: 'flex', alignItems: 'center', justifyContent: 'center', pointerEvents: 'none' }}>
              <div
                style={{
                  width: imageAspectRatio > (dimensions.width / dimensions.height)
                    ? '100%'
                    : `${dimensions.height * imageAspectRatio}px`,
                  height: imageAspectRatio > (dimensions.width / dimensions.height)
                    ? `${dimensions.width / imageAspectRatio}px`
                    : '100%',
                  maxWidth: '100%',
                  maxHeight: '100%',
                  position: 'relative'
                }}
              >
                <VideoOverlays
                  width={imageAspectRatio > (dimensions.width / dimensions.height)
                    ? dimensions.width
                    : dimensions.height * imageAspectRatio}
                  height={imageAspectRatio > (dimensions.width / dimensions.height)
                    ? dimensions.width / imageAspectRatio
                    : dimensions.height}
                  settings={overlaySettings}
                />
              </div>
            </div>
          )}
        </>
      )}

      {/* Status indicator */}
      <div className="absolute top-4 right-4 flex items-center gap-2 bg-black/50 px-3 py-2 rounded-lg">
        <div className={`w-2 h-2 rounded-full ${isIdle ? 'bg-yellow-500' : isStreaming || showCanvas ? 'bg-green-500 animate-pulse' : 'bg-gray-500'}`} />
        <span className="text-white text-sm font-medium">
          {isIdle ? 'IDLE' : isStreaming || showCanvas ? 'LIVE' : 'CONNECTING...'}
        </span>
        {error && <span className="text-yellow-400 text-xs ml-1">({error})</span>}
      </div>

      {/* The telescope is connected but the picture has no way to arrive */}
      {imagingDown && (
        <div
          role="alert"
          className="absolute top-16 right-4 max-w-xs bg-yellow-900/80 text-yellow-100 text-xs px-3 py-2 rounded-lg"
        >
          No imaging connection to the telescope: no picture can arrive until it is back.
        </div>
      )}

      {/* Telescope ID badge */}
      <div className="absolute bottom-4 left-4 bg-black/50 px-3 py-2 rounded-lg">
        <span className="text-white text-sm font-mono">
          {activeTelescopeId}
        </span>
      </div>
    </div>
  )
}
