//! Sniffer for OSC sequences the vte parser drops: OSC 7 / OSC 9;9 (working
//! directory) and OSC 133;A (semantic prompt mark).
//!
//! The vte parser Slterm uses (crates.io `vte` 0.15) does not decode OSC 7
//! (`file://` URI), OSC 9;9 (working directory) or OSC 133 (semantic prompt zones) —
//! it logs them as "unhandled" and drops them. Rather than fork the parser, we
//! tee the raw PTY byte stream through this tiny state machine.
//!
//! Each recognized event is returned tagged with the byte offset **just past
//! its terminator** within the fed chunk. Prompt marks need the grid cursor
//! exactly where the shell emitted the sequence, so the PTY reader splits its
//! `parser.advance` call at these offsets and applies each mark in between —
//! zero vte changes, perfect cursor accuracy.
//!
//! On Windows, Nushell defaults to OSC 9;9 for working-directory reports
//! (its OSC 7 reporting is off by default there),
//! while PowerShell/pwsh and most Unix shells use OSC 7. We accept both.
//! OSC 133;A comes from Slterm's own shell integration (PS1/prompt hooks) or
//! natively from shells like Nushell.
//!
//! The state machine survives an OSC split across read chunks, and stops
//! accumulating as soon as a payload can't be one of ours — so an unrelated
//! but huge OSC (e.g. an OSC 52 clipboard blob) never grows our buffer.

/// Cap on a single OSC payload we're willing to buffer. A real cwd path is far
/// shorter; anything longer is not a directory report and gets dropped.
const MAX_PAYLOAD: usize = 4096;

/// Cap for OSC 1337 inline-image payloads (metadata plus base64). Anything
/// larger is dropped while it is still arriving rather than buffered forever.
const MAX_IMAGE_PAYLOAD: usize = 12 * 1024 * 1024;
/// A compressed image can expand by orders of magnitude. Keep a 4K screenshot
/// comfortably inside the budget, but reject image bombs before a decoder sees
/// them. The frontend repeats this check as a defense-in-depth boundary.
const MAX_IMAGE_PIXELS: u64 = 16 * 1024 * 1024;

/// An OSC event recognized by the sniffer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OscEvent {
    /// OSC 7 / 9;9 — the shell reported its working directory (native path).
    Cwd(String),
    /// OSC 133;A — the shell is about to draw a prompt (semantic zone start).
    PromptMark,
    /// OSC 133;B — the prompt ended; subsequent cells contain shell input.
    PromptInput,
    /// OSC 133;C — a command started executing.
    CommandStart,
    /// OSC 133;D — the command finished. `exit_code` is the first parameter
    /// (`133;D;<code>[;aid=…]`), reported by Slterm's own shell integration;
    /// third-party integrations that send a bare `133;D` yield `None`.
    CommandDone { exit_code: Option<i32> },
    /// OSC 1337 `SetUserVar=<name>=<b64>` — a shell-integration variable
    /// (the OSC 1337 shell-integration convention).
    UserVar { name: String, value: String },
    /// OSC 9 — free-text program notification.
    Notify(String),
    /// OSC 9;4 — ConEmu 任务进度。`state` 是原始状态码，`value` 是 0..=100 的
    /// 百分比（只有 state 1 和 4 带值）。
    ///
    /// ConEmu 只定义 0 清除 / 1 正常 / 2 错误 / 3 不确定 / 4 暂停。这里不在解析
    /// 层做语义收窄：部分 shell 集成实测会用规范外的 `9;4;5;0` 表示「成功完成」，
    /// 把未知码当成非法而丢掉，等于让进度条卡在最后一个状态上
    /// 永远不消失。映射交给消费端。
    Progress { state: u8, value: Option<u8> },
    /// OSC 1337 `File=...inline=1:<base64>` — an inline image.
    /// Only static PNG/JPEG/GIF input is accepted; animated GIFs are rendered
    /// as their first frame by the frontend.
    /// `width`/`height` come from the encoded image header, in pixels.
    InlineImage {
        data: Vec<u8>,
        width: u32,
        height: u32,
    },
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// Outside any escape sequence.
    #[default]
    Ground,
    /// Saw `ESC` (0x1b).
    Esc,
    /// Inside `ESC ]` … collecting the OSC payload.
    Osc,
    /// Inside an OSC and saw `ESC` — maybe the `ESC \` string terminator.
    OscEsc,
}

/// C0 bytes vte executes while staying in the Escape state.
fn is_c0_execute(byte: u8) -> bool {
    matches!(byte, 0x00..=0x17 | 0x19 | 0x1C..=0x1F)
}

/// OSC 原始负载的硬上限。vte 0.15 在 std 特性下把整个 OSC 负载累积在
/// 内部缓冲中，无终止符的超大 OSC 会让该缓冲无界增长；超限后丢弃剩余
/// 负载，只把终止符交给解析器以退出 OSC 状态。
///
/// 上限取内联图片最大负载（12 MiB）的 base64 膨胀上界之上，保证合法
/// 图片不被截断。
const MAX_OSC_BYTES: usize = 24 * 1024 * 1024;

