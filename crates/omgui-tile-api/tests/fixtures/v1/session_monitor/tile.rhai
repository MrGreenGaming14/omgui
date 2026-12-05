// Session monitor: follows session events and nudges an idle agent.
fn init(params, saved) {
    #{ session: (), busy: false, status: "idle", events: 0 }
}

fn view(state, ctx) {
    let tone = if state.busy { "warn" } else { "ok" };
    ui.column([
        ui.text(`Session: ${state.session ?? "none"}`),
        ui.row([ui.badge(state.status, #{ tone: tone }), ui.text(`${state.events} events`, #{ tone: "muted" })]),
        ui.button("nudge", "Continue", #{ disabled: state.busy }),
    ])
}

fn update(state, event, ctx) {
    if event.kind == "session" {
        state.session = event.value.session;
        state.busy = event.value.busy;
        state.status = event.value.status;
        state.events += 1;
        return state;
    }
    if event.kind == "press" && event.id == "nudge" && !state.busy {
        return #{ state: state, effects: [fx.prompt("continue")] };
    }
    state
}

fn subscriptions(state, ctx) {
    [sub.session_events("session")]
}
