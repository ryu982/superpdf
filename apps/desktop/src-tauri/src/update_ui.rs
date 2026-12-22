//! Native Win32 Update Progress Window (zero WebView2, zero PowerShell, boots in ~5ms).
//!
//! Displays a crisp, DPI-aware, double-buffered GDI progress dialog whenever SuperPDF
//! applies a staged update on Exit, Restart, or Click-to-Apply so the user sees exact
//! real-time installation & verification progress instead of an invisible background script.

#[cfg(target_os = "windows")]
mod win {
    use parking_lot::Mutex;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::Arc;

    const CLASS_NAME: &str = "SuperPDF_UpdateProgress_Class";

    const WS_POPUP: u32 = 0x8000_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const WS_EX_TOPMOST: u32 = 0x0000_0008;
    const WS_EX_APPWINDOW: u32 = 0x0004_0000;
    const CS_HREDRAW: u32 = 0x0002;
    const CS_VREDRAW: u32 = 0x0001;
    const CS_DROPSHADOW: u32 = 0x0002_0000;

    const WM_DESTROY: u32 = 0x0002;
    const WM_CLOSE: u32 = 0x0010;
    const WM_PAINT: u32 = 0x000F;
    const WM_ERASEBKGND: u32 = 0x0014;
    const WM_NCHITTEST: u32 = 0x0084;
    const WM_TIMER: u32 = 0x0113;
    const WM_SETICON: u32 = 0x0080;
    const WM_APP: u32 = 0x8000;
    const WM_APP_REFRESH: u32 = WM_APP + 1;
    const WM_APP_CLOSE: u32 = WM_APP + 2;

    const HTCAPTION: isize = 2;
    const TIMER_ID: usize = 1;
    const SPI_GETWORKAREA: u32 = 0x0030;
    const IDC_ARROW: usize = 32512;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;
    const SRCCOPY: u32 = 0x00CC_0020;
    const TRANSPARENT: i32 = 1;
    const DT_LEFT: u32 = 0x0000;
    const DT_CENTER: u32 = 0x0001;
    const DT_RIGHT: u32 = 0x0002;
    const DT_VCENTER: u32 = 0x0004;
    const DT_SINGLELINE: u32 = 0x0020;
    const DT_END_ELLIPSIS: u32 = 0x8000;
    const DT_NOPREFIX: u32 = 0x0800;
    const CLEARTYPE_QUALITY: u32 = 5;
    const PS_SOLID: i32 = 0;
    const NULL_BRUSH: i32 = 5;
    const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;

    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct RECT {
        left: i32,
        top: i32,
        right: i32,
        bottom: i32,
    }

