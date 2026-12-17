// Each mode / event breaks one rule of the v1 contract.
fn init(params, saved) {
    #{ mode: params.mode ?? "ok" }
}

fn view(state, ctx) {
    switch state.mode {
        "unknown_node" => ui.node("blink", (), #{}, []),
        "unknown_prop" => ui.column([ui.text("a"), ui.text("b"), ui.button("add", "Add", #{ colour: "red" })]),
        "missing_label" => ui.node("button", "go", #{}, []),
        "missing_id" => ui.node("button", (), #{ label: "Go" }, []),
        "duplicate_id" => ui.row([ui.button("a", "A"), ui.button("a", "B")]),
        "card_label" => ui.node("card", "c", #{}, [ui.text("x")]),
        "wrong_type" => ui.column([ui.text(42)]),
        "bad_enum" => ui.text("x", #{ tone: "loud" }),
        "scroll_children" => ui.node("scroll", (), #{}, [ui.text("a"), ui.text("b")]),
        "too_many_nodes" => {
            let children = [];
            for i in 0..2000 { children.push(ui.divider()); }
            ui.column(children)
        }
        _ => ui.text("ok"),
    }
}

fn update(state, event, ctx) {
    switch event.id {
        "effects" => {
            let effects = [];
            for i in 0..65 { effects.push(fx.notify(`${i}`)); }
            #{ state: state, effects: effects }
        }
        "capability" => #{ state: state, effects: [fx.shell("ls")] },
        "unknown_effect" => #{ state: state, effects: [#{ effect: "launch", what: "rocket" }] },
        "extra_field" => #{ state: state, effects: [#{ effect: "notify", text: "hi", level: 3 }] },
        "spin" => { loop {} }
        "nap" => { sleep(1); state }
        "big" => {
            let blob = "";
            blob.pad(300000, 'x');
            state.blob = blob;
            state
        }
        "function" => Fn("init"),
        "both" => #{ state: state, effects: [], extra: 1 },
        _ => state,
    }
}

fn subscriptions(state, ctx) {
    switch state.mode {
        "fast" => [sub.timer("t", 100)],
        "dup" => [sub.timer("t", 1000), sub.timer("t", 2000)],
        "watch" => [sub.watch("w", "../secret")],
        _ => [sub.timer("t", 250)],
    }
}
