//! Canonical, lossless display of a single host-owned snapshot.
pub(super) struct Document {
    pub units: Vec<u16>,
}

impl Document {
    pub fn new(url: &str, model: &str, text: &str) -> Option<Self> {
        if [url, model, text].iter().any(|s| s.contains('\0')) {
            return None;
        }
        // Native multiline EDIT uses CRLF. Keep LF as a visual line break,
        // quote literal CR, backslashes and invisible controls unambiguously.
        // Never normalize, trim, or reconstruct the POST from the display.
        let mut display = format!("POST {url}\r\n模型 / Model: {model:?}\r\n单条文本 / Only this text:\r\n");
        for (i, line) in text.split('\n').enumerate() {
            if i != 0 {
                display.push_str("\r\n");
            }
            let quoted = format!("{line:?}");
            display.push_str(&quoted[1..quoted.len() - 1]);
        }
        display.push_str("\r\n--- 全文结束 / END ---");
        let units: Vec<_> = display.encode_utf16().collect();
        // GetWindowTextW takes a signed count including space for NUL.
        i32::try_from(units.len().checked_add(1)?).ok()?;
        Some(Self { units })
    }

    pub fn matches(&self, data: &[u16]) -> bool {
        self.units == data
    }
}
