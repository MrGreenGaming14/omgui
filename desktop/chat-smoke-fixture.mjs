export const historyTurns = 65;
export const historyPrompt = turn => `Archive sample ${String(turn).padStart(2, '0')}`;
export const historyReply = turn => `Archive note ${String(turn).padStart(2, '0')} is ready.`;

export function chatHistoryReply(prompt) {
  const match = /^Archive sample (\d{2})$/.exec(prompt);
  if (!match) return;
  const turn = Number(match[1]);
  if (turn > 0 && turn <= historyTurns) return historyReply(turn);
}

export const compactChat = {prompt: 'Review the station map', reply: 'The map is ready.'};
export const liveChat = {
  prompt: 'Read the live archive note',
  first: 'Live archive note started.',
  growth: '\n\nThe sample record is complete.\n\nThe date has been checked.\n\nThe archive index has been updated.\n\nLive archive note complete.',
  latest: 'Live archive note complete.',
  release: 'chat-live-grow',
  finish: 'chat-live-finish',
};
