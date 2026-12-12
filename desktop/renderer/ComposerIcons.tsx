// Copyright (c) Meta Platforms, Inc. and affiliates.

const glyphs = {
  plus: <path d="M4 12h16M12 4v16" />,
  model: <path d="m12 1 9.5 5.5v11L12 23l-9.5-5.5v-11Z M12 7l4.4 2.5v5L12 17l-4.4-2.5v-5Z M12 1v6m9.5-.5-5.1 3m5.1 8-5.1-3M12 23v-6m-9.5.5 5.1-3m-5.1-8 5.1 3" />,
  effort: <><path d="M3 19a10 10 0 1 1 18 0H3Zm9-5 5-6" /><circle cx="12" cy="14" r="1.4" /></>,
  microphone: <><rect x="9" y="2" width="6" height="13" rx="3" /><path d="M5 11a7 7 0 0 0 14 0m-7 7v4m-4 0h8" /></>,
  stop: <rect width="10" height="10" rx="2" fill="currentColor" stroke="none" />,
  shield: <path d="m12 2 8 3v6q0 6-8 11-8-5-8-11V5Z" />,
  search: <><circle cx="10" cy="10" r="8" /><path d="m16 16 6 6" /></>,
  down: <path d="M6 9l6 6 6-6" />,
};

export function ComposerIcon({name}: {name: keyof typeof glyphs}) {
  const size = name === 'stop' ? '0.625rem' : name === 'model' ? '1.3125rem' : '1.1875rem';
  return <svg aria-hidden="true" className="composer-icon" data-icon={name} width={size} height={size}
    viewBox={name === 'stop' ? '0 0 10 10' : '0 0 24 24'} fill="none" stroke="currentColor" strokeWidth="1.65"
    strokeLinecap="round" strokeLinejoin="round">{glyphs[name]}</svg>;
}
