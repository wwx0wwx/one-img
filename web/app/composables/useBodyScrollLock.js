import { watch, onUnmounted } from 'vue'

let lockCount = 0
let previousOverflow = ''

function acquireLock() {
  if (typeof document === 'undefined') return
  if (lockCount === 0) {
    previousOverflow = document.body.style.overflow
    document.body.style.overflow = 'hidden'
  }
  lockCount++
}

function releaseLock() {
  if (typeof document === 'undefined' || lockCount <= 0) return
  lockCount--
  if (lockCount === 0) {
    document.body.style.overflow = previousOverflow
  }
}

export function useBodyScrollLock(isLockedGetter) {
  let locked = false
  watch(
    isLockedGetter,
    (active) => {
      if (active && !locked) {
        acquireLock()
        locked = true
      } else if (!active && locked) {
        releaseLock()
        locked = false
      }
    },
    { immediate: true }
  )
  onUnmounted(() => {
    if (locked) {
      releaseLock()
      locked = false
    }
  })
}