/// 共享的 OSC 四态状态机观察者：闸门与嗅探器只在字节处理上分叉。
trait OscObserver {
    /// 非 OSC 负载字节（普通流、ESC 过渡、终止符、OSC 内 C0）；闸门原样透传。
    fn passthrough(&mut self, byte: u8);
    /// `ESC ]` 打开新的 OSC 负载。
    fn begin_osc(&mut self);
    /// OSC 负载内的一个普通字节。
    fn osc_payload(&mut self, byte: u8);
    /// 终止符（BEL 或 ST）抵达，`offset` 为该块中终止符之后的字节偏移。
    fn finish_osc(&mut self, offset: usize);
}

/// 共享扫描状态机；`filter` 与 `feed` 共用同一相位转移，避免两套终止规则漂移。
#[derive(Default, Clone, Copy, PartialEq, Eq)]
struct OscScanner {
    phase: Phase,
}

impl OscScanner {
    #[inline]
    fn step<O: OscObserver>(&mut self, byte: u8, index: usize, observer: &mut O) {
        match self.phase {
            Phase::Ground => {
                observer.passthrough(byte);
                if byte == 0x1b {
                    self.phase = Phase::Esc;
                }
            }
            Phase::Esc => {
                observer.passthrough(byte);
                self.step_esc(byte, observer);
            }
            Phase::Osc => match byte {
                0x07 => {
                    observer.passthrough(byte);
                    observer.finish_osc(index + 1);
                    self.phase = Phase::Ground;
                }
                0x1b => {
                    observer.passthrough(byte);
                    self.phase = Phase::OscEsc;
                }
                0x18 | 0x1A => {
                    observer.passthrough(byte);
                    self.phase = Phase::Ground;
                }
                _ if is_c0_execute(byte) => observer.passthrough(byte),
                _ => observer.osc_payload(byte),
            },
            Phase::OscEsc => {
                observer.passthrough(byte);
                if byte == b'\\' {
                    observer.finish_osc(index + 1);
                    self.phase = Phase::Ground;
                } else {
                    // vte ends OSC at ESC and processes this byte from the
                    // Escape state (e.g. `ESC P` starts DCS).
                    self.phase = Phase::Esc;
                    self.step_esc(byte, observer);
                }
            }
        }
    }

    fn step_esc<O: OscObserver>(&mut self, byte: u8, observer: &mut O) {
        match byte {
            b']' => {
                self.phase = Phase::Osc;
                observer.begin_osc();
            }
            0x1b => {}
            _ if is_c0_execute(byte) => {}
            _ => self.phase = Phase::Ground,
        }
    }
}

/// 送入 VT 解析器之前的 OSC 长度闸门；其余字节原样通过。
pub(crate) struct OscGate {
    scanner: OscScanner,
    limit: usize,
    payload: usize,
    oversize: bool,
    output: Vec<u8>,
}

impl Default for OscGate {
    fn default() -> Self {
        Self::with_limit(MAX_OSC_BYTES)
    }
}

impl OscGate {
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            scanner: OscScanner::default(),
            limit,
            payload: 0,
            oversize: false,
            output: Vec::new(),
        }
    }

    /// 过滤一块输出：超限 OSC 的负载被丢弃，终止符保留。
    pub(crate) fn filter(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.output = Vec::with_capacity(bytes.len());
        for (index, &byte) in bytes.iter().enumerate() {
            let mut observer = GateObserver {
                output: &mut self.output,
                limit: self.limit,
                payload: &mut self.payload,
                oversize: &mut self.oversize,
            };
            self.scanner.step(byte, index, &mut observer);
        }
        std::mem::take(&mut self.output)
    }
}

struct GateObserver<'a> {
    output: &'a mut Vec<u8>,
    limit: usize,
    payload: &'a mut usize,
    oversize: &'a mut bool,
}

impl OscObserver for GateObserver<'_> {
    fn passthrough(&mut self, byte: u8) {
        self.output.push(byte);
    }

    fn begin_osc(&mut self) {
        *self.payload = 0;
        *self.oversize = false;
    }

    fn osc_payload(&mut self, byte: u8) {
        if *self.oversize {
            return;
        }
        if *self.payload >= self.limit {
            *self.oversize = true;
            return;
        }
        *self.payload += 1;
        self.output.push(byte);
    }

    fn finish_osc(&mut self, _offset: usize) {}
}

/// Streaming OSC 7 / 9;9 / 133;A sniffer. Feed it every PTY byte; it returns
/// the recognized events, each tagged with the offset just past its
/// terminator (the `parser.advance` split point).
#[derive(Default)]
pub struct CwdSniffer {
    scanner: OscScanner,
    payload: Vec<u8>,
    /// Cleared once the payload's prefix rules out all sequences we care
    /// about, so the rest of that (irrelevant) OSC is skipped unbuffered.
    interested: bool,
    /// Set when the payload exceeded its cap: the event is dropped whole.
    truncated: bool,
}

impl CwdSniffer {
    /// Feed a chunk of raw PTY output. Returns all complete events within the
    /// chunk in order, tagged with the byte offset just past each terminator.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<(usize, OscEvent)> {
        let mut events = Vec::new();
        let mut observer = SnifferObserver {
            payload: &mut self.payload,
            interested: &mut self.interested,
            truncated: &mut self.truncated,
            events: &mut events,
        };
        for (index, &byte) in bytes.iter().enumerate() {
            self.scanner.step(byte, index, &mut observer);
        }
        events
    }
}

