use std::{
    collections::{HashMap, HashSet},
    path::Path,
};

use caseless::Caseless;
use thiserror::Error;
use unicode_normalization::UnicodeNormalization;
use yaml_rust2::{
    parser::{Event, Parser},
    scanner::TScalarStyle,
    yaml::Hash,
    Yaml,
};

use crate::{read_workspace_text, Diagnostic, Level, LoadError, Task, MAX_BYTES};

const MAX_DEPTH: usize = 16;

#[derive(Debug, Error)]
pub enum MembersError {
    #[error("Đường dẫn --members rỗng.")]
    EmptyPath,
    #[error("Không thể đọc tệp YAML thông thường trong workspace.")]
    File,
    #[error("Danh bạ lớn hơn {MAX_BYTES} byte.")]
    TooLarge,
    #[error("Danh bạ không phải UTF-8 hợp lệ.")]
    InvalidUtf8,
    #[error("Danh bạ phải chứa đúng một tài liệu YAML hợp lệ, không có tag tùy chỉnh.")]
    Yaml,
    #[error("Danh bạ có khóa YAML trùng.")]
    DuplicateKey,
    #[error("Danh bạ có anchor hoặc alias YAML.")]
    AnchorOrAlias,
    #[error("Danh bạ lồng quá {MAX_DEPTH} cấp.")]
    TooDeep,
    #[error("Danh bạ cần khóa members là mapping không rỗng và đúng schema thành viên.")]
    Schema,
    #[error("ID thành viên không hợp lệ, cần dạng TV01.")]
    InvalidId,
    #[error("Tên hoặc bí danh của thành viên rỗng.")]
    BlankName,
    #[error("GitHub login của thành viên sai định dạng.")]
    InvalidLogin,
    #[error("Tên, ID, bí danh hoặc GitHub login trùng giữa các thành viên.")]
    Ambiguous,
}

impl MembersError {
    pub fn code(&self) -> &'static str {
        "MEMBERS_ERROR"
    }
}

pub fn load_members(workspace: &Path, path: &Path) -> Result<Directory, MembersError> {
    if path.as_os_str().is_empty() {
        return Err(MembersError::EmptyPath);
    }
    let text =
        read_workspace_text(workspace, path, &["yaml", "yml"]).map_err(|error| match error {
            LoadError::TooLarge => MembersError::TooLarge,
            LoadError::InvalidUtf8 => MembersError::InvalidUtf8,
            _ => MembersError::File,
        })?;
    Directory::from_text(&text)
}

fn next_event(parser: &mut Parser<impl Iterator<Item = char>>) -> Result<Event, MembersError> {
    let (event, _) = parser.next_token().map_err(|_| MembersError::Yaml)?;
    match event {
        Event::Alias(_)
        | Event::Scalar(_, _, 1.., _)
        | Event::MappingStart(1.., _)
        | Event::SequenceStart(1.., _) => Err(MembersError::AnchorOrAlias),
        Event::Scalar(_, _, _, Some(ref tag))
            if tag.handle == "tag:yaml.org,2002:" && tag.suffix == "str" =>
        {
            Ok(event)
        }
        Event::Scalar(_, _, _, Some(_))
        | Event::MappingStart(_, Some(_))
        | Event::SequenceStart(_, Some(_)) => Err(MembersError::Yaml),
        _ => Ok(event),
    }
}

fn digits(value: &str, is_digit: impl Fn(u8) -> bool) -> bool {
    !value.is_empty() && value.bytes().all(is_digit)
}

