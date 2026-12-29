// Généré par `regardcode init`, qui le réécrit. Ne pas modifier.

import { regardcode } from "./rpc.js"

export default {
  id: "regardcode.tui",
  setup(context) {
    return context.client.rpc(regardcode).events.on("report", ({ data }) => {
      context.ui.toast.show({
        title: "RegardCode",
        message: data.text,
        sessionID: data.sessionID,
        duration: 15_000,
      })
    })
  },
}
