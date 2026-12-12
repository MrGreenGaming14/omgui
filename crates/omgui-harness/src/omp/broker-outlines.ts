import type { ExtensionAPI } from "@oh-my-pi/pi-coding-agent";

// The native client cold-starts its own server even for a single outline.
// Never intercept edits, diagnostics, navigation or workspace symbol search.
export default function brokerOutlines(pi: ExtensionAPI) {
	pi.on("tool_call", event => {
		if (event.toolName !== "lsp") return;
		const { action, file, query } = event.input;
		if (typeof file !== "string" || !file.endsWith(".rs")) return;
		if (action === "symbols" || (action === "request" && query === "textDocument/documentSymbol")) {
			return { block: true, reason: "Use rust_symbols with a relative .rs path for shared Rust file outlines." };
		}
	});
}
