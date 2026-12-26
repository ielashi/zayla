//! What every handler shares: the Library, the renderer, and what the server
//! was started with.

use std::sync::{Arc, Mutex, MutexGuard};

use zayla_core::Library;
use zayla_core::auth::passkeys::Passkeys;
use zayla_core::auth::zayla_url::ZaylaUrl;
use zayla_core::render::{MuPdf, Renderer};

use crate::auth::Ceremonies;
use crate::oauth::Grants;
use crate::password_limits::PasswordLimits;

/// The app's state. The Library sits behind a lock held only briefly: a
/// handler that does slow work (running a renderer, calling a Provider)
/// copies out what it needs and lets go first.
#[derive(Clone)]
pub struct AppState {
    library: Arc<Mutex<Library>>,
    pub renderer: Arc<dyn Renderer>,
    /// The address Zayla is opened at (`ZAYLA_URL`), when it is set.
    pub zayla_url: Option<ZaylaUrl>,
    /// Passkey ceremonies, offered only with `ZAYLA_URL`.
    pub(crate) passkeys: Option<Arc<Passkeys>>,
    /// Passkey ceremonies in flight, in memory only.
    pub(crate) ceremonies: Arc<Ceremonies>,
    /// The Setup code printed at start, while the Library had no user; None
    /// when it started with one, and so printed none.
    pub(crate) setup_code: Option<Arc<str>>,
    /// Connected apps' clients, codes and access tokens, in memory only.
    pub(crate) grants: Arc<Grants>,
    /// What every handler that hashes a password goes through.
    pub(crate) password_limits: Arc<PasswordLimits>,
}

impl AppState {
    /// The state over `library`, with no `ZAYLA_URL`. A Library with no user
    /// gets a fresh Setup code.
    pub fn new(library: Library) -> Self {
        let setup_code = (!library.has_users()).then(|| zayla_core::setup::new_code().into());
        AppState {
            library: Arc::new(Mutex::new(library)),
            renderer: Arc::new(MuPdf),
            zayla_url: None,
            passkeys: None,
            ceremonies: Arc::default(),
            setup_code,
            grants: Arc::default(),
            password_limits: Arc::default(),
        }
    }

    /// The state for Zayla opened at `url`, which passkeys are bound to.
    /// `rp_name` is what the passkey prompt calls Zayla.
    pub fn with_zayla_url(mut self, url: Option<ZaylaUrl>, rp_name: &str) -> Result<Self, String> {
        self.passkeys = url
            .as_ref()
            .map(|url| Passkeys::new(url, rp_name).map(Arc::new))
            .transpose()?;
        self.zayla_url = url;
        Ok(self)
    }

    /// The Setup code this server printed, if it printed one.
    pub fn setup_code(&self) -> Option<&str> {
        self.setup_code.as_deref()
    }

    /// The Library, for as long as the guard is held.
    pub fn library(&self) -> MutexGuard<'_, Library> {
        // A handler that panicked mid-change can't leave the files half
        // written (they are written whole), so carry on with what is held.
        self.library.lock().unwrap_or_else(|e| e.into_inner())
    }
}
