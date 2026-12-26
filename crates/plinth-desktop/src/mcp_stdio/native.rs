//! Real desktop confirmation dialog for the stdio MCP entry.
//! Windows-only, like the existing BYOK native confirmation; on a platform or
//! session without a usable desktop prompt the answer is Unavailable and no
//! model data is disclosed.

use super::PromptAnswer;
use std::sync::Arc;

#[cfg(windows)]
mod platform {
    use super::PromptAnswer;
    use std::cell::{Cell, RefCell};
    use std::ptr::{null, null_mut};
    use std::sync::Arc;
    use windows_sys::Win32::{
        Foundation::{HWND, RECT},
        Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONULL},
        System::LibraryLoader::GetModuleHandleW,
        UI::{Controls::*, Input::KeyboardAndMouse::EnableWindow, WindowsAndMessaging::*},
    };

    const BODY: i32 = 101;
    const CONFIRM: i32 = 102;
    const NOTICE: i32 = 103;
    const EDIT: u32 = WS_VSCROLL | (ES_MULTILINE | ES_AUTOVSCROLL | ES_READONLY) as u32;

    struct Document {
        units: Vec<u16>,
    }

    impl Document {
        fn new(text: &str) -> Option<Self> {
            if text.is_empty() || text.contains('\0') {
                return None;
            }
            let units: Vec<u16> = text.encode_utf16().collect();
            i32::try_from(units.len().checked_add(1)?).ok()?;
            Some(Self { units })
        }

        fn matches(&self, data: &[u16]) -> bool {
            self.units == data
        }
    }

    struct Dialog {
        doc: Document,
        live: Arc<dyn Fn() -> bool + Send + Sync>,
        receipt: Option<Vec<u16>>,
        ready: bool,
    }

    thread_local! {
        static ACTIVE: RefCell<Option<Dialog>> = const { RefCell::new(None) };
        static FAILED: Cell<bool> = const { Cell::new(false) };
    }

    // Standard DLGTEMPLATE with DWORD-aligned DLGITEMTEMPLATE entries. Cancel is
    // first in tab order and the default; Confirm needs the disclosure scrolled
    // to its end and the still-live predicate.
    fn template() -> Vec<u32> {
        fn string(v: &mut Vec<u16>, s: &str) {
            v.extend(s.encode_utf16().chain([0]));
        }
        let style = WS_POPUP | WS_CAPTION | WS_SYSMENU | (DS_CENTER | DS_SETFONT | DS_MODALFRAME) as u32;
        let mut v = vec![style as u16, (style >> 16) as u16, 0, 0, 4, 0, 0, 320, 206, 0, 0];
        string(&mut v, "Plinth · 确认本机工具 / Confirm local tool");
        v.push(9);
        string(&mut v, "MS Shell Dlg 2");
        for (id, class, style, rect, label) in [
            (
                IDCANCEL,
                0x80,
                WS_TABSTOP | BS_DEFPUSHBUTTON as u32,
                [148, 182, 76, 17],
                "取消 / Cancel",
            ),
            (BODY, 0x81, WS_TABSTOP | WS_BORDER | EDIT, [8, 8, 304, 144], ""),
            (
                NOTICE,
                0x82,
                0,
                [8, 156, 304, 24],
                "确认后仅向启动本进程的本机客户端披露一次，确认不可重复使用。\r\nConfirming discloses the listed names once to this local client; confirmation cannot be reused.",
            ),
            (
                CONFIRM,
                0x80,
                WS_TABSTOP | WS_DISABLED,
                [232, 182, 80, 17],
                "确认 / Confirm",
            ),
        ] {
            if v.len() % 2 != 0 {
                v.push(0);
            }
            let flags = WS_CHILD | WS_VISIBLE | style;
            v.extend([flags as u16, (flags >> 16) as u16, 0, 0]);
            v.extend(rect);
            v.extend([id as u16, 0xffff, class]);
            string(&mut v, label);
            v.push(0);
        }
        if v.len() % 2 != 0 {
            v.push(0);
        }
        v.chunks_exact(2).map(|p| p[0] as u32 | ((p[1] as u32) << 16)).collect()
    }

    fn compact_layout(w: i32, h: i32, x: i32, y: i32) -> Option<[(i32, [i32; 4]); 4]> {
        if x <= 0 || y <= 0 || w < 21 * x || h < 11 * y {
            return None;
        }
        let row = h - 3 * y;
        let notice = row - 5 * y;
        Some([
            (BODY, [x, y, w - 2 * x, notice - y - y / 2]),
            (NOTICE, [x, notice, w - 2 * x, 4 * y + y / 2]),
            (IDCANCEL, [w - 20 * x, row, 9 * x, 2 * y]),
            (CONFIRM, [w - 10 * x, row, 9 * x, 2 * y]),
        ])
    }

    unsafe fn fit_work_area(hwnd: HWND) -> bool {
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect) == 0
            || GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL), &mut monitor) == 0
        {
            return false;
        }
        let work = monitor.rcWork;
        let width = work.right - work.left;
        let height = work.bottom - work.top;
        let w = width.min(rect.right - rect.left);
        let h = height.min(rect.bottom - rect.top);
        if w <= 0 || h <= 0 {
            return false;
        }
        if w == rect.right - rect.left
            && h == rect.bottom - rect.top
            && rect.left >= work.left
            && rect.top >= work.top
            && rect.right <= work.right
            && rect.bottom <= work.bottom
        {
            return true;
        }
        let flags = SWP_NOZORDER | SWP_NOACTIVATE;
        let left = work.left + (width - w) / 2;
        let top = work.top + (height - h) / 2;
        let mut unit = RECT {
            right: 8,
            bottom: 8,
            ..Default::default()
        };
        if SetWindowPos(hwnd, null_mut(), left, top, w, h, flags) == 0
            || GetClientRect(hwnd, &mut rect) == 0
            || MapDialogRect(hwnd, &mut unit) == 0
        {
            return false;
        }
        let Some(layout) = compact_layout(rect.right, rect.bottom, unit.right, unit.bottom) else {
            return false;
        };
        for (id, [x, y, w, h]) in layout {
            let child = GetDlgItem(hwnd, id);
            if child.is_null() || SetWindowPos(child, null_mut(), x, y, w, h, flags) == 0 {
                return false;
            }
        }
        true
    }

    unsafe fn read(edit: HWND, doc: &Document) -> Option<Vec<u16>> {
        let n = i32::try_from(doc.units.len()).ok()?;
        if GetWindowLongW(edit, GWL_STYLE) as u32 & EDIT != EDIT
            || SendMessageW(edit, EM_GETLIMITTEXT, 0, 0) < n as isize
            || GetWindowTextLengthW(edit) != n
        {
            return None;
        }
        let mut data = vec![0; n as usize + 1];
        if GetWindowTextW(edit, data.as_mut_ptr(), n.checked_add(1)?) != n || data.pop() != Some(0) {
            return None;
        }
        doc.matches(&data).then_some(data)
    }

    unsafe fn load(edit: HWND, doc: &Document) -> bool {
        let mut data = doc.units.clone();
        data.push(0);
        SendMessageW(edit, EM_SETLIMITTEXT, doc.units.len(), 0);
        SetWindowTextW(edit, data.as_ptr()) != 0 && read(edit, doc).is_some()
    }

    unsafe fn at_end(hwnd: HWND, edit: HWND, len: usize) -> bool {
        let mut rect = RECT::default();
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if IsWindowVisible(edit) == 0
            || IsIconic(hwnd) != 0
            || GetWindowRect(hwnd, &mut rect) == 0
            || GetMonitorInfoW(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONULL), &mut monitor) == 0
            || rect.left < monitor.rcWork.left
            || rect.right > monitor.rcWork.right
            || rect.top < monitor.rcWork.top
            || rect.bottom > monitor.rcWork.bottom
        {
            return false;
        }
        tail_visible(edit, len)
    }

    unsafe fn tail_visible(edit: HWND, len: usize) -> bool {
        let lines = SendMessageW(edit, EM_GETLINECOUNT, 0, 0);
        let first = SendMessageW(edit, EM_GETFIRSTVISIBLELINE, 0, 0);
        let last = SendMessageW(edit, EM_LINEFROMCHAR, len - 1, 0);
        if last < 0 || last != lines - 1 {
            return false;
        }
        let start = SendMessageW(edit, EM_LINEINDEX, last as usize, 0);
        let width = SendMessageW(edit, EM_LINELENGTH, len - 1, 0);
        if start < 0 || width <= 0 || start.checked_add(width) != Some(len as isize) {
            return false;
        }
        let pos = SendMessageW(edit, EM_POSFROMCHAR, len - 1, 0);
        let x = pos as i16 as i32;
        let y = (pos >> 16) as i16 as i32;
        let mut area = RECT::default();
        SendMessageW(edit, EM_GETRECT, 0, &mut area as *mut RECT as isize);
        let mut info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_PAGE,
            ..Default::default()
        };
        let page = GetScrollInfo(edit, SB_VERT, &mut info) != 0 && info.nPage > 0;
        first >= 0
            && last >= first
            && (if page {
                last - first < info.nPage as isize
            } else {
                first == 0 && lines <= (area.bottom - area.top) as isize
            })
            && x >= area.left
            && x < area.right
            && y >= area.top
            && y < area.bottom
    }

    unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: usize, l: isize) -> isize {
        if msg == WM_COMMAND
            && w as u16 as i32 == BODY
            && matches!((w >> 16) as u32, EN_ERRSPACE | EN_MAXTEXT)
        {
            FAILED.set(true);
            return 1;
        }
        if !matches!(msg, WM_INITDIALOG | WM_TIMER | WM_COMMAND | WM_CLOSE) {
            return 0;
        }
        ACTIVE.with(|cell| {
            let Ok(mut slot) = cell.try_borrow_mut() else { return 0 };
            let Some(state) = slot.as_mut() else { return 0 };
            let edit = GetDlgItem(hwnd, BODY);
            let confirm = GetDlgItem(hwnd, CONFIRM);
            let n = state.doc.units.len();
            let cancel = || {
                EndDialog(hwnd, IDCANCEL as isize);
                1
            };
            if edit.is_null() || confirm.is_null() || FAILED.get() || !(state.live)() {
                return cancel();
            }
            match msg {
                WM_INITDIALOG => {
                    if state.ready || !fit_work_area(hwnd) {
                        return cancel();
                    }
                    if !load(edit, &state.doc) || FAILED.get() || SetTimer(hwnd, 1, 150, None) == 0 {
                        return cancel();
                    }
                    state.ready = true;
                    SetForegroundWindow(hwnd);
                    1
                }
                WM_TIMER if state.ready => {
                    if !(state.live)() {
                        return cancel();
                    }
                    let enabled = at_end(hwnd, edit, n);
                    EnableWindow(confirm, enabled as i32);
                    1
                }
                WM_CLOSE => cancel(),
                WM_COMMAND if w as u16 as i32 == IDCANCEL => cancel(),
                WM_COMMAND if w == CONFIRM as usize && l == confirm as isize && state.ready => {
                    state.ready = false;
                    if GetWindowLongW(confirm, GWL_STYLE) as u32 & WS_DISABLED != 0
                        || !at_end(hwnd, edit, n)
                    {
                        return cancel();
                    }
                    state.receipt = read(edit, &state.doc);
                    if state.receipt.is_none() || FAILED.get() || !(state.live)() {
                        return cancel();
                    }
                    EndDialog(hwnd, CONFIRM as isize);
                    1
                }
                _ => 0,
            }
        })
    }

    pub(super) fn confirm(text: &str, live: Arc<dyn Fn() -> bool + Send + Sync>) -> PromptAnswer {
        if !live() {
            return PromptAnswer::Cancelled;
        }
        let Some(doc) = Document::new(text) else {
            return PromptAnswer::Unavailable;
        };
        let template = template();
        if ACTIVE.with(|slot| slot.try_borrow().map_or(true, |active| active.is_some())) {
            return PromptAnswer::Unavailable;
        }
        ACTIVE.set(Some(Dialog {
            doc,
            live,
            receipt: None,
            ready: false,
        }));
        FAILED.set(false);
        // SAFETY: the template stays aligned and alive through the modal call. No
        // borrowed application data passes through Windows; the dialog has no
        // caller-provided owner or identity.
        let result = unsafe {
            DialogBoxIndirectParamW(
                GetModuleHandleW(null()),
                template.as_ptr().cast(),
                null_mut(),
                Some(procedure),
                0,
            )
        };
        let state = ACTIVE.take();
        let Some(state) = state else {
            return PromptAnswer::Unavailable;
        };
        if result == CONFIRM as isize
            && !FAILED.get()
            && (state.live)()
            && state.receipt.as_ref().is_some_and(|receipt| state.doc.matches(receipt))
        {
            PromptAnswer::Confirmed
        } else {
            PromptAnswer::Cancelled
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn compact_controls_stay_inside_small_scaled_clients() {
            for (w, h, x, y) in [(992, 562, 32, 32), (624, 340, 16, 16), (672, 352, 32, 32)] {
                let [(_, body), (_, note), (_, cancel), (_, send)] = compact_layout(w, h, x, y).unwrap();
                for [left, top, width, height] in [body, note, cancel, send] {
                    assert!(left >= 0 && top >= 0 && width > 0 && height > 0);
                    assert!(left + width <= w && top + height <= h);
                }
                assert!(body[3] >= y && body[1] + body[3] <= note[1]);
                assert!(note[1] + note[3] <= send[1]);
                assert!(cancel[0] + cancel[2] <= send[0]);
            }
            assert!(compact_layout(300, 100, 32, 32).is_none());
        }

        #[test]
        fn document_matches_exact_utf16_readback_only() {
            let doc = Document::new("工具\r\n- demo — text\r\n").unwrap();
            let units = doc.units.clone();
            assert!(doc.matches(&units));
            let mut changed = units.clone();
            *changed.last_mut().unwrap() = b'!' as u16;
            assert!(!doc.matches(&changed));
            assert!(Document::new("").is_none());
            assert!(Document::new("a\0b").is_none());
        }
    }
}

pub(super) fn confirm(text: &str, live: Arc<dyn Fn() -> bool + Send + Sync>) -> PromptAnswer {
    #[cfg(windows)]
    {
        platform::confirm(text, live)
    }
    #[cfg(not(windows))]
    {
        let _ = (text, live);
        PromptAnswer::Unavailable
    }
}
