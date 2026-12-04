//! Atomic JSON persistence for repositories, accounts, and preferences, plus
//! OS-native External Editor / External Shell detection and launchers.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::model::{ExternalEditor, ExternalShell, PersistedStore, Result};

/// Return the application data directory (e.g. `~/Library/Application Support/graft`).
pub fn app_data_dir() -> PathBuf {
    dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("graft")
}

/// Load persisted store from disk (returning default on first launch).
pub fn load_store() -> PersistedStore {
    let mut store = std::fs::read_to_string(app_data_dir().join("store.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<PersistedStore>(&raw).ok())
        .unwrap_or_else(default_store);

    for repo in &mut store.repositories {
        repo.missing = !repo.path.exists();
    }

    store
}

fn default_store() -> PersistedStore {
    let mut store = PersistedStore::default();
    store.prefs.git_user_name = crate::git_exec::get_config(None, "user.name").unwrap_or_default();
    store.prefs.git_user_email =
        crate::git_exec::get_config(None, "user.email").unwrap_or_default();
    store
}

/// Atomically save store to disk via temp file + rename.
pub fn save_store(store: &PersistedStore) -> Result<()> {
    let dir = app_data_dir();
    std::fs::create_dir_all(&dir)?;

    let tmp_path = dir.join("store.json.tmp");
    let store_path = dir.join("store.json");
    std::fs::write(&tmp_path, serde_json::to_string_pretty(store)?)?;
    #[cfg(unix)]
    {
        // The store holds account tokens, so keep it private before it becomes the live file.
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600))?;
    }
    #[cfg(windows)]
    {
        // Windows cannot rename over an existing file, so drop the old store first.
        if store_path.exists() {
            std::fs::remove_file(&store_path)?;
        }
    }
    std::fs::rename(&tmp_path, &store_path)?;

    Ok(())
}

/// Auto-detect installed code editors on the current OS (Cursor, VS Code, Zed, Xcode, etc.).
pub fn detect_external_editors() -> Vec<ExternalEditor> {
    detect_editors()
}

#[cfg(target_os = "macos")]
fn detect_editors() -> Vec<ExternalEditor> {
    struct Candidate {
        id: &'static str,
        name: &'static str,
        command: &'static str,
        app: Option<&'static str>,
        bundle_id: Option<&'static str>,
    }

    const CANDIDATES: &[Candidate] = &[
        Candidate {
            id: "cursor",
            name: "Cursor",
            command: "cursor",
            app: Some("Cursor"),
            bundle_id: Some("com.todesktop.230313mzl4w4u92"),
        },
        Candidate {
            id: "vscode",
            name: "Visual Studio Code",
            command: "code",
            app: Some("Visual Studio Code"),
            bundle_id: Some("com.microsoft.VSCode"),
        },
        Candidate {
            id: "zed",
            name: "Zed",
            command: "zed",
            app: Some("Zed"),
            bundle_id: Some("dev.zed.Zed"),
        },
        Candidate {
            id: "xcode",
            name: "Xcode",
            command: "xed",
            app: Some("Xcode"),
            bundle_id: Some("com.apple.dt.Xcode"),
        },
        Candidate {
            id: "sublime-text",
            name: "Sublime Text",
            command: "subl",
            app: Some("Sublime Text"),
            bundle_id: Some("com.sublimetext.4"),
        },
        Candidate {
            id: "nova",
            name: "Nova",
            command: "nova",
            app: Some("Nova"),
            bundle_id: Some("com.panic.Nova"),
        },
        Candidate {
            id: "windsurf",
            name: "Windsurf",
            command: "windsurf",
            app: Some("Windsurf"),
            bundle_id: Some("com.exafunction.windsurf"),
        },
        Candidate {
            id: "intellij-idea",
            name: "IntelliJ IDEA",
            command: "idea",
            app: Some("IntelliJ IDEA"),
            bundle_id: Some("com.jetbrains.intellij"),
        },
        Candidate {
            id: "webstorm",
            name: "WebStorm",
            command: "webstorm",
            app: Some("WebStorm"),
            bundle_id: Some("com.jetbrains.WebStorm"),
        },
        Candidate {
            id: "neovim",
            name: "Neovim",
            command: "nvim",
            app: None,
            bundle_id: None,
        },
    ];

    let mut editors: Vec<ExternalEditor> = CANDIDATES
        .iter()
        .filter(|candidate| {
            candidate.app.is_some_and(app_bundle_exists) || binary_on_path(candidate.command)
        })
        .map(|candidate| ExternalEditor {
            id: candidate.id.to_string(),
            name: candidate.name.to_string(),
            command: candidate.command.to_string(),
            bundle_id: candidate.bundle_id.map(str::to_string),
        })
        .collect();

    if editors.is_empty() {
        editors.push(ExternalEditor {
            id: "system".to_string(),
            name: "System Default".to_string(),
            command: "open".to_string(),
            bundle_id: None,
        });
    }

    editors
}

