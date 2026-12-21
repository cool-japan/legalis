//! Pins how `BatchProcessor::collect_files` walks the source directory
//! (recursion, depth limit, pattern filter, files only), the only place
//! that uses `walkdir`.

use super::*;
use std::fs;

fn sorted_names(root: &Path, files: Vec<PathBuf>) -> Vec<String> {
    let mut names: Vec<String> = files
        .iter()
        .filter_map(|p| p.strip_prefix(root).ok())
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .collect();
    names.sort();
    names
}

fn make_tree() -> Result<tempfile::TempDir, std::io::Error> {
    let dir = tempfile::Builder::new()
        .prefix("legalis-interop-collect")
        .tempdir_in(std::env::temp_dir())?;
    let root = dir.path();
    fs::create_dir_all(root.join("sub").join("deep"))?;
    fs::create_dir_all(root.join("empty"))?;
    fs::write(root.join("a.catala"), "a")?;
    fs::write(root.join("b.l4"), "b")?;
    fs::write(root.join("sub").join("c.catala"), "c")?;
    fs::write(root.join("sub").join("deep").join("d.catala"), "d")?;
    Ok(dir)
}

#[test]
fn collect_files_recursive_lists_every_regular_file() -> Result<(), Box<dyn std::error::Error>> {
    let dir = make_tree()?;
    let config = BatchConfig::new(dir.path(), dir.path().join("out")).with_recursive(true);
    let files = BatchProcessor::new(config).collect_files()?;
    assert_eq!(
        sorted_names(dir.path(), files),
        vec!["a.catala", "b.l4", "sub/c.catala", "sub/deep/d.catala"]
    );
    Ok(())
}

#[test]
fn collect_files_non_recursive_stays_at_top_level() -> Result<(), Box<dyn std::error::Error>> {
    let dir = make_tree()?;
    let config = BatchConfig::new(dir.path(), dir.path().join("out")).with_recursive(false);
    let files = BatchProcessor::new(config).collect_files()?;
    assert_eq!(sorted_names(dir.path(), files), vec!["a.catala", "b.l4"]);
    Ok(())
}

#[test]
fn collect_files_applies_pattern_at_every_depth() -> Result<(), Box<dyn std::error::Error>> {
    let dir = make_tree()?;
    let config = BatchConfig::new(dir.path(), dir.path().join("out"))
        .with_recursive(true)
        .with_pattern("*.catala");
    let files = BatchProcessor::new(config).collect_files()?;
    assert_eq!(
        sorted_names(dir.path(), files),
        vec!["a.catala", "sub/c.catala", "sub/deep/d.catala"]
    );
    Ok(())
}

#[test]
fn collect_files_on_missing_directory_is_empty() -> Result<(), Box<dyn std::error::Error>> {
    let dir = make_tree()?;
    let missing = dir.path().join("does-not-exist");
    let config = BatchConfig::new(&missing, dir.path().join("out"));
    let files = BatchProcessor::new(config).collect_files()?;
    assert!(files.is_empty());
    Ok(())
}
