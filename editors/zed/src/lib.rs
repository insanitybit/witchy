use zed_extension_api::{self as zed, Command, LanguageServerId, Result, Worktree};

struct Witchy;

impl zed::Extension for Witchy {
    fn new() -> Self {
        Self
    }

    fn language_server_command(
        &mut self,
        id: &LanguageServerId,
        worktree: &Worktree,
    ) -> Result<Command> {
        let settings = zed::settings::LspSettings::for_worktree(id.as_ref(), worktree)?;
        let binary = settings.binary;
        let command = binary
            .as_ref()
            .and_then(|binary| binary.path.clone())
            .or_else(|| worktree.which("witchy-lsp"))
            .ok_or("Install witchy-lsp on PATH or set lsp.witchy-lsp.binary.path in Zed")?;
        let mut env: std::collections::BTreeMap<_, _> = worktree.shell_env().into_iter().collect();
        let mut args = Vec::new();
        if let Some(binary) = binary {
            args = binary.arguments.unwrap_or_default();
            env.extend(binary.env.unwrap_or_default());
        }
        Ok(Command {
            command,
            args,
            env: env.into_iter().collect(),
        })
    }
}

zed::register_extension!(Witchy);
