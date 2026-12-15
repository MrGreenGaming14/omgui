export function createActionSession(initial: string | null) {
  let destination: string | null | undefined = initial;

  function resolve() {
    if (destination === undefined) throw new Error('The button could not resolve the destination session.');
    return destination;
  }

  return {
    move(session: string | null | undefined) {
      destination = session;
    },
    resolve,
    async promptTarget(start: () => Promise<string | undefined>) {
      const session = resolve();
      if (session !== null) return session;
      const launched = await start();
      if (!launched) throw new Error('The button could not start the destination session.');
      destination = launched;
      return launched;
    },
  };
}
