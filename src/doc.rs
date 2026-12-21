//! get_doc：解压 cmds_doc.zip 到系统临时目录，返回文档目录路径。

use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

/// 进程内 mutex：防并发重复解压
static EXTRACT_LOCK: Mutex<()> = Mutex::new(());

const DOC_DIR_NAME: &str = "maya_mcp_cmd_doc";
const TOP_PREFIX: &str = "cmds_doc";

pub struct DocLocation {
    pub path: PathBuf,
    pub from_cache: bool,
    pub source_zip: PathBuf,
}

/// 返回值中的文本引导
pub fn doc_message(path: &Path) -> String {
    format!(
        "文档文件保存在 {} 目录：html/ 为 1174 个官方原始页面，\
         llm_index/ 为三级索引（catalog.json 命令目录 / cards/<命令>.json 命令卡 / \
         details/<命令>.json 详情），index.json 为总索引，可直接读取。",
        path.display()
    )
}

/// 定位 zip：MAYA_MCP_DOC_ZIP 可覆盖；默认 exe 所在目录的上一级（publish/ → 仓库根）
pub fn locate_zip() -> Result<PathBuf, String> {
    if let Ok(p) = std::env::var("MAYA_MCP_DOC_ZIP")
        && !p.trim().is_empty()
    {
        return Ok(PathBuf::from(p));
    }
    let exe = std::env::current_exe().map_err(|e| format!("cannot locate executable: {e}"))?;
    let exe_dir = exe
        .parent()
        .ok_or_else(|| "executable has no parent directory".to_string())?;
    let root = exe_dir.parent().unwrap_or(exe_dir);
    Ok(root.join("cmds_doc.zip"))
}

/// 校验文件为真实 zip（魔数 PK\x03\x04）；识别未 smudge 的 Git LFS 指针
pub fn validate_zip(zip_path: &Path) -> Result<(), String> {
    let mut f = fs::File::open(zip_path)
        .map_err(|e| format!("cannot open zip {}: {e}", zip_path.display()))?;
    let mut head = [0u8; 128];
    let n = f
        .read(&mut head)
        .map_err(|e| format!("cannot read zip {}: {e}", zip_path.display()))?;
    let head = &head[..n];
    if head.starts_with(b"PK\x03\x04") {
        return Ok(());
    }
    if head.starts_with(b"version https://git-lfs.github.com/spec/") {
        return Err(format!(
            "{} is a Git LFS pointer, not the actual zip; run `git lfs pull` first",
            zip_path.display()
        ));
    }
    Err(format!("{} is not a valid zip file", zip_path.display()))
}

/// 解压到 target（剥离顶层 cmds_doc/ 前缀）；拒绝 .. 与绝对路径（zip-slip）
fn extract_zip(zip_path: &Path, target: &Path) -> Result<(), String> {
    let file = fs::File::open(zip_path)
        .map_err(|e| format!("cannot open zip {}: {e}", zip_path.display()))?;
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("cannot read zip archive: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("cannot read zip entry {i}: {e}"))?;
        let Some(rel) = entry.enclosed_name() else {
            return Err(format!(
                "unsafe path in zip: {}",
                entry.name().unwrap_or_else(|_| "<invalid name>".into())
            ));
        };
        // 剥离顶层 cmds_doc/ 前缀，使返回路径直接包含 html/、llm_index/、index.json
        let mut comps = rel.components();
        let stripped = if comps.next() == Some(Component::Normal(OsStr::new(TOP_PREFIX))) {
            comps.as_path().to_path_buf()
        } else {
            rel.clone()
        };
        if stripped.as_os_str().is_empty() {
            continue; // 顶层目录自身
        }
        let out = target.join(&stripped);
        if entry.is_dir() {
            fs::create_dir_all(&out)
                .map_err(|e| format!("cannot create dir {}: {e}", out.display()))?;
        } else {
            if let Some(parent) = out.parent() {
                fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create dir {}: {e}", parent.display()))?;
            }
            let mut buf = Vec::new();
            entry
                .read_to_end(&mut buf)
                .map_err(|e| {
                    format!(
                        "cannot read zip entry {}: {e}",
                        entry.name().unwrap_or_else(|_| "<invalid name>".into())
                    )
                })?;
            fs::write(&out, buf)
                .map_err(|e| format!("cannot write {}: {e}", out.display()))?;
        }
    }
    Ok(())
}

/// 缓存判定 + 解压就位：先解压到同级临时子目录再 rename，失败清理不留半成品
pub fn ensure_doc(zip_path: &Path, target: &Path) -> Result<DocLocation, String> {
    let _guard = EXTRACT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if target.join("index.json").is_file() {
        return Ok(DocLocation {
            path: target.to_path_buf(),
            from_cache: true,
            source_zip: zip_path.to_path_buf(),
        });
    }
    validate_zip(zip_path)?;
    let staging = target.with_file_name(format!("{DOC_DIR_NAME}.tmp.{}", std::process::id()));
    if staging.exists() {
        let _ = fs::remove_dir_all(&staging);
    }
    fs::create_dir_all(&staging).map_err(|e| format!("cannot create staging dir: {e}"))?;
    if let Err(e) = extract_zip(zip_path, &staging) {
        let _ = fs::remove_dir_all(&staging);
        return Err(e);
    }
    // target 若存在必为不含 index.json 的残留（崩溃遗留），清掉再就位
    if target.exists() {
        fs::remove_dir_all(target)
            .map_err(|e| format!("cannot remove incomplete target dir: {e}"))?;
    }
    fs::rename(&staging, target).map_err(|e| {
        let _ = fs::remove_dir_all(&staging);
        format!("cannot move extracted docs into place: {e}")
    })?;
    Ok(DocLocation {
        path: target.to_path_buf(),
        from_cache: false,
        source_zip: zip_path.to_path_buf(),
    })
}