#[cfg(target_os = "windows")]
fn detect_editors() -> Vec<ExternalEditor> {
    struct Candidate {
        id: &'static str,
        name: &'static str,
        /// Executables checked on PATH, in launch preference order.
        binaries: &'static [&'static str],
        /// Installed executables as (environment variable, path below it).
        installs: &'static [(&'static str, &'static str)],
    }

    const CANDIDATES: &[Candidate] = &[
        Candidate {
            id: "cursor",
            name: "Cursor",
            binaries: &["cursor.cmd", "cursor.exe"],
            installs: &[("LOCALAPPDATA", r"Programs\cursor\Cursor.exe")],
        },
        Candidate {
            id: "vscode",
            name: "Visual Studio Code",
            binaries: &["code.cmd", "code.exe"],
            installs: &[
                ("LOCALAPPDATA", r"Programs\Microsoft VS Code\Code.exe"),
                ("PROGRAMFILES", r"Microsoft VS Code\Code.exe"),
            ],
        },
        Candidate {
            id: "zed",
            name: "Zed",
            binaries: &["zed.exe"],
            installs: &[],
        },
        Candidate {
            id: "sublime-text",
            name: "Sublime Text",
            binaries: &["subl.exe"],
            installs: &[("PROGRAMFILES", r"Sublime Text\subl.exe")],
        },
        Candidate {
            id: "windsurf",
            name: "Windsurf",
            binaries: &[],
            installs: &[("LOCALAPPDATA", r"Programs\Windsurf\Windsurf.exe")],
        },
        Candidate {
            id: "notepad-plus-plus",
            name: "Notepad++",
            binaries: &[],
            installs: &[("PROGRAMFILES", r"Notepad++\notepad++.exe")],
        },
        Candidate {
            id: "neovim",
            name: "Neovim",
            binaries: &["nvim.exe"],
            installs: &[],
        },
    ];

    let mut editors: Vec<ExternalEditor> = CANDIDATES
        .iter()
        .filter_map(|candidate| {
            let command = candidate
                .binaries
                .iter()
                .find(|binary| binary_on_path(binary))
                .map(|binary| binary.to_string())
                .or_else(|| installed_binary(candidate.installs))?;
            Some(ExternalEditor {
                id: candidate.id.to_string(),
                name: candidate.name.to_string(),
                command,
                bundle_id: None,
            })
        })
        .collect();

    if editors.is_empty() {
        editors.push(ExternalEditor {
            id: "system".to_string(),
            name: "Notepad".to_string(),
            command: "notepad.exe".to_string(),
            bundle_id: None,
        });
    }

    editors
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn detect_editors() -> Vec<ExternalEditor> {
    struct Candidate {
        id: &'static str,
        name: &'static str,
        /// Executables checked on PATH and snap/Flatpak export directories.
        binaries: &'static [&'static str],
        /// Flatpak application IDs that install the same editor.
        flatpak: &'static [&'static str],
    }

    const CANDIDATES: &[Candidate] = &[
        Candidate {
            id: "cursor",
            name: "Cursor",
            binaries: &["cursor"],
            flatpak: &[],
        },
        Candidate {
            id: "vscode",
            name: "Visual Studio Code",
            binaries: &["code"],
            flatpak: &["com.visualstudio.code"],
        },
        Candidate {
            id: "zed",
            name: "Zed",
            binaries: &["zed", "zeditor"],
            flatpak: &["dev.zed.Zed"],
        },
        Candidate {
            id: "sublime-text",
            name: "Sublime Text",
            binaries: &["subl"],
            flatpak: &["com.sublimetext.Three"],
        },
        Candidate {
            id: "windsurf",
            name: "Windsurf",
            binaries: &["windsurf"],
            flatpak: &[],
        },
        Candidate {
            id: "intellij-idea",
            name: "IntelliJ IDEA",
            binaries: &["idea"],
            flatpak: &[
                "com.jetbrains.IntelliJ-IDEA-Community",
                "com.jetbrains.IntelliJ-IDEA-Ultimate",
            ],
        },
        Candidate {
            id: "webstorm",
            name: "WebStorm",
            binaries: &["webstorm"],
            flatpak: &["com.jetbrains.WebStorm"],
        },
        Candidate {
            id: "neovim",
            name: "Neovim",
            binaries: &["nvim"],
            flatpak: &[],
        },
        Candidate {
            id: "gedit",
            name: "gedit",
            binaries: &["gedit"],
            flatpak: &["org.gnome.gedit"],
        },
        Candidate {
            id: "kate",
            name: "Kate",
            binaries: &["kate"],
            flatpak: &["org.kde.kate"],
        },
    ];

    let mut editors: Vec<ExternalEditor> = CANDIDATES
        .iter()
        .filter_map(|candidate| {
            let command = candidate
                .binaries
                .iter()
                .chain(candidate.flatpak.iter())
                .find_map(|binary| linux_command(binary))?;
            Some(ExternalEditor {
                id: candidate.id.to_string(),
                name: candidate.name.to_string(),
                command,
                bundle_id: None,
            })
        })
        .collect();

    if editors.is_empty() {
        editors.push(ExternalEditor {
            id: "system".to_string(),
            name: "System Default".to_string(),
            command: "xdg-open".to_string(),
            bundle_id: None,
        });
    }

    editors
}

