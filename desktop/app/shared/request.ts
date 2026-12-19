declare const result: unique symbol;

export interface Request<Args extends unknown[], Result = unknown, Name extends string = string> {
  readonly [result]?: Result;
  channel: `omgui:${Name}`;
  parse(args: readonly unknown[]): Args;
}

export function requestsFor<Api extends Record<keyof Api, (...args: never[]) => unknown>>() {
  return function request<Name extends keyof Api & string, const Args extends Parameters<Api[Name]>>(
    name: Name,
    arity: number | null,
    parse: (args: readonly unknown[]) => Args,
  ): Request<Args, ReturnType<Api[Name]>, Name> {
    if (arity === null) return {channel: `omgui:${name}`, parse};
    return {
      channel: `omgui:${name}`,
      parse(args) {
        if (args.length !== arity) throw new TypeError(`${name} expects ${arity} arguments`);
        return parse(args);
      },
    };
  };
}
