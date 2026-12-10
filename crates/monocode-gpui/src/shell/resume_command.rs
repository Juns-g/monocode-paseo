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
    worktree_cwd: Option<&str>,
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
    if remote.is_none() && summary.cwd.starts_with(REMOTE_PATH_PREFIX) {
        return Err("No valid session working directory");
    }
    let cwd = worktree_cwd.filter(|path| !path.trim().is_empty()).unwrap_or(&summary.cwd);
    let remote_cwd = parse_remote_path(cwd);
    if cwd.starts_with(REMOTE_PATH_PREFIX)
        && (remote_cwd.is_none()
            || remote_cwd.as_ref().map(|p| &p.environment_id) != remote.as_ref().map(|p| &p.environment_id))
    {
        return Err("No valid session working directory");
    }
    let cwd = remote_cwd.as_ref().map_or(cwd, |p| &p.host_path);
    if cwd.trim().is_empty()
        || cwd.starts_with('-')
        || cwd.contains('\0')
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
    let description = host.target_description.as_str();
    let target = host.ssh_target.as_deref().unwrap_or_else(|| {
        description.split_once(" (daemon port ").map_or(description, |(uri, _)| uri)
    }).strip_prefix("ssh://").ok_or("Session host has no SSH alias")?;
    let (destination, port) = target
        .split_once(':')
        .map_or((target, None), |(destination, port)| (destination, Some(port)));
    let valid = |part: &str| {
        !part.is_empty() && !part.starts_with('-')
            && part.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
    };
    let valid_destination = destination.split_once('@').map_or_else(
        || valid(destination),
        |(user, host)| valid(user) && valid(host),
    );
    if !valid_destination {
        return Err("Session host has an invalid SSH alias");
    }
    let command = shell_quote(&command);
    if let Some(port) = port {
        let port = port.bytes().all(|b| b.is_ascii_digit())
            .then(|| port.parse::<u16>().ok()).flatten()
            .filter(|p| *p != 0)
            .ok_or("Session host has an invalid SSH port")?;
        Ok(format!("ssh -t -p {port} {destination} {command}"))
    } else {
        Ok(format!("ssh -t {destination} {command}"))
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
        let worktree_cwd = if let Some(view) = self.sessions.get(&id) {
            view.read(cx).settings.worktree_cwd.clone()
        } else {
            locked(&self.store).and_then(|store| store.agent_settings(id))
                .ok().flatten().and_then(|settings| settings.worktree_cwd)
        }
        .or_else(|| {
            self.remote_details
                .get(&id)
                .and_then(|d| d["paseoCwd"].as_str())
                .filter(|cwd| !cwd.is_empty())
                .map(str::to_owned)
        });
        build_resume_command(self.session_metadata(id, cx).summary, &hosts, worktree_cwd.as_deref())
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
            assert_eq!(build_resume_command(&summary, &[], None).unwrap(),
                format!("cd '/work/it'\\''s $here' && {cli} 'session'\\''id'"));
        }
        summary.provider = "antigravity".into();
        assert_eq!(build_resume_command(&summary, &[], None), Err("Provider does not support CLI resume"));
        summary.provider_id = None;
        assert_eq!(build_resume_command(&summary, &[], None), Err("No valid provider session ID"));
    }

    #[test]
    fn paseo_paths_use_the_matching_host_and_validate_its_ssh_alias() {
        let summary = session("remote://paseo-host/work/space dir");
        let mut host = RemoteHostInfo { server_id: Some("paseo-host".into()), ..Default::default() };
        let local = "cd '/work/space dir' && codex resume 'session'\\''id'";
        assert_eq!(build_resume_command(&summary, &[], None), Err("Session host is unknown"));
        assert_eq!(build_resume_command(&summary, &[host.clone()], None).unwrap(), local);
        host.is_remote = true;
        host.target_description = "ssh://devbox-ai (daemon port 6767)".into();
        assert_eq!(build_resume_command(&summary, &[host.clone()], None).unwrap(),
            r"ssh -t devbox-ai 'cd '\''/work/space dir'\'' && codex resume '\''session'\''\'\'''\''id'\'''" );
        host.target_description = "ssh://devbox-boe:2222 (daemon port 6767)".into();
        assert!(build_resume_command(&summary, &[host.clone()], None).unwrap().starts_with("ssh -t -p 2222 devbox-boe "));
        for target in ["relay://example/path", "ssh://-oProxyCommand=x", "ssh://a;whoami", "ssh://host:65536"] {
            host.target_description = target.into();
            assert!(build_resume_command(&summary, &[host.clone()], None).is_err(), "{target}");
        }
    }

    #[test]
    fn linked_worktree_overrides_project_directory_and_keeps_host_identity() {
        let local = session("/work/main");
        assert_eq!(build_resume_command(&local, &[], Some("/work/tree")).unwrap(),
            r"cd '/work/tree' && codex resume 'session'\''id'");
        let remote = session("remote://paseo-host/work/main");
        let hosts = crate::paseo_host::parse_hosts_response("self", &serde_json::json!({
            "hosts": [{
                "serverId": "paseo-host",
                "targetDescription": "ssh://fallback",
                "sshTarget": "ssh://user@devbox-ai:2222"
            }]
        }));
        assert_eq!(build_resume_command(&remote, &hosts, Some("remote://paseo-host/work/tree")).unwrap(),
            format!("ssh -t -p 2222 user@devbox-ai {}", shell_quote("cd '/work/tree' && codex resume 'session'\\''id'")));
        assert!(build_resume_command(&remote, &hosts, Some("/work/tree")).unwrap().contains("/work/tree"));
        for invalid in ["remote://other/work/tree", "remote://broken", "-P", "/work/\0tree"] {
            assert_eq!(build_resume_command(&remote, &hosts, Some(invalid)),
                Err("No valid session working directory"), "{invalid:?}");
        }
        assert!(build_resume_command(&local, &hosts, Some("remote://paseo-host/work/tree")).is_err());
    }

    #[test]
    fn ssh_user_and_host_reject_invalid_destination_parts() {
        let summary = session("remote://paseo-host/work/tree");
        let mut host = RemoteHostInfo {
            server_id: Some("paseo-host".into()),
            is_remote: true,
            target_description: "ssh://valid-fallback".into(),
            ..Default::default()
        };
        for target in [
            "ssh://-user@host", "ssh://user@-host", "ssh://u;id@host",
            "ssh://user@h;id", "ssh://user@@host", "ssh://@host",
            "ssh://user@", "ssh://user@host/path", "ssh://user@host:22 22",
            "ssh://user@host (daemon port 6767)",
        ] {
            host.ssh_target = Some(target.into());
            assert!(build_resume_command(&summary, std::slice::from_ref(&host), None).is_err(), "{target}");
        }
    }

}
