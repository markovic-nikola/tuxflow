//! Installed font families for the Settings font pickers, and the UI
//! font's application.
//!
//! The lists come from the font database iced already loaded (fontdb via
//! cosmic-text), so what a picker offers is exactly what the renderer
//! can resolve by name.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use iced::advanced::graphics::text::cosmic_text::fontdb;
use iced::advanced::graphics::text::font_system;

/// The saved value that means "whatever the system calls monospace".
pub const SYSTEM_MONOSPACE: &str = "Monospace";

/// What a picker chooses a font for. The two differ in the saved value
/// that means "the system's own" and in which families they list.
#[derive(Debug, Clone, Copy)]
pub struct Role {
    system: &'static str,
    /// List fixed-width families only; otherwise all, proportional first.
    fixed_width_only: bool,
}

/// `appearance.font_family`.
pub const TERMINAL: Role = Role {
    system: SYSTEM_MONOSPACE,
    fixed_width_only: true,
};

/// `appearance.ui_font_family`; empty is the system's sans-serif.
pub const UI: Role = Role {
    system: "",
    fixed_width_only: false,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The generic family, resolved by fontconfig.
    System,
    Installed,
    /// Saved in settings.toml but absent here. The file is synced between
    /// machines, so the name stays selectable and is never rewritten — the
    /// other machine still has the font.
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontChoice {
    /// What gets saved and handed to the renderer.
    pub family: String,
    pub kind: Kind,
}

impl fmt::Display for FontChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind {
            Kind::System if self.family.is_empty() => f.write_str("System default"),
            Kind::System => write!(f, "{} (system default)", self.family),
            Kind::Installed => f.write_str(&self.family),
            Kind::Missing => write!(f, "{} (not installed)", self.family),
        }
    }
}

/// A saved family as its picker sees it: empty means the role's system
/// family, as it always has for the terminal.
pub fn saved_family(role: Role, saved: &str) -> &str {
    match saved.trim() {
        "" => role.system,
        family => family,
    }
}

/// How many font files are read at once while warming. The reads are
/// latency-bound, so this is past what parsing alone would want.
const WARM_THREADS: usize = 16;

/// Pull into the page cache the few pages of each installed font that
/// iced's font system is about to read, and nothing else.
///
/// iced's font system opens and parses EVERY installed font file on first
/// use, one after another, before the window exists. The parse needs a
/// few tables per face, but it reads through a plain mapping, and the
/// kernel answers each fault with readahead — whole files where the
/// device's `read_ahead_kb` is large. So the first launch after a boot
/// read all 400 MB of 750 font files to learn their names: 9 s on a root
/// disk linked at USB 2.0 speed, 26 s with the desktop still starting
/// around it, and no window for any of it (2026-12-02). Later launches
/// find it all cached and take a tenth of a second.
///
/// The scan cannot be skipped or handed a cached result — it lives in
/// `iced_graphics::text::font_system`. What can be done is to run the
/// SAME parse first, over mappings with readahead off (`MADV_RANDOM`):
/// that reads only the pages the parse touches, a few megabytes in all.
/// iced's pass then faults on exactly those pages, finds them cached, and
/// a cached page triggers no readahead. Reading in parallel was tried
/// alone and bought nothing: the disk was the limit, not the queue.
///
/// The directories are fontdb's no-fontconfig list; a file outside them
/// is simply left for iced's pass to read the slow way.
pub fn warm_page_cache() {
    let mut roots = vec![
        PathBuf::from("/usr/share/fonts"),
        PathBuf::from("/usr/local/share/fonts"),
    ];
    if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
        roots.push(home.join(".fonts"));
        roots.push(home.join(".local/share/fonts"));
    }
    let mut files = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while let Some(dir) = roots.pop() {
        // Symlinked directories are followed (fontdb does); `seen` ends a
        // cycle.
        let Ok(canonical) = dir.canonicalize() else {
            continue;
        };
        if !seen.insert(canonical) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                roots.push(path);
            } else if is_font_file(&path) {
                files.push(path);
            }
        }
    }
    in_parallel(&files, |path| {
        let _ = parse_without_readahead(path);
    });
}

/// Run `work` over `items` on up to `WARM_THREADS` threads, returning
/// when all are done.
fn in_parallel<T: Sync>(items: &[T], work: impl Fn(&T) + Sync) {
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..WARM_THREADS.min(items.len()) {
            scope.spawn(|| {
                while let Some(item) =
                    items.get(next.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
                {
                    work(item);
                }
            });
        }
    });
}

