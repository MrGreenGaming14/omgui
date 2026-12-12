import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";

// OMP 19's get_model_picker, get_available_models and set_model (on a miss)
// wait for startup discovery but never re-read models.yml. Use the same stale
// check as OMP's interactive picker, on demand, without replacing the session.
export default function modelRefresh(pi: ExtensionAPI) {
	let restore: (() => void) | undefined;
	pi.on("session_start", (_event, ctx) => {
		restore?.();
		if (ctx.mode !== "rpc") return;
		const registry = ctx.modelRegistry;
		if (typeof registry.refreshIfStale !== "function") return;
		const wait = registry.awaitBackgroundRefresh;
		let pending: Promise<void> | undefined;
		async function refresh() {
			await wait.call(registry);
			await registry.refreshIfStale();
			if (registry.getError()) throw new Error("Check models.yml in Model settings before refreshing the catalog.");
		}
		const check = () => pending ??= refresh().finally(() => { pending = undefined; });
		registry.awaitBackgroundRefresh = check;
		restore = () => {
			if (registry.awaitBackgroundRefresh === check) registry.awaitBackgroundRefresh = wait;
			restore = undefined;
		};
	});
	pi.on("session_shutdown", () => restore?.());
}
