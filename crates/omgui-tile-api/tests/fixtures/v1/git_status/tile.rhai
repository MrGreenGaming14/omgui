// Git status: polls with a timer, runs a task, shows a sortable table.
fn init(params, saved) {
    #{ files: [], sort: #{ column: "path", desc: false }, loading: false, interval: params.interval ?? 5000 }
}

fn view(state, ctx) {
    let files = state.files;
    let column = state.sort.column;
    let desc = state.sort.desc;
    files.sort(|a, b| {
        let order = if a[column] < b[column] { -1 } else if a[column] > b[column] { 1 } else { 0 };
        if desc { -order } else { order }
    });
    let status = if state.loading { ui.spinner(#{ label: "Refreshing" }) } else { ui.badge(`${files.len()}`, #{ tone: "accent" }) };
    ui.column(#{ spacing: "s" }, [
        ui.row(#{ align: "center" }, [
            ui.text("Changes", #{ role: "heading" }),
            status,
            ui.spacer(#{ width: "fill" }),
            ui.button("refresh", "Refresh", #{ tone: "ghost", icon: "refresh" }),
        ]),
        ui.table("files", "Changed files", #{
            columns: [#{ id: "status", title: "St", sortable: true }, #{ id: "path", title: "Path", sortable: true }],
            rows: files.map(|f| #{ id: f.path, cells: [f.status, f.path] }),
            sort: state.sort,
        }),
    ])
}

fn update(state, event, ctx) {
    if event.kind == "timer" || (event.kind == "press" && event.id == "refresh") {
        state.loading = true;
        return #{ state: state, effects: [fx.task("status", "git status --porcelain")] };
    }
    if event.kind == "effect_result" && event.id == "status" {
        state.loading = false;
        state.files = [];
        if event.value.ok {
            for line in event.value.stdout.split("\n") {
                if line.len() > 3 {
                    let code = line.sub_string(0, 2);
                    code.trim();
                    state.files.push(#{ status: code, path: line.sub_string(3) });
                }
            }
        }
        return state;
    }
    if event.kind == "sort" {
        state.sort = event.value;
        return state;
    }
    if event.kind == "select" && event.id == "files" {
        return #{ state: state, effects: [fx.copy(event.value), fx.open("tile.diff")] };
    }
    state
}

fn subscriptions(state, ctx) {
    [sub.timer("poll", state.interval)]
}
