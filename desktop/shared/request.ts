export interface Request<Args extends unknown[]> {
  channel: string;
  parse(args: readonly unknown[]): Args;
}

export function requestsFor<Api>() {
  return function request<Args extends unknown[]>(
    name: keyof Api & string,
    arity: number,
    parse: (args: readonly unknown[]) => Args,
  ): Request<Args> {
    return {
      channel: `omgui:${name}`,
      parse(args) {
        if (args.length !== arity) throw new TypeError(`${name} expects ${arity} arguments`);
        return parse(args);
      },
    };
  };
}