fn plain_non_string(value: &str) -> bool {
    if matches!(
        value.to_ascii_lowercase().as_str(),
        "" | "~" | "null" | "y" | "yes" | "n" | "no" | "true" | "false" | "on" | "off" | "<<" | "="
    ) {
        return true;
    }

    let number = value.strip_prefix(['+', '-']).unwrap_or(value);
    if matches!(number.to_ascii_lowercase().as_str(), ".inf" | ".nan") {
        return true;
    }
    for (prefix, radix) in [("0b", 2), ("0o", 8), ("0x", 16)] {
        if number.strip_prefix(prefix).is_some_and(|tail| {
            digits(tail, |byte| {
                byte == b'_' || char::from(byte).is_digit(radix)
            })
        }) {
            return true;
        }
    }

    let decimal = |byte: u8| byte.is_ascii_digit() || byte == b'_';
    let integer = |part: &str| {
        part.as_bytes().first().is_some_and(u8::is_ascii_digit) && digits(part, decimal)
    };
    let (mantissa, exponent) = number
        .split_once(['e', 'E'])
        .map_or((number, None), |(head, tail)| (head, Some(tail)));
    if exponent.is_none_or(|tail| {
        digits(tail.strip_prefix(['+', '-']).unwrap_or(tail), |byte| {
            byte.is_ascii_digit()
        })
    }) {
        if let Some((whole, fraction)) = mantissa.split_once('.') {
            if (integer(whole)
                || (whole.is_empty()
                    && fraction.as_bytes().first().is_some_and(u8::is_ascii_digit)))
                && fraction.bytes().all(decimal)
            {
                return true;
            }
        } else if integer(mantissa) {
            return true;
        }
    }

    if let Some((head, tail)) = number.split_once(':') {
        let (groups, fraction) = tail
            .split_once('.')
            .map_or((tail, ""), |(groups, fraction)| (groups, fraction));
        if integer(head)
            && fraction.bytes().all(decimal)
            && groups
                .split(':')
                .all(|group| matches!(group.as_bytes(), [b'0'..=b'9'] | [b'0'..=b'5', b'0'..=b'9']))
        {
            return true;
        }
    }

    // Chặn cả ngày sai lịch và dạng datetime giống timestamp.
    let (date, time) = value
        .split_once(['T', 't', ' ', '\t'])
        .map_or((value, None), |(date, time)| (date, Some(time)));
    let mut date_parts = date.split('-');
    let lengths = if time.is_some() {
        [4..=4, 1..=2, 1..=2]
    } else {
        [4..=4, 2..=2, 2..=2]
    };
    lengths.into_iter().all(|length| {
        date_parts.next().is_some_and(|part| {
            length.contains(&part.len()) && digits(part, |byte| byte.is_ascii_digit())
        })
    }) && date_parts.next().is_none()
        && time.is_none_or(|time| {
            time.trim_start()
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_digit)
                && time.contains(':')
        })
}

fn unsafe_identity_char(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{feff}')
}

fn read_node(
    parser: &mut Parser<impl Iterator<Item = char>>,
    event: Event,
    depth: usize,
) -> Result<Yaml, MembersError> {
    if depth > MAX_DEPTH {
        return Err(MembersError::TooDeep);
    }
    match event {
        Event::Scalar(value, style, _, _) => {
            if value.chars().any(unsafe_identity_char) {
                return Err(MembersError::Yaml);
            }
            if matches!(style, TScalarStyle::Literal | TScalarStyle::Folded)
                || (style == TScalarStyle::Plain && plain_non_string(&value))
            {
                return Ok(Yaml::Null);
            }
            Ok(Yaml::String(value))
        }
        Event::MappingStart(_, _) => {
            let mut map = Hash::new();
            loop {
                let event = next_event(parser)?;
                if event == Event::MappingEnd {
                    break;
                }
                let key = read_node(parser, event, depth + 1)?;
                if !matches!(key, Yaml::String(_)) {
                    return Err(MembersError::Schema);
                }
                if map.contains_key(&key) {
                    return Err(MembersError::DuplicateKey);
                }
                let event = next_event(parser)?;
                map.insert(key, read_node(parser, event, depth + 1)?);
            }
            Ok(Yaml::Hash(map))
        }
        Event::SequenceStart(_, _) => {
            let mut list = Vec::new();
            loop {
                let event = next_event(parser)?;
                if event == Event::SequenceEnd {
                    break;
                }
                list.push(read_node(parser, event, depth + 1)?);
            }
            Ok(Yaml::Array(list))
        }
        _ => Err(MembersError::Yaml),
    }
}

fn identity_space(c: char) -> bool {
    c.is_whitespace() || matches!(c, '\x1c'..='\x1f')
}

