use std::{
    env,
    ffi::{OsStr, OsString},
    path::Path,
    process::Command,
};

use eyre::{Context, Result, ensure};

#[derive(Debug, Clone, Copy)]
pub(super) enum Location {
    File,
    SelectedLine,
}

pub(super) fn prepare(
    workdir: &Path,
    relative_path: &Path,
    line: Option<usize>,
) -> Result<Command> {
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

    let mut command = command(editor, &path, line);
    command.current_dir(workdir);
    Ok(command)
}

pub(super) fn open(mut command: Command) -> Result<()> {
    let status = command.status().context("failed to launch editor")?;
    ensure!(status.success(), "editor exited with {status}");
    Ok(())
}

fn command(mut editor: OsString, path: &Path, line: Option<usize>) -> Command {
    let jump = line.filter(|_| supports_line_jump(&editor));
    // Let the shell parse editor options, but pass the line and filename as separate arguments.
    editor.push(" \"$@\"");
    let mut command = Command::new("sh");
    command.arg("-c").arg(editor).arg("editor");
    if let Some(line) = jump {
        command.arg(format!("+{line}"));
    }
    command.arg(path);
    command
}

fn supports_line_jump(editor: &OsStr) -> bool {
    editor
        .to_str()
        .and_then(|editor| shlex::Shlex::new(editor).next())
        .is_some_and(|program| {
            matches!(
                Path::new(&program).file_name().and_then(OsStr::to_str),
                Some("vim" | "nvim")
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prepare_resolves_files_from_the_working_tree() {
        let workdir = tempfile::tempdir().unwrap();
        let relative = Path::new("nested/file.txt");
        let path = workdir.path().join(relative);
        assert!(prepare(workdir.path(), relative, None).is_err());
        std::fs::create_dir(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "contents").unwrap();

        let command = prepare(workdir.path(), relative, None).unwrap();
        assert_eq!(command.get_current_dir(), Some(workdir.path()));
        assert_eq!(command.get_args().last(), Some(path.as_os_str()));
    }

    #[test]
    fn passes_line_only_to_vim_and_neovim() {
        let path = Path::new("/repo/file.rs");
        for editor in [
            "vim",
            "nvim -u NONE",
            "'/path with spaces/bin/nvim' -u NONE",
        ] {
            let command = command(editor.into(), path, Some(42));
            assert_eq!(command.get_args().nth(3), Some(OsStr::new("+42")));
            assert_eq!(command.get_args().last(), Some(path.as_os_str()));
        }
        for editor in ["vi", "nano", "code --wait", "my-nvim", "emacs nvim"] {
            let command = command(editor.into(), path, Some(42));
            assert_eq!(command.get_args().len(), 4);
            assert_eq!(command.get_args().last(), Some(path.as_os_str()));
        }
    }

    #[test]
    fn editor_options_and_literal_filename() {
        let path = Path::new("/repo/a '$(echo wrong)'.rs");
        let output = command("printf 'arg: %s\\n'".into(), path, Some(42))
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, b"arg: /repo/a '$(echo wrong)'.rs\n");
    }
}