/// get_doc 入口：定位 zip → 解压/复用 <temp>/maya_mcp_cmd_doc
pub fn get_doc() -> Result<DocLocation, String> {
    let zip_path = locate_zip()?;
    let target = std::env::temp_dir().join(DOC_DIR_NAME);
    ensure_doc(&zip_path, &target)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};
    use std::sync::atomic::{AtomicU64, Ordering};

    static SEQ: AtomicU64 = AtomicU64::new(0);

    fn test_dir(tag: &str) -> PathBuf {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!(
            "maya_mcp_doc_test_{tag}_{}_{n}",
            std::process::id()
        ))
    }

    fn write_zip(path: &Path, entries: &[(&str, &[u8])]) {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            if name.ends_with('/') {
                w.add_directory(name.trim_end_matches('/'), opts).unwrap();
            } else {
                w.start_file(*name, opts).unwrap();
                w.write_all(data).unwrap();
            }
        }
        let cursor = w.finish().unwrap();
        fs::write(path, cursor.into_inner()).unwrap();
    }

    fn fixture_zip(dir: &Path) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let zip_path = dir.join("cmds_doc.zip");
        write_zip(
            &zip_path,
            &[
                ("cmds_doc/", b""),
                ("cmds_doc/index.json", b"{\"commands\":[]}"),
                ("cmds_doc/html/polyCube.html", b"<html>polyCube</html>"),
                ("cmds_doc/llm_index/catalog.json", b"[]"),
            ],
        );
        zip_path
    }

    #[test]
    fn extract_strips_top_prefix() {
        let dir = test_dir("strip");
        let zip_path = fixture_zip(&dir);
        let target = dir.join("out");
        extract_zip(&zip_path, &target).unwrap();
        assert!(target.join("index.json").is_file());
        assert!(target.join("html/polyCube.html").is_file());
        assert!(target.join("llm_index/catalog.json").is_file());
        assert!(!target.join("cmds_doc").exists());
        assert_eq!(
            fs::read_to_string(target.join("html/polyCube.html")).unwrap(),
            "<html>polyCube</html>"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_doc_idempotent_reuse() {
        let dir = test_dir("cache");
        let zip_path = fixture_zip(&dir);
        let target = dir.join("maya_mcp_cmd_doc");
        let first = ensure_doc(&zip_path, &target).unwrap();
        assert!(!first.from_cache);
        assert_eq!(first.path, target);
        let second = ensure_doc(&zip_path, &target).unwrap();
        assert!(second.from_cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn cache_hit_without_zip() {
        let dir = test_dir("cache_nozip");
        let target = dir.join("maya_mcp_cmd_doc");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("index.json"), b"{}").unwrap();
        let loc = ensure_doc(&dir.join("missing.zip"), &target).unwrap();
        assert!(loc.from_cache);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn zip_slip_rejected() {
        let dir = test_dir("slip");
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("evil.zip");
        write_zip(&zip_path, &[("../evil.txt", b"pwned")]);
        let target = dir.join("out");
        let err = extract_zip(&zip_path, &target).unwrap_err();
        assert!(err.contains("unsafe path"), "err: {err}");
        assert!(!dir.join("evil.txt").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn lfs_pointer_detected() {
        let dir = test_dir("lfs");
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("cmds_doc.zip");
        fs::write(
            &p,
            b"version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 123\n",
        )
        .unwrap();
        let err = validate_zip(&p).unwrap_err();
        assert!(err.contains("git lfs pull"), "err: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_zip_error() {
        let dir = test_dir("missing");
        let err = validate_zip(&dir.join("nope.zip")).unwrap_err();
        assert!(err.contains("cannot open zip"), "err: {err}");
    }

    #[test]
    fn corrupt_zip_error() {
        let dir = test_dir("corrupt");
        fs::create_dir_all(&dir).unwrap();
        let p = dir.join("bad.zip");
        fs::write(&p, b"this is not a zip").unwrap();
        let err = validate_zip(&p).unwrap_err();
        assert!(err.contains("not a valid zip"), "err: {err}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ensure_doc_failure_leaves_no_target() {
        let dir = test_dir("fail");
        fs::create_dir_all(&dir).unwrap();
        let zip_path = dir.join("bad.zip");
        fs::write(&zip_path, b"garbage").unwrap();
        let target = dir.join("maya_mcp_cmd_doc");
        assert!(ensure_doc(&zip_path, &target).is_err());
        assert!(!target.exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn message_contains_path_and_guidance() {
        let p = Path::new("C:/tmp/maya_mcp_cmd_doc");
        let msg = doc_message(p);
        assert!(msg.contains("文档文件保存在"));
        assert!(msg.contains("C:/tmp/maya_mcp_cmd_doc"));
        assert!(msg.contains("llm_index/"));
        assert!(msg.contains("index.json"));
    }
}
