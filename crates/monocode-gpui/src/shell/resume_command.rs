use super::*;
use crate::paseo_host::RemoteHostInfo;
use monocode_core::{
    remote::{REMOTE_PATH_PREFIX, parse_remote_path},
    store::Session as SessionSummary,
};

fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

pub(super) fn build_resume_command(
    summary: &SessionSummary,
    hosts: &[RemoteHostInfo],
) -> Result<String, &'static str> {
    let id = summary
        .provider_id
        .as_deref()
        .filter(|id| !id.trim().is_empty() && !id.starts_with('-') && !id.contains('\0'))
        .ok_or("No valid provider session ID")?;
    let cli = match summary.provider.as_str() {
        "claude" | "claude-code" => "claude --resume",
        "codex" => "codex resume",
        "opencode" => "opencode -s",
        "gemini" => "gemini --resume",
        "omp" => "omp --resume",
        "pi" => "pi --session",
        "hermes" => "hermes --resume",
        _ => return Err("Provider does not support CLI resume"),
    };
    let remote = parse_remote_path(&summary.cwd);
    let cwd = remote.as_ref().map_or(summary.cwd.as_str(), |p| &p.host_path);
    if cwd.is_empty()
        || cwd.starts_with('-')
        || cwd.contains('\0')
        || (remote.is_none() && cwd.starts_with(REMOTE_PATH_PREFIX))
    {
        return Err("No valid session working directory");
    }
    let command = format!("cd {} && {cli} {}", shell_quote(cwd), shell_quote(id));
    let Some(remote) = remote else {
        return Ok(command);
    };
    let host = hosts
        .iter()
        .find(|host| host.server_id.as_deref() == Some(remote.environment_id.as_str()))
        .ok_or("Session host is unknown")?;
    if !host.is_remote {
        return Ok(command);
    }
    let target = host
        .target_description
        .strip_prefix("ssh://")
        .ok_or("Session host has no SSH alias")?;
    let target = target.split_once(" (daemon port ").map_or(target, |(uri, _)| uri);
    let (alias, port) = target
        .split_once(':')
        .map_or((target, None), |(alias, port)| (alias, Some(port)));
    if !alias.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_')
        || !alias
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    {
        return Err("Session host has an invalid SSH alias");
    }
    let command = shell_quote(&command);
    if let Some(port) = port {
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|p| *p != 0)
            .ok_or("Session host has an invalid SSH port")?;
        Ok(format!("ssh -t -p {port} {alias} {command}"))
    } else {
        Ok(format!("ssh -t {alias} {command}"))
    }
}

impl Shell {
    pub(super) fn resume_command(&self, id: i64, cx: &App) -> Result<String, &'static str> {
        if !self.session_summaries.contains_key(&id) {
            return Err("Conversation no longer exists");
        }
        let mut hosts = self.paseo_hosts();
        if let Some(local) = self.paseo_local_environment()
            && !hosts.iter().any(|host| host.server_id.as_deref() == Some(local))
        {
            hosts.push(RemoteHostInfo {
                server_id: Some(local.into()),
                ..Default::default()
            });
        }
        build_resume_command(self.session_metadata(id, cx).summary, &hosts)
    }

    pub(super) fn copy_resume_command(&mut self, id: i64, cx: &mut Context<Self>) {
        if let Ok(command) = self.resume_command(id, cx) {
            cx.write_to_clipboard(ClipboardItem::new_string(command));
            self.show_copy_resume_notice(cx);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session(cwd: &str) -> SessionSummary {
        SessionSummary {
            id: 1,
            title: "Fixture".into(),
            provider: "codex".into(),
            cwd: cwd.into(),
            provider_id: Some("session'id".into()),
            has_messages: true,
            updated_at: 0,
            archived: false,
            pinned: false,
            work_item: None,
        }
    }

    #[test]
    fn provider_commands_quote_the_cwd_and_native_session_id() {
        let mut summary = session("/work/it's $here");
        for (provider, cli) in [
            ("claude", "claude --resume"), ("claude-code", "claude --resume"),
            ("codex", "codex resume"), ("opencode", "opencode -s"),
            ("gemini", "gemini --resume"), ("omp", "omp --resume"),
            ("pi", "pi --session"), ("hermes", "hermes --resume"),
        ] {
            summary.provider = provider.into();
            assert_eq!(build_resume_command(&summary, &[]).unwrap(),
                format!("cd '/work/it'\\''s $here' && {cli} 'session'\\''id'"));
        }
        summary.provider = "antigravity".into();
        assert_eq!(build_resume_command(&summary, &[]), Err("Provider does not support CLI resume"));
        summary.provider_id = None;
        assert_eq!(build_resume_command(&summary, &[]), Err("No valid provider session ID"));
    }

    #[test]
    fn paseo_paths_use_the_matching_host_and_validate_its_ssh_alias() {
        let summary = session("remote://paseo-host/work/space dir");
        let mut host = RemoteHostInfo { server_id: Some("paseo-host".into()), ..Default::default() };
        let local = "cd '/work/space dir' && codex resume 'session'\\''id'";
        assert_eq!(build_resume_command(&summary, &[]), Err("Session host is unknown"));
        assert_eq!(build_resume_command(&summary, &[host.clone()]).unwrap(), local);
        host.is_remote = true;
        host.target_description = "ssh://devbox-ai (daemon port 6767)".into();
        assert_eq!(build_resume_command(&summary, &[host.clone()]).unwrap(),
            r"ssh -t devbox-ai 'cd '\''/work/space dir'\'' && codex resume '\''session'\''\'\'''\''id'\'''" );
        host.target_description = "ssh://devbox-boe:2222 (daemon port 6767)".into();
        assert!(build_resume_command(&summary, &[host.clone()]).unwrap().starts_with("ssh -t -p 2222 devbox-boe "));
        for target in ["relay://example/path", "ssh://-oProxyCommand=x", "ssh://a;whoami", "ssh://x@host", "ssh://host:65536"] {
            host.target_description = target.into();
            assert!(build_resume_command(&summary, &[host.clone()]).is_err(), "{target}");
        }
    }
}
