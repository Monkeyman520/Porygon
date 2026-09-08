use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileGitStatus {
    Modified,
    Added,
    Deleted,
    Renamed,
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitStatusEntry {
    pub path: PathBuf,
    pub status: FileGitStatus,
}

/// Parses NUL-delimited `git status -z` output into typed entries.
pub fn parse_status_z(bytes: &[u8]) -> Vec<GitStatusEntry> {
    let mut entries = Vec::new();
    let records: Vec<&[u8]> = bytes.split(|&b| b == 0).filter(|r| !r.is_empty()).collect();

    for record in records {
        if record.len() < 3 {
            continue;
        }

        let x = record[0] as char;
        let y = record[1] as char;
        let path_bytes = &record[3..];
        let path_str = String::from_utf8_lossy(path_bytes);

        let status = match (x, y) {
            ('?', '?') => FileGitStatus::Untracked,
            ('A', _) | (_, 'A') => FileGitStatus::Added,
            ('M', _) | (_, 'M') => FileGitStatus::Modified,
            ('D', _) | (_, 'D') => FileGitStatus::Deleted,
            ('R', _) | (_, 'R') => FileGitStatus::Renamed,
            _ => FileGitStatus::Modified,
        };

        entries.push(GitStatusEntry {
            path: PathBuf::from(path_str.as_ref()),
            status,
        });
    }

    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_parse_status_z() {
        let raw = b" M src/main.rs\0?? untracked.txt\0A  new.rs\0";
        let parsed = parse_status_z(raw);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].path, PathBuf::from("src/main.rs"));
        assert_eq!(parsed[0].status, FileGitStatus::Modified);
        assert_eq!(parsed[1].path, PathBuf::from("untracked.txt"));
        assert_eq!(parsed[1].status, FileGitStatus::Untracked);
        assert_eq!(parsed[2].path, PathBuf::from("new.rs"));
        assert_eq!(parsed[2].status, FileGitStatus::Added);
    }
}