struct SnifferObserver<'a> {
    payload: &'a mut Vec<u8>,
    interested: &'a mut bool,
    truncated: &'a mut bool,
    events: &'a mut Vec<(usize, OscEvent)>,
}

impl SnifferObserver<'_> {
    /// Append a payload byte, giving up early once the prefix can't match.
    fn push(&mut self, b: u8) {
        if !*self.interested {
            return;
        }
        // Inline images are the one legitimately huge OSC we buffer.
        let cap = if self.payload.starts_with(b"1337;") {
            MAX_IMAGE_PAYLOAD
        } else {
            MAX_PAYLOAD
        };
        if self.payload.len() >= cap {
            *self.interested = false;
            *self.truncated = true;
            return;
        }
        self.payload.push(b);
        // Decide as soon as we have enough bytes to compare against the
        // prefixes we care about ("7;", "9;9;", "133;" and "1337;").
        if self.payload.len() <= 4 && !prefix_could_match(self.payload) {
            *self.interested = false;
        }
    }
}

impl OscObserver for SnifferObserver<'_> {
    fn passthrough(&mut self, _byte: u8) {}

    fn begin_osc(&mut self) {
        self.payload.clear();
        *self.interested = true;
        *self.truncated = false;
    }

    fn osc_payload(&mut self, byte: u8) {
        self.push(byte);
    }

    fn finish_osc(&mut self, offset: usize) {
        if !*self.truncated
            && let Some(event) = parse_osc(self.payload)
        {
            self.events.push((offset, event));
        }
        self.payload.clear();
        *self.interested = false;
        *self.truncated = false;
    }
}

/// Parse a completed payload into an event.
fn parse_osc(payload: &[u8]) -> Option<OscEvent> {
    if let Some(rest) = payload.strip_prefix(b"7;") {
        return parse_osc7_uri(rest).map(OscEvent::Cwd);
    }
    if let Some(rest) = payload.strip_prefix(b"9;9;") {
        let s = std::str::from_utf8(rest).ok()?.trim();
        if s.is_empty() {
            return None;
        }
        return Some(OscEvent::Cwd(trim_trailing_separators(s).to_string()));
    }
    if let Some(rest) = payload.strip_prefix(b"1337;") {
        if let Some(var) = rest.strip_prefix(b"SetUserVar=") {
            return parse_user_var(var);
        }
        return parse_osc1337_image(rest);
    }
    if let Some(rest) = payload.strip_prefix(b"133;") {
        // Semantic prompt zones. `A` may carry optional
        // `;key=value` params — accept those too.
        let phased = |ch: u8| rest.first() == Some(&ch) && (rest.len() == 1 || rest[1] == b';');
        if phased(b'A') {
            return Some(OscEvent::PromptMark);
        }
        if phased(b'B') {
            return Some(OscEvent::PromptInput);
        }
        if phased(b'C') {
            return Some(OscEvent::CommandStart);
        }
        if phased(b'D') {
            // `D;<code>[;aid=…]` — take the first parameter when it is a
            // plain integer; a bare `D` or junk parameter reports None.
            let exit_code = rest
                .get(2..)
                .map(|params| params.split(|&b| b == b';').next().unwrap_or(params))
                .and_then(|first| std::str::from_utf8(first).ok())
                .and_then(|first| first.trim().parse::<i32>().ok());
            return Some(OscEvent::CommandDone { exit_code });
        }
        return None;
    }
    if let Some(rest) = payload.strip_prefix(b"9;") {
        // OSC 9 family. `9;9;` (cwd) matched above; `9;4;` reports
        // progress; anything else is a free-text notification.
        if let Some(progress) = rest.strip_prefix(b"4;") {
            let mut fields = progress.split(|&b| b == b';');
            let state = fields
                .next()
                .and_then(|field| std::str::from_utf8(field).ok())
                .and_then(|field| field.trim().parse::<u8>().ok())?;
            let value = fields
                .next()
                .and_then(|field| std::str::from_utf8(field).ok())
                .and_then(|field| field.trim().parse::<u8>().ok())
                .map(|percent| percent.min(100));
            return Some(OscEvent::Progress { state, value });
        }
        let text = String::from_utf8_lossy(rest).trim().to_owned();
        return (!text.is_empty()).then_some(OscEvent::Notify(text));
    }
    None
}

/// Whether `payload` is a prefix of, or prefixed by, one of our OSC numbers.
fn prefix_could_match(payload: &[u8]) -> bool {
    const A: &[u8] = b"7;";
    const B: &[u8] = b"9;";
    const C: &[u8] = b"133;";
    const D: &[u8] = b"1337;";
    let matches = |target: &[u8]| target.starts_with(payload) || payload.starts_with(target);
    matches(A) || matches(B) || matches(C) || matches(D)
}