fn identity_key(text: &str) -> String {
    let folded: String = text.nfc().default_case_fold().collect();
    folded
        .split(identity_space)
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn valid_login(login: &str) -> bool {
    (1..=39).contains(&login.len())
        && !login.starts_with('-')
        && !login.ends_with('-')
        && !login.contains("--")
        && login
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

#[derive(Debug)]
pub struct Directory {
    names: HashMap<String, String>,
    logins: HashMap<String, String>,
}

impl Directory {
    pub fn from_text(text: &str) -> Result<Self, MembersError> {
        if text.len() as u64 > MAX_BYTES {
            return Err(MembersError::TooLarge);
        }
        // Scanner dùng NUL để đánh dấu cuối luồng.
        if text.chars().any(|c| {
            !matches!(c, '\t' | '\n' | '\r' | ' '..='~' | '\u{85}' | '\u{a0}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}')
        }) {
            return Err(MembersError::Yaml);
        }
        // yaml-rust2 chỉ nhận CR/LF. Chuẩn hóa cả dấu ngắt dòng YAML 1.1
        // để comment kết thúc trước khóa ở dòng kế tiếp.
        let text = text
            .strip_prefix('\u{feff}')
            .unwrap_or(text)
            .replace("\r\n", "\n")
            .replace(['\r', '\u{85}', '\u{2028}', '\u{2029}'], "\n");
        let mut parser = Parser::new_from_str(&text);
        if next_event(&mut parser)? != Event::StreamStart
            || next_event(&mut parser)? != Event::DocumentStart
        {
            return Err(MembersError::Yaml);
        }
        let event = next_event(&mut parser)?;
        let data = read_node(&mut parser, event, 0)?;
        if next_event(&mut parser)? != Event::DocumentEnd
            || next_event(&mut parser)? != Event::StreamEnd
        {
            return Err(MembersError::Yaml);
        }

        let members = data["members"]
            .as_hash()
            .filter(|map| !map.is_empty())
            .ok_or(MembersError::Schema)?;
        let mut directory = Self {
            names: HashMap::new(),
            logins: HashMap::new(),
        };
        for (id, member) in members {
            let id = id.as_str().ok_or(MembersError::InvalidId)?;
            let id_key = id.to_ascii_lowercase();
            if !id_key.strip_prefix("tv").is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
            }) {
                return Err(MembersError::InvalidId);
            }
            let fields = member.as_hash().ok_or(MembersError::Schema)?;
            if fields
                .keys()
                .any(|key| !matches!(key.as_str(), Some("display_name" | "github" | "aliases")))
            {
                return Err(MembersError::Schema);
            }
            let display = member["display_name"]
                .as_str()
                .ok_or(MembersError::Schema)?;
            if display.chars().count() > 100 {
                return Err(MembersError::Schema);
            }
            let login = member["github"]
                .as_str()
                .ok_or(MembersError::InvalidLogin)?;
            if !valid_login(login) {
                return Err(MembersError::InvalidLogin);
            }
            let login_key = login.to_ascii_lowercase();
            if directory
                .logins
                .insert(login_key, login.to_owned())
                .is_some()
            {
                return Err(MembersError::Ambiguous);
            }

            let aliases = match &member["aliases"] {
                Yaml::BadValue => &[][..],
                Yaml::Array(list) => list.as_slice(),
                _ => return Err(MembersError::Schema),
            };
            for name in [Some(id), Some(display)]
                .into_iter()
                .chain(aliases.iter().map(Yaml::as_str))
            {
                let key = identity_key(name.ok_or(MembersError::Schema)?);
                if key.is_empty() {
                    return Err(MembersError::BlankName);
                }
                if directory
                    .names
                    .insert(key, login.to_owned())
                    .is_some_and(|previous| previous != login)
                {
                    return Err(MembersError::Ambiguous);
                }
            }
        }

        for (name, login) in &directory.names {
            let key = name.strip_prefix('@').unwrap_or(name);
            if directory
                .logins
                .get(key)
                .is_some_and(|owner| owner != login)
            {
                return Err(MembersError::Ambiguous);
            }
        }
        Ok(directory)
    }

    pub fn resolve_ref(&self, reference: &str) -> Result<&str, ReferenceError> {
        let trimmed = reference.trim_matches(identity_space);
        if let Some(login) = trimmed.strip_prefix('@') {
            if reference.chars().any(unsafe_identity_char) || !valid_login(login) {
                return Err(ReferenceError::InvalidLogin);
            }
            return self
                .logins
                .get(&login.to_ascii_lowercase())
                .map(String::as_str)
                .ok_or(ReferenceError::UnknownLogin);
        }
        if reference.chars().any(unsafe_identity_char) {
            return Err(ReferenceError::UnknownMember);
        }
        self.names
            .get(&identity_key(trimmed))
            .or_else(|| {
                let folded: String = trimmed.chars().default_case_fold().collect();
                self.logins.get(&folded)
            })
            .map(String::as_str)
            .ok_or(ReferenceError::UnknownMember)
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ReferenceError {
    #[error("GitHub login sai định dạng.")]
    InvalidLogin,
    #[error("GitHub login không có trong danh bạ.")]
    UnknownLogin,
    #[error("Tham chiếu thành viên không có trong danh bạ.")]
    UnknownMember,
}

impl ReferenceError {
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidLogin => "INVALID_LOGIN",
            Self::UnknownLogin => "UNKNOWN_LOGIN",
            Self::UnknownMember => "UNKNOWN_MEMBER",
        }
    }
}

