//! This server's own identity, as a token the daemons can check.
//!
//! punctum-ui is a service in git-lex's terms: it has its own key, and the
//! person it acts for signs a grant naming it and what it may do.
//! `git lex identity token --service punctum-ui` prints a token signed with
//! that key and carrying the grant; pand and punctumd learn from it who the
//! request is for and which service is acting. There is deliberately no
//! fallback to the owner's own token, which git-lex refuses to any process
//! an agent started.
//!
//! The person grants it once, from their own repo in a plain terminal:
//!     git lex identity grant punctum-ui --scope "pan:read punctum:read punctum:write"
//! and ends it with `git lex identity revoke punctum-ui`.
//!
//! The rules:
//! - exit 0 with something on stdout is a token; anything else (no grant, a
//!   revoked one, git-lex missing) is no token, and no token means no
//!   Authorization header at all, so the daemons serve as they always have
//!   while their auth mode is permissive;
//! - ask again every few minutes, never keep one for the server's lifetime,
//!   or ending a grant would not take effect;
//! - a daemon refuses a stale or unlisted token (401), so on a 401 ask once
//!   more, and if the fresh one is refused too, send none.

use std::time::{Duration, Instant};
use tokio::sync::Mutex;

/// The name this server is granted under.
pub const SERVICE: &str = "punctum-ui";

/// How long an answer is kept, token or not. Ten minutes, far inside the token's 12 hours.
const KEEP: Duration = Duration::from_secs(600);
/// How long git-lex may take to answer before the server gives up asking.
const WAIT: Duration = Duration::from_secs(10);

pub struct ServiceToken {
    cmd: Vec<String>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    token: Option<String>,
    asked: Option<Instant>,
    /// Why there is no token, as git-lex said it: written to the log when it
    /// changes, and shown on the page.
    why_not: Option<String>,
}

impl ServiceToken {
    /// The one the server uses: asks git-lex for punctum-ui's token.
    pub fn from_git_lex() -> Self {
        Self::with_command(["git", "lex", "identity", "token", "--service", SERVICE])
    }

    pub fn with_command<const N: usize>(cmd: [&str; N]) -> Self {
        ServiceToken { cmd: cmd.iter().map(|s| s.to_string()).collect(), state: Mutex::new(State::default()) }
    }

    /// The token to send, or None to send no header.
    pub async fn get(&self) -> Option<String> {
        let mut s = self.state.lock().await;
        if s.asked.is_none_or(|t| t.elapsed() >= KEEP) {
            self.ask(&mut s).await;
        }
        s.token.clone()
    }

    /// A daemon refused the token: ask git-lex again now.
    pub async fn refused(&self) -> Option<String> {
        let mut s = self.state.lock().await;
        self.ask(&mut s).await;
        s.token.clone()
    }

    /// A daemon refused a token fresh from git-lex as well: stop sending one
    /// for a while rather than have every call refused, and say why.
    pub async fn distrust(&self, why: String) {
        let mut s = self.state.lock().await;
        if s.why_not.as_deref() != Some(why.as_str()) {
            eprintln!("identity: sending none to the daemons ({why})");
        }
        s.token = None;
        s.why_not = Some(why);
        s.asked = Some(Instant::now());
    }

    /// Why there is no token, or None when there is one.
    pub async fn why_not(&self) -> Option<String> {
        self.state.lock().await.why_not.clone()
    }

    async fn ask(&self, s: &mut State) {
        let (token, why) = match run(&self.cmd).await {
            Ok(t) => (Some(t), None),
            Err(why) => (None, Some(why)),
        };
        if why != s.why_not {
            match &why {
                Some(w) => eprintln!("identity: sending none to the daemons ({w})"),
                None => eprintln!("identity: sending {SERVICE}'s token to the daemons"),
            }
        }
        s.token = token;
        s.why_not = why;
        s.asked = Some(Instant::now());
    }
}

/// Run the command; Ok(token) only on exit 0 with a non-empty first line.
async fn run(cmd: &[String]) -> Result<String, String> {
    let (prog, args) = cmd.split_first().ok_or("no command")?;
    let out = tokio::time::timeout(
        WAIT,
        tokio::process::Command::new(prog).args(args).stdin(std::process::Stdio::null()).kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| format!("{prog} did not answer within {} s", WAIT.as_secs()))?
    .map_err(|e| format!("could not run {prog}: {e}"))?;
    decide(out.status.success(), &out.stdout, &out.stderr)
}

fn decide(ok: bool, stdout: &[u8], stderr: &[u8]) -> Result<String, String> {
    let token = String::from_utf8_lossy(stdout).lines().next().unwrap_or("").trim().to_string();
    if ok && !token.is_empty() {
        return Ok(token);
    }
    let first = String::from_utf8_lossy(stderr).lines().next().unwrap_or("").trim().to_string();
    Err(if first.is_empty() { "no token and no reason given".into() } else { first })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clean_success_is_a_token() {
        assert_eq!(decide(true, b"eyJ.a.b\n", b""), Ok("eyJ.a.b".into()));
        assert!(decide(true, b"", b"").is_err());
        assert_eq!(
            decide(false, b"", b"fatal: this is the Claude Code session (started in /x).\nmore"),
            Err("fatal: this is the Claude Code session (started in /x).".into())
        );
        // Something on stdout is not a token unless the command succeeded.
        assert!(decide(false, b"eyJ.a.b\n", b"No owner is recorded").is_err());
    }

    #[tokio::test]
    async fn a_missing_program_means_no_token() {
        let o = ServiceToken::with_command(["/nonexistent/git-lex-for-test"]);
        assert_eq!(o.get().await, None);
        assert!(o.why_not().await.unwrap().starts_with("could not run"));
    }
}
