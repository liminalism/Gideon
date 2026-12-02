//! Zero-database outbound statute citation resolver.
//!
//! Gideon deliberately does not bundle a 50-state statutory corpus (statutes
//! omit case-law *mens rea* elements and change across offense dates). Instead,
//! this module deterministically turns common federal and state citation text
//! into an explicit-click `https://` URL pointing to Cornell LII, official
//! state legislature portals, or Justia. Nothing ever makes a background
//! network request.

/// A resolved external statute reference ready for explicit user opening.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatuteLink {
    /// Short display label describing the target portal (for example `"Cornell LII"`).
    pub source_label: String,
    /// Verified `https://` URL.
    pub url: String,
}

/// Attempts to map a plain-text statutory citation to an external reference URL.
///
/// Returns `None` for blank strings or text that does not contain a recognizable
/// section or code token.
#[must_use]
pub fn resolve_statute_url(citation: &str) -> Option<StatuteLink> {
    let trimmed = citation.trim();
    if trimmed.is_empty() {
        return None;
    }

    if let Some(link) = try_federal_usc(trimmed) {
        return Some(link);
    }
    if let Some(link) = try_federal_cfr(trimmed) {
        return Some(link);
    }
    if let Some(link) = try_washington_rcw(trimmed) {
        return Some(link);
    }
    if let Some(link) = try_oregon_ors(trimmed) {
        return Some(link);
    }
    if let Some(link) = try_california(trimmed) {
        return Some(link);
    }
    if let Some(link) = try_indiana_ic(trimmed) {
        return Some(link);
    }
    if let Some(link) = try_new_york_penal(trimmed) {
        return Some(link);
    }
    if let Some(link) = try_virginia_code(trimmed) {
        return Some(link);
    }

    // Fallback for any citation containing digits and either `§` or a section separator.
    if trimmed.chars().any(|c| c.is_ascii_digit())
        && (trimmed.contains('§')
            || trimmed.contains('.')
            || trimmed.contains('-')
            || trimmed.contains(':'))
    {
        return Some(StatuteLink {
            source_label: "Justia Law".to_owned(),
            url: format!(
                "https://law.justia.com/search?q={}",
                percent_encode(trimmed)
            ),
        });
    }

    None
}

/// Opens a verified `https://` statute URL in the operating system's default browser.
///
/// Refuses any non-`https://` scheme so arbitrary local commands or file URLs
/// can never be launched through a citation string.
pub fn open_statute_in_browser(url: &str) -> std::io::Result<()> {
    if !url.starts_with("https://") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "only https:// statute URLs may be opened",
        ));
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        std::process::Command::new("cmd")
            .args(["/C", "start", "", url])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn()?;
        Ok(())
    }
}

fn try_federal_usc(text: &str) -> Option<StatuteLink> {
    let lower = text.to_ascii_lowercase();
    let marker = ["u.s.c.a.", "u.s.c.", "usca", "usc"]
        .into_iter()
        .find_map(|m| lower.find(m).map(|pos| (pos, m.len())))?;
    let title = extract_leading_digits(text[..marker.0].trim())?;
    let rest = &text[marker.0 + marker.1..];
    let section = extract_section_base(rest)?;
    Some(StatuteLink {
        source_label: "Cornell LII (U.S.C.)".to_owned(),
        url: format!("https://www.law.cornell.edu/uscode/text/{title}/{section}"),
    })
}

fn try_federal_cfr(text: &str) -> Option<StatuteLink> {
    let lower = text.to_ascii_lowercase();
    let marker = ["c.f.r.", "cfr"]
        .into_iter()
        .find_map(|m| lower.find(m).map(|pos| (pos, m.len())))?;
    let title = extract_leading_digits(text[..marker.0].trim())?;
    let rest = &text[marker.0 + marker.1..];
    let section = extract_section_base(rest)?;
    Some(StatuteLink {
        source_label: "Cornell LII (C.F.R.)".to_owned(),
        url: format!("https://www.law.cornell.edu/cfr/text/{title}/{section}"),
    })
}

fn try_washington_rcw(text: &str) -> Option<StatuteLink> {
    let lower = text.to_ascii_lowercase();
    let pos = lower.find("rcw")?;
    let rest = &text[pos + 3..];
    let cite = extract_section_base(rest)?;
    Some(StatuteLink {
        source_label: "WA Legislature (RCW)".to_owned(),
        url: format!("https://app.leg.wa.gov/rcw/default.aspx?cite={cite}"),
    })
}

fn try_oregon_ors(text: &str) -> Option<StatuteLink> {
    let lower = text.to_ascii_lowercase();
    let pos = lower.find("ors")?;
    let rest = &text[pos + 3..];
    let cite = extract_section_base(rest)?;
    let chapter = cite.split('.').next()?;
    if chapter.is_empty() || !chapter.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(StatuteLink {
        source_label: "OR Legislature (ORS)".to_owned(),
        url: format!("https://www.oregonlegislature.gov/bills_laws/ors/ors{chapter}.html"),
    })
}

