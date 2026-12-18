import { imageGeometry, type Geometry } from '../src/vnc/geometry.ts'

// A static desktop may not publish another frame. Wait at most two nominal
// frame intervals, then let the caller identify an unconfirmed refresh.
export function waitForFrame(video: Pick<HTMLVideoElement, 'requestVideoFrameCallback' | 'cancelVideoFrameCallback'>) {
  return new Promise<boolean>(resolve => {
    const callback = video.requestVideoFrameCallback(() => {
      clearTimeout(deadline)
      resolve(true)
    })
    const deadline = setTimeout(() => {
      video.cancelVideoFrameCallback(callback)
      resolve(false)
    }, 400)
  })
}

export function installCapture() {
  // Loaded only in the isolated capture view, without a preload or any UI.
  const video = document.createElement('video')
  video.muted = true
  let track: MediaStreamTrack | undefined
  let finish: () => void
  const ended = new Promise<void>(resolve => { finish = resolve })

  let geometry: Geometry | undefined
  function dimensions() {
    if (!video.videoWidth || !video.videoHeight || track?.readyState !== 'live' || track.muted) {
      throw new Error('Desktop stream unavailable')
    }
    if (!geometry || geometry.sourceWidth !== video.videoWidth || geometry.sourceHeight !== video.videoHeight) {
      geometry = imageGeometry(video.videoWidth, video.videoHeight, (geometry?.generation ?? 0) + 1)
    }
    return geometry
  }
  video.addEventListener('resize', () => {
    if (video.videoWidth && video.videoHeight && track?.readyState === 'live' && !track.muted) dimensions()
  })

  Object.assign(window, {
    streamEnded: ended,
    desktopGeometry: dimensions,
    async startSharing() {
      if (track) throw new Error('Desktop stream already open')
      const stream = await navigator.mediaDevices.getDisplayMedia({ audio: false, video: { frameRate: { ideal: 5 } } })
      track = stream.getVideoTracks()[0]
      if (!track) throw new Error('Desktop stream unavailable')
      track.addEventListener('ended', () => finish(), { once: true })
      video.srcObject = stream
      await video.play()
      return dimensions()
    },
    async captureFrame() {
      const refreshed = await waitForFrame(video)
      const current = dimensions()
      const { width, height } = current
      const canvas = document.createElement('canvas')
      canvas.width = width
      canvas.height = height
      const context = canvas.getContext('2d')
      if (!context) throw new Error('No capture context')
      context.drawImage(video, 0, 0, width, height)
      const capturedAt = new Date().toISOString()
      for (const quality of [0.83, 0.62, 0.42, 0.25]) {
        const blob = await new Promise<Blob | null>(resolve => canvas.toBlob(resolve, 'image/jpeg', quality))
        if (blob?.size && blob.size <= 375_000) {
          const image = await blob.arrayBuffer()
          return dimensions() === current ? { geometry: current, capturedAt, refreshed, image } : null
        }
      }
      throw new Error('Frame exceeds relay limit')
    }
  })
}
