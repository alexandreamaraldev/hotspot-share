/// The candidate most similar to a mistyped `input`; none if it is already exact.
pub fn closest<'a>(input: &str, candidates: &'a [&str]) -> Option<&'a str> {
    if candidates.contains(&input) {
        return None;
    }
    let input = input.to_ascii_lowercase();

    candidates
        .iter()
        .map(|&candidate| {
            let distance = levenshtein(&input, candidate);
            (candidate, distance)
        })
        .filter(|(_, distance)| *distance > && *distance <= 2)
        .min_by_key(|(_, distance)| *distance)
        .map(|(candidate, _)| candidate)
}

fn levenshtein(a: &str, b: &str) -> usize {
    let mut previous: Vec<usize> = (0..=b.len()).collect();

    for (i, ca) in a.bytes().enumerate() {
        let mut current = vec![i + 1];

        for (j, cb) in b.bytes().enumerate() {
            let cost = usize::from(ca != cb);

            current.push(
                (previous[j + 1] + 1)
                    .min(current[j] + 1)
                    .min(previous[j] + cost),
            );
        }

        previous = current;
    }

    previous[b.len()]
}

#[cfg(test)]
mod tests {
    use super::closest;

    const COMMANDS: &[&str] = &["list", "start", "stop", "status", "install", "uninstall"];

    #[test]
    fn suggests_the_closest_candidate() {
        assert_eq!(closest("lst", COMMANDS), Some("list"));
        assert_eq!(closest("statsu", COMMANDS), Some("status"));
        assert_eq!(closest("LIST", COMMANDS), Some("list"));
    }

    #[test]
    fn exact_matches_are_not_suggestions() {
        for command in COMMANDS {
            assert_eq!(closest(command, COMMANDS), None);
        }
    }

    #[test]
    fn nothing_close_suggests_nothing() {
        assert_eq!(closest("banana", COMMANDS), None);
    }
}
