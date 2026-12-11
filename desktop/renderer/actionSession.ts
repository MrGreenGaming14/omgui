/**
 * The session a button's later actions should target after it navigates. A run starts and
 * ends here, so a sequence such as `session.new` then `prompt:` cannot fall back to the
 * session that was selected before the button ran.
 */
export type ActionSession = {
  begin(): void;
  end(): void;
  /** Records a destination; `undefined` means the navigation could not resolve one. */
  move(destination: string | null | undefined): void;
  /** The destination for this run, or the current selection when the run did not navigate. */
  resolve(current: string | null): string | null;
};

export function createActionSession(): ActionSession {
  let destination: {session: string | null} | 'unresolved' | undefined;

  return {
    begin() {
      destination = undefined;
    },
    end() {
      destination = undefined;
    },
    move(session) {
      destination = session === undefined ? 'unresolved' : {session};
    },
    resolve(current) {
      if (destination === 'unresolved') {
        throw new Error('The button could not resolve the destination session.');
      }
      return destination === undefined ? current : destination.session;
    },
  };
}
