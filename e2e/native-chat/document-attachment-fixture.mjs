import { createHash } from 'node:crypto'

// An original synthetic blue 6 × 6 PNG. It goes through the real Document
// upload and immutable storage contract before it appears in the picker.
export const png = Buffer.from('iVBORw0KGgoAAAANSUhEUgAAAAYAAAAGCAIAAABvrngfAAAAFElEQVR4nGNkYPjPgAqYGDAANYUAca8BC7fe9+IAAAAASUVORK5CYII=', 'base64')
export const sha256 = bytes => createHash('sha256').update(bytes).digest('hex')

export const documentAttachment = {
  roomId: '4c5c4065-adc0-4b9e-88eb-f05b4f7d0320',
  roomLabel: 'Synthetic Composer room',
  document: '4c5c4065-adc0-4b9e-88eb-f05b4f7d0321',
  documentLabel: 'Synthetic survey document',
  humanOnly: '4c5c4065-adc0-4b9e-88eb-f05b4f7d0322',
  humanOnlyLabel: 'Human-only survey document',
  imageName: 'Synthetic blue sensor.png',
  question: 'What color is the existing sensor image?',
  answer: 'The synthetic sensor image is blue.',
}
