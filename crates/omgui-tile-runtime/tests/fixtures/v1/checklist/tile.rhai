// Checklist: input + list + checkbox, persisted between runs.
fn init(params, saved) {
    print("ignored");
    let items = if saved == () { [] } else { saved };
    #{ title: params.title ?? "Checklist", items: items, draft: "", all: false }
}

fn view(state, ctx) {
    let items = state.items.map(|item| #{ id: item.id, text: item.text, tone: if item.done { "muted" } else { "normal" } });
    ui.column(#{ spacing: "s" }, [
        ui.text(state.title, #{ role: "heading" }),
        ui.row([
            ui.input("new", "New item", #{ value: state.draft, placeholder: "Add an item" }),
            ui.button("add", "Add", #{ tone: "primary", disabled: state.draft == "" }),
        ]),
        ui.list("items", "Items", #{ items: items }),
        ui.checkbox("all", "All done", #{ checked: state.all }),
    ])
}

fn saved(state) {
    #{ state: state, effects: [fx.persist(state.items)] }
}

fn update(state, event, ctx) {
    if event.id == "new" && event.kind == "change" {
        state.draft = event.value;
        return state;
    }
    if (event.id == "add" && event.kind == "press") || (event.id == "new" && event.kind == "submit") {
        if state.draft == "" { return state; }
        state.items.push(#{ id: `i${state.items.len()}`, text: state.draft, done: false });
        state.draft = "";
        return saved(state);
    }
    if event.id == "items" && event.kind == "select" {
        for i in 0..state.items.len() {
            if state.items[i].id == event.value { state.items[i].done = !state.items[i].done; }
        }
        return saved(state);
    }
    if event.id == "all" && event.kind == "toggle" {
        for i in 0..state.items.len() { state.items[i].done = event.value; }
        state.all = event.value;
        return saved(state);
    }
    state
}
