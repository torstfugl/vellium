// SPDX-License-Identifier: MIT
//! The style sheets that `@import` rules bring in. What a sheet imports is read
//! before the sheet is parsed, so a parser on another thread needs no pack.

use std::collections::BTreeMap;

use cssparser::{
    AtRuleParser, CowRcStr, ParseError, Parser, ParserState, QualifiedRuleParser, SourceLocation,
    StyleSheetParser,
};
use style::context::QuirksMode;
use style::media_queries::MediaList;
use style::parser::ParserContext;
use style::servo_arc::Arc;
use style::shared_lock::{Locked, SharedRwLock};
use style::stylesheets::import_rule::{ImportLayer, ImportSheet, ImportSupportsCondition};
use style::stylesheets::{AllowImportRules, ImportRule, Origin, Stylesheet, StylesheetLoader};
use style::values::CssUrl;
use url::Url;

use super::{control_parts, support};

/// The text of each sheet that another imports, by its address.
pub(super) type Imports = BTreeMap<Url, String>;

/// Reads what the text of a sheet imports, and what those sheets import. The
/// keys of `imports` are the sheets that are there already.
pub(super) fn collect(
    css: &str,
    base: &Url,
    read: &impl Fn(&Url) -> Option<String>,
    imports: &mut Imports,
) {
    for reference in references(css) {
        let Ok(url) = base.join(&reference) else {
            continue;
        };
        if imports.contains_key(&url) {
            continue;
        }
        if let Some(text) = read(&url) {
            imports.insert(url.clone(), text.clone());
            collect(&text, &url, read, imports);
        }
    }
}

/// The addresses in the `@import` rules of a sheet, but for those whose
/// `supports()` does not hold. Only `@charset`, `@layer` statements and other
/// imports can stand before one, so this reads no further.
pub fn references(css: &str) -> Vec<String> {
    let base = Url::parse("about:blank").expect("a valid address").into();
    let mut input = Parser::new(css);
    let mut parser = Leading {
        context: support::supports_context(&base, QuirksMode::NoQuirks),
    };
    let mut found = Vec::new();
    for rule in StyleSheetParser::new(&mut input, &mut parser) {
        match rule {
            Ok(Rule::Import(url)) => found.push(url),
            Ok(Rule::Statement) | Err(_) => {}
            Ok(Rule::Other) => break,
        }
    }
    found
}

struct Leading<'a> {
    context: ParserContext<'a>,
}

enum Rule {
    Import(String),
    Statement,
    Other,
}

impl<'i> AtRuleParser<'i> for Leading<'_> {
    type Prelude = Rule;
    type AtRule = Rule;
    type Error = ();

    fn parse_prelude(
        &mut self,
        name: CowRcStr<'i>,
        input: &mut Parser<'i>,
    ) -> Result<Rule, ParseError<()>> {
        let rule = if name.eq_ignore_ascii_case("import") {
            let url = input.expect_url_or_string()?.as_ref().to_owned();
            let (_, supports) = ImportRule::parse_layer_and_supports(input, &mut self.context);
            match supports {
                Some(it) if !support::condition_holds(&it.condition, &mut self.context) => {
                    Rule::Statement
                }
                _ => Rule::Import(url),
            }
        } else if name.eq_ignore_ascii_case("layer") || name.eq_ignore_ascii_case("charset") {
            Rule::Statement
        } else {
            Rule::Other
        };
        while input.next().is_ok() {}
        Ok(rule)
    }

    fn rule_without_block(&mut self, prelude: Rule, _: &ParserState) -> Result<Rule, ()> {
        Ok(prelude)
    }

    fn parse_block(
        &mut self,
        _: Rule,
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<Rule, ParseError<()>> {
        while input.next().is_ok() {}
        Ok(Rule::Other)
    }
}

impl<'i> QualifiedRuleParser<'i> for Leading<'_> {
    type Prelude = ();
    type QualifiedRule = Rule;
    type Error = ();

    fn parse_prelude(&mut self, input: &mut Parser<'i>) -> Result<(), ParseError<()>> {
        while input.next().is_ok() {}
        Ok(())
    }

    fn parse_block(
        &mut self,
        (): (),
        _: &ParserState,
        input: &mut Parser<'i>,
    ) -> Result<Rule, ParseError<()>> {
        while input.next().is_ok() {}
        Ok(Rule::Other)
    }
}

/// Makes the rules for the imports of one sheet. The parser of the sheet calls
/// it for each.
pub(super) struct Loader<'a> {
    pub imports: &'a Imports,
    /// The sheet and those that it was imported by, which it does not load
    /// again.
    pub around: Vec<Url>,
    pub quirks: QuirksMode,
}

impl StylesheetLoader for Loader<'_> {
    fn request_stylesheet(
        &self,
        url: CssUrl,
        source_location: SourceLocation,
        lock: &SharedRwLock,
        media: Arc<Locked<MediaList>>,
        mut supports: Option<ImportSupportsCondition>,
        layer: ImportLayer,
    ) -> Arc<Locked<ImportRule>> {
        let address = url.url().map(|url| (**url).clone());
        if let (Some(supports), Some(address)) = (&mut supports, &address) {
            let base = address.clone().into();
            let mut context = support::supports_context(&base, self.quirks);
            supports.enabled = support::condition_holds(&supports.condition, &mut context);
        }
        let stylesheet = if supports.as_ref().is_some_and(|supports| !supports.enabled) {
            ImportSheet::new_refused()
        } else {
            let found = address
                .filter(|url| !self.around.contains(url))
                .and_then(|url| Some((self.imports.get(&url)?, url)));
            // A sheet that is not there is an empty one, which keeps the media
            // of the rule.
            let (css, address) = match found {
                Some((css, url)) => (css.as_str(), url),
                None => ("", self.around[0].clone()),
            };
            let mut around = self.around.clone();
            around.push(address.clone());
            let loader = Loader {
                imports: self.imports,
                around,
                quirks: self.quirks,
            };
            ImportSheet::new(Arc::new(Stylesheet::from_str(
                &control_parts(css),
                address.into(),
                Origin::Author,
                media,
                lock.clone(),
                Some(&loader),
                None,
                self.quirks,
                AllowImportRules::Yes,
            )))
        };
        Arc::new(lock.wrap(ImportRule {
            url,
            stylesheet,
            supports,
            layer,
            source_location,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::references;

    #[test]
    fn only_rules_that_can_stand_before_an_import_are_read_over() {
        let css = "@charset 'utf-8'; /* a */ @layer base, more; @import 'a.css';
            @IMPORT url(b.css) layer(x) supports(display: grid) screen; @import url(\"c.css\");
            @import 'no.css' supports(display: nonsense);
            p { color: red } @import 'late.css';";
        assert_eq!(references(css), ["a.css", "b.css", "c.css"]);
        assert!(references("p { content: '@import \"a.css\";' }").is_empty());
        assert!(references("@layer a { } @import 'a.css';").is_empty());
    }
}