    #[repr(C)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct MSG {
        hwnd: isize,
        message: u32,
        w_param: usize,
        l_param: isize,
        time: u32,
        pt: POINT,
        l_private: u32,
    }

    #[repr(C)]
    struct PAINTSTRUCT {
        hdc: isize,
        f_erase: i32,
        rc_paint: RECT,
        f_restore: i32,
        f_inc_update: i32,
        rgb_reserved: [u8; 32],
    }

    #[repr(C)]
    struct WNDCLASSEXW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: Option<unsafe extern "system" fn(isize, u32, usize, isize) -> isize>,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: isize,
        h_icon: isize,
        h_cursor: isize,
        h_br_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: isize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WNDCLASSEXW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: isize,
            h_menu: isize,
            h_instance: isize,
            lp_param: *mut c_void,
        ) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, w_param: usize, l_param: isize) -> isize;
        fn GetMessageW(lp_msg: *mut MSG, hwnd: isize, w_min: u32, w_max: u32) -> i32;
        fn TranslateMessage(lp_msg: *const MSG) -> i32;
        fn DispatchMessageW(lp_msg: *const MSG) -> isize;
        fn PostMessageW(hwnd: isize, msg: u32, w_param: usize, l_param: isize) -> i32;
        fn SendMessageW(hwnd: isize, msg: u32, w_param: usize, l_param: isize) -> isize;
        fn PostQuitMessage(n_exit_code: i32);
        fn DestroyWindow(hwnd: isize) -> i32;
        fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
        fn UpdateWindow(hwnd: isize) -> i32;
        fn InvalidateRect(hwnd: isize, lp_rect: *const RECT, b_erase: i32) -> i32;
        fn BeginPaint(hwnd: isize, lp_paint: *mut PAINTSTRUCT) -> isize;
        fn EndPaint(hwnd: isize, lp_paint: *const PAINTSTRUCT) -> i32;
        fn GetClientRect(hwnd: isize, lp_rect: *mut RECT) -> i32;
        fn FillRect(hdc: isize, lprc: *const RECT, hbr: isize) -> i32;
        fn DrawTextW(
            hdc: isize,
            lpch_text: *const u16,
            cch_text: i32,
            lprc: *mut RECT,
            format: u32,
        ) -> i32;
        fn LoadCursorW(h_instance: isize, lp_cursor_name: *const u16) -> isize;
        fn LoadIconW(h_instance: isize, lp_icon_name: *const u16) -> isize;
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut c_void,
            f_win_ini: u32,
        ) -> i32;
        fn SetTimer(
            hwnd: isize,
            n_id_event: usize,
            u_elapse: u32,
            lp_timer_func: *const c_void,
        ) -> usize;
        fn KillTimer(hwnd: isize, u_id_event: usize) -> i32;
        fn FindWindowW(lp_class_name: *const u16, lp_window_name: *const u16) -> isize;
        fn IsIconic(hwnd: isize) -> i32;
        fn BringWindowToTop(hwnd: isize) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn SetProcessDpiAwarenessContext(value: isize) -> i32;
        fn GetDpiForWindow(hwnd: isize) -> u32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn CreateCompatibleBitmap(hdc: isize, cx: i32, cy: i32) -> isize;
        fn SelectObject(hdc: isize, h: isize) -> isize;
        fn DeleteObject(ho: isize) -> i32;
        fn DeleteDC(hdc: isize) -> i32;
        fn BitBlt(
            hdc: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            hdc_src: isize,
            x1: i32,
            y1: i32,
            rop: u32,
        ) -> i32;
        fn CreateSolidBrush(color: u32) -> isize;
        fn CreatePen(i_style: i32, c_width: i32, color: u32) -> isize;
        fn GetStockObject(i: i32) -> isize;
        fn RoundRect(
            hdc: isize,
            left: i32,
            top: i32,
            right: i32,
            bottom: i32,
            width: i32,
            height: i32,
        ) -> i32;
        fn Rectangle(hdc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
        fn SetBkMode(hdc: isize, mode: i32) -> i32;
        fn SetTextColor(hdc: isize, color: u32) -> u32;
        fn CreateFontW(
            c_height: i32,
            c_width: i32,
            c_escapement: i32,
            c_orientation: i32,
            c_weight: i32,
            b_italic: u32,
            b_underline: u32,
            b_strike_out: u32,
            i_char_set: u32,
            i_out_precision: u32,
            i_clip_precision: u32,
            i_quality: u32,
            i_pitch_and_family: u32,
            psz_face_name: *const u16,
        ) -> isize;
    }

    const fn rgb(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum UiTone {
        Working,
        Done,
        Error,
    }

    struct ProgressState {
        title: String,
        status: String,
        detail: String,
        footer: String,
        percent: f32,
        creep_cap: f32,
        shimmer_phase: f32,
        tone: UiTone,
        allow_user_close: bool,
    }

    struct Shared {
        state: Mutex<ProgressState>,
        hwnd: AtomicIsize,
        closing: AtomicBool,
    }

    static ACTIVE_SHARED: Mutex<Option<Arc<Shared>>> = Mutex::new(None);

    #[derive(Clone)]
    pub struct ProgressHandle {
        shared: Arc<Shared>,
    }

    impl ProgressHandle {
        pub fn set_progress(
            &self,
            percent: u8,
            status: impl Into<String>,
            detail: impl Into<String>,
        ) {
            {
                let mut g = self.shared.state.lock();
                g.percent = (percent.min(100)) as f32;
                g.creep_cap = g.percent;
                g.status = status.into();
                g.detail = detail.into();
                g.tone = UiTone::Working;
            }
            self.notify_refresh();
        }

        pub fn set_auto_creep(&self, cap_percent: u8) {
            {
                let mut g = self.shared.state.lock();
                g.creep_cap = (cap_percent.min(98)) as f32;
            }
            self.notify_refresh();
        }

        pub fn set_footer(&self, footer: impl Into<String>) {
            {
                let mut g = self.shared.state.lock();
                g.footer = footer.into();
            }
            self.notify_refresh();
        }

        pub fn set_done(&self, status: impl Into<String>, detail: impl Into<String>) {
            {
                let mut g = self.shared.state.lock();
                g.percent = 100.0;
                g.creep_cap = 100.0;
                g.status = status.into();
                g.detail = detail.into();
                g.tone = UiTone::Done;
                g.allow_user_close = true;
            }
            self.notify_refresh();
        }

        pub fn set_error(&self, status: impl Into<String>, detail: impl Into<String>) {
            {
                let mut g = self.shared.state.lock();
                g.creep_cap = g.percent;
                g.status = status.into();
                g.detail = detail.into();
                g.tone = UiTone::Error;
                g.allow_user_close = true;
            }
            self.notify_refresh();
        }

        pub fn close(&self) {
            self.shared.closing.store(true, Ordering::SeqCst);
            let hwnd = self.shared.hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                unsafe {
                    PostMessageW(hwnd, WM_APP_CLOSE, 0, 0);
                }
            }
        }

        fn notify_refresh(&self) {
            let hwnd = self.shared.hwnd.load(Ordering::SeqCst);
            if hwnd != 0 {
                unsafe {
                    PostMessageW(hwnd, WM_APP_REFRESH, 0, 0);
                }
            }
        }
    }

    unsafe fn make_font(height_px: i32, weight: i32) -> isize {
        let face = to_wide("Malgun Gothic");
        CreateFontW(
            -height_px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            1, // DEFAULT_CHARSET
            0,
            0,
            CLEARTYPE_QUALITY,
            0,
            face.as_ptr(),
        )
    }

    unsafe fn paint_window(hwnd: isize, hdc: isize, shared: &Shared) {
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc);
        let w = (rc.right - rc.left).max(1);
        let h = (rc.bottom - rc.top).max(1);

        let dpi = GetDpiForWindow(hwnd).max(96) as f32;
        let sc = |dip: f32| -> i32 { (dip * dpi / 96.0).round() as i32 };

        let snap = {
            let g = shared.state.lock();
            (
                g.title.clone(),
                g.status.clone(),
                g.detail.clone(),
                g.footer.clone(),
                g.percent,
                g.shimmer_phase,
                g.tone,
            )
        };
        let (title, status, detail, footer, percent, shimmer_phase, tone) = snap;

        let mem_dc = CreateCompatibleDC(hdc);
        let mem_bmp = CreateCompatibleBitmap(hdc, w, h);
        let old_bmp = SelectObject(mem_dc, mem_bmp);

        // Background
        let bg_brush = CreateSolidBrush(rgb(255, 255, 255));
        FillRect(mem_dc, &rc, bg_brush);
        DeleteObject(bg_brush);

        let accent = match tone {
            UiTone::Working => rgb(217, 67, 43), // SuperPDF crimson #D9432B
            UiTone::Done => rgb(22, 163, 74),    // Emerald #16A34A
            UiTone::Error => rgb(220, 38, 38),   // Rose/Red #DC2626
        };

        // Top 4px accent bar
        let stripe_h = sc(4.0).max(3);
        let stripe_rc = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: stripe_h,
        };
        let accent_brush = CreateSolidBrush(accent);
        FillRect(mem_dc, &stripe_rc, accent_brush);

        // Outer subtle border
        let border_pen = CreatePen(PS_SOLID, 1, rgb(203, 213, 225));
        let old_pen = SelectObject(mem_dc, border_pen);
        let old_brush = SelectObject(mem_dc, GetStockObject(NULL_BRUSH));
        Rectangle(mem_dc, 0, 0, w, h);
        SelectObject(mem_dc, old_brush);
        SelectObject(mem_dc, old_pen);
        DeleteObject(border_pen);

        SetBkMode(mem_dc, TRANSPARENT);
        let pad_x = sc(22.0);

        // Badge "S"
        let badge_sz = sc(26.0);
        let badge_y = stripe_h + sc(18.0);
        let badge_pen = CreatePen(PS_SOLID, 1, accent);
        let op = SelectObject(mem_dc, badge_pen);
        let ob = SelectObject(mem_dc, accent_brush);
        RoundRect(
            mem_dc,
            pad_x,
            badge_y,
            pad_x + badge_sz,
            badge_y + badge_sz,
            sc(6.0),
            sc(6.0),
        );
        SelectObject(mem_dc, ob);
        SelectObject(mem_dc, op);
        DeleteObject(badge_pen);

        let font_badge = make_font(sc(15.0), 800);
        let old_font = SelectObject(mem_dc, font_badge);
        SetTextColor(mem_dc, rgb(255, 255, 255));
        let mut badge_rc = RECT {
            left: pad_x,
            top: badge_y,
            right: pad_x + badge_sz,
            bottom: badge_y + badge_sz,
        };
        let s_w = to_wide("S");
        DrawTextW(
            mem_dc,
            s_w.as_ptr(),
            -1,
            &mut badge_rc,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE,
        );
        DeleteObject(font_badge);

        // Title + Percentage
        let font_title = make_font(sc(15.0), 700);
        SelectObject(mem_dc, font_title);
        SetTextColor(mem_dc, rgb(15, 23, 42));
        let pct_w = sc(58.0);
        let mut title_rc = RECT {
            left: pad_x + badge_sz + sc(10.0),
            top: badge_y,
            right: w - pad_x - pct_w,
            bottom: badge_y + badge_sz,
        };
        let title_w = to_wide(&title);
        DrawTextW(
            mem_dc,
            title_w.as_ptr(),
            -1,
            &mut title_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );

        SetTextColor(mem_dc, accent);
        let mut pct_rc = RECT {
            left: w - pad_x - pct_w,
            top: badge_y,
            right: w - pad_x,
            bottom: badge_y + badge_sz,
        };
        let pct_str = format!("{}%", percent.round().clamp(0.0, 100.0) as u32);
        let pct_w_str = to_wide(&pct_str);
        DrawTextW(
            mem_dc,
            pct_w_str.as_ptr(),
            -1,
            &mut pct_rc,
            DT_RIGHT | DT_VCENTER | DT_SINGLELINE,
        );
        DeleteObject(font_title);

        // Status line
        let status_y = badge_y + badge_sz + sc(14.0);
        let font_status = make_font(sc(13.5), 700);
        SelectObject(mem_dc, font_status);
        SetTextColor(
            mem_dc,
            if tone == UiTone::Error {
                rgb(185, 28, 28)
            } else {
                rgb(30, 41, 59)
            },
        );
        let mut status_rc = RECT {
            left: pad_x,
            top: status_y,
            right: w - pad_x,
            bottom: status_y + sc(20.0),
        };
        let status_w = to_wide(&status);
        DrawTextW(
            mem_dc,
            status_w.as_ptr(),
            -1,
            &mut status_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        DeleteObject(font_status);

        // Detail line
        let detail_y = status_y + sc(22.0);
        let font_detail = make_font(sc(11.5), 400);
        SelectObject(mem_dc, font_detail);
        SetTextColor(mem_dc, rgb(71, 85, 105));
        let mut detail_rc = RECT {
            left: pad_x,
            top: detail_y,
            right: w - pad_x,
            bottom: detail_y + sc(18.0),
        };
        let detail_w = to_wide(&detail);
        DrawTextW(
            mem_dc,
            detail_w.as_ptr(),
            -1,
            &mut detail_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        DeleteObject(font_detail);

        // Progress Bar Track
        let bar_y = detail_y + sc(26.0);
        let bar_h = sc(12.0).max(8);
        let bar_w = (w - pad_x * 2).max(40);
        let track_brush = CreateSolidBrush(rgb(226, 232, 240));
        let track_pen = CreatePen(PS_SOLID, 1, rgb(203, 213, 225));
        let op2 = SelectObject(mem_dc, track_pen);
        let ob2 = SelectObject(mem_dc, track_brush);
        RoundRect(
            mem_dc,
            pad_x,
            bar_y,
            pad_x + bar_w,
            bar_y + bar_h,
            bar_h,
            bar_h,
        );
        SelectObject(mem_dc, ob2);
        SelectObject(mem_dc, op2);
        DeleteObject(track_pen);
        DeleteObject(track_brush);

        // Progress Bar Fill
        let frac = (percent / 100.0).clamp(0.0, 1.0);
        let fill_w = ((bar_w as f32) * frac).round() as i32;
        if fill_w > 2 {
            let fill_pen = CreatePen(PS_SOLID, 1, accent);
            let op3 = SelectObject(mem_dc, fill_pen);
            let ob3 = SelectObject(mem_dc, accent_brush);
            RoundRect(
                mem_dc,
                pad_x,
                bar_y,
                pad_x + fill_w.min(bar_w),
                bar_y + bar_h,
                bar_h,
                bar_h,
            );
            SelectObject(mem_dc, ob3);
            SelectObject(mem_dc, op3);
            DeleteObject(fill_pen);

            // Subtle animated shimmer while working so the bar clearly feels alive during NSIS install
            if tone == UiTone::Working && fill_w > sc(36.0) {
                let glow_w = sc(44.0).min(fill_w / 2);
                let travel = (fill_w - glow_w).max(1) as f32;
                let gx = pad_x + (shimmer_phase * travel).round() as i32;
                let glow_rc = RECT {
                    left: gx.max(pad_x + 2),
                    top: bar_y + 2,
                    right: (gx + glow_w).min(pad_x + fill_w - 2),
                    bottom: bar_y + bar_h - 2,
                };
                if glow_rc.right > glow_rc.left {
                    let glow_brush = CreateSolidBrush(rgb(244, 126, 106));
                    FillRect(mem_dc, &glow_rc, glow_brush);
                    DeleteObject(glow_brush);
                }
            }
        }

        // Footer hint
        let footer_y = bar_y + bar_h + sc(12.0);
        let font_footer = make_font(sc(11.0), 400);
        SelectObject(mem_dc, font_footer);
        SetTextColor(mem_dc, rgb(100, 116, 139));
        let mut footer_rc = RECT {
            left: pad_x,
            top: footer_y,
            right: w - pad_x,
            bottom: h - sc(10.0),
        };
        let footer_w = to_wide(&footer);
        DrawTextW(
            mem_dc,
            footer_w.as_ptr(),
            -1,
            &mut footer_rc,
            DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS | DT_NOPREFIX,
        );
        DeleteObject(font_footer);

        SelectObject(mem_dc, old_font);
        DeleteObject(accent_brush);

        BitBlt(hdc, 0, 0, w, h, mem_dc, 0, 0, SRCCOPY);
        SelectObject(mem_dc, old_bmp);
        DeleteObject(mem_bmp);
        DeleteDC(mem_dc);
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: isize,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        match msg {
            WM_ERASEBKGND => 1,
            WM_NCHITTEST => HTCAPTION,
            WM_TIMER => {
                if let Some(shared) = ACTIVE_SHARED.lock().clone() {
                    let mut dirty = false;
                    {
                        let mut g = shared.state.lock();
                        if g.tone == UiTone::Working {
                            if g.percent < g.creep_cap {
                                let rem = g.creep_cap - g.percent;
                                g.percent = (g.percent + (rem * 0.035).max(0.25)).min(g.creep_cap);
                            }
                            g.shimmer_phase += 0.045;
                            if g.shimmer_phase > 1.0 {
                                g.shimmer_phase = 0.0;
                            }
                            dirty = true;
                        }
                    }
                    if dirty {
                        InvalidateRect(hwnd, std::ptr::null(), 0);
                    }
                }
                0
            }
            WM_APP_REFRESH => {
                InvalidateRect(hwnd, std::ptr::null(), 0);
                0
            }
            WM_APP_CLOSE => {
                KillTimer(hwnd, TIMER_ID);
                DestroyWindow(hwnd);
                0
            }
            WM_CLOSE => {
                let allow = ACTIVE_SHARED
                    .lock()
                    .as_ref()
                    .map(|s| s.closing.load(Ordering::SeqCst) || s.state.lock().allow_user_close)
                    .unwrap_or(true);
                if allow {
                    KillTimer(hwnd, TIMER_ID);
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let hdc = BeginPaint(hwnd, &mut ps);
                if let Some(shared) = ACTIVE_SHARED.lock().clone() {
                    paint_window(hwnd, hdc, &shared);
                }
                EndPaint(hwnd, &ps);
                0
            }
            WM_DESTROY => {
                KillTimer(hwnd, TIMER_ID);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w_param, l_param),
        }
    }

    pub fn bring_existing_progress_window_to_front() -> bool {
        let cls = to_wide(CLASS_NAME);
        unsafe {
            let hwnd = FindWindowW(cls.as_ptr(), std::ptr::null());
            if hwnd == 0 {
                return false;
            }
            if IsIconic(hwnd) != 0 {
                ShowWindow(hwnd, SW_RESTORE);
            } else {
                ShowWindow(hwnd, SW_SHOW);
            }
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            true
        }
    }

    pub fn run_with_progress_window<F>(
        title: &str,
        initial_status: &str,
        initial_footer: &str,
        worker: F,
    ) where
        F: FnOnce(ProgressHandle) + Send + 'static,
    {
        let shared = Arc::new(Shared {
            state: Mutex::new(ProgressState {
                title: title.to_string(),
                status: initial_status.to_string(),
                detail: "잠시만 기다려 주세요...".to_string(),
                footer: initial_footer.to_string(),
                percent: 8.0,
                creep_cap: 15.0,
                shimmer_phase: 0.0,
                tone: UiTone::Working,
                allow_user_close: false,
            }),
            hwnd: AtomicIsize::new(0),
            closing: AtomicBool::new(false),
        });
        *ACTIVE_SHARED.lock() = Some(Arc::clone(&shared));

        let handle = ProgressHandle {
            shared: Arc::clone(&shared),
        };

        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let hinst = GetModuleHandleW(std::ptr::null());
            let cls_w = to_wide(CLASS_NAME);
            let title_w = to_wide(title);
            let app_icon = LoadIconW(hinst, 32512usize as *const u16);

            let wc = WNDCLASSEXW {
                cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW | CS_DROPSHADOW,
                lpfn_wnd_proc: Some(wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinst,
                h_icon: app_icon,
                h_cursor: LoadCursorW(0, IDC_ARROW as *const u16),
                h_br_background: 0,
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: cls_w.as_ptr(),
                h_icon_sm: app_icon,
            };
            let _ = RegisterClassExW(&wc);

            let mut work = RECT {
                left: 0,
                top: 0,
                right: 1280,
                bottom: 800,
            };
            SystemParametersInfoW(
                SPI_GETWORKAREA,
                0,
                &mut work as *mut RECT as *mut c_void,
                0,
            );

            // Compute DPI-scaled centered card size
            let base_w = 460;
            let base_h = 182;
            let x = work.left + ((work.right - work.left - base_w) / 2).max(20);
            let y = work.top + ((work.bottom - work.top - base_h) / 2).max(20);

            let hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_APPWINDOW,
                cls_w.as_ptr(),
                title_w.as_ptr(),
                WS_POPUP | WS_VISIBLE,
                x,
                y,
                base_w,
                base_h,
                0,
                0,
                hinst,
                std::ptr::null_mut(),
            );

            if hwnd == 0 {
                // Headless / window creation failed -> still execute the update worker synchronously!
                worker(handle);
                *ACTIVE_SHARED.lock() = None;
                return;
            }

            // Re-center accurately if monitor DPI != 96
            let dpi = GetDpiForWindow(hwnd).max(96) as i32;
            if dpi != 96 {
                let sw = base_w * dpi / 96;
                let sh = base_h * dpi / 96;
                let sx = work.left + ((work.right - work.left - sw) / 2).max(20);
                let sy = work.top + ((work.bottom - work.top - sh) / 2).max(20);
                #[link(name = "user32")]
                extern "system" {
                    fn SetWindowPos(
                        hwnd: isize,
                        after: isize,
                        x: i32,
                        y: i32,
                        cx: i32,
                        cy: i32,
                        flags: u32,
                    ) -> i32;
                }
                const SWP_NOZORDER: u32 = 0x0004;
                SetWindowPos(hwnd, 0, sx, sy, sw, sh, SWP_NOZORDER);
            }

            if app_icon != 0 {
                SendMessageW(hwnd, WM_SETICON, ICON_SMALL, app_icon);
                SendMessageW(hwnd, WM_SETICON, ICON_BIG, app_icon);
            }

            shared.hwnd.store(hwnd, Ordering::SeqCst);
            ShowWindow(hwnd, SW_SHOW);
            UpdateWindow(hwnd);
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            SetTimer(hwnd, TIMER_ID, 60, std::ptr::null());

            // Spawn the update worker now that the progress window is live on screen!
            let worker_handle = handle.clone();
            std::thread::Builder::new()
                .name("superpdf-update-worker".into())
                .spawn(move || {
                    worker(worker_handle.clone());
                    worker_handle.close();
                })
                .ok();

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            shared.hwnd.store(0, Ordering::SeqCst);
        }

        *ACTIVE_SHARED.lock() = None;
    }
}

#[cfg(target_os = "windows")]
pub use win::{bring_existing_progress_window_to_front, run_with_progress_window};

#[cfg(not(target_os = "windows"))]
#[derive(Clone)]
pub struct ProgressHandle;

#[cfg(not(target_os = "windows"))]
impl ProgressHandle {
    pub fn set_progress(&self, _p: u8, _s: impl Into<String>, _d: impl Into<String>) {}
    pub fn set_auto_creep(&self, _cap: u8) {}
    pub fn set_footer(&self, _f: impl Into<String>) {}
    pub fn set_done(&self, _s: impl Into<String>, _d: impl Into<String>) {}
    pub fn set_error(&self, _s: impl Into<String>, _d: impl Into<String>) {}
    pub fn close(&self) {}
}

#[cfg(not(target_os = "windows"))]
pub fn bring_existing_progress_window_to_front() -> bool {
    false
}

#[cfg(not(target_os = "windows"))]
pub fn run_with_progress_window<F>(_t: &str, _s: &str, _f: &str, worker: F)
where
    F: FnOnce(ProgressHandle) + Send + 'static,
{
    worker(ProgressHandle);
}
