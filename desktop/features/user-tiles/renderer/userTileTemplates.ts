const counter = `type State = {count: number};

function init(params, saved: State | null) {
    return saved ?? {count: 0};
}

function view(state: State) {
    return ui.column({spacing: "m"}, [
        ui.text(\`Count: \${state.count}\`, {role: "heading"}),
        ui.row({spacing: "s", wrap: true}, [
            ui.button("increment", "Increment", {tone: "primary"}),
            ui.button("decrement", "Decrement"),
            ui.button("reset", "Reset", {tone: "ghost"}),
        ]),
    ]);
}

function update(state: State, event) {
    if (event.kind !== "press") return state;
    if (event.id === "increment") state.count += 1;
    if (event.id === "decrement") state.count -= 1;
    if (event.id === "reset") state.count = 0;
    return {state, effects: [fx.persist(state)]};
}
`;

const transcript = `type Message = {role: string; text: string};
type Snapshot = {session: string; messages: Message[]};

function init() {
    return {snapshot: null};
}

function subscriptions() {
    return [sub.session_events("transcript")];
}

function update(state, event) {
    if (event.kind === "session" && event.id === "transcript") {
        state.snapshot = event.value;
    }
    return state;
}

function view(state: {snapshot: Snapshot | null}, ctx) {
    const snapshot = state.snapshot;
    if (!snapshot || snapshot.session !== ctx.session) {
        return ui.empty("No session transcript available.");
    }
    const messages = snapshot.messages.map(message => ui.card({spacing: "xs"}, [
        ui.text(message.role, {role: "label", tone: "muted"}),
        ui.text(message.text),
    ]));
    if (!messages.length) messages.push(ui.empty("No messages yet."));
    return ui.scroll({height: "fill"}, ui.column({spacing: "s"}, messages));
}
`;

export const userTileStarters = [
  {
    title: 'Counter',
    description: 'An interactive counter with independent state in each copy.',
    source: counter,
    sessionRead: false,
  },
  {
    title: 'Read-only transcript',
    description: 'Follow recent messages from the selected session after granting access.',
    source: transcript,
    sessionRead: true,
  },
];