#[derive(Debug, Default)]
pub struct Resolved {
    pub assignees: Vec<String>,
    pub collaborators: Vec<String>,
    pub diagnostics: Vec<Diagnostic>,
}

impl Resolved {
    pub fn blocked(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| matches!(diagnostic.level, Level::Error))
    }
}

pub(crate) fn quoted_reference(text: &str, limit: usize) -> String {
    use std::fmt::Write;

    let text: String = text.chars().take(limit).collect();
    let quote = if text.contains('\'') && !text.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut result = String::from(quote);
    for c in text.chars() {
        match c {
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\t' => result.push_str("\\t"),
            c if c == quote || c == '\\' => {
                result.push('\\');
                result.push(c);
            }
            c if c.is_control() || (c != ' ' && c.is_whitespace()) || unsafe_identity_char(c) => {
                let code = u32::from(c);
                if code <= 0xff {
                    write!(result, "\\x{code:02x}").unwrap();
                } else {
                    write!(result, "\\u{code:04x}").unwrap();
                }
            }
            _ => result.push(c),
        }
    }
    result.push(quote);
    result
}

pub fn resolve_task(task: &Task, directory: &Directory, assign_collaborators: bool) -> Resolved {
    let mut result = Resolved::default();
    let mut diagnostic = |code: &str, level, message: String| {
        result.diagnostics.push(Diagnostic {
            code: code.into(),
            level,
            line: None,
            message: Some(message),
            task_id: Some(task.id.clone()),
        });
    };
    let mut resolve = |refs: &[String], explicit: bool| -> Vec<String> {
        refs.iter()
            .filter_map(|reference| {
                let reference = if explicit {
                    format!("@{reference}")
                } else {
                    reference.clone()
                };
                match directory.resolve_ref(&reference) {
                    Ok(login) => Some(login.to_owned()),
                    Err(error) => {
                        let shown = quoted_reference(reference.trim_matches(identity_space), 40);
                        let message = match error {
                            ReferenceError::InvalidLogin => {
                                format!("GitHub login {shown} sai định dạng.")
                            }
                            ReferenceError::UnknownLogin => {
                                format!("login {shown} không có trong danh bạ (không đoán).")
                            }
                            ReferenceError::UnknownMember => {
                                format!("{shown} không có trong danh bạ (không đoán).")
                            }
                        };
                        diagnostic(
                            error.code(),
                            Level::Error,
                            format!("{}: {message}", task.id),
                        );
                        None
                    }
                }
            })
            .collect()
    };
    let mut assignees = resolve(&task.assignees, false);
    let mut collaborators = resolve(&task.collaborators, false);
    let explicit = resolve(&task.github, true);
    let assigned: HashSet<_> = assignees.iter().collect();
    if !assigned.is_empty() && explicit.iter().any(|login| !assigned.contains(login)) {
        let list = |values: &[String], limit| {
            values
                .iter()
                .map(|value| quoted_reference(value, limit))
                .collect::<Vec<_>>()
                .join(", ")
        };
        diagnostic(
            "LOGIN_CONFLICT",
            Level::Error,
            format!(
                "{}: phụ trách [{}] -> [{}] nhưng trường GitHub ghi [{}]; không chọn bên nào.",
                task.id,
                list(&task.assignees, 30),
                list(&assignees, usize::MAX),
                list(&explicit, usize::MAX)
            ),
        );
    }
    if result.blocked() {
        return result;
    }
    if task.assignees.is_empty() && task.github.is_empty() {
        result.diagnostics.push(Diagnostic {
            code: "NO_ASSIGNEE".into(),
            level: Level::Warning,
            line: None,
            message: Some("Task không có người phụ trách.".into()),
            task_id: Some(task.id.clone()),
        });
    }
    assignees.extend(explicit);
    if assign_collaborators {
        assignees.extend(collaborators.iter().cloned());
    }
    for logins in [&mut assignees, &mut collaborators] {
        let mut seen = HashSet::new();
        logins.retain(|login| seen.insert(login.clone()));
    }
    result.assignees = assignees;
    result.collaborators = collaborators;
    result
}
