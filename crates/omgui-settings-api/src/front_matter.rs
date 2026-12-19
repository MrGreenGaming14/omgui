use omgui_util_api::error::{Errc, Result, fail};

pub struct FrontMatter<'a> {
    pub open: &'a str,
    pub close: &'a str,
    pub crlf: bool,
    pub front: String,
    pub body: &'a str,
}

pub fn split_front_matter(text: &str) -> Result<FrontMatter<'_>> {
    let mut lines = text.split_inclusive('\n');
    let Some(open) = lines.next().filter(|l| l.trim_end() == "---") else {
        return fail(Errc::Parse, "agent file: the first line must be `---`");
    };
    let crlf = open.ends_with("\r\n");
    let (mut offset, mut front, mut close) = (open.len(), String::new(), None);
    for line in lines {
        offset += line.len();
        if line.trim_end() == "---" {
            close = Some(line);
            break;
        }
        front.push_str(line);
    }
    let Some(close) = close else {
        return fail(Errc::Parse, "agent file: the frontmatter is not closed by a `---` line");
    };
    let front = if crlf { front.replace("\r\n", "\n") } else { front };
    Ok(FrontMatter { open, close, crlf, front, body: &text[offset..] })
}
