// Runs last, when each module has added its part to the page.

import { commands, connect, tab } from '/page.js'
import { agentCommands, terminal } from '/agent.js'
import { find } from '/finder.js'

commands(() => [['History', () => find(false)], ...agentCommands()])
tab('chat')
terminal.fit()
connect()