/// Auto-detect installed terminals/shells on the current OS (Ghostty, Warp, iTerm2, Terminal, etc.).
pub fn detect_external_shells() -> Vec<ExternalShell> {
    detect_shells()
}

#[cfg(target_os = "macos")]
fn detect_shells() -> Vec<ExternalShell> {
    struct Candidate {
        id: &'static str,
        name: &'static str,
        command: &'static str,
        app: &'static str,
    }

    const CANDIDATES: &[Candidate] = &[
        Candidate {
            id: "ghostty",
            name: "Ghostty",
            command: "ghostty",
            app: "Ghostty",
        },
        Candidate {
            id: "warp",
            name: "Warp",
            command: "warp",
            app: "Warp",
        },
        Candidate {
            id: "iterm",
            name: "iTerm",
            command: "open",
            app: "iTerm",
        },
        Candidate {
            id: "wezterm",
            name: "WezTerm",
            command: "wezterm",
            app: "WezTerm",
        },
        Candidate {
            id: "kitty",
            name: "kitty",
            command: "kitty",
            app: "kitty",
        },
        Candidate {
            id: "alacritty",
            name: "Alacritty",
            command: "alacritty",
            app: "Alacritty",
        },
    ];

    let mut shells: Vec<ExternalShell> = CANDIDATES
        .iter()
        .filter(|candidate| app_bundle_exists(candidate.app))
        .map(|candidate| ExternalShell {
            id: candidate.id.to_string(),
            name: candidate.name.to_string(),
            command: candidate.command.to_string(),
        })
        .collect();

    shells.push(ExternalShell {
        id: "terminal".to_string(),
        name: "Terminal".to_string(),
        command: "open".to_string(),
    });

    shells
}

