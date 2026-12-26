//! Strict `singleOrNull()` file selectors matching `DebridFileSelectors.kt`.
//! Ambiguous multi-candidate matches ALWAYS return `None` instead of guessing.

use fancy_regex::Regex;

use crate::models::StreamClientResolve;

const VIDEO_EXTENSIONS: &[&str] = &[
    ".mp4", ".mkv", ".webm", ".avi", ".mov", ".m4v", ".ts", ".m2ts", ".wmv", ".flv",
];

#[derive(Debug, Clone)]
pub struct TorboxTorrentFileDto {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub short_name: Option<String>,
    pub absolute_path: Option<String>,
    pub mime_type: Option<String>,
    pub size: Option<u64>,
}

impl TorboxTorrentFileDto {
    pub fn display_name(&self) -> String {
        [
            self.name.as_deref(),
            self.short_name.as_deref(),
            self.absolute_path.as_deref(),
        ]
        .into_iter()
        .flatten()
        .find(|s| !s.trim().is_empty())
        .unwrap_or("")
        .to_owned()
    }
}

#[derive(Debug, Clone)]
pub struct RealDebridTorrentFileDto {
    pub id: Option<i64>,
    pub path: Option<String>,
    pub bytes: Option<u64>,
    pub selected: Option<i32>,
}

impl RealDebridTorrentFileDto {
    pub fn display_name(&self) -> String {
        let p = self.path.as_deref().unwrap_or("");
        p.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(p).to_owned()
    }
}

#[derive(Debug, Clone)]
pub struct PremiumizeDirectDownloadFileDto {
    pub path: Option<String>,
    pub size: Option<u64>,
    pub link: Option<String>,
}

impl PremiumizeDirectDownloadFileDto {
    pub fn display_name(&self) -> String {
        let p = self.path.as_deref().unwrap_or("");
        let tail = p.rsplit('/').next().unwrap_or(p);
        let base = tail.rsplit('\\').next().unwrap_or(tail);
        if base.trim().is_empty() { p.to_owned() } else { base.to_owned() }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct TorboxFileSelector;

impl TorboxFileSelector {
    pub fn select_file<'a>(
        &self,
        files: &'a [TorboxTorrentFileDto],
        resolve: &StreamClientResolve,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Option<&'a TorboxTorrentFileDto> {
        select_debrid_file(
            files,
            resolve,
            season,
            episode,
            |f| f.display_name(),
            |f| {
                f.mime_type
                    .as_deref()
                    .is_some_and(|m| {
                        m.as_bytes()
                            .get(..6)
                            .is_some_and(|b| b.eq_ignore_ascii_case(b"video/"))
                    })
                    || has_video_extension(&f.display_name())
            },
            |f| f.size.unwrap_or(0),
        )
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct RealDebridFileSelector;

impl RealDebridFileSelector {
    pub fn select_file<'a>(
        &self,
        files: &'a [RealDebridTorrentFileDto],
        resolve: &StreamClientResolve,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Option<&'a RealDebridTorrentFileDto> {
        select_debrid_file(
            files,
            resolve,
            season,
            episode,
            |f| f.path.clone().unwrap_or_default(),
            |f| has_video_extension(&f.display_name()),
            |f| f.bytes.unwrap_or(0),
        )
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct PremiumizeDirectDownloadFileSelector;

impl PremiumizeDirectDownloadFileSelector {
    pub fn select_file<'a>(
        &self,
        files: &'a [PremiumizeDirectDownloadFileDto],
        resolve: &StreamClientResolve,
        season: Option<i32>,
        episode: Option<i32>,
    ) -> Option<&'a PremiumizeDirectDownloadFileDto> {
        select_debrid_file(
            files,
            resolve,
            season,
            episode,
            |f| f.path.clone().unwrap_or_default(),
            |f| f.link.as_deref().is_some_and(|l| !l.trim().is_empty()) && has_video_extension(&f.display_name()),
            |f| f.size.unwrap_or(0),
        )
    }
}

fn select_debrid_file<'a, T, P, I, S>(
    files: &'a [T],
    resolve: &StreamClientResolve,
    season: Option<i32>,
    episode: Option<i32>,
    path_of: P,
    is_playable: I,
    size_of: S,
) -> Option<&'a T>
where
    P: Fn(&T) -> String,
    I: Fn(&T) -> bool,
    S: Fn(&T) -> u64,
{
    let playable: Vec<&'a T> = files.iter().filter(|f| is_playable(f)).collect();
    if playable.is_empty() {
        return None;
    }

    let mut names = Vec::new();
    for raw in [
        resolve.filename.as_deref(),
        resolve
            .stream
            .as_ref()
            .and_then(|s| s.raw.as_ref())
            .and_then(|r| r.filename.as_deref()),
    ]
    .into_iter()
    .flatten()
    {
        let norm = normalize_path(raw);
        if !norm.is_empty() && !names.contains(&norm) {
            names.push(norm);
        }
    }

    for name in &names {
        let matches = matching_files(&playable, name, &path_of);
        if !matches.is_empty() {
            return single_or_null(matches);
        }
    }

    for name in &names {
        let matches = matching_release_name(&playable, name, &path_of);
        if !matches.is_empty() {
            return single_or_null(matches);
        }
    }

    let ep_regex = build_episode_pattern(season.or(resolve.season), episode.or(resolve.episode));
    if let Some(ref re) = ep_regex {
        let matches: Vec<&'a T> = playable
            .iter()
            .copied()
            .filter(|f| {
                let norm = normalize_path(&path_of(f));
                let base = basename(&norm);
                re.is_match(base).unwrap_or(false)
            })
            .collect();
        if !matches.is_empty() {
            return single_or_null(matches);
        }
    }

    // Strict semantics: if names or episode pattern were provided and didn't match, refuse guessing.
    if !names.is_empty() || ep_regex.is_some() {
        return None;
    }

    if let Some(idx) = resolve.file_idx {
        return files.get(idx).filter(|f| is_playable(f));
    }

    playable.into_iter().max_by_key(|f| size_of(f))
}

fn single_or_null<T>(mut items: Vec<T>) -> Option<T> {
    if items.len() == 1 {
        items.pop()
    } else {
        None
    }
}

fn matching_files<'a, T, P>(playable: &[&'a T], name: &str, path_of: &P) -> Vec<&'a T>
where
    P: Fn(&T) -> String,
{
    let has_slash = name.contains('/');
    for ignore_case in [false, true] {
        let matches: Vec<&'a T> = playable
            .iter()
            .copied()
            .filter(|f| {
                let fp = normalize_path(&path_of(f));
                eq_opt(&fp, name, ignore_case)
                    || (has_slash && ends_with_opt(&fp, &format!("/{name}"), ignore_case))
            })
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }

    let name_base = basename(name);
    for ignore_case in [false, true] {
        let matches: Vec<&'a T> = playable
            .iter()
            .copied()
            .filter(|f| eq_opt(basename(&normalize_path(&path_of(f))), name_base, ignore_case))
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }

    let amp_name = normalize_ampersand(name);
    let amp_has_slash = amp_name.contains('/');
    for ignore_case in [false, true] {
        let matches: Vec<&'a T> = playable
            .iter()
            .copied()
            .filter(|f| {
                let fp = normalize_ampersand(&normalize_path(&path_of(f)));
                eq_opt(&fp, &amp_name, ignore_case)
                    || (amp_has_slash && ends_with_opt(&fp, &format!("/{amp_name}"), ignore_case))
            })
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }

    let amp_base = basename(&amp_name);
    for ignore_case in [false, true] {
        let matches: Vec<&'a T> = playable
            .iter()
            .copied()
            .filter(|f| {
                let fb = normalize_ampersand(basename(&normalize_path(&path_of(f))));
                eq_opt(&fb, amp_base, ignore_case)
            })
            .collect();
        if !matches.is_empty() {
            return matches;
        }
    }

    Vec::new()
}

