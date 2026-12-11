// Offline smoke provider: OMP still invokes its own BashTool and writes its own session log.
export default function (api: {registerProvider(name: string, provider: object): void}) {
  let called = false;
  api.registerProvider('shell-replay', {
    baseUrl: 'https://unused.invalid/', apiKey: 'offline-fixture', api: 'shell-replay-api',
    models: [{
      id: 'proof', name: 'Offline shell replay', reasoning: false, input: ['text'],
      cost: {input: 0, output: 0, cacheRead: 0, cacheWrite: 0}, contextWindow: 128_000, maxTokens: 16_000,
    }],
    streamSimple(model: {api: string; provider: string; id: string}) {
      const tool = !called;
      called = true;
      const content = tool
        ? [{type: 'toolCall', id: 'shell-output-smoke', name: 'bash', arguments: {command: 'seq 1 21000'}}]
        : [{type: 'text', text: 'The numbered shell log is ready.'}];
      const usage = {input: 1, output: 1, cacheRead: 0, cacheWrite: 0, totalTokens: 2,
        cost: {input: 0, output: 0, cacheRead: 0, cacheWrite: 0, total: 0}};
      const stopReason = tool ? 'toolUse' : 'stop';
      const message = {role: 'assistant', content, api: model.api, provider: model.provider, model: model.id,
        usage, stopReason, timestamp: Date.now()};
      return {
        async *[Symbol.asyncIterator]() {
          yield {type: 'start', partial: message};
          if (tool) yield {type: 'toolcall_end', contentIndex: 0, toolCall: content[0], partial: message};
          else yield {type: 'text_end', contentIndex: 0, content: content[0].text, partial: message};
          yield {type: 'done', reason: stopReason, message};
        },
        async result() { return message; },
      };
    },
  });
}