#[cfg(target_os = "windows")]
fn detect_shells() -> Vec<ExternalShell> {
    struct Candidate {
        id: &'static str,
        name: &'static str,
        command: &'static str,
        /// Installed executables as (environment variable, path below it).
        installs: &'static [(&'static str, &'static str)],
    }

    const CANDIDATES: &[Candidate] = &[
        Candidate {
            id: "windows-terminal",
            name: "Windows Terminal",
            command: "wt.exe",
            installs: &[],
        },
        Candidate {
            id: "powershell",
            name: "PowerShell 7",
            command: "pwsh.exe",
            installs: &[],
        },
        Candidate {
            id: "git-bash",
            name: "Git Bash",
            command: "git-bash.exe",
            installs: &[("PROGRAMFILES", r"Git\git-bash.exe")],
        },
        Candidate {
            id: "wezterm",
            name: "WezTerm",
            command: "wezterm.exe",
            installs: &[],
        },
        Candidate {
            id: "alacritty",
            name: "Alacritty",
            command: "alacritty.exe",
            installs: &[],
        },
    ];

    let mut shells: Vec<ExternalShell> = CANDIDATES
        .iter()
        .filter_map(|candidate| {
            let command = if binary_on_path(candidate.command) {
                Some(candidate.command.to_string())
            } else {
                installed_binary(candidate.installs)
            }?;
            Some(ExternalShell {
                id: candidate.id.to_string(),
                name: candidate.name.to_string(),
                command,
            })
        })
        .collect();

    shells.push(ExternalShell {
        id: "windows-powershell".to_string(),
        name: "Windows PowerShell".to_string(),
        command: "powershell.exe".to_string(),
    });
    shells.push(ExternalShell {
        id: "command-prompt".to_string(),
        name: "Command Prompt".to_string(),
        command: "cmd.exe".to_string(),
    });

    shells
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn detect_shells() -> Vec<ExternalShell> {
    struct Candidate {
        id: &'static str,
        name: &'static str,
        command: &'static str,
    }

    const CANDIDATES: &[Candidate] = &[
        Candidate {
            id: "ghostty",
            name: "Ghostty",
            command: "ghostty",
        },
        Candidate {
            id: "warp",
            name: "Warp",
            command: "warp-terminal",
        },
        Candidate {
            id: "kitty",
            name: "kitty",
            command: "kitty",
        },
        Candidate {
            id: "alacritty",
            name: "Alacritty",
            command: "alacritty",
        },
        Candidate {
            id: "wezterm",
            name: "WezTerm",
            command: "wezterm",
        },
        Candidate {
            id: "gnome-terminal",
            name: "GNOME Terminal",
            command: "gnome-terminal",
        },
        Candidate {
            id: "konsole",
            name: "Konsole",
            command: "konsole",
        },
        Candidate {
            id: "xfce4-terminal",
            name: "Xfce Terminal",
            command: "xfce4-terminal",
        },
        Candidate {
            id: "foot",
            name: "foot",
            command: "foot",
        },
        Candidate {
            id: "xterm",
            name: "xterm",
            command: "xterm",
        },
    ];

    CANDIDATES
        .iter()
        .filter(|candidate| binary_on_path(candidate.command))
        .map(|candidate| ExternalShell {
            id: candidate.id.to_string(),
            name: candidate.name.to_string(),
            command: candidate.command.to_string(),
        })
        .collect()
}

#[cfg(target_os = "macos")]
fn app_bundle_exists(app: &str) -> bool {
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join("Applications"));
    }

    roots
        .iter()
        .any(|root| root.join(format!("{app}.app")).exists())
}

fn binary_on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };

    std::env::split_paths(&path).any(|dir| dir.join(name).is_file())
}

