/// A check rule: an accessibility rule, or one of the script rules
/// `MissingField` and `ShadowedFunction`. The ids are stable and appear in
/// config files and in findings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Rule {
    HeadingOrder,
    LinkText,
    ImgAlt,
    HeadingIdUnique,
    TableHeader,
    HtmlLang,
    PageTitle,
    SingleH1,
    MainLandmark,
    IdUnique,
    FormLabel,
    LinkTarget,
    RegionName,
    MissingField,
    ShadowedFunction,
}

impl Rule {
    pub const ALL: [Rule; 15] = [
        Rule::HeadingOrder,
        Rule::LinkText,
        Rule::ImgAlt,
        Rule::HeadingIdUnique,
        Rule::TableHeader,
        Rule::HtmlLang,
        Rule::PageTitle,
        Rule::SingleH1,
        Rule::MainLandmark,
        Rule::IdUnique,
        Rule::FormLabel,
        Rule::LinkTarget,
        Rule::RegionName,
        Rule::MissingField,
        Rule::ShadowedFunction,
    ];

    /// Whether `check_page` checks the rule on a finished page's HTML; the others run on the document tree. A page
    /// with every such rule off skips the HTML pass, so a rule `check_page` checks must say `true` here.
    pub fn runs_on_html(self) -> bool {
        match self {
            Rule::HtmlLang
            | Rule::PageTitle
            | Rule::SingleH1
            | Rule::MainLandmark
            | Rule::IdUnique
            | Rule::FormLabel
            | Rule::LinkTarget
            | Rule::RegionName => true,
            Rule::HeadingOrder
            | Rule::LinkText
            | Rule::ImgAlt
            | Rule::HeadingIdUnique
            | Rule::TableHeader
            | Rule::MissingField
            | Rule::ShadowedFunction => false,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Rule::HeadingOrder => "heading-order",
            Rule::LinkText => "link-text",
            Rule::ImgAlt => "img-alt",
            Rule::HeadingIdUnique => "heading-id-unique",
            Rule::TableHeader => "table-header",
            Rule::HtmlLang => "html-lang",
            Rule::PageTitle => "page-title",
            Rule::SingleH1 => "single-h1",
            Rule::MainLandmark => "main-landmark",
            Rule::IdUnique => "id-unique",
            Rule::FormLabel => "form-label",
            Rule::LinkTarget => "link-target",
            Rule::RegionName => "region-name",
            Rule::MissingField => "missing-field",
            Rule::ShadowedFunction => "shadowed-function",
        }
    }

    pub fn from_id(s: &str) -> Option<Rule> {
        Rule::ALL.into_iter().find(|rule| rule.id() == s)
    }

    /// One sentence saying what the rule checks, for docs and `--help`.
    pub fn summary(self) -> &'static str {
        match self {
            Rule::HeadingOrder => "Headings don't skip a level on the way down.",
            Rule::LinkText => "Links have text that says where they go.",
            Rule::ImgAlt => "Images have an alt attribute, which may be empty for decoration.",
            Rule::HeadingIdUnique => "No two headings on a page share an id.",
            Rule::TableHeader => "Tables have a header row or column.",
            Rule::HtmlLang => "The html element declares a language.",
            Rule::PageTitle => "The page has a non-empty title.",
            Rule::SingleH1 => "The page has exactly one h1.",
            Rule::MainLandmark => "The page has a main landmark.",
            Rule::IdUnique => "No two elements on a page share an id.",
            Rule::FormLabel => "Form controls have a label.",
            Rule::LinkTarget => "Internal links point at a page or file that is built.",
            Rule::RegionName => "Focusable regions, such as code blocks and tables, have a name.",
            Rule::MissingField => "A script reads a field that no page or data file has.",
            Rule::ShadowedFunction => {
                "A script function replaces a Reuben helper or Rhai built-in."
            }
        }
    }
}

/// The rules that are switched on. Starts with every rule on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuleSet(u16);

impl RuleSet {
    pub fn all() -> RuleSet {
        RuleSet((1 << Rule::ALL.len()) - 1)
    }

    pub fn disable(&mut self, rule: Rule) {
        self.0 &= !Self::bit(rule);
    }

    pub fn enable(&mut self, rule: Rule) {
        self.0 |= Self::bit(rule);
    }

    pub fn is_on(&self, rule: Rule) -> bool {
        self.0 & Self::bit(rule) != 0
    }

    /// Whether the HTML pass runs: some rule of it other than `region-name` is on.
    ///
    /// `region-name` rides along when the pass runs for another rule but never starts it on its own. The pass costs a
    /// second parse of every finished page, and Reuben's own focusable markup always has a name, so a site that turns
    /// every other HTML rule off keeps the fast path.
    pub fn any_html_rule(&self) -> bool {
        Rule::ALL
            .iter()
            .any(|&rule| rule.runs_on_html() && rule != Rule::RegionName && self.is_on(rule))
    }

    fn bit(rule: Rule) -> u16 {
        1 << (rule as u16)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip() {
        for rule in Rule::ALL {
            assert_eq!(Rule::from_id(rule.id()), Some(rule));
        }
        let ids: Vec<&str> = Rule::ALL.iter().map(|r| r.id()).collect();
        assert_eq!(
            ids,
            [
                "heading-order",
                "link-text",
                "img-alt",
                "heading-id-unique",
                "table-header",
                "html-lang",
                "page-title",
                "single-h1",
                "main-landmark",
                "id-unique",
                "form-label",
                "link-target",
                "region-name",
                "missing-field",
                "shadowed-function",
            ]
        );
        assert_eq!(Rule::from_id("nope"), None);
    }

    #[test]
    fn new_rules_are_not_html_rules() {
        assert!(!Rule::MissingField.runs_on_html() && !Rule::ShadowedFunction.runs_on_html());
        let rules = RuleSet::all();
        assert!(rules.is_on(Rule::MissingField));
        assert!(rules.is_on(Rule::ShadowedFunction));
    }

    #[test]
    fn ruleset_disables_one_rule() {
        let mut rules = RuleSet::all();
        rules.disable(Rule::LinkText);
        assert!(!rules.is_on(Rule::LinkText));
        assert!(rules.is_on(Rule::ImgAlt));
    }

    #[test]
    fn ruleset_enables_a_disabled_rule() {
        let mut rules = RuleSet::all();
        rules.disable(Rule::MissingField);
        rules.enable(Rule::MissingField);
        assert_eq!(rules, RuleSet::all());
    }

    #[test]
    fn any_html_rule_ignores_tree_rules() {
        let mut rules = RuleSet::all();
        for rule in Rule::ALL
            .into_iter()
            .filter(|&r| r.runs_on_html() && r != Rule::RegionName)
        {
            assert!(rules.any_html_rule());
            rules.disable(rule);
        }
        assert!(!rules.any_html_rule());
        for rule in Rule::ALL.into_iter().filter(|r| !r.runs_on_html()) {
            assert!(rules.is_on(rule));
        }
    }

    #[test]
    fn region_name_alone_does_not_start_the_html_pass() {
        let mut rules = RuleSet::all();
        for rule in Rule::ALL
            .into_iter()
            .filter(|&r| r.runs_on_html() && r != Rule::RegionName)
        {
            rules.disable(rule);
        }
        assert!(rules.is_on(Rule::RegionName));
        assert!(!rules.any_html_rule());
    }
}
