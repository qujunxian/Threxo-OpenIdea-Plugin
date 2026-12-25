//! Threxo Zip for OpenIDEA.
//!
//! 项目视图右键：压缩为 ZIP、解压到当前目录。
//! 压缩与解压通过宿主的 `process:tar` 能力调用系统 bsdtar/libarchive，
//! 因此不需要在插件里实现二进制归档读写。

use openidea_plugin::host::{self, Command, ProcessOptions};
use openidea_plugin::{
    Error, FileKind, Invocation, NotificationLevel, Plugin, Project, Task, register_plugin,
};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// 可识别的压缩包后缀；复合后缀必须排在单后缀前面。
const ARCHIVE_EXTENSIONS: &[&str] = &[
    "tar.gz", "tar.bz2", "tar.xz", "tgz", "tbz2", "tbz", "txz", "zip", "jar", "war", "ear", "7z",
    "tar", "rar",
];

const JUNK_EXCLUDES: &[&str] = &[
    "--exclude=.DS_Store",
    "--exclude=__MACOSX",
    "--exclude=._*",
    "--exclude=Thumbs.db",
    "--exclude=desktop.ini",
];

#[derive(Default)]
pub struct Threxo;

impl Plugin for Threxo {
    fn run_command(
        &mut self,
        id: &str,
        ctx: &Invocation,
        _arg: Option<&str>,
    ) -> Result<Option<String>, Error> {
        match id {
            "compress" => compress(ctx),
            "extract" => extract(ctx),
            other => Err(Error::NotFound(format!("command {other}"))),
        }
    }
}

register_plugin!(Threxo);

// ------------------------------------------------------------------ 文案

fn is_zh() -> bool {
    host::locale().to_ascii_lowercase().starts_with("zh")
}

fn tr(zh: &str, en: &str) -> String {
    if is_zh() { zh.to_owned() } else { en.to_owned() }
}

fn fail(zh: &str, en: &str) -> Error {
    Error::Failed(tr(zh, en))
}

fn failf(zh: String, en: String) -> Error {
    Error::Failed(tr(&zh, &en))
}

// ------------------------------------------------------------------ 路径

fn ps(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default()
}

fn project_root(project: &Project) -> Result<PathBuf, Error> {
    Ok(PathBuf::from(project.root()?))
}

/// 选中的路径，去重并检查都在当前项目内。
fn selected_sources(ctx: &Invocation, root: &Path) -> Result<Vec<PathBuf>, Error> {
    let selected = ctx.selected_paths();
    if selected.is_empty() {
        return Err(fail(
            "请先在项目视图中选择文件或文件夹",
            "Select files or folders in the Project view first",
        ));
    }

    let mut paths: Vec<PathBuf> = selected.into_iter().map(PathBuf::from).collect();
    paths.sort();
    paths.dedup();
    for path in &paths {
        if !path.starts_with(root) {
            return Err(failf(
                format!("路径不在当前项目内：{}", path.display()),
                format!("Path is outside the current project: {}", path.display()),
            ));
        }
    }
    Ok(paths)
}

/// 去掉被另一个选中目录包含的子项，避免压缩出重复条目。
fn top_level_sources(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for path in paths {
        if !roots.iter().any(|root| path.starts_with(root)) {
            roots.push(path);
        }
    }
    roots
}

fn common_parent(paths: &[PathBuf]) -> Option<PathBuf> {
    let mut common = paths.first()?.parent()?.to_path_buf();
    for path in &paths[1..] {
        while !path.starts_with(&common) {
            common = common.parent()?.to_path_buf();
        }
    }
    Some(common)
}

/// `a.tar.gz` → `a`，`b.zip` → `b`；普通文件只去掉最后一个后缀。
fn archive_stem(path: &Path) -> String {
    let name = name_of(path);
    let lower = name.to_ascii_lowercase();
    for extension in ARCHIVE_EXTENSIONS {
        let suffix = format!(".{extension}");
        if lower.ends_with(&suffix) && name.len() > suffix.len() {
            return name[..name.len() - suffix.len()].to_owned();
        }
    }
    Path::new(&name)
        .file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or(name)
}

fn is_supported_archive(path: &Path) -> bool {
    let name = name_of(path).to_ascii_lowercase();
    ARCHIVE_EXTENSIONS
        .iter()
        .any(|extension| name.ends_with(&format!(".{extension}")))
}