fn matching_release_name<'a, T, P>(playable: &[&'a T], name: &str, path_of: &P) -> Vec<&'a T>
where
    P: Fn(&T) -> String,
{
    for amp in [false, true] {
        let release = if amp {
            normalize_ampersand(name)
        } else {
            name.to_owned()
        };
        let has_slash = release.contains('/');
        for ignore_case in [false, true] {
            let matches: Vec<&'a T> = playable
                .iter()
                .copied()
                .filter(|f| {
                    let raw = remove_video_extension(&normalize_path(&path_of(f)));
                    let file = if amp { normalize_ampersand(&raw) } else { raw };
                    if has_slash {
                        eq_opt(&file, &release, ignore_case)
                            || ends_with_opt(&file, &format!("/{release}"), ignore_case)
                    } else {
                        eq_opt(basename(&file), &release, ignore_case)
                    }
                })
                .collect();
            if !matches.is_empty() {
                return matches;
            }
        }
    }
    Vec::new()
}

fn normalize_path(raw: &str) -> String {
    let replaced = raw.trim().replace('\\', "/");
    replaced.strip_prefix('/').unwrap_or(&replaced).to_owned()
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn normalize_ampersand(s: &str) -> String {
    s.replace(" & ", " and ")
}

fn remove_video_extension(s: &str) -> String {
    for ext in VIDEO_EXTENSIONS {
        if ends_with_opt(s, ext, true)
            && let Some(stem) = s.get(..s.len() - ext.len())
        {
            return stem.to_owned();
        }
    }
    s.to_owned()
}

fn has_video_extension(s: &str) -> bool {
    VIDEO_EXTENSIONS.iter().any(|ext| ends_with_opt(s, ext, true))
}

fn eq_opt(a: &str, b: &str, ignore_case: bool) -> bool {
    if ignore_case {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn ends_with_opt(s: &str, suffix: &str, ignore_case: bool) -> bool {
    if ignore_case {
        s.as_bytes()
            .len()
            .checked_sub(suffix.len())
            .and_then(|start| s.as_bytes().get(start..))
            .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix.as_bytes()))
    } else {
        s.ends_with(suffix)
    }
}

fn build_episode_pattern(season: Option<i32>, episode: Option<i32>) -> Option<Regex> {
    let (s, e) = (season?, episode?);
    Regex::new(&format!(
        r"(?i)(?<![a-z0-9])(?:s0*{s}e0*{e}|0*{s}x0*{e})(?![0-9])"
    ))
    .ok()
}
