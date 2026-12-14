// Loaded explicitly by OMGUI into the owning stock OMP RPC process.
import { dlopen, ptr } from "bun:ffi";
import { createHash, randomUUID } from "node:crypto";
import { closeSync, constants, fstatSync, openSync, readSync, realpathSync } from "node:fs";
import { relative, resolve } from "node:path";
import { getAgentDir, Settings, VERSION, type ExtensionAPI, type ExtensionContext } from "@oh-my-pi/pi-coding-agent";
import { formatModelStringWithRouting } from "@oh-my-pi/pi-coding-agent/config/model-resolver";
import { runSubagentRunRequest, type ExecutorOptions } from "@oh-my-pi/pi-coding-agent/task/executor";
import { BUILTIN_TOOLS, HIDDEN_TOOLS } from "@oh-my-pi/pi-coding-agent/tools/registry";

type ObjectValue = Record<string, unknown>;
type State = "running" | "completed" | "failed" | "cancelled";
type Content = { type: "text"; text: string } | { type: "image"; data: string; mimeType: string };
type ToolResult = { content: Content[]; details: undefined; isError?: boolean };
type Attempt = { workerId: string; fingerprint: string; state: State; abort?: AbortController };
type Effort = Pick<ExecutorOptions, "effort" | "thinkingLevel">;
type OpenAt = (directory: number, name: string) => number;
type Lane = { openAt: OpenAt; close(): void };

const FRAME_BYTES = 1024 * 1024;
const FILE_BYTES = 64 * 1024;
const READ = "workspace_read";
const CODEC = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true });
const SECRET_FILES: Readonly<Record<string, true>> = {
	"auth.db": true, "auth.json": true, "secrets.db": true, "secrets.yml": true, "secrets.yaml": true,
};

function object(value: unknown): value is ObjectValue {
	return value !== null && typeof value === "object" && !Array.isArray(value);
}

function text(message: string, isError = false): ToolResult {
	return { content: [{ type: "text", text: message }], details: undefined, isError };
}

function parseEffort(value: unknown): Effort {
	switch (value) {
		case undefined: return {};
		case "lo": case "med": case "hi": return { effort: value };
		case "off": case "minimal": case "low": case "medium": case "high":
		case "xhigh": case "max": case "auto": return { thinkingLevel: value };
		default: throw new Error("Unsupported Jam worker effort");
	}
}

function parseTools(value: unknown) {
	if (!Array.isArray(value)) throw new Error("Expected Jam worker tool definitions");
	const names = new Set([READ]);
	return value.map((tool: unknown) => {
		if (!object(tool) || typeof tool.name !== "string" || !/^[a-zA-Z][a-zA-Z0-9_-]{0,63}$/.test(tool.name)
			|| typeof tool.description !== "string" || !object(tool.parameters) || tool.loadMode !== "essential"
			|| names.has(tool.name) || tool.name in BUILTIN_TOOLS || tool.name in HIDDEN_TOOLS) {
			throw new Error("Invalid or conflicting Jam worker tool definition");
		}
		names.add(tool.name);
		return { name: tool.name, description: tool.description, parameters: tool.parameters };
	});
}

function parseContent(value: unknown): Content[] | undefined {
	if (!Array.isArray(value)) return undefined;
	const content: Content[] = [];
	for (const part of value) {
		if (!object(part)) return undefined;
		if (part.type === "text" && typeof part.text === "string") {
			content.push({ type: "text", text: part.text });
		} else if (part.type === "image" && typeof part.data === "string" && typeof part.mimeType === "string") {
			content.push({ type: "image", data: part.data, mimeType: part.mimeType });
		} else {
			return undefined;
		}
	}
	return content;
}

function openLane(fd: number): Lane {
	if (process.platform !== "linux" || !["x64", "arm64"].includes(process.arch)) {
		throw new Error("Jam launcher requires Linux openat2");
	}
	const libc = dlopen("libc.so.6", {
		fcntl: { args: ["i32", "i32", "i32"], returns: "i32" },
		syscall: { args: ["i64", "i32", "ptr", "ptr", "u64"], returns: "i64" },
	});
	// Linux F_SETFD / FD_CLOEXEC: do not pass the side channel to any subprocess.
	if (libc.symbols.fcntl(fd, 2, 1) !== 0) {
		libc.close();
		throw new Error("Could not set close-on-exec on the Jam launcher socket");
	}
	// Linux __NR_openat2 (x64 and arm64), O_PATH|O_CLOEXEC; NO_XDEV|NO_SYMLINKS|BENEATH.
	const how = new BigUint64Array([0o12000000n, 0n, 0x0dn]);
	const openAt = (directory: number, name: string) => Number(
		libc.symbols.syscall(437, directory, ptr(Buffer.from(`${name}\0`)), ptr(how), how.byteLength),
	);
	return { openAt, close: () => libc.close() };
}