fn unique_archive(project: &Project, parent: &Path, base: &str) -> Result<PathBuf, Error> {
    let mut candidate = parent.join(format!("{base}.zip"));
    let mut counter = 2;
    while project.exists(&ps(&candidate))? {
        candidate = parent.join(format!("{base} {counter}.zip"));
        counter += 1;
    }
    Ok(candidate)
}

fn unique_folder(project: &Project, parent: &Path, base: &str) -> Result<PathBuf, Error> {
    let mut candidate = parent.join(base);
    let mut counter = 2;
    while project.exists(&ps(&candidate))? {
        candidate = parent.join(format!("{base} {counter}"));
        counter += 1;
    }
    Ok(candidate)
}

// ------------------------------------------------------------------ 压缩

/// 传给 bsdtar 的字面操作数：`./` 锚定可避免 `@archive`、`-C` 等保留开头
/// 在创建模式下被继续解析成其他路径或选项；Unix 上保留文件名里的反斜杠等字面字符。
fn archive_operand(relative: &Path) -> String {
    let text = relative.to_string_lossy();
    #[cfg(windows)]
    let text = text.replace('\\', "/");
    format!("./{text}")
}

fn relative_operands(sources: &[PathBuf], common: &Path) -> Vec<String> {
    sources
        .iter()
        .filter_map(|source| source.strip_prefix(common).ok())
        .map(archive_operand)
        .collect()
}

fn compress_args(destination: &Path, common: &Path, operands: &[String]) -> Vec<String> {
    let mut args: Vec<String> = JUNK_EXCLUDES.iter().map(|arg| (*arg).to_owned()).collect();
    args.push("-a".to_owned());
    args.push("-c".to_owned());
    args.push("-f".to_owned());
    args.push(ps(destination));
    args.push("-C".to_owned());
    args.push(ps(common));
    // 去掉操作数的 `./` 锚点，让归档内条目名与用户选择时保持一致。
    args.push("-s".to_owned());
    args.push(",^\\./,,g".to_owned());
    args.push("-v".to_owned());
    args.push("--".to_owned());
    args.extend(operands.iter().cloned());
    args
}

fn compress(ctx: &Invocation) -> Result<Option<String>, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| fail("请先打开一个项目", "Open a project first"))?;
    let root = project_root(&project)?;
    let sources = top_level_sources(selected_sources(ctx, &root)?);
    if sources.is_empty() {
        return Err(fail("没有可压缩的文件", "Nothing to compress"));
    }

    let mut kinds = Vec::with_capacity(sources.len());
    for source in &sources {
        let stat = project.stat(&ps(source)).map_err(|error| {
            failf(
                format!("无法读取 {}：{error}", source.display()),
                format!("Cannot read {}: {error}", source.display()),
            )
        })?;
        kinds.push(stat.kind);
    }

    let parent = sources[0]
        .parent()
        .ok_or_else(|| fail("无法确定压缩包存放目录", "Cannot determine the archive directory"))?
        .to_path_buf();
    if !parent.starts_with(&root) {
        return Err(fail(
            "无法在项目外创建压缩包",
            "Cannot create the archive outside the project",
        ));
    }

    let common = common_parent(&sources)
        .ok_or_else(|| fail("无法计算压缩包内的相对路径", "Cannot compute archive paths"))?;
    if !common.starts_with(&root) {
        return Err(fail(
            "压缩包路径超出项目范围",
            "The archive paths are outside the project",
        ));
    }

    let base = if sources.len() == 1 {
        if kinds[0] == FileKind::Directory {
            name_of(&sources[0])
        } else {
            archive_stem(&sources[0])
        }
    } else {
        tr("归档", "Archive")
    };
    let base = if base.is_empty() { tr("Archive", "归档") } else { base };

    let destination = unique_archive(&project, &parent, &base)?;
    let operands = relative_operands(&sources, &common);
    if operands.is_empty() || operands.iter().any(|operand| operand == "./") {
        return Err(fail(
            "无法计算压缩包内的相对路径",
            "Cannot compute archive paths",
        ));
    }

    ensure_bsdtar(&project)?;

    let args = compress_args(&destination, &common, &operands);

    let task = host::begin_task(&tr("正在压缩为 ZIP", "Compressing to ZIP"), true);
    task.report(0, None, Some(&tr("正在准备…", "Preparing…")));
    let label = tr("正在压缩…", "Compressing…");
    let (status, tail) = run_tar(&args, &project, &task, &label)?;
    if status != 0 {
        return Err(compression_error(&tail));
    }

    let file = name_of(&destination);
    let body = tr(&format!("已生成 {file}"), &format!("Created {file}"));
    host::notify(
        NotificationLevel::Info,
        &tr("压缩完成", "Compression Complete"),
        &body,
    );
    let _ = host::select_in_project_view("project", &ps(&destination), None);
    Ok(None)
}

