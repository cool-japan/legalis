//! Names for the output files of a batch, so that no two conversions write
//! the same file and none writes over an input.

use crate::{InteropError, InteropResult, LegalFormat};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// An input file and the directory its outputs go to.
pub(crate) type Job = (PathBuf, PathBuf);

/// How many forms [`name`] has.
const FORMS: usize = 5;

/// The output name of `input` in one of the forms, from the plainest to the
/// most specific one.
fn name(input: &Path, format: LegalFormat, form: usize) -> InteropResult<String> {
    let missing = || {
        InteropError::ValidationError(format!(
            "'{}' has no file name to derive an output name from",
            input.display()
        ))
    };
    let stem = input.file_stem().ok_or_else(missing)?.to_string_lossy();
    let file = input.file_name().ok_or_else(missing)?.to_string_lossy();
    let extension = format.extension();
    let format = format!("{format:?}").to_lowercase();
    Ok(match form {
        0 => format!("{stem}.{extension}"),
        1 => format!("{stem}.{format}.{extension}"),
        2 => format!("{file}.{extension}"),
        3 => format!("{file}.{format}.{extension}"),
        _ => {
            let path = input.as_os_str().as_encoded_bytes();
            let digest = legalis_crypto::hash::sha256(path).to_hex();
            let short = digest.get(..16).unwrap_or(&digest);
            format!("{file}.{format}.{short}.{extension}")
        }
    })
}

/// A form of `path` that is equal for two names of the same file, also on a
/// file system that ignores case.
pub(crate) fn identity(path: &Path) -> String {
    let directory = path.parent().map(|parent| {
        let parent = if parent.as_os_str().is_empty() {
            Path::new(".")
        } else {
            parent
        };
        std::fs::canonicalize(parent).unwrap_or_else(|_| parent.to_path_buf())
    });
    directory
        .unwrap_or_default()
        .join(path.file_name().unwrap_or_default())
        .to_string_lossy()
        .to_lowercase()
}

/// The output path for every input (outer list) and format (inner list).
///
/// A file is called `stem.extension` when no other output wants that name
/// and no input has it; otherwise the format, the full input name and at
/// last a digest of the input path are added for all that want it. The
/// names depend only on the arguments, not on their order.
///
/// # Errors
///
/// [`InteropError::ValidationError`] for an input without a file name.
pub(crate) fn plan(jobs: &[Job], formats: &[LegalFormat]) -> InteropResult<Vec<Vec<PathBuf>>> {
    let inputs: Vec<String> = jobs.iter().map(|(input, _)| identity(input)).collect();
    let mut directories: HashMap<&Path, String> = HashMap::new();
    for (_, directory) in jobs {
        directories
            .entry(directory)
            .or_insert_with(|| identity(&directory.join("x")));
    }
    let taken: std::collections::HashSet<&str> = inputs.iter().map(String::as_str).collect();
    let mut forms = vec![vec![0; formats.len()]; jobs.len()];
    loop {
        // Every wanted path with the first (input, format) that wants it.
        let mut wanted: HashMap<String, (usize, usize)> = HashMap::new();
        let mut clashes = std::collections::BTreeSet::new();
        for (j, (input, directory)) in jobs.iter().enumerate() {
            let directory = directories.get(directory.as_path());
            let directory = directory
                .map(|d| d.trim_end_matches('x'))
                .unwrap_or_default();
            for (f, &format) in formats.iter().enumerate() {
                let form = forms.get(j).and_then(|r| r.get(f)).copied().unwrap_or(0);
                let path = format!("{directory}{}", name(input, format, form)?.to_lowercase());
                if taken.contains(path.as_str()) {
                    clashes.insert((j, f));
                }
                if let Some(&(other, of)) = wanted.get(&path) {
                    // The same conversion listed twice is no clash.
                    let same_input = inputs.get(other) == inputs.get(j);
                    if !(same_input && formats.get(of) == Some(&format)) {
                        clashes.insert((other, of));
                        clashes.insert((j, f));
                    }
                } else {
                    wanted.insert(path, (j, f));
                }
            }
        }
        if clashes.is_empty() {
            break;
        }
        for (j, f) in clashes {
            if let Some(form) = forms.get_mut(j).and_then(|row| row.get_mut(f)) {
                *form += 1;
                if *form >= FORMS {
                    return Err(InteropError::ValidationError(format!(
                        "no free output name for '{}'",
                        jobs.get(j)
                            .map(|(p, _)| p.display().to_string())
                            .unwrap_or_default()
                    )));
                }
            }
        }
    }
    jobs.iter()
        .zip(&forms)
        .map(|((input, directory), forms)| {
            formats
                .iter()
                .zip(forms)
                .map(|(&format, &form)| Ok(directory.join(name(input, format, form)?)))
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(inputs: &[&str], formats: &[LegalFormat], dir: &str) -> Vec<Vec<String>> {
        let jobs: Vec<Job> = inputs.iter().map(|i| (i.into(), dir.into())).collect();
        plan(&jobs, formats)
            .expect("names")
            .iter()
            .map(|row| {
                row.iter()
                    .map(|p| p.file_name().expect("a name").to_string_lossy().into())
                    .collect()
            })
            .collect()
    }

    #[test]
    fn plain_names_stay_plain_and_clashes_are_resolved() {
        use LegalFormat::{AkomaNtoso, L4, LegalRuleML};
        assert_eq!(
            names(&["in/a.x", "in/b.x"], &[L4], "out"),
            [["a.l4"], ["b.l4"]]
        );
        assert_eq!(
            names(&["in/a.x"], &[AkomaNtoso, LegalRuleML], "out"),
            [["a.akomantoso.xml", "a.legalruleml.xml"]]
        );
        // Also when only the case differs.
        assert_eq!(
            names(&["in/a.x", "in/A.y"], &[L4], "out"),
            [["a.x.l4"], ["A.y.l4"]]
        );
        // The same name in two directories.
        let same = names(&["in/a.x", "on/a.x"], &[L4], "out");
        assert_ne!(same[0], same[1]);
        // Never the input itself.
        assert_eq!(names(&["in/a.l4"], &[L4], "in"), [["a.l4.l4"]]);
        // A name like the one a clash is resolved with.
        let tricky = names(&["in/a.x", "in/a.y", "in/a.x.z", "in/a.l4.z"], &[L4], "out");
        let distinct: std::collections::HashSet<_> = tricky.iter().collect();
        assert_eq!(distinct.len(), 4, "{tricky:?}");
        assert_eq!(
            names(&["in/a.x", "in/a.x"], &[L4], "out"),
            [["a.l4"], ["a.l4"]]
        );
    }

    #[test]
    fn a_path_without_a_name_is_an_error() {
        for path in ["", "/", ".."] {
            assert!(plan(&[(path.into(), "out".into())], &[LegalFormat::L4]).is_err());
        }
    }
}
