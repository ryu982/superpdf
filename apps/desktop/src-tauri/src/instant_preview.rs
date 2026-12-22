//! Native Win32 instant first-page preview window.
//!
//! Launches at T=1ms (in parallel with WebView2 initialization) whenever SuperPDF is cold-launched
//! with a file argument, paints the real PDFium-rendered Page 1 directly via Win32 `StretchDIBits`
//! as soon as the parallel pre-loader finishes (~100-200ms), and performs a zero-flicker atomic
//! handoff to the Tauri/WebView2 window the moment Svelte paints its first frame.

#[cfg(target_os = "windows")]
mod win {
    use parking_lot::Mutex;
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
    use std::sync::{Arc, OnceLock};
    use superpdf_core::RenderedBmp;

    const WS_OVERLAPPEDWINDOW: u32 = 0x00CF_0000;
    const WS_VISIBLE: u32 = 0x1000_0000;
    const CS_HREDRAW: u32 = 0x0002;
    const CS_VREDRAW: u32 = 0x0001;
    const WM_DESTROY: u32 = 0x0002;
    const WM_CLOSE: u32 = 0x0010;
    const WM_ERASEBKGND: u32 = 0x0014;
    const WM_PAINT: u32 = 0x000F;
    const WM_KEYDOWN: u32 = 0x0100;
    const WM_APP: u32 = 0x8000;
    const WM_APP_UPDATE_FRAME: u32 = WM_APP + 1;
    const WM_APP_CLOSE_SILENT: u32 = WM_APP + 2;
    const VK_ESCAPE: usize = 0x1B;

    const SW_SHOW: i32 = 5;
    const SW_SHOWMAXIMIZED: i32 = 3;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const SWP_SHOWWINDOW: u32 = 0x0040;
    const SPI_GETWORKAREA: u32 = 0x0030;
    const IDC_ARROW: usize = 32512;
    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    const WM_SETICON: u32 = 0x0080;

