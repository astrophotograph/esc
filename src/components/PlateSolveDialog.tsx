import { useState, useCallback, useEffect } from 'react'
import {
  Compass,
  Loader2,
  Check,
  X,
  AlertTriangle,
  Target,
  RotateCw,
  Settings2,
  RefreshCw,
} from 'lucide-react'
import { Button } from './ui/button'
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from './ui/dialog'
import { Input } from './ui/input'
import { Label } from './ui/label'
import { Progress } from './ui/progress'
import {
  Collapsible,
  CollapsibleContent,
  CollapsibleTrigger,
} from './ui/collapsible'
import { Badge } from './ui/badge'
import { useImaging } from '../hooks'
import { useTelescopeStore, useImagingStore, PlateSolveResult } from '../stores'
import { formatCoordinate } from '../lib/coordinates'
import { errorMessage } from '../services/api'

interface PlateSolveDialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  onSolved?: (result: PlateSolveResult) => void
  onSyncMount?: (ra: number, dec: number) => void
}

export function PlateSolveDialog({
  open,
  onOpenChange,
  onSolved,
  onSyncMount,
}: PlateSolveDialogProps) {
  const { currentTelescopeId, telescopes, getCurrentStatus, addActivity } = useTelescopeStore()
  const { plateSolveResult, isPlateSolving } = useImagingStore()
  const { plateSolve, syncMount } = useImaging()

  const [showAdvanced, setShowAdvanced] = useState(false)
  const [timeout, setTimeoutValue] = useState(60)
  const [isSyncing, setIsSyncing] = useState(false)
  // The position the mount was last synced to, so the button can say so
  const [syncedTo, setSyncedTo] = useState<string | null>(null)
  const [syncError, setSyncError] = useState<string | null>(null)
  const [progress, setProgress] = useState(0)

  const currentTelescope = telescopes.find(t => t.id === currentTelescopeId)
  const isConnected = currentTelescope?.status === 'connected'
  const currentStatus = getCurrentStatus()

  // Simulate progress during solving
  useEffect(() => {
    if (!isPlateSolving) {
      setProgress(0)
      return
    }

    // Start progress animation
    setProgress(5)
    const interval = setInterval(() => {
      setProgress(prev => {
        if (prev >= 90) return prev
        return prev + Math.random() * 10
      })
    }, 1000)

    return () => clearInterval(interval)
  }, [isPlateSolving])

  // Set progress to 100 when complete
  useEffect(() => {
    if (plateSolveResult?.status === 'success') {
      setProgress(100)
    } else if (plateSolveResult?.status === 'failed' || plateSolveResult?.status === 'timeout') {
      setProgress(0)
    }
  }, [plateSolveResult?.status])

  const handleSolve = useCallback(async () => {
    if (!currentTelescopeId) return

    addActivity(currentTelescopeId, 'info', 'Starting plate solve...')
    setSyncedTo(null)
    setSyncError(null)

    try {
      const result = await plateSolve(currentTelescopeId, { timeout })

      if (result.status === 'success') {
        addActivity(currentTelescopeId, 'success',
          `Plate solve successful: RA ${formatCoordinate(result.ra, 'ra')}, Dec ${formatCoordinate(result.dec, 'dec')}`)
        onSolved?.(result)
      } else if (result.status === 'failed') {
        addActivity(currentTelescopeId, 'error', `Plate solve failed: ${result.error || 'Unknown error'}`)
      } else if (result.status === 'timeout') {
        addActivity(currentTelescopeId, 'warning', 'Plate solve timed out')
      }
    } catch (error) {
      addActivity(currentTelescopeId, 'error', errorMessage(error))
    }
  }, [currentTelescopeId, timeout, plateSolve, addActivity, onSolved])

  const solvedRaHours = plateSolveResult?.raHours
  const solvedDec = plateSolveResult?.dec
  const solvedKey =
    solvedRaHours !== undefined && solvedDec !== undefined ? `${solvedRaHours},${solvedDec}` : null

  const handleSyncMount = useCallback(async () => {
    if (!currentTelescopeId || solvedRaHours === undefined || solvedDec === undefined) return
    const where = `RA ${formatCoordinate(solvedRaHours * 15, 'ra')}, Dec ${formatCoordinate(solvedDec, 'dec')}`
    setIsSyncing(true)
    setSyncError(null)
    try {
      await syncMount(currentTelescopeId, solvedRaHours, solvedDec)
      setSyncedTo(`${solvedRaHours},${solvedDec}`)
      addActivity(currentTelescopeId, 'success', `Mount synced to ${where}`)
      onSyncMount?.(solvedRaHours * 15, solvedDec)
    } catch (error) {
      const message = errorMessage(error)
      setSyncError(message)
      addActivity(currentTelescopeId, 'error', `Mount sync failed: ${message}`)
    } finally {
      setIsSyncing(false)
    }
  }, [currentTelescopeId, solvedRaHours, solvedDec, syncMount, addActivity, onSyncMount])

  const getStatusIcon = () => {
    switch (plateSolveResult?.status) {
      case 'success':
        return <Check className="h-5 w-5 text-green-500" />
      case 'failed':
        return <X className="h-5 w-5 text-destructive" />
      case 'timeout':
        return <AlertTriangle className="h-5 w-5 text-yellow-500" />
      case 'processing':
      case 'pending':
        return <Loader2 className="h-5 w-5 animate-spin text-primary" />
      default:
        return <Compass className="h-5 w-5" />
    }
  }

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-[500px]">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Compass className="h-5 w-5" />
            Plate Solve
          </DialogTitle>
          <DialogDescription>
            Find where the telescope is really pointing, using its own solver
          </DialogDescription>
        </DialogHeader>

        {!isConnected ? (
          <div className="py-8 text-center text-muted-foreground">
            <Compass className="h-12 w-12 mx-auto mb-3 opacity-50" />
            <p>Connect to a telescope to plate solve</p>
          </div>
        ) : (
          <div className="space-y-4 py-4">
            {/* Status Display */}
            {plateSolveResult && plateSolveResult.status !== 'pending' && (
              <div className="p-4 rounded-lg bg-muted/50 space-y-3">
                <div className="flex items-center gap-2">
                  {getStatusIcon()}
                  <span className="font-medium">
                    {plateSolveResult.status === 'success' ? 'Solved!' :
                     plateSolveResult.status === 'failed' ? 'Failed' :
                     plateSolveResult.status === 'timeout' ? 'Timeout' :
                     'Processing...'}
                  </span>
                  {plateSolveResult.jobId && (
                    <Badge variant="outline" className="ml-auto">
                      Job: {plateSolveResult.jobId}
                    </Badge>
                  )}
                </div>

                {plateSolveResult.status === 'success' && (
                  <>
                    <div className="grid grid-cols-2 gap-4 text-sm">
                      <div>
                        <p className="text-muted-foreground">Right Ascension</p>
                        <p className="font-mono">{formatCoordinate(plateSolveResult.ra, 'ra')}</p>
                      </div>
                      <div>
                        <p className="text-muted-foreground">Declination</p>
                        <p className="font-mono">{formatCoordinate(plateSolveResult.dec, 'dec')}</p>
                      </div>
                    </div>

                    <div className="grid grid-cols-3 gap-2 text-xs">
                      {plateSolveResult.orientation !== undefined && (
                        <div>
                          <p className="text-muted-foreground">Orientation</p>
                          <p className="font-mono">{plateSolveResult.orientation.toFixed(1)}°</p>
                        </div>
                      )}
                      {plateSolveResult.widthDeg !== undefined && plateSolveResult.heightDeg !== undefined && (
                        <div>
                          <p className="text-muted-foreground">Field</p>
                          <p className="font-mono">
                            {plateSolveResult.widthDeg.toFixed(2)}° × {plateSolveResult.heightDeg.toFixed(2)}°
                          </p>
                        </div>
                      )}
                      {plateSolveResult.starCount !== undefined && (
                        <div>
                          <p className="text-muted-foreground">Stars</p>
                          <p className="font-mono">{plateSolveResult.starCount}</p>
                        </div>
                      )}
                    </div>

                    {plateSolveResult.objectsInField && plateSolveResult.objectsInField.length > 0 && (
                      <div>
                        <p className="text-xs text-muted-foreground mb-1">Objects in Field</p>
                        <div className="flex flex-wrap gap-1">
                          {plateSolveResult.objectsInField.slice(0, 10).map((obj, i) => (
                            <Badge key={i} variant="secondary" className="text-xs">
                              {obj}
                            </Badge>
                          ))}
                          {plateSolveResult.objectsInField.length > 10 && (
                            <Badge variant="outline" className="text-xs">
                              +{plateSolveResult.objectsInField.length - 10} more
                            </Badge>
                          )}
                        </div>
                      </div>
                    )}
                  </>
                )}

                {plateSolveResult.error && (
                  <p className="text-sm text-destructive">{plateSolveResult.error}</p>
                )}
                {syncError && (
                  <p className="text-sm text-destructive" role="alert">Sync failed: {syncError}</p>
                )}
              </div>
            )}

            {/* Progress Bar */}
            {isPlateSolving && (
              <div className="space-y-2">
                <div className="flex items-center justify-between text-xs text-muted-foreground">
                  <span>Processing...</span>
                  <span>{Math.round(progress)}%</span>
                </div>
                <Progress value={progress} className="h-2" />
              </div>
            )}

            {/* Current Position Hint */}
            {currentStatus?.ra !== undefined && currentStatus?.dec !== undefined && (
              <div className="flex items-center gap-2 text-xs text-muted-foreground">
                <Target className="h-3 w-3" />
                <span>
                  Current position: RA {formatCoordinate(currentStatus.ra, 'ra')}, Dec {formatCoordinate(currentStatus.dec, 'dec')}
                </span>
              </div>
            )}

            {/* Advanced Options */}
            <Collapsible open={showAdvanced} onOpenChange={setShowAdvanced}>
              <CollapsibleTrigger asChild>
                <Button variant="ghost" size="sm" className="w-full">
                  <Settings2 className="h-4 w-4 mr-2" />
                  Advanced Options
                  <RotateCw className={`h-4 w-4 ml-auto transition-transform ${showAdvanced ? 'rotate-180' : ''}`} />
                </Button>
              </CollapsibleTrigger>
              <CollapsibleContent className="space-y-3 pt-3">
                <div className="grid grid-cols-2 gap-3">
                  <div className="space-y-1">
                    <Label className="text-xs">Timeout (seconds)</Label>
                    <Input
                      type="number"
                      step="10"
                      min="5"
                      max="180"
                      value={timeout}
                      onChange={(e) => setTimeoutValue(parseInt(e.target.value) || 60)}
                    />
                  </div>
                </div>
              </CollapsibleContent>
            </Collapsible>
          </div>
        )}

        <DialogFooter className="gap-2">
          <Button variant="outline" onClick={() => onOpenChange(false)}>
            Close
          </Button>

          {plateSolveResult?.status === 'success' && solvedKey && (
            <Button
              variant="secondary"
              onClick={handleSyncMount}
              disabled={isSyncing || !isConnected || syncedTo === solvedKey}
            >
              {isSyncing ? (
                <Loader2 className="h-4 w-4 mr-2 animate-spin" />
              ) : syncedTo === solvedKey ? (
                <Check className="h-4 w-4 mr-2" />
              ) : (
                <RefreshCw className="h-4 w-4 mr-2" />
              )}
              {syncedTo === solvedKey ? 'Mount Synced' : 'Sync Mount'}
            </Button>
          )}

          <Button
            onClick={handleSolve}
            disabled={isPlateSolving || !isConnected}
          >
            {isPlateSolving ? (
              <>
                <Loader2 className="h-4 w-4 mr-2 animate-spin" />
                Solving...
              </>
            ) : (
              <>
                <Compass className="h-4 w-4 mr-2" />
                {plateSolveResult ? 'Solve Again' : 'Solve'}
              </>
            )}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