function workspace(openAt: OpenAt, cwd: string) {
	const root = realpathSync(cwd);
	const agentDir = getAgentDir();
	let configRoot: string;
	try { configRoot = realpathSync(agentDir); } catch { configRoot = resolve(agentDir); }
	const privatePath = relative(root, configRoot);
	const isInside = (path: string) => path !== ".." && !path.startsWith("../") && !path.startsWith("/");
	if (root === "/" || isInside(relative(configRoot, root))) throw new Error("Unsupported Jam workspace root");
	const directory = openSync(root, constants.O_RDONLY | constants.O_DIRECTORY | constants.O_NOFOLLOW);
	try {
		const probe = openAt(directory, ".");
		if (probe < 0) throw new Error("Linux openat2 workspace containment is unavailable");
		closeSync(probe);
	} catch (error) {
		closeSync(directory);
		throw error;
	}
	return {
		close: () => closeSync(directory),
		read(path: unknown): ToolResult {
			if (typeof path !== "string" || path.length > 4096 || /[\0:\\]/.test(path)
				|| path.split("/").some(part => !part || part.startsWith(".") || Object.hasOwn(SECRET_FILES, part.toLowerCase()))
				|| (isInside(privatePath) && (path === privatePath || path.startsWith(`${privatePath}/`)))) {
				return text("Expected a relative workspace path outside hidden or credential storage.", true);
			}
			// Open without following links (including proc magic links or mounted paths). Inspect the
			// pinned inode before opening it for I/O so devices and FIFOs are never activated.
			const pinned = openAt(directory, path);
			if (pinned < 0) return text("No accessible regular file at that workspace path.", true);
			try {
				const stat = fstatSync(pinned);
				if (!stat.isFile() || stat.nlink !== 1 || stat.size > FILE_BYTES) {
					return text("Expected a non-linked regular workspace text file of at most 64 KiB.", true);
				}
				const file = openSync(`/proc/self/fd/${pinned}`, constants.O_RDONLY);
				try {
					const data = Buffer.allocUnsafe(Math.min(stat.size + 1, FILE_BYTES + 1));
					let length = 0;
					while (length < data.length) {
						const count = readSync(file, data, length, data.length - length, null);
						if (count === 0) break;
						length += count;
					}
					if (length === data.length) return text("Workspace file grew during the read; try again.", true);
					const contents = data.subarray(0, length);
					if (contents.includes(0)) return text("Workspace file is not UTF-8 text.", true);
					return text(CODEC.decode(contents));
				} finally {
					closeSync(file);
				}
			} catch {
				return text("Workspace file could not be read as UTF-8 text.", true);
			} finally {
				closeSync(pinned);
			}
		},
	};
}

