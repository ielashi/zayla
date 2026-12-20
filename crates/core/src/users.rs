//! Changing a user's file: every change to a user is written to their file
//! whole before it is held in memory, so what is held is always on disk.

use std::io;

use crate::files;
use crate::files::user::UserFile;
use crate::library::Library;

impl Library {
    /// Replace the file of the user with this id by `file`, on disk and then
    /// in memory. Fails when there is no such user.
    pub(crate) fn save_user(&mut self, id: &str, file: UserFile) -> io::Result<()> {
        let path = files::users_dir(self.root()).join(format!("{id}.yaml"));
        let user = self.users.get_mut(id).ok_or_else(|| no_user(id))?;
        files::write_yaml(&path, &file)?;
        user.file = file;
        Ok(())
    }

    /// Change the file of the user with this id with `change`, as [`Library::save_user`] does.
    pub(crate) fn change_user(
        &mut self,
        id: &str,
        change: impl FnOnce(&mut UserFile),
    ) -> io::Result<()> {
        let mut file = self.user(id).ok_or_else(|| no_user(id))?.file.clone();
        change(&mut file);
        self.save_user(id, file)
    }
}

fn no_user(id: &str) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("no user with id: {id}"))
}