// ------------------------------------------------------------------ 解压

fn extract(ctx: &Invocation) -> Result<Option<String>, Error> {
    let project = ctx
        .project()
        .ok_or_else(|| fail("请先打开一个项目", "Open a project first"))?;
    let root = project_root(&project)?;
    let selected = ctx.selected_paths();
    if selected.is_empty() {
        return Err(fail(
            "请先在项目视图中选择压缩包",
            "Select archives in the Project view first",
        ));
    }

    let mut archives = Vec::new();
    for raw in selected {
        let path = PathBuf::from(&raw);
        if !path.starts_with(&root) {
            return Err(failf(
                format!("路径不在当前项目内：{}", path.display()),
                format!("Path is outside the current project: {}", path.display()),
            ));
        }
        let stat = project.stat(&raw).map_err(|error| {
            failf(
                format!("无法读取 {}：{error}", path.display()),
                format!("Cannot read {}: {error}", path.display()),
            )
        })?;
        if stat.kind != FileKind::File || !is_supported_archive(&path) {
            return Err(failf(
                format!("不支持的压缩包：{}", name_of(&path)),
                format!("Unsupported archive: {}", name_of(&path)),
            ));
        }
        archives.push(path);
    }
    archives.sort();
    archives.dedup();

    ensure_bsdtar(&project)?;

    let task = host::begin_task(&tr("正在解压", "Extracting"), true);
    let total = archives.len() as u32;

    for (index, archive) in archives.iter().enumerate() {
        let archive_name = name_of(archive);
        task.report(index as u32, Some(total), Some(&archive_name));
        let entries = list_archive(&project, archive)?;

        let mut tops = BTreeSet::new();
        let mut usable = 0usize;
        for entry in &entries {
            let entry = entry.trim().replace('\\', "/");
            if entry.is_empty() {
                continue;
            }
            if !safe_entry(&entry) {
                return Err(failf(
                    format!("压缩包内包含不安全的路径：{entry}"),
                    format!("The archive contains an unsafe path: {entry}"),
                ));
            }
            if is_aux_path(&entry) {
                continue;
            }
            usable += 1;
            if let Some(top) = entry.trim_start_matches("./").split('/').next()
                && !top.is_empty()
            {
                tops.insert(top.to_owned());
            }
        }
        if usable == 0 {
            return Err(failf(
                format!("{archive_name} 中没有可解压的文件"),
                format!("{archive_name} has no extractable files"),
            ));
        }

        let parent = archive
            .parent()
            .ok_or_else(|| {
                fail(
                    "无法确定解压目录",
                    "Cannot determine the extraction directory",
                )
            })?
            .to_path_buf();
        if !parent.starts_with(&root) {
            return Err(fail(
                "无法在项目外解压",
                "Cannot extract outside the project",
            ));
        }

        // 顶部条目任一已存在就不再合并，改为解到新的同名文件夹，绝不覆盖。
        let mut conflict = false;
        for top in &tops {
            if project.exists(&ps(&parent.join(top)))? {
                conflict = true;
                break;
            }
        }

        let stem = archive_stem(archive);
        let base = if stem.is_empty() { tr("解压结果", "Extracted") } else { stem };
        let mut args: Vec<String> = JUNK_EXCLUDES.iter().map(|arg| (*arg).to_owned()).collect();
        args.push("-x".to_owned());
        args.push("-k".to_owned());
        args.push("-f".to_owned());
        args.push(ps(archive));
        args.push("-C".to_owned());
        args.push(ps(&parent));
        args.push("--no-same-owner".to_owned());
        args.push("-v".to_owned());

        let destination = if conflict {
            let folder = unique_folder(&project, &parent, &base)?;
            args.push("-s".to_owned());
            args.push(format!(",^,{}/,", escape_transform(&name_of(&folder))));
            folder
        } else {
            parent
        };

        let label = tr("正在解压…", "Extracting…");
        let (status, tail) = run_tar(&args, &project, &task, &label)?;
        if status != 0 {
            return Err(extraction_error(&archive_name, &tail));
        }

        let body = tr(
            &format!("已解压到 {}", destination.display()),
            &format!("Extracted to {}", destination.display()),
        );
        host::notify(
            NotificationLevel::Info,
            &tr("解压完成", "Extraction Complete"),
            &body,
        );
        let _ = host::select_in_project_view("project", &ps(&destination), None);
    }

    task.report(total, Some(total), Some(&tr("完成", "Done")));
    Ok(None)
}