async function serve(fd: number, root: ExtensionContext, pi: ExtensionAPI, lane: Lane) {
	let files = workspace(lane.openAt, root.cwd);
	let closed = false;
	const attempts = new Map<string, Attempt>();
	const pending = new Map<string, (result: ToolResult) => void>();
	const settings = Settings.isolated({ "secrets.enabled": "off", "task.completionProbe": false });
	const write = (value: ObjectValue) => {
		const line = JSON.stringify(value);
		if (closed || Buffer.byteLength(line) > FRAME_BYTES) return false;
		const bytes = Buffer.from(`${line}\n`);
		if (socket.write(bytes) !== bytes.length) { stop(); return false; }
		return true;
	};
	const abortRunning = () => {
		for (const attempt of attempts.values()) attempt.abort?.abort();
	};
	const stop = () => socket.terminate();
	const proxy = (attemptId: string, name: string, args: unknown, signal: AbortSignal): Promise<ToolResult> => {
		if (signal.aborted || closed || !object(args)) return Promise.resolve(text("Jam tool call is not available.", true));
		const id = randomUUID();
		const { promise, resolve } = Promise.withResolvers<ToolResult>();
		const finish = (result: ToolResult) => {
			pending.delete(id);
			signal.removeEventListener("abort", cancel);
			resolve(result);
		};
		const cancel = () => finish(text("Jam tool call cancelled.", true));
		pending.set(id, finish);
		signal.addEventListener("abort", cancel, { once: true });
		if (!write({ type: "host_tool_call", id, jamAttemptId: attemptId, toolName: name, arguments: args })) {
			finish(text("Jam host tool call exceeded the frame limit or the host disconnected.", true));
		}
		return promise;
	};

	const frame = (message: unknown) => {
		if (!object(message) || typeof message.id !== "string" || !message.id || typeof message.type !== "string") return stop();
		const { id, type } = message;
		if (type === "host_tool_result") {
			const finish = pending.get(id);
			if (finish) {
				const content = object(message.result) ? parseContent(message.result.content) : undefined;
				finish(content ? { content, details: undefined, isError: message.isError === true } : text("Invalid Jam host tool result.", true));
			}
			return;
		}
		const reply = (body: ObjectValue) => {
			if (!write({ type: "response", id, command: type, ...body })) stop();
		};
		const reject = (error: string, code?: string) => reply({ success: false, error, code });
		const status = ({ workerId, state }: Attempt) => reply({ success: true, data: { workerId, state } });
		const { attemptId } = message;
		if (typeof attemptId !== "string" || !/^[a-zA-Z0-9_-]{1,128}$/.test(attemptId)) return reject("Invalid Jam attempt ID");
		const previous = attempts.get(attemptId);
		if (type === "get_jam_worker" || type === "cancel_jam_worker") {
			if (!previous) return reject("Unknown Jam worker", "unknown_jam_worker");
			if (type === "cancel_jam_worker") previous.abort?.abort();
			return status(previous);
		}
		if (type !== "start_jam_worker") return reject("Unknown Jam launcher command");
		const { prompt, model, effort, access } = message;
		if (access !== "read-only" || typeof prompt !== "string" || !prompt.trim()
			|| (model !== undefined && (typeof model !== "string" || !model.trim()))) {
			return reject("Expected a read-only Jam worker with a prompt and optional model selector");
		}
		try {
			const tools = parseTools(message.tools);
			const thinking = parseEffort(effort);
			const fingerprint = createHash("sha256").update(JSON.stringify([prompt, model, effort, tools])).digest("hex");
			if (previous) {
				return previous.fingerprint === fingerprint ? status(previous) : reject("Jam attempt already has a different launch contract");
			}
			const pattern = model ?? (root.model && formatModelStringWithRouting(root.model));
			if (!pattern) return reject("No model selected for the Jam worker");
			const prepared = tools.map(tool => ({ ...tool, parameters: pi.typebox.Type.Unsafe(tool.parameters) }));
			const names = [READ, ...tools.map(tool => tool.name)];
			const allowed = new Set(names);
			const abort = new AbortController();
			const attempt: Attempt = { fingerprint, workerId: `jam-${randomUUID()}`, state: "running", abort };
			const scopedFiles = files;
			const options: ExecutorOptions = {
				cwd: root.cwd,
				additionalDirectories: [],
				agent: {
					name: "OMGUI Jam worker", source: "bundled", description: "Read-only Jam graph worker",
					systemPrompt: "Complete your assigned Jam node. Only use the provided workspace and Jam tools.",
					tools: names, memory: false, prewalk: false, advisor: false,
				},
				id: attempt.workerId,
				index: 0,
				task: prompt,
				modelOverride: pattern,
				callerSelectedModel: model !== undefined,
				// The host-supplied selector (or current root model) is the sole route. Do not
				// pass a parent-model fallback. Credentials stay inside OMP's model registry.
				perCallModelGrants: { settings, agentName: "OMGUI Jam worker", parentModelPattern: pattern },
				...thinking,
				modelRegistry: root.modelRegistry,
				credentialSourceSessionId: root.sessionManager.getSessionId(),
				parentServiceTier: pi.getServiceTiers(),
				settings,
				restrictToolNames: true,
				allowRestrictedExtensionTools: true,
				enableMCP: false, enableLsp: false, enableIrc: false,
				noContextFiles: true, contextFiles: [], rules: [], skills: [], promptTemplates: [],
				preloadedCustomToolPaths: [], preloadedExtensionPaths: [], inheritedNamedSecrets: [],
				keepAlive: false, persistArtifacts: false,
				signal: abort.signal,
				preloadedPreparedExtensions: [{
					path: "<omgui-jam-capabilities>", resolvedPath: "<omgui-jam-capabilities>", error: null,
					factory(child) {
						try {
							child.registerTool({
								name: READ, label: READ, loadMode: "essential", approval: "read",
								description: "Read a regular UTF-8 text file (up to 64 KiB) by workspace-relative path. Hidden files, links, and URI paths are unavailable.",
								parameters: child.typebox.Type.Object({ path: child.typebox.Type.String() }, { additionalProperties: false }),
								async execute(_id, args, signal) {
									return abort.signal.aborted || signal?.aborted ? text("Jam worker cancelled.", true) : scopedFiles.read(args.path);
								},
							});
							for (const tool of prepared) child.registerTool({
								...tool, label: tool.name, loadMode: "essential", approval: "read",
								execute: (_id, args, signal) => proxy(attemptId, tool.name, args, signal ? AbortSignal.any([abort.signal, signal]) : abort.signal),
							});
							child.on("session_start", () => {
								const active = child.getActiveTools();
								if (active.length !== allowed.size || active.some(name => !allowed.has(name))) {
									abort.abort("Unexpected restricted Jam worker tool set");
								}
							});
							child.on("tool_call", event => {
								if (!allowed.has(event.toolName) || abort.signal.aborted) return { block: true, reason: "Tool not allowed for this Jam attempt" };
							});
						} catch (error) {
							abort.abort(error);
							throw error;
						}
					},
				}],
			};
			attempts.set(attemptId, attempt);
			status(attempt);
			void runSubagentRunRequest({ options, rootThresholds: undefined }).then(result => {
				attempt.state = abort.signal.aborted || result.aborted ? "cancelled" : result.exitCode === 0 ? "completed" : "failed";
			}, () => {
				attempt.state = abort.signal.aborted ? "cancelled" : "failed";
			}).finally(() => {
				attempt.abort = undefined;
				abort.abort();
			});
		} catch (error) {
			reject(error instanceof Error ? error.message : "Invalid Jam worker launch");
		}
	};

	let chunks: Buffer[] = [];
	let length = 0;
	const receive = (data: Buffer) => {
		let offset = 0;
		while (offset < data.length && !closed) {
			const newline = data.indexOf(10, offset);
			const end = newline === -1 ? data.length : newline;
			length += end - offset;
			if (length > FRAME_BYTES) return stop();
			chunks.push(data.subarray(offset, end));
			if (newline === -1) return;
			const line = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, length);
			chunks = [];
			length = 0;
			offset = end + 1;
			try { frame(JSON.parse(CODEC.decode(line))); } catch { return stop(); }
		}
	};
	const dispose = () => {
		closed = true;
		abortRunning();
		files.close();
		lane.close();
	};
	const socket = await Bun.connect({ fd, socket: {
		data(_socket, data) { receive(data); },
		error(socket) { socket.terminate(); },
		close: dispose,
	} });
	pi.on("session_switch", (_event, ctx) => {
		if (closed) return;
		abortRunning();
		if (ctx.cwd !== root.cwd) {
			try {
				const next = workspace(lane.openAt, ctx.cwd);
				files.close();
				files = next;
			} catch { return stop(); }
		}
		root = ctx;
	});
	pi.on("session_shutdown", stop);
	write({ type: "ready", protocolVersion: 1, supportsJamWorkers: true, jamWorkerAccess: ["read-only"] });
}

