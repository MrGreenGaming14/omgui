export function usesCommandModifier(platform: string): boolean {
  return /^(?:mac|darwin)/i.test(platform);
}
