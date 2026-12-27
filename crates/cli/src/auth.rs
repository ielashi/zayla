//! Users, from the terminal: `auth-list`, `auth-password` and `auth-reset`,
//! to recover a Library whose owner can't sign in.

use std::io::{BufRead, IsTerminal, Write};
use std::process::{Command, Stdio};

use zayla_core::auth::password::{self, PASSWORD_RULE};
use zayla_core::library::{Library, User};

use crate::{Failure, open};

/// The users, the first registered first.
fn users_by_age(library: &Library) -> Vec<&User> {
    let mut users: Vec<&User> = library.users().collect();
    users.sort_by(|a, b| a.file.created_at.cmp(&b.file.created_at));
    users
}

/// `zayla auth-list`: each user, their passkeys and whether they have a password.
pub fn list() -> Result<(), Failure> {
    let library = open::to_read()?;
    let users = users_by_age(&library);
    if users.is_empty() {
        println!("(no users registered — the server prints a Setup code when it starts)");
        return Ok(());
    }
    for u in users {
        let passkeys = u.file.passkeys.len();
        let plural = if passkeys == 1 { "" } else { "s" };
        let password = if u.has_password() {
            "password"
        } else {
            "no password"
        };
        println!(
            "{}  {passkeys} passkey{plural}  {password}  (registered {})",
            crate::text::pad_end(&u.file.username, 16),
            u.file.created_at
        );
    }
    Ok(())
}

/// `zayla auth-password [<username>]`: give a user a new password, read twice
/// from the terminal (or from what is piped in), and sign them out everywhere.
/// Passkeys, connected apps and Me are left as they are.
pub fn password(args: &[String]) -> Result<(), Failure> {
    let mut library = open::to_write("auth-password")?;
    let users = users_by_age(&library);
    if users.is_empty() {
        return Err(Failure(
            "no users registered — there is nobody to give a password to".into(),
        ));
    }
    // While the Library has one user, there is no name to give.
    let named = args.first();
    let user = match (named, users.as_slice()) {
        (Some(name), _) => users.iter().find(|u| &u.file.username == name),
        (None, [only]) => Some(only),
        (None, _) => None,
    };
    let Some(user) = user else {
        return Err(Failure(match named {
            Some(name) => format!("no user named {name}"),
            None => {
                let names: Vec<&str> = users.iter().map(|u| u.file.username.as_str()).collect();
                format!("name the user: {}", names.join(", "))
            }
        }));
    };
    let (id, username) = (user.id.clone(), user.file.username.clone());
    let chosen = read_secret(&format!("New password for {username}:"))
        .filter(|p| password::is_acceptable(p))
        .ok_or_else(|| Failure(PASSWORD_RULE.into()))?;
    if read_secret("Again, to confirm:").as_deref() != Some(chosen.as_str()) {
        return Err(Failure("the passwords don't match".into()));
    }
    library
        .reset_password(&id, password::hash(&chosen))
        .map_err(|e| Failure(e.to_string()))?;
    println!("password set for {username}, who is now signed out in every browser");
    Ok(())
}

/// `zayla auth-reset`: remove every user, once asked and answered `yes`.
pub fn reset() -> Result<(), Failure> {
    let answer = prompt(
        "Remove ALL users, passkeys, sessions, Providers, connected apps and who each had marked as me? \
         Documents are untouched. Type 'yes' to confirm:",
    );
    if answer.as_deref() != Some("yes") {
        println!("aborted");
        return Ok(());
    }
    let mut library = open::to_write("auth-reset")?;
    library
        .remove_all_users()
        .map_err(|e| Failure(e.to_string()))?;
    println!("auth reset — restart the server for a Setup code to create a new owner.");
    Ok(())
}

/// Ask `question` and read one line of answer, as the browser's `prompt`
/// does in Bun: None once there is nothing more to read.
fn prompt(question: &str) -> Option<String> {
    print!("{question} ");
    let _ = std::io::stdout().flush();
    let mut line = String::new();
    match std::io::stdin().lock().read_line(&mut line) {
        Ok(0) | Err(_) => None,
        Ok(_) => {
            let line = line.strip_suffix('\n').unwrap_or(&line);
            Some(line.strip_suffix('\r').unwrap_or(line).to_owned())
        }
    }
}

/// Ask for a secret without echoing it on a terminal. Piped input is read as
/// given, so `printf 'pw\npw\n' | zayla auth-password` works too.
fn read_secret(question: &str) -> Option<String> {
    let tty = std::io::stdin().is_terminal();
    let stty = |arg: &str| {
        let _ = Command::new("stty")
            .arg(arg)
            .stdin(Stdio::inherit())
            .status();
    };
    if tty {
        stty("-echo");
    }
    let answer = prompt(question);
    if tty {
        stty("echo");
        println!();
    }
    answer
}