/// Parse a `SetUserVar=<name>=<base64>` body. Names are restricted to the
/// word-character set every emitter in the wild uses; the value must decode
/// to UTF-8 (these are shell-integration strings, not blobs). A var larger
/// than 8 KiB is not a query — reject rather than ferry it around.
fn parse_user_var(rest: &[u8]) -> Option<OscEvent> {
    use base64::Engine as _;

    let eq = rest.iter().position(|&b| b == b'=')?;
    let name = std::str::from_utf8(&rest[..eq]).ok()?;
    if name.is_empty() || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return None;
    }
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(&rest[eq + 1..])
        .ok()?;
    if decoded.len() > 8 * 1024 {
        return None;
    }
    let value = String::from_utf8(decoded).ok()?;
    Some(OscEvent::UserVar {
        name: name.to_owned(),
        value,
    })
}

/// Parse an OSC 1337 body (`File=key=value;...:<base64>`) into an inline
/// image event. Only `inline=1` PNG/JPEG/GIF payloads are accepted;
/// `width`/`height` come from the encoded file rather than terminal params, so
/// broken or hostile metadata cannot lie about the allocation size.
fn parse_osc1337_image(rest: &[u8]) -> Option<OscEvent> {
    use base64::Engine as _;

    let rest = rest.strip_prefix(b"File=")?;
    let colon = rest.iter().position(|&b| b == b':')?;
    let (args, data) = (&rest[..colon], &rest[colon + 1..]);

    // `inline=1` is required — without it the protocol semantics are "download".
    let inline = args.split(|&b| b == b';').any(|arg| arg == b"inline=1");
    if !inline {
        return None;
    }

    let data = base64::engine::general_purpose::STANDARD
        .decode(data)
        .or_else(|_| {
            // Some emitters wrap base64 in whitespace/newlines; strip and retry.
            let cleaned: Vec<u8> = data
                .iter()
                .copied()
                .filter(|b| !b.is_ascii_whitespace())
                .collect();
            base64::engine::general_purpose::STANDARD.decode(&cleaned)
        })
        .ok()?;

    let (width, height) = image_dimensions(&data)?;
    let pixels = u64::from(width).checked_mul(u64::from(height))?;
    if pixels > MAX_IMAGE_PIXELS {
        return None;
    }
    Some(OscEvent::InlineImage {
        data,
        width,
        height,
    })
}

/// Read dimensions from the supported formats without allocating their pixel
/// buffers. This is deliberately a small sniffer, not a decoder: the frontend
/// still validates and decodes the bytes in a bounded background job.
fn image_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    png_dimensions(data)
        .or_else(|| gif_dimensions(data))
        .or_else(|| jpeg_dimensions(data))
}

