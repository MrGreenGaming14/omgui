// OMP merges the CLI plugin below user and project LSP files. Validate the actual merged
// configs, including YAML, profiles, nested projects and `lsp reload *`, not a guessed list
// of paths. Never replace the tool or intercept its calls, approvals or workspace edits.
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { type ExtensionAPI, settings } from "@oh-my-pi/pi-coding-agent";
import { configCache, getConfig, type LspConfig } from "@oh-my-pi/pi-coding-agent/lsp/config";
import { cfgLspShared, cfgOperatorLspSources } from "@oh-my-pi/pi-coding-agent/lsp/settings";
import { cfgTaskWorkerThreads } from "@oh-my-pi/pi-coding-agent/task/settings";

const name = "rust-analyzer";
const command: string = JSON.parse(readFileSync(join(import.meta.dir, ".lsp.json"), "utf8")).servers[name].command;
const conflict = "OMGUI shared LSP: conflicting Rust language server configuration; check project and user lsp.json/lsp.yml files";

function verify(config: LspConfig) {
	const rust = config.servers[name] ?? config.nested?.candidates[name];
	if (!rust || rust.command !== command || (config.servers[name] && rust.resolvedCommand !== command) ||
		rust.args?.length !== 1 || rust.args[0] !== "lsp-bridge" || rust.createClient || rust.isLinter ||
		!rust.fileTypes.some(type => /^\.?rs$/i.test(type))) throw new Error(conflict);
	for (const servers of [config.servers, config.nested?.candidates]) {
		if (!servers) continue;
		for (const [id, server] of Object.entries(servers)) {
			if (id !== name && (server.fileTypes.some(type => /(?:^|\.)rs$/i.test(type)) ||
				/(?:^|[\\/])rust-analyzer(?:\.exe)?$/i.test(server.command))) throw new Error(conflict);
		}
	}
}

// getConfig publishes each new policy map, then its configs, through this two-level cache.
// Checking before insertion also covers automatic diagnostics and a reload racing a file change.
function guard<K, V>(cache: Map<K, V>, check: (value: V) => void) {
	for (const value of cache.values()) check(value);
	const set = cache.set.bind(cache);
	cache.set = (key, value) => {
		check(value);
		return set(key, value);
	};
}

let installed = false;
export default function route(pi: ExtensionAPI) {
	registerLaunchAdmission(pi, true);
	if (!installed) {
		if (cfgLspShared.get(settings) || cfgTaskWorkerThreads.get(settings) !== 0) {
			throw new Error("OMGUI shared LSP: OMP did not apply the private server launch settings");
		}
		guard(configCache, policies => guard(policies, verify));
		getConfig(settings.getCwd(), cfgOperatorLspSources.get(settings));
		installed = true;
	}
	// OMP normally tolerates extension load failures. The required CLI flag must be unknown
	// (and hence fatal before RPC readiness) unless the routing guard loaded successfully.
	pi.registerFlag("omgui-shared-lsp", { type: "boolean" });
}
