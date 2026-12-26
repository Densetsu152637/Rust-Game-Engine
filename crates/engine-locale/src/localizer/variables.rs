//! Compare variables without formatting a message or choosing a single plural branch.
use super::{BTreeSet, LocaleError, LocaleId, Localizer, flat_keys};
use fluent_syntax::ast::{Expression, InlineExpression, Pattern, PatternElement};

/// Direct variable references that differ from the default locale at a shared key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariableMismatch {
    /// Locale being checked.
    pub locale: LocaleId,
    /// Message value or attribute (`message.attribute`).
    pub key: String,
    /// Names omitted by this translation, sorted without the leading dollar sign.
    pub missing: Vec<String>,
    /// Names introduced by this translation, sorted without the leading dollar sign.
    pub extra: Vec<String>,
}

impl Localizer {
    /// Compare each translated pattern with the default locale, in key order.
    ///
    /// Counts direct references in all branches and call arguments. Message and
    /// term references are not expanded. Use [`Self::missing_report`] for absent keys.
    /// Intentional omissions are included so callers can review exceptions by
    /// locale, key and variable without suppressing other differences.
    ///
    /// # Errors
    ///
    /// Returns [`LocaleError::InvalidLocale`] for an invalid tag and
    /// [`LocaleError::UnknownLocale`] if either catalog is missing. The requested
    /// locale takes precedence when both catalogs are missing.
    pub fn variable_mismatches(&self, locale: &str) -> Result<Vec<VariableMismatch>, LocaleError> {
        let locale = LocaleId::parse(locale)?;
        let catalog = |id: &LocaleId| {
            self.catalogs.get(id).ok_or(LocaleError::UnknownLocale {
                locale: id.to_string(),
            })
        };
        let translation = catalog(&locale)?;
        let reference = catalog(&self.default_locale)?;
        let mut differences = Vec::new();
        for key in flat_keys(reference) {
            let (id, attr) = match key.split_once('.') {
                Some((id, attr)) => (id, Some(attr)),
                None => (key.as_str(), None),
            };
            let (Some(source), Some(target)) =
                (reference.pattern(id, attr), translation.pattern(id, attr))
            else {
                continue;
            };
            let expected = variables(source);
            let actual = variables(target);
            if expected != actual {
                differences.push(VariableMismatch {
                    locale: locale.clone(),
                    key,
                    missing: expected.difference(&actual).cloned().collect(),
                    extra: actual.difference(&expected).cloned().collect(),
                });
            }
        }
        Ok(differences)
    }
}

fn variables(pattern: &Pattern<&str>) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    visit_pattern(pattern, &mut names);
    names
}

fn visit_pattern(pattern: &Pattern<&str>, names: &mut BTreeSet<String>) {
    for element in &pattern.elements {
        if let PatternElement::Placeable { expression } = element {
            visit_expression(expression, names);
        }
    }
}

fn visit_expression(expression: &Expression<&str>, names: &mut BTreeSet<String>) {
    match expression {
        Expression::Inline(inline) => visit_inline(inline, names),
        Expression::Select { selector, variants } => {
            visit_inline(selector, names);
            for variant in variants {
                visit_pattern(&variant.value, names);
            }
        }
    }
}

fn visit_inline(inline: &InlineExpression<&str>, names: &mut BTreeSet<String>) {
    use InlineExpression::*;
    match inline {
        VariableReference { id } => {
            names.insert(id.name.to_owned());
        }
        Placeable { expression } => visit_expression(expression, names),
        FunctionReference { arguments, .. }
        | TermReference {
            arguments: Some(arguments),
            ..
        } => {
            for arg in &arguments.positional {
                visit_inline(arg, names);
            }
            for arg in &arguments.named {
                visit_inline(&arg.value, names);
            }
        }
        TermReference {
            arguments: None, ..
        }
        | MessageReference { .. }
        | NumberLiteral { .. }
        | StringLiteral { .. } => {}
    }
}