fn png_dimensions(png: &[u8]) -> Option<(u32, u32)> {
    const MAGIC: &[u8] = b"\x89PNG\r\n\x1a\n";
    if png.len() < 24 || !png.starts_with(MAGIC) || &png[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(png[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(png[20..24].try_into().ok()?);
    valid_dimensions(width, height)
}

fn gif_dimensions(gif: &[u8]) -> Option<(u32, u32)> {
    if gif.len() < 10 || !(gif.starts_with(b"GIF87a") || gif.starts_with(b"GIF89a")) {
        return None;
    }
    let width = u16::from_le_bytes(gif[6..8].try_into().ok()?) as u32;
    let height = u16::from_le_bytes(gif[8..10].try_into().ok()?) as u32;
    valid_dimensions(width, height)
}

fn jpeg_dimensions(jpeg: &[u8]) -> Option<(u32, u32)> {
    if jpeg.len() < 4 || !jpeg.starts_with(&[0xff, 0xd8]) {
        return None;
    }

    let mut offset = 2;
    while offset < jpeg.len() {
        while jpeg.get(offset) == Some(&0xff) {
            offset += 1;
        }
        let marker = *jpeg.get(offset)?;
        offset += 1;

        // Standalone markers have no length field.
        if marker == 0xd8 || marker == 0xd9 || marker == 0x01 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }

        let segment_len =
            u16::from_be_bytes(jpeg.get(offset..offset + 2)?.try_into().ok()?) as usize;
        if segment_len < 2 || offset.checked_add(segment_len)? > jpeg.len() {
            return None;
        }

        let is_start_of_frame = matches!(
            marker,
            0xc0..=0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf
        );
        if is_start_of_frame {
            if segment_len < 7 {
                return None;
            }
            let height =
                u16::from_be_bytes(jpeg.get(offset + 3..offset + 5)?.try_into().ok()?) as u32;
            let width =
                u16::from_be_bytes(jpeg.get(offset + 5..offset + 7)?.try_into().ok()?) as u32;
            return valid_dimensions(width, height);
        }

        // Start-of-scan is followed by entropy-coded data; a valid dimensions
        // marker must have appeared before it.
        if marker == 0xda {
            return None;
        }
        offset += segment_len;
    }
    None
}

fn valid_dimensions(width: u32, height: u32) -> Option<(u32, u32)> {
    (width > 0 && height > 0 && u64::from(width) * u64::from(height) <= MAX_IMAGE_PIXELS)
        .then_some((width, height))
}

/// Decode an OSC 7 body (`file://HOST/PATH`) into a native path.
fn parse_osc7_uri(rest: &[u8]) -> Option<String> {
    let s = std::str::from_utf8(rest).ok()?.trim();
    let after = s.strip_prefix("file://").unwrap_or(s);
    let bytes = after.as_bytes();

    // Windows shells may emit `file://C:/...` without an empty host. A drive
    // prefix in the authority position is the path itself, not a host.
    let decoded = if bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':' {
        percent_decode(after)
    } else {
        // `after` is `HOST/PATH`; the path starts at the first '/'. An empty
        // host (`file:///C:/…`) leaves the slash at index 0.
        let slash = after.find('/')?;
        let decoded = percent_decode(&after[slash..]);
        // Windows drive paths arrive as "/C:/Users/…"; strip the leading slash.
        if is_windows_drive_path(&decoded) {
            decoded[1..].to_string()
        } else {
            decoded
        }
    };

    (!decoded.is_empty()).then_some(decoded)
}

/// Trim trailing directory separators without erasing roots (`/`, `C:\\`).
fn trim_trailing_separators(s: &str) -> &str {
    let trimmed = s.trim_end_matches(['/', '\\']);
    let bytes = trimmed.as_bytes();
    let is_drive_root = bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if trimmed.is_empty() || is_drive_root {
        s
    } else {
        trimmed
    }
}

/// True for "/C:/…" style paths that need their leading slash removed.
fn is_windows_drive_path(p: &str) -> bool {
    let b = p.as_bytes();
    b.len() >= 3 && b[0] == b'/' && b[1].is_ascii_alphabetic() && b[2] == b':'
}

/// Minimal percent-decoding (`%20` → space, etc.); leaves malformed escapes as-is.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let (Some(h), Some(l)) = (hex_val(b[i + 1]), hex_val(b[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    fn events(bytes: &[u8]) -> Vec<(usize, OscEvent)> {
        CwdSniffer::default().feed(bytes)
    }

    /// The newest cwd within `events`, mirroring the PTY reader's use.
    fn one_of(events: Vec<(usize, OscEvent)>) -> Option<String> {
        events.into_iter().rev().find_map(|(_, e)| match e {
            OscEvent::Cwd(cwd) => Some(cwd),
            _ => None,
        })
    }

    fn one(bytes: &[u8]) -> Option<String> {
        one_of(events(bytes))
    }

    #[test]
    fn osc7_windows_drive() {
        assert_eq!(
            one(b"\x1b]7;file:///C:/Users/foo\x07").as_deref(),
            Some("C:/Users/foo")
        );
    }

    #[test]
    fn osc7_unix_with_host_and_st() {
        assert_eq!(
            one(b"\x1b]7;file://host/home/user\x1b\\").as_deref(),
            Some("/home/user")
        );
    }

    #[test]
    fn osc7_percent_encoded_space() {
        assert_eq!(
            one(b"\x1b]7;file:///C:/My%20Docs\x07").as_deref(),
            Some("C:/My Docs")
        );
    }

    #[test]
    fn osc9_9_conemu_path() {
        assert_eq!(
            one(b"\x1b]9;9;C:\\Users\\foo\\\x07").as_deref(),
            Some("C:\\Users\\foo")
        );
    }

    #[test]
    fn split_across_chunks() {
        let mut s = CwdSniffer::default();
        assert!(s.feed(b"\x1b]7;file:///C:/Wor").is_empty());
        assert_eq!(one_of(s.feed(b"k/dir\x07")).as_deref(), Some("C:/Work/dir"));
    }

    #[test]
    fn keeps_order_of_multiple() {
        let ev = events(b"\x1b]7;file:///a\x07\x1b]7;file:///b\x07");
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0].1, OscEvent::Cwd("/a".into()));
        assert_eq!(ev[1].1, OscEvent::Cwd("/b".into()));
    }

    #[test]
    fn ignores_other_osc() {
        // OSC 0 title and an OSC 52 clipboard blob must not be mistaken for cwd.
        assert!(events(b"\x1b]0;my title\x07").is_empty());
        assert!(events(b"\x1b]52;c;QUJD\x07").is_empty());
    }

    #[test]
    fn ignores_plain_text() {
        assert!(events(b"just some normal output\n").is_empty());
    }

    #[test]
    fn osc133_prompt_mark_bel() {
        // ESC ] 1 3 3 ; A BEL — 8 bytes; offset points just past the BEL.
        assert_eq!(events(b"\x1b]133;A\x07"), vec![(8, OscEvent::PromptMark)]);
    }

    #[test]
    fn osc133_prompt_mark_st() {
        // ST terminator: ESC ] 1 3 3 ; A ESC \ — offset just past the '\'.
        assert_eq!(events(b"\x1b]133;A\x1b\\"), vec![(9, OscEvent::PromptMark)]);
    }

    #[test]
    fn osc133_mark_offset_mid_stream() {
        // The mark's offset is the advance split point after surrounding text.
        let ev = events(b"out\x1b]133;A\x07$ ");
        assert_eq!(ev, vec![(11, OscEvent::PromptMark)]);
    }

    #[test]
    fn osc133_with_params() {
        // Extra parameters on A are still a prompt mark.
        assert_eq!(
            events(b"\x1b]133;A;cl=m\x07"),
            vec![(13, OscEvent::PromptMark)]
        );
    }

    #[test]
    fn osc133_other_phases_ignored() {
        // B (command line start) has no consumer; C/D became events.
        assert_eq!(events(b"\x1b]133;B\x07"), vec![(8, OscEvent::PromptInput)]);
        assert_eq!(events(b"\x1b]133;C\x07"), vec![(8, OscEvent::CommandStart)]);
        assert_eq!(
            events(b"\x1b]133;D;0\x07"),
            vec![(10, OscEvent::CommandDone { exit_code: Some(0) })]
        );
    }

    #[test]
    fn osc133_done_exit_code_variants() {
        // Bare D (third-party integrations): finished, code unknown.
        assert_eq!(
            events(b"\x1b]133;D\x07"),
            vec![(8, OscEvent::CommandDone { exit_code: None })]
        );
        // Trailing params after the code (some terminals send `;aid=<pid>`).
        assert_eq!(
            events(b"\x1b]133;D;127;aid=4242\x07"),
            vec![(
                21,
                OscEvent::CommandDone {
                    exit_code: Some(127)
                }
            )]
        );
        // Windows STATUS_CONTROL_C_EXIT is negative in i32 — must round-trip.
        assert_eq!(
            events(b"\x1b]133;D;-1073741510\x07"),
            vec![(
                20,
                OscEvent::CommandDone {
                    exit_code: Some(-1073741510)
                }
            )]
        );
        // Junk parameter degrades to None, not a dropped event.
        assert_eq!(
            events(b"\x1b]133;D;abc\x07"),
            vec![(12, OscEvent::CommandDone { exit_code: None })]
        );
    }

    #[test]
    fn osc1337_set_user_var() {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode("[mode:auto] kill port 3000");
        let seq = format!("\x1b]1337;SetUserVar=slterm_ai_query={b64}\x07");
        assert_eq!(
            events(seq.as_bytes()),
            vec![(
                seq.len(),
                OscEvent::UserVar {
                    name: "slterm_ai_query".into(),
                    value: "[mode:auto] kill port 3000".into(),
                }
            )]
        );
        // Bad base64 and hostile names are dropped, not passed through.
        assert!(events(b"\x1b]1337;SetUserVar=x=!!!\x07").is_empty());
        assert!(events(b"\x1b]1337;SetUserVar=bad name=QUJD\x07").is_empty());
    }

    #[test]
    fn osc9_text_notification() {
        assert_eq!(
            events(b"\x1b]9;build done\x07"),
            vec![(15, OscEvent::Notify("build done".into()))]
        );
        // `9;9;` (cwd) must keep precedence over the free-text notification.
        assert_eq!(one(b"\x1b]9;9;C:\\w\x07").as_deref(), Some("C:\\w"));
    }

    /// OSC 9;4 是 ConEmu 的任务进度，不是文本通知。状态码原样带出去，规范外的
    /// 码也要带（部分 shell 集成会用 `9;4;5;0` 表示成功完成）：在解析层判非法
    /// 会让进度条永远停在最后一个状态上，语义收窄留给消费端。
    #[test]
    fn osc9_4_reports_conemu_progress() {
        assert_eq!(
            events(b"\x1b]9;4;1;50\x07"),
            vec![(
                11,
                OscEvent::Progress {
                    state: 1,
                    value: Some(50)
                }
            )]
        );
        assert_eq!(
            events(b"\x1b]9;4;3\x07"),
            vec![(
                8,
                OscEvent::Progress {
                    state: 3,
                    value: None
                }
            )]
        );
        assert_eq!(
            events(b"\x1b]9;4;5;0\x07"),
            vec![(
                10,
                OscEvent::Progress {
                    state: 5,
                    value: Some(0)
                }
            )]
        );
        // 状态码读不出来就不是一条进度事件。
        assert!(events(b"\x1b]9;4;x\x07").is_empty());
    }

    #[test]
    fn cwd_and_mark_interleaved() {
        let ev = events(b"\x1b]7;file:///C:/w\x07\x1b]133;A\x07");
        assert_eq!(ev.len(), 2);
        assert_eq!(ev[0].1, OscEvent::Cwd("C:/w".into()));
        // First OSC is 17 bytes, the mark another 8: offset just past its BEL.
        assert_eq!(ev[1], (25, OscEvent::PromptMark));
    }

    #[test]
    fn mark_split_across_chunks() {
        let mut s = CwdSniffer::default();
        assert!(s.feed(b"\x1b]133;").is_empty());
        // Terminator lands in the second chunk; offset is chunk-relative.
        assert_eq!(s.feed(b"A\x07rest"), vec![(2, OscEvent::PromptMark)]);
    }

    /// A minimal valid 1x1 transparent PNG.
    const TINY_PNG: &[u8] = &[
        0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44,
        0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x06, 0x00, 0x00, 0x00, 0x1F,
        0x15, 0xC4, 0x89, 0x00, 0x00, 0x00, 0x0A, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9C, 0x63, 0x00,
        0x01, 0x00, 0x00, 0x05, 0x00, 0x01, 0x0D, 0x0A, 0x2D, 0xB4, 0x00, 0x00, 0x00, 0x00, 0x49,
        0x45, 0x4E, 0x44, 0xAE, 0x42, 0x60, 0x82,
    ];

    fn tiny_png_osc() -> Vec<u8> {
        inline_image_osc(TINY_PNG)
    }

    fn inline_image_osc(data: &[u8]) -> Vec<u8> {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(data);
        let mut seq = b"\x1b]1337;File=name=eC5wbmc=;size=70;inline=1:".to_vec();
        seq.extend_from_slice(b64.as_bytes());
        seq.push(0x07);
        seq
    }

    #[test]
    fn osc1337_inline_png() {
        let seq = tiny_png_osc();
        let ev = events(&seq);
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].0, seq.len());
        match &ev[0].1 {
            OscEvent::InlineImage {
                data,
                width,
                height,
            } => {
                assert_eq!((data.as_slice(), *width, *height), (TINY_PNG, 1, 1));
            }
            other => panic!("expected InlineImage, got {other:?}"),
        }
    }

    #[test]
    fn osc1337_without_inline_ignored() {
        use base64::Engine as _;
        let b64 = base64::engine::general_purpose::STANDARD.encode(TINY_PNG);
        let seq = format!("\x1b]1337;File=name=eC5wbmc=;size=70:{b64}\x07");
        assert!(events(seq.as_bytes()).is_empty());
    }

    #[test]
    fn osc1337_survives_chunk_splits() {
        let seq = tiny_png_osc();
        let mut s = CwdSniffer::default();
        let (a, b) = seq.split_at(20);
        assert!(s.feed(a).is_empty());
        let ev = s.feed(b);
        assert_eq!(ev.len(), 1);
        assert!(matches!(
            ev[0].1,
            OscEvent::InlineImage {
                width: 1,
                height: 1,
                ..
            }
        ));
    }

    #[test]
    fn osc1337_accepts_jpeg_and_gif_headers() {
        // Minimal SOF0 segment declaring a 3x2 image. The protocol layer only
        // sniffs dimensions; the frontend decoder still rejects truncated data.
        let jpeg = [
            0xff, 0xd8, 0xff, 0xc0, 0x00, 0x11, 0x08, 0x00, 0x02, 0x00, 0x03, 0x03, 0x01, 0x11,
            0x00, 0x02, 0x11, 0x00, 0x03, 0x11, 0x00,
        ];
        let jpeg_events = events(&inline_image_osc(&jpeg));
        assert!(matches!(
            jpeg_events.as_slice(),
            [(
                _,
                OscEvent::InlineImage {
                    width: 3,
                    height: 2,
                    ..
                }
            )]
        ));

        let gif = b"GIF89a\x04\x00\x05\x00";
        let gif_events = events(&inline_image_osc(gif));
        assert!(matches!(
            gif_events.as_slice(),
            [(
                _,
                OscEvent::InlineImage {
                    width: 4,
                    height: 5,
                    ..
                }
            )]
        ));
    }

    /// 超长未终止 OSC 必须有硬上限：超限负载丢弃，终止符仍交给解析器
    /// 以便退出 OSC 状态，后续普通文本恢复解析。
    #[test]
    fn osc_gate_bounds_unterminated_payload_and_recovers_after_terminator() {
        let mut gate = OscGate::with_limit(8);
        assert_eq!(gate.filter(b"plain"), b"plain");

        let mut output = gate.filter(b"\x1b]1337;");
        output.extend(gate.filter(b"0123456789"));
        output.extend(gate.filter(b"\x07"));
        assert_eq!(
            output, b"\x1b]1337;012\x07",
            "上限内的负载与 BEL 终止符必须保留，超限部分丢弃"
        );
        assert_eq!(gate.filter(b"after"), b"after");
    }

    /// 字符串终止符（ESC \\）跨块时仍必须保留并正确回到普通状态。
    #[test]
    fn osc_gate_keeps_st_terminator_across_chunk_boundaries() {
        let mut gate = OscGate::with_limit(4);
        let mut output = Vec::new();
        for chunk in [
            b"\x1b".as_slice(),
            b"]",
            b"7;xy",
            b"zz",
            b"\x1b",
            b"\\",
            b"ok",
        ] {
            output.extend(gate.filter(chunk));
        }
        assert_eq!(output, b"\x1b]7;xy\x1b\\ok");
    }

    /// 共享状态机在任意控制字节与分块边界下保持等价：嗅探器逐字节喂与整块喂产生同一
    /// 事件序列，闸门逐字节透传结果与整块一致。
    #[test]
    fn shared_scanner_is_chunk_boundary_invariant() {
        let stream = b"pre\x1b]7;file:///C:/a b\x1b\\mid\x1b]133;A\x07\x1b]133;D;1\x1bPx\x1b]1337;SetUserVar=x=QUJD\x07\x1b]9;4;1;50\x07\x1b]9;hi\x07\x18\x1b]133;C\x07post\x1b]0;skip\x07end";
        let whole = events(stream);
        let mut sniffer = CwdSniffer::default();
        let mut per_byte = Vec::new();
        for (index, &byte) in stream.iter().enumerate() {
            for (end, event) in sniffer.feed(&[byte]) {
                per_byte.push((index + end, event));
            }
        }
        assert_eq!(whole, per_byte);

        let mut whole_gate = OscGate::with_limit(8);
        let expected = whole_gate.filter(stream);
        let mut byte_gate = OscGate::with_limit(8);
        let mut actual = Vec::new();
        for &byte in stream {
            actual.extend(byte_gate.filter(&[byte]));
        }
        assert_eq!(actual, expected);
    }

    #[test]
    fn osc1337_rejects_video_unknown_formats_and_pixel_bombs() {
        assert!(events(&inline_image_osc(b"\0\0\0\x18ftypmp42not-an-image")).is_empty());

        let mut oversized = TINY_PNG.to_vec();
        oversized[16..20].copy_from_slice(&5000u32.to_be_bytes());
        oversized[20..24].copy_from_slice(&5000u32.to_be_bytes());
        assert!(events(&inline_image_osc(&oversized)).is_empty());
    }
}