fn try_california(text: &str) -> Option<StatuteLink> {
    let lower = text.to_ascii_lowercase();
    let (law_code, after) = if let Some(p) = lower.find("penal code") {
        ("PEN", &text[p + "penal code".len()..])
    } else if let Some(p) = lower.find("veh. code") {
        ("VEH", &text[p + "veh. code".len()..])
    } else if let Some(p) = lower.find("vehicle code") {
        ("VEH", &text[p + "vehicle code".len()..])
    } else {
        let p = lower.find("health & safety")?;
        ("HSC", &text[p + "health & safety".len()..])
    };
    if !lower.contains("cal") {
        return None;
    }
    let section = extract_section_base(after)?;
    Some(StatuteLink {
        source_label: format!("CA LegInfo ({law_code})"),
        url: format!(
            "https://leginfo.legislature.ca.gov/faces/codes_displaySection.xhtml?lawCode={law_code}&sectionNum={section}"
        ),
    })
}

fn try_indiana_ic(text: &str) -> Option<StatuteLink> {
    let lower = text.to_ascii_lowercase();
    let after = if let Some(p) = lower.find("ind. code") {
        &text[p + "ind. code".len()..]
    } else if lower.starts_with("ic ") || lower.starts_with("i.c.") {
        text.split_once(char::is_whitespace)?.1
    } else {
        return None;
    };
    let section = extract_section_base(after)?;
    let title = section.split('-').next()?;
    if title.is_empty() || !title.chars().all(|c| c.is_ascii_digit()) {
        return None;
    }
    Some(StatuteLink {
        source_label: "Indiana General Assembly (IC)".to_owned(),
        url: format!("https://iga.in.gov/laws/current/ic/titles/{title}#{section}"),
    })
}

fn try_new_york_penal(text: &str) -> Option<StatuteLink> {
    let lower = text.to_ascii_lowercase();
    let pos = lower.find("penal law")?;
    let section = extract_section_base(&text[pos + "penal law".len()..])?;
    Some(StatuteLink {
        source_label: "NY Senate (Penal Law)".to_owned(),
        url: format!("https://www.nysenate.gov/legislation/laws/PEN/{section}"),
    })
}

fn try_virginia_code(text: &str) -> Option<StatuteLink> {
    let lower = text.to_ascii_lowercase();
    let pos = lower.find("va. code")?;
    let section = extract_section_base(&text[pos + "va. code".len()..])?;
    Some(StatuteLink {
        source_label: "Virginia LIS".to_owned(),
        url: format!("https://law.lis.virginia.gov/vacode/{section}/"),
    })
}

fn extract_leading_digits(prefix: &str) -> Option<&str> {
    let token = prefix.split_whitespace().last()?;
    if !token.is_empty() && token.chars().all(|c| c.is_ascii_digit()) {
        Some(token)
    } else {
        None
    }
}

fn extract_section_base(rest: &str) -> Option<String> {
    let cleaned = rest
        .trim_start_matches(|c: char| {
            c.is_whitespace() || c == '§' || c == '.' || c == ':' || c == '#'
        })
        .trim_start_matches("sec.")
        .trim_start_matches("Sec.")
        .trim_start_matches("section")
        .trim_start_matches("Section")
        .trim_start();
    let mut out = String::new();
    for ch in cleaned.chars() {
        if ch.is_ascii_alphanumeric() || ch == '.' || ch == '-' || ch == ':' {
            out.push(ch);
        } else {
            break;
        }
    }
    let trimmed = out.trim_end_matches(['.', '-', ':']).to_owned();
    if trimmed.chars().any(|c| c.is_ascii_digit()) {
        Some(trimmed)
    } else {
        None
    }
}

fn percent_encode(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() * 2);
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(char::from(byte));
        } else if byte == b' ' {
            out.push('+');
        } else {
            use std::fmt::Write as _;
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_federal_and_state_citations_deterministically() {
        let fed = resolve_statute_url("18 U.S.C. § 922(g)(1)").expect("federal");
        assert_eq!(fed.url, "https://www.law.cornell.edu/uscode/text/18/922");

        let wa = resolve_statute_url("RCW 46.61.502").expect("rcw");
        assert_eq!(
            wa.url,
            "https://app.leg.wa.gov/rcw/default.aspx?cite=46.61.502"
        );

        let ca = resolve_statute_url("Cal. Penal Code § 245(a)(4)").expect("cal");
        assert_eq!(
            ca.url,
            "https://leginfo.legislature.ca.gov/faces/codes_displaySection.xhtml?lawCode=PEN&sectionNum=245"
        );

        let ind = resolve_statute_url("Ind. Code § 35-42-2-1").expect("indiana");
        assert_eq!(
            ind.url,
            "https://iga.in.gov/laws/current/ic/titles/35#35-42-2-1"
        );

        let fallback = resolve_statute_url("720 ILCS 5/12-3.05").expect("fallback");
        assert!(fallback.url.starts_with("https://law.justia.com/search?q="));
        assert!(resolve_statute_url("   ").is_none());
        assert!(resolve_statute_url("Misdemeanor").is_none());
    }
}