export default function launcher(pi: ExtensionAPI) {
	if (process.env.OMGUI_JAM_FD !== "3") return;
	registerLaunchAdmission(pi, Boolean(process.env.OMGUI_LSP_ENDPOINT));
	delete process.env.OMGUI_JAM_FD;
	const fd = 3;
	let lane: Lane | undefined;
	try {
		if (!fstatSync(fd).isSocket()) return;
		if (VERSION !== "19.4.4" || typeof runSubagentRunRequest !== "function" || typeof Settings.isolated !== "function") {
			throw new Error(`Unsupported OMP Jam launcher runtime: ${VERSION}`);
		}
		lane = openLane(fd);
	} catch (error) {
		pi.logger.warn("OMGUI Jam launcher unavailable", { error: String(error) });
		// If fd 3 isn't our socket (e.g. a manually set marker), leave it alone.
		try { if (fstatSync(fd).isSocket()) closeSync(fd); } catch { /* Already closed. */ }
		return;
	}
	const transport = lane;
	pi.on("session_start", async (_event, ctx) => {
		try {
			await serve(fd, ctx, pi, transport);
		} catch (error) {
			pi.logger.warn("OMGUI Jam launcher unavailable", { error: String(error) });
			transport.close();
			closeSync(fd);
		}
	});
}