#[cfg(test)]
mod invariant_tests {
    use super::*;

    fn events(bytes: &[u8]) -> Vec<(usize, OscEvent)> {
        CwdSniffer::default().feed(bytes)
    }

    fn one(bytes: &[u8]) -> Option<String> {
        events(bytes)
            .into_iter()
            .rev()
            .find_map(|(_, event)| match event {
                OscEvent::Cwd(cwd) => Some(cwd),
                _ => None,
            })
    }

    #[test]
    fn osc7_accepts_drive_in_authority_and_preserves_drive_roots() {
        assert_eq!(
            one(b"\x1b]7;file://C:/Users/foo\x07").as_deref(),
            Some("C:/Users/foo")
        );
        assert_eq!(one(b"\x1b]7;file://C:/\x07").as_deref(), Some("C:/"));
        assert_eq!(
            one(b"\x1b]7;file://host/C:/Users/foo\x07").as_deref(),
            Some("C:/Users/foo")
        );
        assert_eq!(one(b"\x1b]7;file:///C:/\x07").as_deref(), Some("C:/"));
    }

    #[test]
    fn osc9_9_preserves_roots_and_rejects_invalid_utf8() {
        assert_eq!(one(b"\x1b]9;9;C:\\\x07").as_deref(), Some("C:\\"));
        assert_eq!(one(b"\x1b]9;9;C:/\x07").as_deref(), Some("C:/"));
        assert_eq!(one(b"\x1b]9;9;/\x07").as_deref(), Some("/"));
        assert_eq!(
            one(b"\x1b]9;9;C:\\Users\\foo\\\x07").as_deref(),
            Some("C:\\Users\\foo")
        );
        assert_eq!(
            one(b"\x1b]9;9;\\\\server\\share\\\x07").as_deref(),
            Some("\\\\server\\share")
        );
        assert_eq!(one(b"\x1b]9;9;/tmp/\xff\x07"), None);
    }