// ------------------------------------------------------------------ 宿主进程

/// Linux 上 `libarchive-tools` 只提供 `/usr/bin/bsdtar`，`tar` 往往仍是 GNU tar；
/// GNU tar 不认识 ZIP，直接调用会得到含糊的报错。先确认宿主批准的 `tar` 是 bsdtar。
fn ensure_bsdtar(project: &Project) -> Result<(), Error> {
    let command = Command::new("tar").arg("--version");
    let output = host::run_captured(&command, Some(project), None, None).map_err(start_error)?;
    let text = format!("{}\n{}", output.stdout, output.stderr).to_ascii_lowercase();
    if output.status == Some(0) && (text.contains("bsdtar") || text.contains("libarchive")) {
        return Ok(());
    }
    Err(fail(
        "当前的 tar 不是 bsdtar/libarchive，无法创建或读取 ZIP。请在 设置 › 插件 中把 process:tar 指定为 bsdtar，或让 PATH 中的 tar 指向 bsdtar（例如 sudo ln -sf /usr/bin/bsdtar /usr/local/bin/tar）。",
        "The `tar` on this system is not bsdtar/libarchive, so ZIP archives cannot be created or extracted. Set process:tar to bsdtar in Settings › Plugins, or make `tar` on PATH point to bsdtar (e.g. sudo ln -sf /usr/bin/bsdtar /usr/local/bin/tar).",
    ))
}

fn run_tar(
    args: &[String],
    project: &Project,
    task: &Task,
    label: &str,
) -> Result<(i32, String), Error> {
    let mut command = Command::new("tar");
    for arg in args {
        command = command.arg(arg);
    }

    let child = host::start(&command, Some(project)).map_err(start_error)?;
    // 关闭 stdin：加密压缩包等需要输入的场景直接失败，而不是让进程等待。
    let _ = child.close_stdin();
    let mut count: u32 = 0;
    let mut tail = String::new();

    loop {
        if task.is_cancelled() {
            let _ = child.kill();
            return Err(Error::Cancelled);
        }
        let chunk = child.wait(200)?;
        count = count.saturating_add(chunk.stdout.lines().count() as u32);
        for line in chunk.stderr.lines() {
            count = count.saturating_add(1);
            if tail.len() < 32_768 {
                tail.push_str(line);
                tail.push('\n');
            }
        }
        task.report(count, None, Some(label));
        if let Some(status) = chunk.status {
            return Ok((status, tail));
        }
    }
}

fn list_archive(project: &Project, archive: &Path) -> Result<Vec<String>, Error> {
    let command = Command::new("tar")
        .arg("-tf")
        .arg(&ps(archive));
    let options = ProcessOptions {
        max_output_bytes: Some(32 * 1024 * 1024),
        buffer_bytes: None,
    };
    let output = host::run_captured(&command, Some(project), None, Some(options))
        .map_err(start_error)?;
    if output.status != Some(0) {
        let detail = output
            .stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
            .to_owned();
        return Err(failf(
            format!("无法读取压缩包 {}：{detail}", name_of(archive)),
            format!("Cannot read archive {}: {detail}", name_of(archive)),
        ));
    }
    Ok(output
        .stdout
        .lines()
        .map(|line| line.trim_end_matches('\r').to_owned())
        .filter(|line| !line.is_empty())
        .collect())
}

fn start_error(error: Error) -> Error {
    match error {
        Error::Denied(capability) => failf(
            format!("缺少所需权限 {capability}，请在 设置 › 插件 中允许后重试"),
            format!("Missing permission {capability}; allow it in Settings › Plugins and retry"),
        ),
        other => other,
    }
}

fn compression_error(tail: &str) -> Error {
    let detail = first_detail(tail);
    failf(
        format!("压缩失败：{detail}"),
        format!("Compression failed: {detail}"),
    )
}

fn extraction_error(name: &str, tail: &str) -> Error {
    let detail = first_detail(tail);
    failf(
        format!("解压 {name} 失败：{detail}"),
        format!("Failed to extract {name}: {detail}"),
    )
}

