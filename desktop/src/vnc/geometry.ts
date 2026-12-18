// The portal provides a stream-local coordinate space. A framebuffer driver
// can supply a different origin when it knows the selected display's bounds.
export function imageGeometry(sourceWidth: number, sourceHeight: number, generation: number, originX = 0, originY = 0) {
  if (![sourceWidth, sourceHeight, generation].every(n => Number.isSafeInteger(n) && n > 0)
    || ![originX, originY, originX + sourceWidth, originY + sourceHeight].every(Number.isSafeInteger)) {
    throw new Error('Invalid desktop geometry')
  }
  const scale = Math.min(1, 1600 / sourceWidth, 1200 / sourceHeight)
  return {
    width: Math.max(1, Math.round(sourceWidth * scale)),
    height: Math.max(1, Math.round(sourceHeight * scale)),
    sourceWidth, sourceHeight, originX, originY, generation
  }
}

export type Geometry = ReturnType<typeof imageGeometry>

export function sameGeometry(a: Geometry, b: Geometry): boolean {
  return a.generation === b.generation && a.sourceWidth === b.sourceWidth && a.sourceHeight === b.sourceHeight
    && a.originX === b.originX && a.originY === b.originY && a.width === b.width && a.height === b.height
}

// Preserve both edges, including when rounding the JPEG height changed its scale.
export function sourcePoint(g: Geometry, x: number, y: number) {
  const axis = (pixel: number, size: number, source: number) =>
    size === 1 ? Math.floor(source / 2) : Math.round(pixel * (source - 1) / (size - 1))
  return { x: g.originX + axis(x, g.width, g.sourceWidth), y: g.originY + axis(y, g.height, g.sourceHeight) }
}