    const HALFTONE: i32 = 4;
    const DIB_RGB_COLORS: u32 = 0;
    const SRCCOPY: u32 = 0x00CC_0020;
    const BI_RGB: u32 = 0;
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
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: isize,
    }

    #[repr(C)]
    struct BITMAPINFOHEADER {
        bi_size: u32,
        bi_width: i32,
        bi_height: i32,
        bi_planes: u16,
        bi_bit_count: u16,
        bi_compression: u32,
        bi_size_image: u32,
        bi_x_pels_per_meter: i32,
        bi_y_pels_per_meter: i32,
        bi_clr_used: u32,
        bi_clr_important: u32,
    }

    #[repr(C)]
    struct BITMAPINFO {
        bmi_header: BITMAPINFOHEADER,
        bmi_colors: [u32; 1],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn ExtractIconExW(
            lpsz_file: *const u16,
            n_icon_index: i32,
            phicon_large: *mut isize,
            phicon_small: *mut isize,
            n_icons: u32,
        ) -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn SetProcessDpiAwarenessContext(value: isize) -> i32;
        fn GetDpiForSystem() -> u32;
        fn GetDpiForWindow(hwnd: isize) -> u32;
        fn AdjustWindowRectExForDpi(
            lp_rect: *mut RECT,
            dw_style: u32,
            b_menu: i32,
            dw_ex_style: u32,
            dpi: u32,
        ) -> i32;
        fn SystemParametersInfoW(
            ui_action: u32,
            ui_param: u32,
            pv_param: *mut c_void,
            f_win_ini: u32,
        ) -> i32;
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
        fn LoadCursorW(h_instance: isize, lp_cursor_name: *const u16) -> isize;
        fn ShowWindow(hwnd: isize, n_cmd_show: i32) -> i32;
        fn UpdateWindow(hwnd: isize) -> i32;
        fn InvalidateRect(hwnd: isize, lp_rect: *const RECT, b_erase: i32) -> i32;
        fn GetClientRect(hwnd: isize, lp_rect: *mut RECT) -> i32;
        fn GetWindowRect(hwnd: isize, lp_rect: *mut RECT) -> i32;
        fn IsZoomed(hwnd: isize) -> i32;
        fn SetWindowPos(
            hwnd: isize,
            hwnd_insert_after: isize,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
        fn BringWindowToTop(hwnd: isize) -> i32;
        fn PostMessageW(hwnd: isize, msg: u32, w_param: usize, l_param: isize) -> i32;
        fn SendMessageW(hwnd: isize, msg: u32, w_param: usize, l_param: isize) -> isize;
        fn DestroyWindow(hwnd: isize) -> i32;
        fn PostQuitMessage(n_exit_code: i32);
        fn GetMessageW(
            lp_msg: *mut MSG,
            hwnd: isize,
            w_msg_filter_min: u32,
            w_msg_filter_max: u32,
        ) -> i32;
        fn TranslateMessage(lp_msg: *const MSG) -> i32;
        fn DispatchMessageW(lp_msg: *const MSG) -> isize;
        fn BeginPaint(hwnd: isize, lp_paint: *mut PAINTSTRUCT) -> isize;
        fn EndPaint(hwnd: isize, lp_paint: *const PAINTSTRUCT) -> i32;
        fn FillRect(hdc: isize, lprc: *const RECT, hbr: isize) -> i32;
    }

    #[link(name = "gdi32")]
    extern "system" {
        fn CreateSolidBrush(color: u32) -> isize;
        fn DeleteObject(ho: isize) -> i32;
        fn CreateCompatibleDC(hdc: isize) -> isize;
        fn DeleteDC(hdc: isize) -> i32;
        fn CreateCompatibleBitmap(hdc: isize, cx: i32, cy: i32) -> isize;
        fn SelectObject(hdc: isize, h: isize) -> isize;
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
        fn SetStretchBltMode(hdc: isize, mode: i32) -> i32;
        fn SetBrushOrgEx(hdc: isize, x: i32, y: i32, lppt: *mut POINT) -> i32;
        fn StretchDIBits(
            hdc: isize,
            x_dest: i32,
            y_dest: i32,
            dest_width: i32,
            dest_height: i32,
            x_src: i32,
            y_src: i32,
            src_width: i32,
            src_height: i32,
            lp_bits: *const c_void,
            lpbmi: *const BITMAPINFO,
            i_usage: u32,
            rop: u32,
        ) -> i32;
        fn IntersectClipRect(hdc: isize, left: i32, top: i32, right: i32, bottom: i32) -> i32;
        fn SaveDC(hdc: isize) -> i32;
        fn RestoreDC(hdc: isize, n_saved_dc: i32) -> i32;
    }

    #[inline]
    const fn rgb(r: u8, g: u8, b: u8) -> u32 {
        (r as u32) | ((g as u32) << 8) | ((b as u32) << 16)
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct PreviewShared {
        hwnd: AtomicIsize,
        handed_off: AtomicBool,
        frame: Mutex<Option<RenderedBmp>>,
        saved_bounds: Mutex<Option<crate::win_platform::SavedWindowState>>,
    }

    static SHARED: OnceLock<Arc<PreviewShared>> = OnceLock::new();

    fn shared() -> &'static Arc<PreviewShared> {
        SHARED.get_or_init(|| {
            Arc::new(PreviewShared {
                hwnd: AtomicIsize::new(0),
                handed_off: AtomicBool::new(false),
                frame: Mutex::new(None),
                saved_bounds: Mutex::new(None),
            })
        })
    }

    fn fill_solid(hdc: isize, left: i32, top: i32, right: i32, bottom: i32, color: u32) {
        if right <= left || bottom <= top {
            return;
        }
        unsafe {
            let brush = CreateSolidBrush(color);
            let r = RECT {
                left,
                top,
                right,
                bottom,
            };
            FillRect(hdc, &r, brush);
            DeleteObject(brush);
        }
    }

    fn paint_preview(hwnd: isize) {
        unsafe {
            let mut ps: PAINTSTRUCT = std::mem::zeroed();
            let hdc = BeginPaint(hwnd, &mut ps);
            if hdc == 0 {
                return;
            }
            let mut rc = RECT::default();
            GetClientRect(hwnd, &mut rc);
            let cw = (rc.right - rc.left).max(1);
            let ch = (rc.bottom - rc.top).max(1);

            let mem_dc = CreateCompatibleDC(hdc);
            let mem_bmp = CreateCompatibleBitmap(hdc, cw, ch);
            let old_bmp = SelectObject(mem_dc, mem_bmp);

            let dpi = {
                let d = GetDpiForWindow(hwnd);
                if d == 0 { 96 } else { d }
            };
            let s = dpi as f32 / 96.0;
            let px = |logical: f32| -> i32 { (logical * s).round() as i32 };

            // Exact SuperPDF chrome layout matching App.svelte (zero jump on handoff!)
            let top_bar_h = px(32.0);
            let tab_bar_h = px(28.0);
            let ribbon_h = px(82.0);
            let top_chrome_h = top_bar_h + tab_bar_h + ribbon_h; // 142 logical px
            let status_h = px(28.0);
            let nav_w = px(252.0);
            let line = (px(1.0)).max(1);
            let canvas_top = top_chrome_h;
            let canvas_bottom = (ch - status_h).max(canvas_top + 1);
            let canvas_left = nav_w.min(cw);
            let canvas_w = (cw - canvas_left).max(1);

            // 1. Top bars (#F4F5F7 -> #FAFAFB -> #FFFFFF)
            fill_solid(mem_dc, 0, 0, cw, top_bar_h, rgb(244, 245, 247));
            fill_solid(mem_dc, 0, top_bar_h - line, cw, top_bar_h, rgb(220, 223, 228));
            fill_solid(mem_dc, 0, top_bar_h, cw, top_bar_h + tab_bar_h, rgb(250, 250, 251));
            fill_solid(
                mem_dc,
                0,
                top_bar_h + tab_bar_h - line,
                cw,
                top_bar_h + tab_bar_h,
                rgb(220, 223, 228),
            );
            fill_solid(mem_dc, 0, top_bar_h + tab_bar_h, cw, top_chrome_h, rgb(255, 255, 255));
            fill_solid(mem_dc, 0, top_chrome_h - line, cw, top_chrome_h, rgb(220, 223, 228));

            // Iconic SuperPDF red 'S' badge & File button hint
            fill_solid(mem_dc, px(8.0), px(8.0), px(24.0), px(24.0), rgb(217, 67, 43));
            fill_solid(mem_dc, px(6.0), top_bar_h + px(3.0), px(58.0), top_bar_h + tab_bar_h, rgb(217, 67, 43));

            // 2. Left navigation pane (#FCFCFD)
            fill_solid(mem_dc, 0, canvas_top, canvas_left, canvas_bottom, rgb(252, 252, 253));
            fill_solid(mem_dc, canvas_left - line, canvas_top, canvas_left, canvas_bottom, rgb(220, 223, 228));
            // Left pane header divider
            let pane_hdr_bottom = canvas_top + px(34.0);
            fill_solid(mem_dc, 0, pane_hdr_bottom - line, canvas_left - line, pane_hdr_bottom, rgb(220, 223, 228));
            // Left pane bottom sub-tabs strip (#F0F1F4)
            let subtab_top = (canvas_bottom - px(28.0)).max(pane_hdr_bottom);
            fill_solid(mem_dc, 0, subtab_top, canvas_left - line, canvas_bottom, rgb(240, 241, 244));
            fill_solid(mem_dc, 0, subtab_top, canvas_left - line, subtab_top + line, rgb(220, 223, 228));

            // 3. Main dark charcoal canvas (#2B2D30)
            fill_solid(mem_dc, canvas_left, canvas_top, cw, canvas_bottom, rgb(43, 45, 48));

            // 4. Bottom crimson status bar (#D9432B)
            fill_solid(mem_dc, 0, canvas_bottom, cw, ch, rgb(217, 67, 43));

            // 5. Render Page 1 bitmap (both main canvas AND left thumbnail!)
            let frame_opt = shared().frame.lock().clone();
            if let Some(bmp) = frame_opt {
                if bmp.width > 0 && bmp.height > 0 && bmp.bytes.len() > 54 {
                    let aspect = bmp.height as f32 / bmp.width as f32;
                    let bmi = BITMAPINFO {
                        bmi_header: BITMAPINFOHEADER {
                            bi_size: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                            bi_width: bmp.width as i32,
                            bi_height: -(bmp.height as i32), // top-down BGR24!
                            bi_planes: 1,
                            bi_bit_count: 24,
                            bi_compression: BI_RGB,
                            bi_size_image: (bmp.bytes.len() - 54) as u32,
                            bi_x_pels_per_meter: 2835,
                            bi_y_pels_per_meter: 2835,
                            bi_clr_used: 0,
                            bi_clr_important: 0,
                        },
                        bmi_colors: [0],
                    };
                    let bits_ptr = bmp.bytes[54..].as_ptr() as *const c_void;

                    // Main Page 1 surface (exact 660 CSS px width, p-6 = 24px top padding)
                    let saved = SaveDC(mem_dc);
                    IntersectClipRect(mem_dc, canvas_left, canvas_top, cw, canvas_bottom);
                    let max_w = (canvas_w - px(48.0)).max(px(200.0));
                    let page_w = px(660.0).min(max_w);
                    let page_h = ((page_w as f32) * aspect).round().max(1.0) as i32;
                    let page_x = canvas_left + (canvas_w - page_w) / 2;
                    let page_y = canvas_top + px(24.0);

                    // Drop shadow behind A4 sheet
                    let sh = px(6.0);
                    fill_solid(
                        mem_dc,
                        page_x + sh,
                        page_y + sh,
                        page_x + page_w + sh,
                        page_y + page_h + sh,
                        rgb(24, 26, 29),
                    );
                    SetStretchBltMode(mem_dc, HALFTONE);
                    SetBrushOrgEx(mem_dc, 0, 0, std::ptr::null_mut());
                    StretchDIBits(
                        mem_dc,
                        page_x,
                        page_y,
                        page_w,
                        page_h,
                        0,
                        0,
                        bmp.width as i32,
                        bmp.height as i32,
                        bits_ptr,
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                    RestoreDC(mem_dc, saved);

                    // Left thumbnail preview (128 CSS px width, crimson active border)
                    let saved_th = SaveDC(mem_dc);
                    IntersectClipRect(mem_dc, 0, pane_hdr_bottom, canvas_left - line, subtab_top);
                    let th_w = px(128.0);
                    let th_h = ((th_w as f32) * aspect).round().max(1.0) as i32;
                    let th_x = (canvas_left - th_w) / 2;
                    let th_y = pane_hdr_bottom + px(16.0);
                    let bdr = px(2.0).max(2);
                    fill_solid(
                        mem_dc,
                        th_x - bdr,
                        th_y - bdr,
                        th_x + th_w + bdr,
                        th_y + th_h + bdr,
                        rgb(217, 67, 43),
                    );
                    SetStretchBltMode(mem_dc, HALFTONE);
                    SetBrushOrgEx(mem_dc, 0, 0, std::ptr::null_mut());
                    StretchDIBits(
                        mem_dc,
                        th_x,
                        th_y,
                        th_w,
                        th_h,
                        0,
                        0,
                        bmp.width as i32,
                        bmp.height as i32,
                        bits_ptr,
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                    RestoreDC(mem_dc, saved_th);
                }
            } else {
                // Clean A4 paper placeholder while PDFium renders (~20-60ms)
                let saved = SaveDC(mem_dc);
                IntersectClipRect(mem_dc, canvas_left, canvas_top, cw, canvas_bottom);
                let max_w = (canvas_w - px(48.0)).max(px(200.0));
                let page_w = px(660.0).min(max_w);
                let page_h = ((page_w as f32) * 1.414).round() as i32;
                let page_x = canvas_left + (canvas_w - page_w) / 2;
                let page_y = canvas_top + px(24.0);
                fill_solid(mem_dc, page_x, page_y, page_x + page_w, page_y + page_h, rgb(255, 255, 255));
                RestoreDC(mem_dc, saved);
            }

            BitBlt(hdc, 0, 0, cw, ch, mem_dc, 0, 0, SRCCOPY);

            SelectObject(mem_dc, old_bmp);
            DeleteObject(mem_bmp);
            DeleteDC(mem_dc);
            EndPaint(hwnd, &ps);
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: isize,
        msg: u32,
        w_param: usize,
        l_param: isize,
    ) -> isize {
        match msg {
            WM_ERASEBKGND => 1,
            WM_PAINT => {
                paint_preview(hwnd);
                0
            }
            WM_APP_UPDATE_FRAME => {
                InvalidateRect(hwnd, std::ptr::null(), 0);
                UpdateWindow(hwnd);
                0
            }
            WM_APP_CLOSE_SILENT => {
                shared().hwnd.store(0, Ordering::SeqCst);
                DestroyWindow(hwnd);
                0
            }
            WM_KEYDOWN => {
                if w_param == VK_ESCAPE {
                    if !shared().handed_off.load(Ordering::SeqCst) {
                        std::process::exit(0);
                    }
                }
                0
            }
            WM_CLOSE => {
                if !shared().handed_off.load(Ordering::SeqCst) {
                    // User closed the preview window before WebView2 finished booting -> exit immediately!
                    std::process::exit(0);
                }
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                shared().hwnd.store(0, Ordering::SeqCst);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w_param, l_param),
        }
    }

    /// Spawns the native Win32 instant preview window on its own lightweight UI thread.
    /// Returns immediately (~1ms) so Tauri/WebView2 can initialize in parallel.
    pub fn spawn_instant_window(
        title: &str,
        saved: Option<crate::win_platform::SavedWindowState>,
    ) {
        let title_owned = title.to_string();
        let st = Arc::clone(shared());
        *st.saved_bounds.lock() = saved;

        std::thread::Builder::new()
            .name("superpdf-preview-ui".into())
            .spawn(move || unsafe {
                let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
                let h_instance = GetModuleHandleW(std::ptr::null());
                let class_name = to_wide("SuperPdfInstantPreviewWindow");

                let mut icon_big: isize = 0;
                let mut icon_small: isize = 0;
                if let Ok(exe) = std::env::current_exe() {
                    let exe_w = to_wide(&exe.to_string_lossy());
                    ExtractIconExW(exe_w.as_ptr(), 0, &mut icon_big, &mut icon_small, 1);
                }

                let wc = WNDCLASSEXW {
                    cb_size: std::mem::size_of::<WNDCLASSEXW>() as u32,
                    style: CS_HREDRAW | CS_VREDRAW,
                    lpfn_wnd_proc: Some(wnd_proc),
                    cb_cls_extra: 0,
                    cb_wnd_extra: 0,
                    h_instance,
                    h_icon: icon_big,
                    h_cursor: LoadCursorW(0, IDC_ARROW as *const u16),
                    hbr_background: 0,
                    lpsz_menu_name: std::ptr::null(),
                    lpsz_class_name: class_name.as_ptr(),
                    h_icon_sm: icon_small,
                };
                RegisterClassExW(&wc);

                let (x, y, win_w, win_h, start_maximized) = if let Some(s) = saved {
                    (s.x, s.y, s.width, s.height, s.maximized)
                } else {
                    let dpi = {
                        let d = GetDpiForSystem();
                        if d == 0 { 96 } else { d }
                    };
                    let scale = dpi as f32 / 96.0;
                    let mut work = RECT::default();
                    let has_work = SystemParametersInfoW(
                        SPI_GETWORKAREA,
                        0,
                        &mut work as *mut RECT as *mut c_void,
                        0,
                    ) != 0;

                    let mut rect = RECT {
                        left: 0,
                        top: 0,
                        right: (1360.0 * scale).round() as i32,
                        bottom: (880.0 * scale).round() as i32,
                    };
                    AdjustWindowRectExForDpi(&mut rect, WS_OVERLAPPEDWINDOW, 0, 0, dpi);
                    let mut w = rect.right - rect.left;
                    let mut h = rect.bottom - rect.top;

                    let (px, py) = if has_work {
                        let work_w = (work.right - work.left).max(640);
                        let work_h = (work.bottom - work.top).max(480);
                        w = w.min(work_w);
                        h = h.min(work_h);
                        (
                            work.left + (work_w - w) / 2,
                            work.top + (work_h - h) / 2,
                        )
                    } else {
                        (80, 50)
                    };
                    (px, py, w, h, false)
                };

                let title_w = to_wide(&title_owned);
                let hwnd = CreateWindowExW(
                    0,
                    class_name.as_ptr(),
                    title_w.as_ptr(),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    x,
                    y,
                    win_w,
                    win_h,
                    0,
                    0,
                    h_instance,
                    std::ptr::null_mut(),
                );
                if hwnd == 0 {
                    return;
                }

                if icon_big != 0 {
                    SendMessageW(hwnd, WM_SETICON, ICON_BIG, icon_big);
                }
                if icon_small != 0 {
                    SendMessageW(hwnd, WM_SETICON, ICON_SMALL, icon_small);
                }

                st.hwnd.store(hwnd, Ordering::SeqCst);
                ShowWindow(
                    hwnd,
                    if start_maximized {
                        SW_SHOWMAXIMIZED
                    } else {
                        SW_SHOW
                    },
                );
                UpdateWindow(hwnd);

                // If the pre-loader already finished before CreateWindowExW returned, paint right away!
                if st.frame.lock().is_some() {
                    InvalidateRect(hwnd, std::ptr::null(), 0);
                    UpdateWindow(hwnd);
                }

                let mut msg: MSG = std::mem::zeroed();
                while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            })
            .ok();
    }

    /// Delivers the rendered Page 1 BMP to the instant preview window and triggers an immediate repaint.
    pub fn set_page_frame(bmp: RenderedBmp) {
        let st = shared();
        *st.frame.lock() = Some(bmp);
        let hwnd = st.hwnd.load(Ordering::SeqCst);
        if hwnd != 0 {
            unsafe {
                PostMessageW(hwnd, WM_APP_UPDATE_FRAME, 0, 0);
            }
        }
    }

    /// Seamlessly hands off from the instant preview window to Tauri's WebView2 window at the exact
    /// same screen coordinates with zero white flash or layout jump.
    pub fn handoff_to_tauri_window(tauri_hwnd: isize) {
        let st = shared();
        if st.handed_off.swap(true, Ordering::SeqCst) {
            return;
        }
        let preview_hwnd = st.hwnd.load(Ordering::SeqCst);
        if preview_hwnd == 0 {
            if tauri_hwnd != 0 {
                unsafe {
                    ShowWindow(tauri_hwnd, SW_SHOW);
                    SetForegroundWindow(tauri_hwnd);
                }
            }
            return;
        }

        unsafe {
            let mut r = RECT::default();
            let maximized = IsZoomed(preview_hwnd) != 0;
            let has_rect = GetWindowRect(preview_hwnd, &mut r) != 0;

            if tauri_hwnd != 0 {
                if maximized {
                    if let Some(sb) = *st.saved_bounds.lock() {
                        crate::win_platform::apply_saved_window_bounds(tauri_hwnd, sb);
                    }
                    ShowWindow(tauri_hwnd, SW_SHOWMAXIMIZED);
                } else if has_rect {
                    // Place Tauri window directly BEHIND preview_hwnd and make it visible so WebView2
                    // flushes its GPU swapchain underneath while still completely covered.
                    SetWindowPos(
                        tauri_hwnd,
                        preview_hwnd,
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_SHOWWINDOW | SWP_NOACTIVATE,
                    );
                } else {
                    ShowWindow(tauri_hwnd, SW_SHOW);
                }
            }
        }

        // Wait ~45ms for WebView2 DirectComposition to present its already-decoded frame,
        // then reveal Tauri window & tear down the native preview cleanly.
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(45));
            unsafe {
                if tauri_hwnd != 0 {
                    BringWindowToTop(tauri_hwnd);
                    SetForegroundWindow(tauri_hwnd);
                }
                PostMessageW(preview_hwnd, WM_APP_CLOSE_SILENT, 0, 0);
            }
            *shared().frame.lock() = None;
        });
    }

    pub fn is_active() -> bool {
        !shared().handed_off.load(Ordering::SeqCst) && shared().hwnd.load(Ordering::SeqCst) != 0
    }
}

#[cfg(not(target_os = "windows"))]
mod win {
    use superpdf_core::RenderedBmp;
    pub fn spawn_instant_window(
        _title: &str,
        _saved: Option<crate::win_platform::SavedWindowState>,
    ) {
    }
    pub fn set_page_frame(_bmp: RenderedBmp) {}
    pub fn handoff_to_tauri_window(_tauri_hwnd: isize) {}
    pub fn is_active() -> bool {
        false
    }
}

pub use win::{handoff_to_tauri_window, is_active, set_page_frame, spawn_instant_window};