    #[test]
    fn oversized_payloads_are_dropped_whole_and_parser_recovers() {
        for prefix in [
            b"7;file:///C:/".as_slice(),
            b"9;notify".as_slice(),
            b"133;A;".as_slice(),
            b"1337;SetUserVar=x=".as_slice(),
        ] {
            let mut bytes = b"\x1b]".to_vec();
            bytes.extend_from_slice(prefix);
            bytes.extend(std::iter::repeat_n(b'a', MAX_PAYLOAD));
            bytes.push(0x07);
            assert!(events(&bytes).is_empty(), "{prefix:?}");
            bytes.extend_from_slice(b"\x1b]7;file:///ok\x07");
            let recovered = events(&bytes);
            assert_eq!(recovered.len(), 1, "{prefix:?}");
            assert_eq!(recovered[0].1, OscEvent::Cwd("/ok".into()));
        }

        let mut image = b"\x1b]1337;File=inline=1:".to_vec();
        image.extend(std::iter::repeat_n(b'A', MAX_IMAGE_PAYLOAD));
        image.push(0x07);
        assert!(events(&image).is_empty());
        let base_len = image.len();
        image.extend_from_slice(b"\x1b]133;A\x07");
        let recovered = events(&image);
        assert_eq!(recovered, vec![(base_len + 8, OscEvent::PromptMark)]);
    }

