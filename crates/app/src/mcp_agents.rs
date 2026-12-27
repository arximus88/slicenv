//! AI-програми, для яких є готовий спосіб підключення до локального MCP-сервера: команда для
//! термінала або фрагмент файлу налаштувань. Формати перевірено на самих програмах (docs/MCP.md).
use serde_json::json;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Agent {
    #[default]
    ClaudeCode,
    Codex,
    Cursor,
    VsCode,
    Antigravity,
    OpenCode,
    Other,
}

impl Agent {
    pub const ALL: [Agent; 7] =
        [Agent::ClaudeCode, Agent::Codex, Agent::Cursor, Agent::VsCode, Agent::Antigravity, Agent::OpenCode, Agent::Other];

    pub fn name(self) -> &'static str {
        match self {
            Agent::ClaudeCode => "Claude Code",
            Agent::Codex => "Codex",
            Agent::Cursor => "Cursor",
            Agent::VsCode => "VS Code",
            Agent::Antigravity => "Antigravity",
            Agent::OpenCode => "OpenCode",
            Agent::Other => "Інша",
        }
    }

    /// Файл іконки; `None` — програма невідома.
    pub fn icon(self) -> Option<&'static str> {
        Some(match self {
            Agent::ClaudeCode => "agents/claudecode.svg",
            Agent::Codex => "agents/codex.svg",
            Agent::Cursor => "agents/cursor.svg",
            Agent::VsCode => "agents/vscode.svg",
            Agent::Antigravity => "agents/antigravity.svg",
            Agent::OpenCode => "agents/opencode.svg",
            Agent::Other => return None,
        })
    }

    /// Чи `setup` — команда для термінала, а не фрагмент файлу.
    pub fn is_command(self) -> bool {
        match self {
            Agent::ClaudeCode | Agent::Antigravity | Agent::OpenCode => true,
            // Лапки JSON у командному рядку Windows кожна оболонка розбирає по-своєму.
            Agent::VsCode => !cfg!(windows),
            Agent::Codex | Agent::Cursor | Agent::Other => false,
        }
    }

    /// Куди вставити скопійоване.
    pub fn about(self) -> &'static str {
        match self {
            _ if self.is_command() => "Виконайте команду в терміналі. Програма працюватиме з проєктом, відкритим у цьому вікні.",
            Agent::Codex => "Додайте ці рядки до файлу ~/.codex/config.toml і перезапустіть Codex.",
            Agent::Cursor => "Додайте сервер до файлу ~/.cursor/mcp.json. Нова назва Cursor — Grok Build.",
            Agent::VsCode => "Виконайте у VS Code команду «MCP: Open User Configuration» і додайте сервер до відкритого файлу.",
            _ => "Додайте JSON до налаштувань програми, що підтримує MCP через HTTP. Назви полів можуть відрізнятися.",
        }
    }

    pub fn setup(self, url: &str, token: &str) -> String {
        let bearer = format!("Bearer {token}");
        let pretty = |value: serde_json::Value| serde_json::to_string_pretty(&value).unwrap_or_default();
        match self {
            // Без `--scope user` сервер було б видно лише з теки, у якій виконали команду.
            Agent::ClaudeCode => {
                format!("claude mcp add --scope user --transport http slicenv {url} --header \"Authorization: {bearer}\"")
            }
            Agent::Antigravity => format!("agy mcp add --type http --header \"Authorization: {bearer}\" slicenv {url}"),
            Agent::OpenCode => format!("opencode mcp add slicenv --global --url {url} --header \"Authorization={bearer}\""),
            Agent::Codex => {
                format!("[mcp_servers.slicenv]\nurl = \"{url}\"\nhttp_headers = {{ Authorization = \"{bearer}\" }}\n")
            }
            Agent::VsCode if self.is_command() => {
                let server = json!({"name": "slicenv", "type": "http", "url": url, "headers": {"Authorization": bearer}});
                format!("code --add-mcp '{server}'")
            }
            Agent::VsCode => {
                pretty(json!({"servers": {"slicenv": {"type": "http", "url": url, "headers": {"Authorization": bearer}}}}))
            }
            Agent::Cursor => pretty(json!({"mcpServers": {"slicenv": {"url": url, "headers": {"Authorization": bearer}}}})),
            Agent::Other => {
                pretty(json!({"mcpServers": {"slicenv": {"type": "http", "url": url, "headers": {"Authorization": bearer}}}}))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_program_gets_the_address_and_the_token_once() {
        for agent in Agent::ALL {
            let text = agent.setup("http://127.0.0.1:17357/mcp", "SECRET");
            assert_eq!(text.matches("http://127.0.0.1:17357/mcp").count(), 1, "{agent:?}");
            assert_eq!(text.matches("Bearer SECRET").count(), 1, "{agent:?}");
            assert_eq!(agent.is_command(), !text.contains('\n'), "{agent:?}: команда — один рядок");
        }
    }

    #[test]
    fn every_icon_is_bundled() {
        use gpui::AssetSource;
        for path in Agent::ALL.into_iter().filter_map(Agent::icon) {
            assert!(crate::assets::Assets.load(path).unwrap().is_some_and(|svg| svg.starts_with(b"<svg")), "{path}");
        }
    }
}
