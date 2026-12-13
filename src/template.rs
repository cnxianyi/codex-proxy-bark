use std::io::{Error, ErrorKind};

enum Part {
    Text(String),
    Account,
    Content,
    Provider,
}

pub struct Template(Vec<Part>);

impl Template {
    pub fn parse(source: &str) -> Result<Self, Error> {
        let invalid = || {
            Error::new(
                ErrorKind::InvalidInput,
                "通知模板须包含 {account_name} 和 {content}，可选 {provider}",
            )
        };
        if source.chars().count() > 512 {
            return Err(invalid());
        }
        let source = source.replace("\\n", "\n");
        let mut rest = source.as_str();
        let mut parts = Vec::new();
        let mut has_name = false;
        let mut has_content = false;
        while let Some((text, tail)) = rest.split_once('{') {
            if text.contains('}') {
                return Err(invalid());
            }
            parts.push(Part::Text(text.into()));
            let (field, tail) = tail.split_once('}').ok_or_else(invalid)?;
            parts.push(match field {
                "account_name" => {
                    has_name = true;
                    Part::Account
                }
                "content" => {
                    has_content = true;
                    Part::Content
                }
                "provider" => Part::Provider,
                _ => return Err(invalid()),
            });
            rest = tail;
        }
        if !has_name || !has_content || rest.contains('}') {
            return Err(invalid());
        }
        parts.push(Part::Text(rest.into()));
        Ok(Self(parts))
    }

    pub fn render(&self, account: &str, content: &str, provider: &str) -> String {
        let mut body = String::new();
        for part in &self.0 {
            body.push_str(match part {
                Part::Text(text) => text,
                Part::Account => account,
                Part::Content => content,
                Part::Provider => provider,
            });
        }
        if body.len() > 2048 {
            body.truncate(body.floor_char_boundary(2048 - '…'.len_utf8()));
            body.push('…');
        }
        body
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn substitutions_keep_account_names_and_content_literal() {
        let format = Template::parse(r"{account_name} [{provider}]\n{content}").unwrap();
        assert_eq!(
            format.render("A{content}", "配额 {provider}", "openai"),
            "A{content} [openai]\n配额 {provider}"
        );
        for bad in [
            "{account_name}",
            "{content}",
            "{account_name}{content}{unknown}",
            "{account_name}{content}}",
        ] {
            assert!(Template::parse(bad).is_err());
        }
    }
}
