const counter = `// Each copy of this tile keeps its own count.
fn init(params, saved) {
    saved ?? #{ count: 0 }
}

fn view(state, ctx) {
    ui.column(#{ spacing: "m" }, [
        ui.text(\`Count: \${state.count}\`, #{ role: "heading" }),
        ui.row(#{ spacing: "s", wrap: true }, [
            ui.button("increment", "Increment", #{ tone: "primary" }),
            ui.button("decrement", "Decrement"),
            ui.button("reset", "Reset", #{ tone: "ghost" }),
        ]),
    ])
}

fn update(state, event, ctx) {
    if event.kind == "press" {
        if event.id == "increment" { state.count += 1; }
        if event.id == "decrement" { state.count -= 1; }
        if event.id == "reset" { state.count = 0; }
        return #{ state: state, effects: [fx.persist(state)] };
    }
    state
}
`;

const transcript = `// Session data is read-only and available only while permission is granted.
fn init(params, saved) {
    #{ snapshot: () }
}

fn subscriptions(state, ctx) {
    [sub.session_events("transcript")]
}

fn update(state, event, ctx) {
    if event.kind == "session" && event.id == "transcript" {
        state.snapshot = event.value;
    }
    state
}

fn view(state, ctx) {
    let snapshot = state.snapshot;
    if ctx.session == () || snapshot == () || snapshot.session != ctx.session {
        return ui.empty("No session transcript available.");
    }

    let messages = snapshot.messages.map(|message| ui.card(#{ spacing: "xs" }, [
        ui.text(message.role, #{ role: "label", tone: "muted" }),
        ui.text(message.text),
    ]));
    if messages.len() == 0 {
        messages.push(ui.empty("No messages yet."));
    }
    ui.scroll(#{ height: "fill" }, ui.column(#{ spacing: "s" }, messages))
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
