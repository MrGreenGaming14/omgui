export interface AgentDefinitionsScreenProps {
  session: string | null;
  embedded?: boolean;
}

export interface GlowPort {
  useGlowSettings(): {glow: import('../shared/api').ComposerGlowSettings; reduceMotion: boolean | null} | undefined;
}