/// fontdb's own parse of one file, for the page faults alone: the
/// database is thrown away.
fn parse_without_readahead(path: &Path) -> std::io::Result<()> {
    let map = map_without_readahead(path)?;
    fontdb::Database::new().load_font_source(fontdb::Source::SharedFile(
        path.to_path_buf(),
        std::sync::Arc::new(map),
    ));
    Ok(())
}

/// Map a font file so that a fault reads the page touched and no more.
fn map_without_readahead(path: &Path) -> std::io::Result<memmap2::Mmap> {
    let file = std::fs::File::open(path)?;
    // SAFETY: the mapping is read-only and private to the caller. A font
    // file rewritten underneath it could fault, which is the risk fontdb's
    // own mapping of the same file takes too.
    let map = unsafe { memmap2::Mmap::map(&file)? };
    map.advise(memmap2::Advice::Random)?;
    Ok(map)
}

/// The extensions fontdb loads from a font directory.
fn is_font_file(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        ["ttf", "ttc", "otf", "otc"]
            .iter()
            .any(|known| e.eq_ignore_ascii_case(known))
    })
}

/// What the pickers need to know about one installed family.
#[derive(Debug, Clone)]
struct Family {
    name: String,
    /// The database's fixed-pitch flag, on any of its faces.
    monospaced: bool,
    /// Has the whole basic Latin alphabet, i.e. can draw this app.
    latin: bool,
}

/// Every installed family. Read once: the database is filled at startup
/// and never rescanned, so a font installed later shows after a restart.
///
/// The Latin check opens one file per family, some 300 here. Done through
/// the database (`with_face_data`) on Settings' first open, that was the
/// cold-cache trap `warm_page_cache` describes all over again — the
/// character map is not among the pages the startup parse touches — and
/// the window froze for 2.6 s on the first open after a boot, longer on a
/// busy disk (2026-12-02). So the files are mapped here with readahead
/// off, in parallel, and the font system's lock is held only to copy the
/// face list: `preload_families` runs this beside the window's first
/// frames, which must not wait on it.
fn installed() -> &'static [Family] {
    static INSTALLED: OnceLock<Vec<Family>> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        // Per family: its fixed-pitch flag on any face, and the one face
        // that speaks for its alphabet — weights and styles share a
        // character set.
        let mut families: BTreeMap<String, (bool, fontdb::Source, u32)> = BTreeMap::new();
        {
            let mut system = font_system().write().expect("font system lock");
            for face in system.raw().db().faces() {
                let Some((name, _)) = face.families.first() else {
                    continue;
                };
                match families.get_mut(name) {
                    Some((monospaced, ..)) => *monospaced |= face.monospaced,
                    None => {
                        families.insert(
                            name.clone(),
                            (face.monospaced, face.source.clone(), face.index),
                        );
                    }
                }
            }
        }
        let families: Vec<_> = families.into_iter().collect();
        let latin: Vec<_> = families
            .iter()
            .map(|_| std::sync::atomic::AtomicBool::new(false))
            .collect();
        let indices: Vec<usize> = (0..families.len()).collect();
        in_parallel(&indices, |&i| {
            let (_, (_, source, index)) = &families[i];
            latin[i].store(
                source_covers_latin(source, *index),
                std::sync::atomic::Ordering::Relaxed,
            );
        });
        families
            .into_iter()
            .zip(latin)
            .map(|((name, (monospaced, ..)), latin)| Family {
                name,
                monospaced,
                latin: latin.into_inner(),
            })
            .collect()
    })
}

/// Build the family list in the background, so Settings opens on a list
/// that is already there. An open that comes first waits for the rest.
pub fn preload_families() {
    std::thread::spawn(|| {
        installed();
    });
}

fn source_covers_latin(source: &fontdb::Source, index: u32) -> bool {
    match source {
        fontdb::Source::Binary(data) | fontdb::Source::SharedFile(_, data) => {
            covers_latin((**data).as_ref(), index)
        }
        fontdb::Source::File(path) => {
            map_without_readahead(path).is_ok_and(|map| covers_latin(&map, index))
        }
    }
}

fn covers_latin(data: &[u8], index: u32) -> bool {
    ttf_parser::Face::parse(data, index).is_ok_and(|face| {
        ('a'..='z')
            .chain('A'..='Z')
            .all(|letter| face.glyph_index(letter).is_some())
    })
}

/// The families `role`'s picker offers, `saved` included even when this
/// machine lacks it.
pub fn choices(role: Role, saved: &str) -> Vec<FontChoice> {
    arrange(installed().iter().cloned(), role, saved)
}