    #[test]
    fn abrupt_osc_escape_aborts_and_c0_controls_are_ignored() {
        assert!(events(b"\x1b]133;A;x\x1bP\x07").is_empty());
        let ev = events(b"\x1b]133;A;x\x1bP\x07\x1b]133;B\x07");
        assert_eq!(ev.len(), 1);
        assert!(matches!(ev[0].1, OscEvent::PromptInput));

        // C0 bytes inside OSC are ignored by vte, so the payload still matches.
        assert_eq!(events(b"\x1b]133;A\r\x07"), vec![(9, OscEvent::PromptMark)]);

        // ESC ] starts a fresh OSC even right after an aborted one.
        assert_eq!(
            events(b"\x1b]133;A\x1b]7;file:///a\x07"),
            vec![(21, OscEvent::Cwd("/a".into()))]
        );
    }

    #[test]
    fn osc_gate_follows_vte_osc_termination_and_preserves_tail_bytes() {
        let mut gate = OscGate::with_limit(4);
        let mut output = Vec::new();
        for chunk in [b"\x1b]7;abcdefgh".as_slice(), b"\x1bP", b"raw\x07"] {
            output.extend(gate.filter(chunk));
        }
        assert_eq!(output, b"\x1b]7;ab\x1bPraw\x07");

        let mut gate = OscGate::with_limit(8);
        assert_eq!(gate.filter(b"\x1b]133;A\x1b\\ok"), b"\x1b]133;A\x1b\\ok");
    }
}
