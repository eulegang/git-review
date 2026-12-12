use std::{env, ffi::OsString, path::Path, process::Command};

use eyre::{Context, Result, ensure};

pub(super) fn prepare(workdir: &Path, relative_path: &Path) -> Result<Command> {
    let path = workdir.join(relative_path);
    ensure!(
        path.is_file(),
        "not a working-tree file: {}",
        relative_path.display()
    );

    let editor = ["VISUAL", "EDITOR"]
        .into_iter()
        .filter_map(env::var_os)
        .find(|value| !value.is_empty())
        .unwrap_or_else(|| "vi".into());

    let mut command = command(editor, &path);
    command.current_dir(workdir);
    Ok(command)
}

pub(super) fn open(mut command: Command) -> Result<()> {
    let status = command.status().context("failed to launch editor")?;
    ensure!(status.success(), "editor exited with {status}");
    Ok(())
}

fn command(mut editor: OsString, path: &Path) -> Command {
    // Let the shell parse editor options, but pass the filename as a separate argument.
    editor.push(" \"$@\"");
    let mut command = Command::new("sh");
    command.arg("-c").arg(editor).arg("editor").arg(path);
    command
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_resolves_files_from_the_working_tree() {
        let workdir = tempfile::tempdir().unwrap();
        let relative = Path::new("nested/file.txt");
        let path = workdir.path().join(relative);
        assert!(prepare(workdir.path(), relative).is_err());
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "contents").unwrap();

        let command = prepare(workdir.path(), relative).unwrap();
        assert_eq!(command.get_current_dir(), Some(workdir.path()));
        assert_eq!(command.get_args().last(), Some(path.as_os_str()));
    }

    #[test]
    fn editor_options_and_literal_filename() {
        let path = Path::new("/repo/a '$(echo wrong)'.rs");
        let output = command("printf 'file: %s'".into(), path).output().unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"file: /repo/a '$(echo wrong)'.rs");
    }
}