/// Make `saved` the font of every piece of UI text, live.
///
/// The UI draws in iced's default font, which is the GENERIC sans-serif
/// family, and iced fixes that default when the window is created. What
/// can change at runtime is the family the generic name resolves to, so
/// this repoints it in the font database. Nothing in the app names the UI
/// family, which is also why `theme::bold()` follows without being told.
///
/// A family this machine lacks (settings.toml is synced) resolves to the
/// system's own sans-serif, not to whatever the fallback chain finds.
pub fn apply_ui_family(saved: &str) {
    static SYSTEM_SANS: OnceLock<String> = OnceLock::new();
    let mut system = font_system().write().expect("font system lock");
    let db = system.raw().db();
    let original = SYSTEM_SANS
        .get_or_init(|| db.family_name(&fontdb::Family::SansSerif).to_string())
        .as_str();
    let saved = saved_family(UI, saved);
    // The database's own spelling: a query by name is exact.
    let family = db
        .faces()
        .filter_map(|face| face.families.first())
        .find(|(name, _)| !saved.is_empty() && name.eq_ignore_ascii_case(saved))
        .map_or_else(|| original.to_string(), |(name, _)| name.clone());
    if db.family_name(&fontdb::Family::SansSerif) == family {
        return;
    }
    // `db_mut` drops cosmic-text's match cache with it.
    system.raw().db_mut().set_sans_serif_family(family);
    // Text already on screen keeps its shaping until the font system's
    // version moves, and loading a font is the only thing that moves it.
    // An empty source adds no face (fontdb logs one warning for it).
    system.load_font(Cow::Owned(Vec::new()));
}

/// Order: the system family, a missing saved family, then the installed
/// ones alphabetically. Only families that can draw Latin text are
/// offered — most of an ordinary install is per-script faces (some 190
/// Noto families here), symbols and math, none of which this UI can be
/// read in. The terminal narrows that to fixed-width families; the UI
/// lists proportional ones ahead of fixed-width ones.
///
/// "Fixed-width" is `fixed_width`'s call, not the database's flag alone,
/// which misses real terminal fonts (Noto Sans Mono, Latin Modern Mono).
/// A saved family is listed whatever it is, so a font chosen by
/// hand-editing settings.toml never shows as an empty picker.
fn arrange(
    installed: impl IntoIterator<Item = Family>,
    role: Role,
    saved: &str,
) -> Vec<FontChoice> {
    // Keyed by lowercase name: alphabetical regardless of case.
    let mut families: BTreeMap<String, Family> = installed
        .into_iter()
        // Dot-prefixed families are fontconfig's hidden system fonts.
        .filter(|family| !family.name.is_empty() && !family.name.starts_with('.'))
        .map(|family| (family.name.to_lowercase(), family))
        .collect();

    let saved = saved_family(role, saved);
    let mut choices = vec![FontChoice {
        family: role.system.to_string(),
        kind: Kind::System,
    }];
    // The generic name is the first row whatever case it was saved in, and
    // a real family of that name would be unreachable behind it anyway.
    families.remove(&role.system.to_lowercase());
    let saved_key = saved.to_lowercase();
    if !saved.eq_ignore_ascii_case(role.system) && !families.contains_key(&saved_key) {
        choices.push(FontChoice {
            family: saved.to_string(),
            kind: Kind::Missing,
        });
    }
    let (mut fixed, mut other) = (Vec::new(), Vec::new());
    for (key, family) in families {
        let is_fixed = fixed_width(&family.name, family.monospaced);
        let offered = family.latin && (is_fixed || !role.fixed_width_only);
        if offered || key == saved_key {
            if is_fixed { &mut fixed } else { &mut other }.push(family.name);
        }
    }
    // A terminal's `other` is at most the saved family.
    choices.extend(other.into_iter().chain(fixed).map(|family| FontChoice {
        family,
        kind: Kind::Installed,
    }));
    choices
}

/// Whether a family belongs in a terminal's list: the face's fixed-pitch
/// flag, corrected by the name in both directions. Nerd Fonts' plain
/// variants are terminal fonts whose wide icons cost them the flag, the
/// "Propo"/"Prop" variants of mono families are proportional by design,
/// and emoji fonts are flagged without being text fonts at all.
fn fixed_width(family: &str, flagged: bool) -> bool {
    let name = family.to_lowercase();
    let named = name.contains("mono") || name.contains("nerd font");
    (flagged || named) && !name.contains("prop") && !name.contains("emoji")
}

