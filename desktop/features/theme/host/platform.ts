export const supportsWindowOpacity = process.platform !== 'linux';
export const supportsSystemBackdrop = process.platform === 'win32';
export const usesTitleBarOverlay = process.platform === 'linux';
