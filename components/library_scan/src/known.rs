//! Asking the node what it holds, a batch at a time.

use library_ipc_client::{FileIdentity, FileMatch, MAX_KNOWN_FILES};

/// Why a request for one batch failed, as the closure that made it says.
pub type RequestError = Box<dyn std::error::Error + Send + Sync>;

/// Why the scan could not be planned.
#[derive(Debug, thiserror::Error)]
pub enum PlanError {
    /// A request to the node failed.
    #[error(transparent)]
    Ask(RequestError),
    /// The node answered another number of files than it was asked about.
    #[error("the node answered {answered} files for {asked} asked")]
    AnswerLength { answered: usize, asked: usize },
}

/// What the node holds of each of `identities`, asking `ask` for at most `MAX_KNOWN_FILES`
/// at a time.
pub fn ask_known(
    identities: &[FileIdentity],
    mut ask: impl FnMut(&[FileIdentity]) -> Result<Vec<FileMatch>, RequestError>,
) -> Result<Vec<FileMatch>, PlanError> {
    let mut matches = Vec::with_capacity(identities.len());
    for batch in identities.chunks(MAX_KNOWN_FILES) {
        let answer = ask(batch).map_err(PlanError::Ask)?;
        if answer.len() != batch.len() {
            return Err(PlanError::AnswerLength {
                answered: answer.len(),
                asked: batch.len(),
            });
        }
        matches.extend(answer);
    }
    Ok(matches)
}

#[cfg(test)]
mod tests {
    use super::*;
    use library_ipc_client::{CanonicalHash, ContentHash};
    use std::error::Error;

    fn identity(n: u8) -> FileIdentity {
        FileIdentity {
            content: ContentHash::from(CanonicalHash::from_sha256([n; 32])),
            audio: None,
            pcm: None,
        }
    }

    #[test]
    fn the_node_is_asked_a_thousand_files_at_a_time_and_answers_join_in_order() {
        let asked: Vec<FileIdentity> = (0..2500).map(|i| identity((i % 250) as u8)).collect();
        let mut batches = Vec::new();
        let answers = ask_known(&asked, |batch| {
            batches.push(batch.len());
            Ok(batch.iter().map(|_| FileMatch::New).collect::<Vec<_>>())
        })
        .unwrap();
        assert_eq!(batches, vec![1000, 1000, 500]);
        assert_eq!(answers.len(), 2500);
    }

    #[test]
    fn nothing_asked_asks_nothing() {
        let answers = ask_known(&[], |_| panic!("no request")).unwrap();
        assert_eq!(answers, vec![]);
    }

    #[test]
    fn an_answer_of_the_wrong_length_is_an_error() {
        let err = ask_known(&[identity(1), identity(2)], |_| Ok(vec![FileMatch::New]))
            .unwrap_err()
            .to_string();
        assert!(err.contains("answered 1 files for 2 asked"), "{err}");
    }

    #[test]
    fn a_failing_request_fails_the_ask_with_its_own_words() {
        let err = ask_known(&[identity(1)], |_| Err("node gone".into())).unwrap_err();
        assert_eq!(err.to_string(), "node gone");
    }

    #[derive(Debug, thiserror::Error)]
    #[error("cannot reach the node")]
    struct Outer(#[source] Inner);

    #[derive(Debug, thiserror::Error)]
    #[error("socket closed")]
    struct Inner;

    #[test]
    fn a_failing_request_keeps_its_cause_for_whoever_prints_the_chain() {
        let err = ask_known(&[identity(1)], |_| Err(Box::new(Outer(Inner)))).unwrap_err();
        // the request's own words, and its cause as the source (not hidden behind a wrapper)
        assert_eq!(err.to_string(), "cannot reach the node");
        assert_eq!(err.source().unwrap().to_string(), "socket closed");
    }
}
