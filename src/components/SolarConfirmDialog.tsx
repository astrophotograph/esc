import { useCallback, useEffect, useRef, useState } from 'react'
import { AlertTriangle } from 'lucide-react'
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from './ui/alert-dialog'
import { setSolarConfirmHandler } from '../services/api'

/**
 * The question the backend's Sun rule requires an answer to. Mounted once,
 * in `App`. It opens when a goto or a plan is refused for pointing near the
 * Sun (`invokePointing` in `services/api`), and its answer decides whether
 * the command is sent again with `confirmedSolar: true`.
 *
 * Cancel is the default and holds the focus. Closing the dialog any other
 * way is a cancel. There is no "don't ask again".
 */
export function SolarConfirmDialog() {
  const [refusal, setRefusal] = useState<string | null>(null)
  const answer = useRef<((confirmed: boolean) => void) | null>(null)

  const settle = useCallback((confirmed: boolean) => {
    answer.current?.(confirmed)
    answer.current = null
    setRefusal(null)
  }, [])

  useEffect(() => {
    const remove = setSolarConfirmHandler(
      (message) =>
        new Promise<boolean>((resolve) => {
          // A question still open is answered "no" by the next one
          answer.current?.(false)
          answer.current = resolve
          setRefusal(message)
        }),
    )
    return () => {
      remove()
      answer.current?.(false)
      answer.current = null
    }
  }, [])

  return (
    <AlertDialog
      open={refusal !== null}
      onOpenChange={(open) => {
        if (!open) settle(false)
      }}
    >
      <AlertDialogContent>
        <AlertDialogHeader>
          <AlertDialogTitle className="flex items-center gap-2">
            <AlertTriangle className="h-5 w-5 text-amber-500" aria-hidden="true" />
            This target is at or near the Sun
          </AlertDialogTitle>
          <AlertDialogDescription asChild>
            <div className="space-y-3 text-sm text-muted-foreground">
              <p className="font-semibold text-foreground">
                Never point the telescope at the Sun without a proper solar filter. Without one the
                sensor is destroyed.
              </p>
              <p>
                The telescope has not moved. Continue only if a solar filter is fitted over the
                aperture right now.
              </p>
              {refusal && <p className="text-xs opacity-80">{refusal}</p>}
            </div>
          </AlertDialogDescription>
        </AlertDialogHeader>
        <AlertDialogFooter>
          <AlertDialogCancel onClick={() => settle(false)}>Cancel</AlertDialogCancel>
          <AlertDialogAction
            className="bg-amber-600 text-white hover:bg-amber-700"
            onClick={() => settle(true)}
          >
            A solar filter is fitted: go to the Sun
          </AlertDialogAction>
        </AlertDialogFooter>
      </AlertDialogContent>
    </AlertDialog>
  )
}
