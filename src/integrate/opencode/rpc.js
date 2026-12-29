// Généré par `regardcode init`, qui le réécrit. Ne pas modifier.

/** Canal entre le serveur (index.js) et le terminal (tui.js). */
export const regardcode = {
  id: "regardcode",
  methods: {},
  events: {
    report: {
      schema: {
        type: "object",
        properties: { sessionID: { type: "string" }, text: { type: "string" } },
        required: ["sessionID", "text"],
        additionalProperties: false,
      },
    },
  },
}