fn first_detail(tail: &str) -> String {
    tail.lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("tar exited with a non-zero status")
        .to_owned()
}

// ------------------------------------------------------------------ 安全与格式

fn safe_entry(entry: &str) -> bool {
    let bytes = entry.as_bytes();
    if entry.starts_with('/') {
        return false;
    }
    if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        return false;
    }
    !entry.split('/').any(|part| part == "..")
}

fn is_aux_path(entry: &str) -> bool {
    entry.split('/').any(|part| {
        part == "__MACOSX"
            || part == ".DS_Store"
            || part.starts_with("._")
            || part == "Thumbs.db"
            || part == "desktop.ini"
    })
}

/// bsdtar `-s` 的替换串：`&`、`,` 和 `\` 需要转义。
fn escape_transform(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '\\' => out.push_str("\\\\"),
            '&' => out.push_str("\\&"),
            ',' => out.push_str("\\,"),
            other => out.push(other),
        }
    }
    out
}

// ------------------------------------------------------------------ 测试

#[cfg(test)]
mod tests {
    use super::*;
    use openidea_plugin::ProcessOutput;
    use openidea_plugin::mock::MockHost;

    #[test]
    fn archive_stems() {
        assert_eq!(archive_stem(Path::new("/p/a.tar.gz")), "a");
        assert_eq!(archive_stem(Path::new("/p/b.zip")), "b");
        assert_eq!(archive_stem(Path::new("/p/c.tgz")), "c");
        assert_eq!(archive_stem(Path::new("/p/notes.txt")), "notes");
    }

    #[test]
    fn nested_selection_keeps_the_parent() {
        let roots = top_level_sources(vec![
            PathBuf::from("/project/src"),
            PathBuf::from("/project/src/main"),
            PathBuf::from("/project/README.md"),
        ]);
        assert_eq!(
            roots,
            vec![PathBuf::from("/project/src"), PathBuf::from("/project/README.md")]
        );
    }

    #[test]
    fn common_parent_walks_up() {
        let common = common_parent(&[
            PathBuf::from("/project/a/f1.txt"),
            PathBuf::from("/project/b/f2.txt"),
        ]);
        assert_eq!(common, Some(PathBuf::from("/project")));
    }

    #[test]
    fn unsafe_entries_are_rejected() {
        assert!(safe_entry("folder/a.txt"));
        assert!(!safe_entry("../evil.txt"));
        assert!(!safe_entry("/absolute.txt"));
        assert!(!safe_entry("C:/absolute.txt"));
        assert!(!safe_entry("a/../../b"));
    }

    #[test]
    fn transform_replacement_is_escaped() {
        assert_eq!(escape_transform("a&b,c\\d"), "a\\&b\\,c\\\\d");
    }

    #[test]
    fn commands_need_a_selection() {
        let host = MockHost::install().with_capabilities(&["project.read", "process:tar"]);
        let mut plugin = Threxo;
        assert!(matches!(
            plugin.run_command("compress", &host.invocation(), None),
            Err(Error::Failed(_))
        ));
        assert!(matches!(
            plugin.run_command("extract", &host.invocation(), None),
            Err(Error::Failed(_))
        ));
    }

    #[test]
    fn extract_rejects_a_non_archive() {
        let host = MockHost::install().with_capabilities(&["project.read", "process:tar"]);
        host.on_process("tar", |_args, _stdin| {
            Ok(ProcessOutput {
                status: Some(0),
                stdout: "bsdtar 3.7.4 - libarchive 3.7.4 zlib/1.3.1\n".to_owned(),
                stderr: String::new(),
            })
        });
        host.add_file("/project/readme.txt", "hello");
        host.select_paths(&["/project/readme.txt"]);
        let mut plugin = Threxo;
        assert!(matches!(
            plugin.run_command("extract", &host.invocation(), None),
            Err(Error::Failed(_))
        ));
    }

    #[test]
    fn gnu_tar_is_rejected() {
        let host = MockHost::install().with_capabilities(&["project.read", "process:tar"]);
        host.on_process("tar", |_args, _stdin| {
            Ok(ProcessOutput {
                status: Some(0),
                stdout: "tar (GNU tar) 1.35\n".to_owned(),
                stderr: String::new(),
            })
        });
        let invocation = host.invocation();
        let project = invocation.project().expect("mock project");
        let error = ensure_bsdtar(&project).unwrap_err();
        assert!(error.to_string().contains("bsdtar"), "{error}");
    }

