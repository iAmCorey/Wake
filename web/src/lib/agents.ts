// The agents Wake reads. Names, brand marks and series colours mirror
// crates/wake-core/src/models.rs and crates/wake/src/theme.rs; `where` is the short form
// of the README's data-source column.
export interface Agent {
  id: string;
  name: string;
  /** Brand mark under /brands, the dark-background variant. */
  icon: string;
  /** Has a dark-ink `-light` twin for light backgrounds (AgentId::brand_icon in models.rs). */
  light?: true;
  color: string;
  where: string;
}

export const AGENTS: Agent[] = [
  { id: 'claude-code', name: 'Claude Code', icon: 'claude-code', color: '#D97757', where: '~/.claude/projects' },
  { id: 'codex', name: 'Codex', icon: 'codex', color: '#7A8DFF', where: '~/.codex/sessions' },
  { id: 'qoder', name: 'Qoder', icon: 'qoder', light: true, color: '#2BB454', where: '~/.qoder/projects' },
  { id: 'copilot', name: 'Copilot CLI', icon: 'copilot', light: true, color: '#6E9C3F', where: '~/.copilot/session-store.db' },
  { id: 'cursor', name: 'Cursor', icon: 'cursor', light: true, color: '#2DB6C8', where: '~/.cursor/projects + state.vscdb' },
  { id: 'opencode', name: 'OpenCode', icon: 'opencode', light: true, color: '#C98A2E', where: '~/.local/share/opencode' },
  { id: 'kiro', name: 'Kiro', icon: 'kiro', color: '#9148FF', where: '~/.kiro/sessions' },
  { id: 'gemini', name: 'Gemini CLI', icon: 'gemini', color: '#3B8BD9', where: '~/.gemini/tmp' },
  { id: 'pi', name: 'Pi', icon: 'pi', light: true, color: '#3AAE8C', where: '~/.pi/agent/sessions' },
  { id: 'omp', name: 'Oh My Pi', icon: 'omp', color: '#B05CE6', where: '~/.omp/agent/sessions' },
  { id: 'grok', name: 'Grok Build', icon: 'grok', light: true, color: '#8A7F73', where: '~/.grok/sessions' },
  { id: 'grok-bot', name: 'Grok Bot', icon: 'grok-bot', color: '#AC396D', where: 'Grok Bot/sand-client-persistence' },
  { id: 'kimi', name: 'Kimi Code', icon: 'kimi', light: true, color: '#E4739E', where: '~/.kimi-code/sessions' },
  { id: 'antigravity', name: 'Antigravity', icon: 'antigravity', color: '#648AB5', where: '~/.gemini/antigravity/brain' },
  { id: 'dsh', name: 'DeepSeek Harness', icon: 'deepseek', color: '#4D6BFE', where: '~/.dsh/sessions' },
  { id: 'hermes', name: 'Hermes Agent', icon: 'hermes', light: true, color: '#E0B040', where: '~/.hermes/state.db' },
  { id: 'openclaw', name: 'OpenClaw', icon: 'openclaw', color: '#E04A4A', where: '~/.openclaw/agents' },
  { id: 'codebuddy', name: 'CodeBuddy', icon: 'codebuddy', color: '#6C4DFF', where: '~/.codebuddy/projects' },
  { id: 'workbuddy', name: 'WorkBuddy', icon: 'workbuddy', color: '#0EC8A9', where: '~/.workbuddy/projects' },
  { id: 'zcode', name: 'ZCode', icon: 'zcode', color: '#8B95A5', where: '~/.zcode/cli/db' },
  { id: 'craft-agents', name: 'Craft Agents', icon: 'craft-agents', color: '#9570BE', where: '~/.craft-agent/workspaces' },
  { id: 'devin', name: 'Devin', icon: 'devin', light: true, color: '#3BB3F1', where: '~/.local/share/devin' },
  { id: 'kilo', name: 'Kilo Code', icon: 'kilo', light: true, color: '#C8C035', where: '~/.local/share/kilo + globalStorage' },
  { id: 'mimo-code', name: 'MiMo Code', icon: 'mimo-code', light: true, color: '#FF6900', where: '~/.local/share/mimocode' },
  { id: 'doubao-work', name: 'Doubao Work', icon: 'doubao-work', color: '#367B7D', where: 'Doubao/<profile>/.doubao/agent_mode' },
  { id: 'qwenwork', name: 'Qwen Work', icon: 'qwenwork', color: '#0B8A4C', where: '~/.qwenworkcn/projects' },
  { id: 'alma', name: 'Alma', icon: 'alma', color: '#A04000', where: 'alma/chat_threads.db' },
  { id: 'droid', name: 'Droid', icon: 'droid', light: true, color: '#2828BD', where: '~/.factory/sessions' },
  { id: 'finch', name: 'Finch', icon: 'finch', color: '#1B9891', where: '~/.finch/pi/sessions' },
];

export const AGENT_BY_ID = Object.fromEntries(AGENTS.map((a) => [a.id, a])) as Record<string, Agent>;

/** The agent's brand mark; on a light background, its dark-ink twin where there is one. */
export const brandSrc = (a: Agent, onLight = false) => `/brands/${a.icon}${onLight && a.light ? '-light' : ''}.webp`;