#[cfg(target_os = "windows")]
fn installed_binary(installs: &[(&str, &str)]) -> Option<String> {
    installs.iter().find_map(|(root, relative)| {
        let root = std::env::var_os(root)?;
        let path = PathBuf::from(root).join(relative);
        path.is_file().then(|| path.to_string_lossy().into_owned())
    })
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn linux_command(name: &str) -> Option<String> {
    if binary_on_path(name) {
        return Some(name.to_string());
    }

    let mut roots = vec![
        PathBuf::from("/var/lib/flatpak/exports/bin"),
        PathBuf::from("/snap/bin"),
    ];
    if let Some(home) = dirs::home_dir() {
        roots.push(home.join(".local/share/flatpak/exports/bin"));
    }

    roots
        .iter()
        .map(|root| root.join(name))
        .find(|path| path.is_file())
        .map(|path| path.to_string_lossy().into_owned())
}

/// Launch a file or directory in the chosen external editor.
pub fn open_in_editor(editor: &ExternalEditor, target: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        if editor.bundle_id.is_some() || editor.name.ends_with(".app") {
            Command::new("open")
                .arg("-a")
                .arg(&editor.name)
                .arg(target)
                .spawn()?;
            return Ok(());
        }
    }

    #[cfg(target_os = "windows")]
    {
        let command = editor.command.to_ascii_lowercase();
        if command.ends_with(".cmd") || command.ends_with(".bat") {
            Command::new("cmd")
                .arg("/C")
                .arg(&editor.command)
                .arg(target)
                .spawn()?;
            return Ok(());
        }
    }

    Command::new(&editor.command).arg(target).spawn()?;
    Ok(())
}

/// Open a terminal window at `repo_path` in the chosen external shell.
pub fn open_in_shell(shell: &ExternalShell, repo_path: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        Command::new("open")
            .arg("-a")
            .arg(&shell.name)
            .arg(repo_path)
            .spawn()?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        open_in_shell_windows(shell, repo_path)
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        open_in_shell_linux(shell, repo_path)
    }
}

#[cfg(target_os = "windows")]
fn open_in_shell_windows(shell: &ExternalShell, repo_path: &Path) -> Result<()> {
    let command = Path::new(&shell.command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(shell.command.as_str())
        .to_ascii_lowercase();

    match command.as_str() {
        "wt.exe" => {
            Command::new(&shell.command)
                .arg("-d")
                .arg(repo_path)
                .spawn()?;
        }
        "git-bash.exe" => {
            Command::new(&shell.command)
                .arg(format!("--cd={}", repo_path.display()))
                .spawn()?;
        }
        "pwsh.exe" | "powershell.exe" => {
            Command::new("cmd")
                .arg("/C")
                .arg("start")
                .arg("")
                .arg(&shell.command)
                .current_dir(repo_path)
                .spawn()?;
        }
        "cmd.exe" => {
            Command::new("cmd")
                .arg("/C")
                .arg("start")
                .arg("")
                .arg("/D")
                .arg(repo_path)
                .arg("cmd")
                .spawn()?;
        }
        _ => {
            Command::new(&shell.command)
                .current_dir(repo_path)
                .spawn()?;
        }
    }

    Ok(())
}

#[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
fn open_in_shell_linux(shell: &ExternalShell, repo_path: &Path) -> Result<()> {
    let command = Path::new(&shell.command)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(shell.command.as_str());

    let mut process = Command::new(&shell.command);
    match command {
        "gnome-terminal" => {
            process.arg("--working-directory").arg(repo_path);
        }
        "konsole" => {
            process.arg("--workdir").arg(repo_path);
        }
        "kitty" => {
            process.arg("--directory").arg(repo_path);
        }
        "alacritty" | "ghostty" => {
            process.arg("--working-directory").arg(repo_path);
        }
        _ => {
            process.current_dir(repo_path);
        }
    }
    process.spawn()?;

    Ok(())
}

/// Reveal a file or directory in Finder / Explorer / file manager.
pub fn reveal_in_file_manager(target: &Path) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        let mut command = Command::new("open");
        if !target.is_dir() {
            command.arg("-R");
        }
        command.arg(target).spawn()?;
        Ok(())
    }

    #[cfg(target_os = "windows")]
    {
        let mut command = Command::new("explorer.exe");
        if target.is_dir() {
            command.arg(target);
        } else {
            command.arg(format!("/select,{}", target.display()));
        }
        command.spawn()?;
        Ok(())
    }

    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        let dir = if target.is_dir() {
            target
        } else {
            target.parent().unwrap_or(target)
        };
        Command::new("xdg-open").arg(dir).spawn()?;
        Ok(())
    }
}
