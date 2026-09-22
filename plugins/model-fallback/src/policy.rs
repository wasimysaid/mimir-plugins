pub fn candidate_order(candidates: &[String], preferred: Option<&str>) -> Vec<String> {
    let Some(preferred) =
        preferred.filter(|preferred| candidates.iter().any(|item| item == preferred))
    else {
        return candidates.to_vec();
    };

    std::iter::once(preferred.to_string())
        .chain(
            candidates
                .iter()
                .filter(|candidate| candidate.as_str() != preferred)
                .cloned(),
        )
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidates() -> Vec<String> {
        vec!["a/model".into(), "b/model".into(), "c/model".into()]
    }

    #[test]
    fn configured_order_is_used_without_a_preference() {
        assert_eq!(candidate_order(&candidates(), None), candidates());
    }

    #[test]
    fn preferred_candidate_moves_to_the_front_without_losing_fallbacks() {
        assert_eq!(
            candidate_order(&candidates(), Some("b/model")),
            vec!["b/model", "a/model", "c/model"]
        );
    }

    #[test]
    fn stale_preference_is_ignored() {
        assert_eq!(
            candidate_order(&candidates(), Some("gone/model")),
            candidates()
        );
    }
}
