// Généré par `regardcode init`, qui le réécrit. Ne pas modifier.

import { execFile } from "node:child_process"
import { regardcode } from "./rpc.js"

const ENDS = new Set([
  "session.execution.succeeded",
  "session.execution.failed",
  "session.execution.interrupted",
])

/** Ne rejette jamais : regardcode peut échouer ou être absent. */
function analyze(cwd, sessionID, options) {
  const args = ["analyze", "--hook", "opencode", "--agent", "opencode", "--session", sessionID]
  args.push("--lock-timeout", "5", "--fallow-timeout", "10", ...options)
  return new Promise((resolve) => {
    execFile("regardcode", args, { cwd, timeout: 20_000 }, (error, stdout) =>
      resolve(error ? "" : stdout.trim()),
    )
  })
}

export default {
  id: "regardcode",
  async setup(ctx) {
    const controller = new AbortController()
    // Les événements concernent aussi les sessions d'autres dépôts et les sous-agents : seules
    // comptent celles qui ont reçu un message ici.
    const followed = new Set()
    const working = new Set()
    const { events } = await ctx.rpc.register(regardcode, {})

    // Une analyse à la fois : celle d'un nouveau message attend la fin de la précédente.
    let last = Promise.resolve()
    const report = (sessionID, options) => {
      last = last.then(async () => {
        const text = await analyze(ctx.location.directory, sessionID, options)
        if (text) await events.emit("report", { sessionID, text })
      }).catch(() => {})
      return last
    }

    await ctx.session.hook("prompt", async ({ sessionID }) => {
      // Une erreur ici empêcherait l'envoi du message.
      try {
        // Message envoyé pendant le travail.
        if (working.has(sessionID)) return
        // Un sous-agent fait partie du travail de sa session parente.
        if ((await ctx.session.get({ sessionID })).parentID) return
        followed.add(sessionID)
        working.add(sessionID)
        await report(sessionID, ["--before"])
      } catch {}
    })

    // Attendu par OpenCode, contrairement aux événements : `opencode run` s'arrête juste après
    // la fin du travail. Ce hook est expérimental et ne couvre ni Échap ni les erreurs, donc
    // les événements restent suivis ; sans nouveau changement, ils n'enregistrent rien.
    await ctx.session.hook("experimental.idle", async ({ sessionID }) => {
      if (followed.has(sessionID)) await report(sessionID, [])
    })

    const listen = async () => {
      for await (const event of ctx.event.subscribe({ signal: controller.signal })) {
        const sessionID = event.data?.sessionID
        if (!followed.has(sessionID)) continue
        // Un message en attente peut lancer un travail sans repasser par le hook.
        if (event.type === "session.execution.started") working.add(sessionID)
        if (!ENDS.has(event.type)) continue
        working.delete(sessionID)
        void report(sessionID, [])
      }
    }
    void listen().catch(() => {})
    return () => controller.abort()
  },
}
