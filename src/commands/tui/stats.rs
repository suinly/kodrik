use crate::{agent::session::TokenUsage, i18n::Language};

pub(super) fn cached_input_percent(input: u64, cached: Option<u64>) -> Option<f64> {
    cached
        .filter(|cached| input > 0 && *cached <= input)
        .map(|cached| cached as f64 / input as f64 * 100.0)
}

pub(super) fn report(
    language: Language,
    usage: Option<&TokenUsage>,
    context: Option<u64>,
    limit: Option<u64>,
    threshold: Option<u64>,
) -> String {
    let number = |value: Option<u64>| value.map_or_else(|| "—".into(), |n| n.to_string());
    let mut report = vec![
        language
            .pick("**Session tokens**", "**Токены за диалог**")
            .to_owned(),
        String::new(),
    ];
    for (en, ru, value) in [
        ("Input", "Входящие", usage.map(|usage| usage.input_tokens)),
        (
            "Output",
            "Исходящие",
            usage.and_then(|usage| usage.output_tokens),
        ),
        (
            "Cached",
            "Из кэша",
            usage.and_then(|usage| usage.cached_tokens),
        ),
        ("Total", "Всего", usage.and_then(|usage| usage.total_tokens)),
        (
            "Model calls",
            "Вызовы модели",
            usage.map(|usage| usage.requests),
        ),
    ] {
        report.push(format!("- {}: {}", language.pick(en, ru), number(value)));
    }
    if let Some(percent) =
        usage.and_then(|usage| cached_input_percent(usage.input_tokens, usage.cached_tokens))
    {
        report.push(format!(
            "- {}: {percent:.0}%",
            language.pick("Cache", "Кэш")
        ));
    }
    let mut context_display = number(context);
    if let Some(limit) = limit.filter(|limit| *limit != 0) {
        context_display.push_str(&format!(" / {limit}"));
        if let Some(context) = context {
            context_display.push_str(&format!(" · {:.0}%", context as f64 / limit as f64 * 100.0));
        }
    }
    report.push(format!(
        "- {}: {context_display}",
        language.pick("Last request context", "Контекст последнего запроса")
    ));
    if let Some(threshold) = threshold {
        report.push(format!(
            "- {}: {threshold}",
            language.pick("Compaction threshold", "Порог сжатия")
        ));
    }
    report.push(String::new());
    report.push(language.pick(
        "Cached tokens are included in input. Counts cover only this branch, excluding subagents, titles, and compaction.",
        "Токены из кэша входят во входящие. Учтена только текущая ветка, без субагентов, названий и сжатия.",
    ).into());
    if usage.is_none_or(|usage| usage.partial) {
        report.push(String::new());
        report.push(
            language
                .pick("Usage data is incomplete.", "Учёт неполный.")
                .into(),
        );
    }
    report.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_token_totals_and_context_without_treating_missing_counts_as_zero() {
        let usage = TokenUsage {
            input_tokens: 40,
            output_tokens: Some(5),
            cached_tokens: None,
            total_tokens: Some(45),
            requests: 2,
            partial: true,
        };
        let report = report(Language::Ru, Some(&usage), Some(30), Some(120), Some(100));
        assert!(report.contains("Всего: 45"));
        assert!(report.contains("Вызовы модели: 2"));
        assert!(report.contains("Из кэша: —"));
        assert!(report.contains("Контекст последнего запроса: 30 / 120 · 25%"));
        assert!(report.contains("Учёт неполный"));
    }
}