    #[test]
    fn bsdtar_is_accepted() {
        let host = MockHost::install().with_capabilities(&["project.read", "process:tar"]);
        host.on_process("tar", |_args, _stdin| {
            Ok(ProcessOutput {
                status: Some(0),
                stdout: "bsdtar 3.5.3 - libarchive 3.7.4 zlib/1.2.12\n".to_owned(),
                stderr: String::new(),
            })
        });
        let invocation = host.invocation();
        let project = invocation.project().expect("mock project");
        assert!(ensure_bsdtar(&project).is_ok());
    }

    fn bsdtar() -> Option<String> {
        let output = std::process::Command::new("tar")
            .arg("--version")
            .output()
            .ok()?;
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
        .to_ascii_lowercase();
        if output.status.success() && (text.contains("bsdtar") || text.contains("libarchive")) {
            Some("tar".to_owned())
        } else {
            None
        }
    }

    #[test]
    fn archive_operands_are_anchored_and_literal() {
        assert_eq!(archive_operand(Path::new("@secret.zip")), "./@secret.zip");
        assert_eq!(archive_operand(Path::new("-C")), "./-C");
        assert_eq!(
            archive_operand(Path::new("dir/normal.txt")),
            "./dir/normal.txt"
        );
        #[cfg(unix)]
        assert_eq!(
            archive_operand(Path::new("dir/a\\b.txt")),
            "./dir/a\\b.txt"
        );
    }

    #[test]
    fn reserved_operands_only_include_the_selected_files() {
        let Some(tar) = bsdtar() else { return };
        let root =
            std::env::temp_dir().join(format!("threxo-literal-operands-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();

        // 如果 bsdtar 把 @secret.zip 当作归档包含，就会把这些未选中的内容收进 ZIP。
        let outside = root.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("not-selected.txt"), "NOT SELECTED").unwrap();
        let status = std::process::Command::new(&tar)
            .args(["-a", "-c", "-f"])
            .arg(root.join("secret.zip"))
            .arg("-C")
            .arg(&outside)
            .arg("not-selected.txt")
            .status()
            .unwrap();
        assert!(status.success());

        let at_file = root.join("@secret.zip");
        std::fs::write(&at_file, "selected at").unwrap();
        let dash_dir = root.join("-C");
        std::fs::create_dir_all(&dash_dir).unwrap();
        std::fs::write(dash_dir.join("inside.txt"), "selected dash").unwrap();
        let mut sources = vec![at_file, dash_dir];
        #[cfg(unix)]
        {
            let backslash = root.join("a\\b.txt");
            std::fs::write(&backslash, "selected backslash").unwrap();
            sources.push(backslash);
        }

        let archive = root.join("out.zip");
        let operands = relative_operands(&sources, &root);
        let args = compress_args(&archive, &root, &operands);
        let output = std::process::Command::new(&tar)
            .args(&args)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "bsdtar failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let listing = std::process::Command::new(&tar)
            .arg("-tf")
            .arg(&archive)
            .output()
            .unwrap();
        assert!(listing.status.success());
        let mut entries: Vec<String> = String::from_utf8_lossy(&listing.stdout)
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect();
        entries.sort();
        let mut expected = vec![
            "@secret.zip".to_owned(),
            "-C/".to_owned(),
            "-C/inside.txt".to_owned(),
        ];
        #[cfg(unix)]
        {
            // bsdtar 列出 ZIP 时会把反斜杠显示成路径分隔符，直接检查归档里的条目名。
            expected.push("a/b.txt".to_owned());
            let bytes = std::fs::read(&archive).unwrap();
            let literal = b"a\\b.txt";
            assert!(
                bytes.windows(literal.len()).any(|window| window == literal),
                "ZIP should keep the literal backslash filename"
            );
        }
        expected.sort();
        assert_eq!(entries, expected);

        let extracted = root.join("extracted");
        std::fs::create_dir_all(&extracted).unwrap();
        let status = std::process::Command::new(&tar)
            .arg("-xf")
            .arg(&archive)
            .arg("-C")
            .arg(&extracted)
            .status()
            .unwrap();
        assert!(status.success());
        assert_eq!(
            std::fs::read_to_string(extracted.join("@secret.zip")).unwrap(),
            "selected at"
        );
        assert_eq!(
            std::fs::read_to_string(extracted.join("-C").join("inside.txt")).unwrap(),
            "selected dash"
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
