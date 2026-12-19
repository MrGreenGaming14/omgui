declare const result: unique symbol;

export interface Request<Args extends unknown[], Result = unknown, Name extends string = string> {
  readonly [result]?: Result;
  channel: `omgui:${Name}`;
  activation?: string;
  gesture?: string;
  authorize?(args: Args, hasGesture: (action: string) => boolean): void;
  parse(args: readonly unknown[]): Args;
}

export function requestsFor<Api extends Record<keyof Api, (...args: never[]) => unknown>>(policy?: {
  activation?: Partial<Record<keyof Api, string>>;
  gesture?: Partial<Record<keyof Api, string>>;
}) {
  return function request<Name extends keyof Api & string, const Args extends Parameters<Api[Name]>>(
    name: Name,
    arity: number | null,
    parse: (args: readonly unknown[]) => Args,
    authorize?: Request<Args>['authorize'],
  ): Request<Args, ReturnType<Api[Name]>, Name> {
    const channel = `omgui:${name}` as const;
    const activation = policy?.activation?.[name];
    const gesture = policy?.gesture?.[name];
    if (arity === null) return {channel, activation, gesture, authorize, parse};
    return {
      channel, activation, gesture, authorize,
      parse(args) {
        if (args.length !== arity) throw new TypeError(`${name} expects ${arity} arguments`);
        return parse(args);
      },
    };
  };
}
