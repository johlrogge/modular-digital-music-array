//! Where a collection came from, as the playlists it writes name it.

/// The input a collection was read from. The input stage builds it; the apply stage only asks
/// it how to word the `# missing:` lines of the playlists it writes (it has no branch on the
/// input).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Origin {
    /// A rekordbox XML file, by its file name.
    Xml { file: String },
    /// A rekordbox USB stick, by its label.
    Stick { label: String },
}

impl Origin {
    /// `rekordbox xml export.xml`, `rekordbox stick DJ`: the end of a `# missing:` line.
    pub fn label(&self) -> String {
        match self {
            Self::Xml { file } => format!("rekordbox xml {file}"),
            Self::Stick { label } => format!("rekordbox stick {label}"),
        }
    }

    /// Why a playlist entry has no track at all in this input.
    pub fn absent_reason(&self) -> &'static str {
        match self {
            Self::Xml { .. } => "not in collection",
            Self::Stick { .. } => "file not on stick",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_origin_names_itself_and_says_why_an_entry_is_absent() {
        let xml = Origin::Xml {
            file: "export.xml".into(),
        };
        let stick = Origin::Stick { label: "DJ".into() };
        assert_eq!(xml.label(), "rekordbox xml export.xml");
        assert_eq!(xml.absent_reason(), "not in collection");
        assert_eq!(stick.label(), "rekordbox stick DJ");
        assert_eq!(stick.absent_reason(), "file not on stick");
    }
}