/// The row for the saved family. Matching ignores case so a hand-edited
/// `jetbrains mono` shows as the installed font it names, not as missing.
pub fn selected<'a>(choices: &'a [FontChoice], role: Role, saved: &str) -> Option<&'a FontChoice> {
    let saved = saved_family(role, saved);
    choices
        .iter()
        .find(|choice| choice.family.eq_ignore_ascii_case(saved))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn faces(list: &[(&str, bool)]) -> Vec<Family> {
        list.iter()
            .map(|(name, monospaced)| Family {
                name: name.to_string(),
                monospaced: *monospaced,
                latin: true,
            })
            .collect()
    }

    fn names(choices: &[FontChoice]) -> Vec<String> {
        choices.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn the_terminal_list_is_fixed_width_families_only() {
        let choices = arrange(
            faces(&[
                ("Ubuntu", false),
                ("Noto Sans Mono", false),
                ("DejaVu Sans Mono", true),
                ("DejaVu Sans Mono", true),
                ("Arial", false),
                ("Courier", true),
                (".Hidden UI", false),
            ]),
            TERMINAL,
            "",
        );
        assert_eq!(
            names(&choices),
            [
                "Monospace (system default)",
                "Courier",
                "DejaVu Sans Mono",
                "Noto Sans Mono",
            ]
        );
    }

    #[test]
    fn families_without_the_latin_alphabet_are_left_out_unless_saved() {
        let mut installed = faces(&[("Noto Sans Bengali", false), ("Symbols Mono", true)]);
        for family in &mut installed {
            family.latin = false;
        }
        installed.extend(faces(&[("Inter", false), ("Hack", true)]));

        let ui = arrange(installed.clone(), UI, "");
        assert_eq!(names(&ui), ["System default", "Inter", "Hack"]);
        let terminal = arrange(installed.clone(), TERMINAL, "");
        assert_eq!(names(&terminal), ["Monospace (system default)", "Hack"]);

        let ui = arrange(installed, UI, "Noto Sans Bengali");
        assert_eq!(
            names(&ui),
            ["System default", "Inter", "Noto Sans Bengali", "Hack"]
        );
    }

    #[test]
    fn a_saved_proportional_font_stays_in_the_terminal_list() {
        let choices = arrange(
            faces(&[("Ubuntu", false), ("Arial", false), ("Courier", true)]),
            TERMINAL,
            "ubuntu",
        );
        assert_eq!(
            names(&choices),
            ["Monospace (system default)", "Ubuntu", "Courier"]
        );
        assert_eq!(
            selected(&choices, TERMINAL, "ubuntu").unwrap().family,
            "Ubuntu"
        );
    }

    #[test]
    fn a_saved_font_missing_here_stays_selectable_under_its_own_name() {
        let choices = arrange(
            faces(&[("Courier", true)]),
            TERMINAL,
            "MesloLGL Nerd Font Mono",
        );
        assert_eq!(
            names(&choices),
            [
                "Monospace (system default)",
                "MesloLGL Nerd Font Mono (not installed)",
                "Courier",
            ]
        );
        let picked = selected(&choices, TERMINAL, "MesloLGL Nerd Font Mono").unwrap();
        assert_eq!(picked.kind, Kind::Missing);
        assert_eq!(picked.family, "MesloLGL Nerd Font Mono");
    }

    #[test]
    fn selection_ignores_case_and_empty_means_system() {
        let choices = arrange(
            faces(&[("JetBrains Mono", true)]),
            TERMINAL,
            "jetbrains mono",
        );
        assert_eq!(
            choices.len(),
            2,
            "an installed font is not listed as missing"
        );
        assert_eq!(
            selected(&choices, TERMINAL, "jetbrains mono")
                .unwrap()
                .family,
            "JetBrains Mono"
        );
        assert_eq!(selected(&choices, TERMINAL, "").unwrap().kind, Kind::System);
        assert_eq!(
            selected(&choices, TERMINAL, "monospace").unwrap().kind,
            Kind::System
        );
    }

    #[test]
    fn the_ui_list_leads_with_proportional_families_and_an_unnamed_system_row() {
        let choices = arrange(
            faces(&[("Ubuntu", false), ("Courier", true), ("Arial", false)]),
            UI,
            " ",
        );
        assert_eq!(
            names(&choices),
            ["System default", "Arial", "Ubuntu", "Courier"]
        );
        let picked = selected(&choices, UI, "").unwrap();
        assert_eq!((picked.kind, picked.family.as_str()), (Kind::System, ""));

        let choices = arrange(faces(&[("Arial", false)]), UI, "Inter");
        assert_eq!(names(&choices)[1], "Inter (not installed)");
    }

    #[test]
    fn the_name_corrects_the_fixed_pitch_flag() {
        assert!(fixed_width("Courier", true));
        assert!(fixed_width("Noto Sans Mono", false));
        assert!(fixed_width("MesloLGS Nerd Font", false));
        assert!(!fixed_width("JetBrainsMono Nerd Font Propo", false));
        assert!(!fixed_width("Latin Modern Mono Prop", true));
        assert!(!fixed_width("Noto Color Emoji", true));
        assert!(!fixed_width("Ubuntu", false));
    }
}
