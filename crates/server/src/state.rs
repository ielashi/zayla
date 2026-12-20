//! What every handler shares: the Library, and the renderer.

use std::sync::{Arc, Mutex, MutexGuard};

use zayla_core::Library;
use zayla_core::render::{Poppler, Renderer};

/// The app's state. The Library sits behind a lock held only briefly: a
/// handler that does slow work (running a renderer, calling a Provider)
/// copies out what it needs and lets go first.
#[derive(Clone)]
pub struct AppState {
    library: Arc<Mutex<Library>>,
    pub renderer: Arc<dyn Renderer>,
}

impl AppState {
    pub fn new(library: Library) -> Self {
        AppState {
            library: Arc::new(Mutex::new(library)),
            renderer: Arc::new(Poppler),
        }
    }

    /// The Library, for as long as the guard is held.
    pub fn library(&self) -> MutexGuard<'_, Library> {
        // A handler that panicked mid-change can't leave the files half
        // written (they are written whole), so carry on with what is held.
        self.library.lock().unwrap_or_else(|e| e.into_inner())
    }
}
