//! The tiny free-form glass-window runtime for the small apps.
//!
//! One borderless window with a Mac title bar (traffic lights + drag +
//! double-click zoom), 8-way manual resize, DPI scaling, Direct2D painting
//! through the shared glass renderer, and mouse/key/timer callbacks.
//! Finder and the shell have their own richer windows and do not use this.

use std::ffi::c_void;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Foundation::Numerics::Matrix3x2;
use windows::Win32::Graphics::Direct2D::{ID2D1Bitmap, ID2D1HwndRenderTarget};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, GetWindowRect, GetCursorPos, IsZoomed, PostQuitMessage, RegisterClassExW, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, TranslateMessage, GWLP_USERDATA, SWP_FRAMECHANGED, SW_SHOW, SW_MINIMIZE, SW_RESTORE,
    WM_CHAR, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN,
    WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCCREATE, WM_NCDESTROY, WM_PAINT, WM_SIZE, WM_TIMER, WM_CLOSE,
    WINDOW_EX_STYLE, WINDOW_STYLE, WNDCLASSEXW, SW_MAXIMIZE,
};
use windows::core::PCWSTR;

use crate::ajustes::Ajustes;
use crate::tema::{Paleta, Tema};
use crate::vidro::{MolaLuz, Retangulo};
use crate::win::{desenho, dwm};

pub const TITULO_ALTURA: f32 = 38.0;

pub trait ManejadorApp {
    fn desenhar(&mut self, d: &mut Desenho);
    fn clique(&mut self, _x: f32, _y: f32) {}
    fn clique_direito(&mut self, _x: f32, _y: f32) {}
    fn mover(&mut self, _x: f32, _y: f32) {}
    fn tecla(&mut self, _vk: u32) {}
    fn caractere(&mut self, _c: char) {}
    fn temporizador(&mut self) {}
    fn quer_temporizador(&self) -> bool {
        false
    }
}

pub struct Desenho<'a> {
    pub hwnd: HWND,
    pub rt: &'a ID2D1HwndRenderTarget,
    pub tema: Tema,
    pub escuro: bool,
    pub paleta: Paleta,
    pub ajustes: &'a Ajustes,
    /// Content size in DIPs (below the 38px title strip).
    pub largura: f32,
    pub altura: f32,
    luz: Option<MolaLuz>,
}

impl<'a> Desenho<'a> {
    pub fn vidro(&self, r: Retangulo, raio: f32) {
        desenho::desenhar_vidro(self.rt, r, raio, &self.paleta, self.ajustes.vidro_contorno, None, self.luz.as_ref(), self.escuro);
    }
    pub fn vidro_fundo(&self, r: Retangulo, raio: f32, fundo: Option<&ID2D1Bitmap>) {
        desenho::desenhar_vidro(self.rt, r, raio, &self.paleta, self.ajustes.vidro_contorno, fundo, self.luz.as_ref(), self.escuro);
    }
    pub fn texto(&self, t: &str, r: Retangulo, tam: f32, neg: bool, cor: (f32, f32, f32, f32), al: desenho::Alinhar) {
        desenho::desenhar_texto(self.rt, t, r, tam, neg, cor, al);
    }
    pub fn texto_linha(&self, t: &str, x: f32, yc: f32, larg: f32, tam: f32, neg: bool, cor: (f32, f32, f32, f32), al: desenho::Alinhar) {
        desenho::desenhar_texto_linha(self.rt, t, x, yc, larg, tam, neg, cor, al);
    }
    pub fn circulo(&self, cx: f32, cy: f32, r: f32, cor: (f32, f32, f32, f32)) {
        desenho::desenhar_circulo(self.rt, cx, cy, r, cor);
    }
    pub fn retangulo(&self, r: Retangulo, raio: f32, cor: (f32, f32, f32, f32)) {
        let p = self.paleta;
        let prev = p;
        let pal = Paleta { vidro: cor, ..prev };
        desenho::desenhar_vidro(self.rt, r, raio, &pal, 0.0, None, None, self.escuro);
    }
    pub fn icone_arquivo(&self, caminho: &str, x: f32, y: f32, tam: f32) {
        if let Some(bmp) = crate::win::icone::bitmap_do_arquivo(self.rt, caminho, tam > 20.0) {
            let dest = desenho::rect_d2d(Retangulo::novo(x, y, tam, tam));
            unsafe {
                let _ = self.rt.DrawBitmap(&bmp, Some(&dest), 1.0, windows::Win32::Graphics::Direct2D::D2D1_BITMAP_INTERPOLATION_MODE_LINEAR, None);
            }
        }
    }
    pub fn definir_luz(&mut self, m: MolaLuz) {
        self.luz = Some(m);
    }
}

struct Caixa<H> {
    h: H,
    rt: Option<ID2D1HwndRenderTarget>,
    escala: f32,
    titulo: String,
    ajustes: Ajustes,
    arrastando: Option<(i32, i32)>, // offset mouse->window origin (screen px)
    redim: Option<(i32, i32, i32, RECT, i32, i32)>, // edge, mx,my, rect0, w0dip100, h0
    hover_botao: u8,
    luz: MolaLuz,
    ultimo_tick: u64,
}

fn tique() -> u64 {
    unsafe { windows::Win32::System::SystemInformation::GetTickCount64() }
}

unsafe fn caixa<H>(hwnd: HWND) -> *mut Caixa<H> {
    GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Caixa<H>
}

unsafe extern "system" fn proc<H: ManejadorApp + 'static>(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = l.0 as *const windows::Win32::UI::WindowsAndMessaging::CREATESTRUCTW;
        if !cs.is_null() {
            let p = (*cs).lpCreateParams as *mut Caixa<H>;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, p as isize);
        }
        return LRESULT(1);
    }
    let p = caixa::<H>(hwnd);
    if p.is_null() {
        return DefWindowProcW(hwnd, msg, w, l);
    }
    let c = &mut *p;
    match msg {
        WM_CREATE => {
            let dpi = GetDpiForWindow(hwnd);
            c.escala = ((dpi.max(96) as f32) / 96.0).clamp(0.5, 4.0);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            pintar::<H>(hwnd, c);
            LRESULT(0)
        }
        WM_SIZE => {
            if c.h.quer_temporizador() {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetTimer(hwnd, 1, 500, None);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = ponterio(hwnd, l, c.escala);
            // resize drag
            if let Some((edge, sx, sy, r0, _w0, _h0)) = c.redim {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let dx = pt.x - sx;
                let dy = pt.y - sy;
                let mut nx = r0.left;
                let mut ny = r0.top;
                let mut nw = r0.right - r0.left;
                let mut nh = r0.bottom - r0.top;
                let esc = c.escala.max(0.5);
                if edge & 1 != 0 { nx = (r0.left + dx).min(r0.right - (260.0 * esc) as i32); nw = r0.right - nx; }
                if edge & 2 != 0 { ny = (r0.top + dy).min(r0.bottom - (180.0 * esc) as i32); nh = r0.bottom - ny; }
                if edge & 4 != 0 { nw = (nw + dx).max((260.0 * esc) as i32); }
                if edge & 8 != 0 { nh = (nh + dy).max((180.0 * esc) as i32); }
                let flags = windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER;
                unsafe { let _ = SetWindowPos(hwnd, None, nx, ny, nw, nh, flags); }
                c.redim = None;
                c.redim = Some((edge, sx, sy, r0, 0, 0));
                // note: start stays fixed; rect0 stays the down-rect (we recompute from it) — store updated start back
                if let Some(r) = c.redim.as_mut() { r.3 = r0; }
                return LRESULT(0);
            }
            if let Some((ox, oy)) = c.arrastando {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let flags = windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE | windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER;
                unsafe { let _ = SetWindowPos(hwnd, None, pt.x - ox, pt.y - oy, 0, 0, flags); }
                return LRESULT(0);
            }
            c.hover_botao = botao_em(x, y);
            c.luz.passo(x, y, 0.016);
            c.h.mover(x, (y - TITULO_ALTURA).max(0.0));
            invalidar(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = ponterio(hwnd, l, c.escala);
            let b = botao_em(x, y);
            if b != 0 {
                acao_botao(hwnd, b);
                return LRESULT(0);
            }
            if let Some(edge) = borda_em(hwnd, x, y, escala_atual(hwnd, c.escala)) {
                let mut r0 = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r0);
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
                c.redim = Some((edge, pt.x, pt.y, r0, 0, 0));
                return LRESULT(0);
            }
            if y < TITULO_ALTURA {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut r0 = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r0);
                let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd);
                c.arrastando = Some((pt.x - r0.left, pt.y - r0.top));
                return LRESULT(0);
            }
            c.h.clique(x, y - TITULO_ALTURA);
            invalidar(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (x, y) = ponterio(hwnd, l, c.escala);
            if y < TITULO_ALTURA && botao_em(x, y) == 0 {
                alternar_zoom(hwnd);
            }
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let (x, y) = ponterio(hwnd, l, c.escala);
            if y >= TITULO_ALTURA {
                c.h.clique_direito(x, y - TITULO_ALTURA);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            c.arrastando = None;
            c.redim = None;
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::ReleaseCapture();
            LRESULT(0)
        }
        WM_KEYDOWN => {
            c.h.tecla(w.0 as u32);
            LRESULT(0)
        }
        WM_CHAR => {
            if let Some(ch) = char::from_u32(w.0 as u32) {
                c.h.caractere(ch);
            }
            LRESULT(0)
        }
        WM_TIMER => {
            let agora = tique();
            let dt = (agora.saturating_sub(c.ultimo_tick)) as f32 / 1000.0;
            c.ultimo_tick = agora;
            let (lx, ly) = {
                let mut pt = POINT::default();
                let _ = GetCursorPos(&mut pt);
                let mut wr = RECT::default();
                let _ = GetWindowRect(hwnd, &mut wr);
                (((pt.x - wr.left) as f32) / c.escala.max(0.5), ((pt.y - wr.top) as f32) / c.escala.max(0.5))
            };
            c.luz.passo(lx, ly, dt.min(0.05));
            c.h.temporizador();
            invalidar(hwnd);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (((w.0 >> 16) & 0xFFFF) as u32).max(96);
            c.escala = ((dpi as f32) / 96.0).clamp(0.5, 4.0);
            let sug = unsafe { &*(l.0 as *const RECT) };
            unsafe {
                let _ = SetWindowPos(hwnd, None, sug.left, sug.top, sug.right - sug.left, sug.bottom - sug.top, SWP_FRAMECHANGED);
            }
            c.rt = None;
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            c.ajustes = Ajustes::carregar();
            c.rt = None;
            invalidar(hwnd);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = windows::Win32::UI::WindowsAndMessaging::KillTimer(hwnd, 1);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_NCDESTROY => {
            let r = DefWindowProcW(hwnd, msg, w, l);
            let p2 = caixa::<H>(hwnd);
            if !p2.is_null() {
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(p2));
                }
            }
            r
        }
        _ => DefWindowProcW(hwnd, msg, w, l),
    }
}

fn escala_atual(hwnd: HWND, fallback: f32) -> f32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi >= 96 {
        ((dpi as f32) / 96.0).clamp(0.5, 4.0)
    } else {
        fallback.clamp(0.5, 4.0)
    }
}

fn ponterio(hwnd: HWND, _l: LPARAM, escala: f32) -> (f32, f32) {
    let e = escala_atual(hwnd, escala);
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
        let _ = windows::Win32::Graphics::Gdi::ScreenToClient(hwnd, &mut pt);
    }
    ((pt.x as f32) / e, (pt.y as f32) / e)
}
fn botao_em(x: f32, y: f32) -> u8 {
    if y > 8.0 && y < 30.0 {
        for (i, cx) in [20.0f32, 40.0, 60.0].iter().enumerate() {
            if (x - cx).abs() < 9.0 {
                return (i + 1) as u8;
            }
        }
    }
    0
}
fn borda_em(hwnd: HWND, x: f32, y: f32, escala: f32) -> Option<i32> {
    let mut r = RECT::default();
    let _ = unsafe { GetClientRect(hwnd, &mut r) };
    let w = (r.right - r.left) as f32 / escala;
    let h = (r.bottom - r.top) as f32 / escala;
    let m = 6.0;
    let mut e = 0;
    if x < m {
        e |= 1;
    }
    if y < m {
        e |= 2;
    }
    if x > w - m {
        e |= 4;
    }
    if y > h - m {
        e |= 8;
    }
    if e == 0 {
        None
    } else {
        Some(e)
    }
}
unsafe fn acao_botao(hwnd: HWND, b: u8) {
    match b {
        1 => {
            let _ = DestroyWindow(hwnd);
        }
        2 => {
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
        }
        3 => alternar_zoom(hwnd),
        _ => {}
    }
}
unsafe fn alternar_zoom(hwnd: HWND) {
    if IsZoomed(hwnd).as_bool() {
        let _ = ShowWindow(hwnd, SW_RESTORE);
    } else {
        let _ = ShowWindow(hwnd, SW_MAXIMIZE);
    }
}
fn invalidar(hwnd: HWND) {
    unsafe {
        let _ = windows::Win32::Graphics::Gdi::InvalidateRect(hwnd, None, BOOL_FALSO());
    }
}
fn BOOL_FALSO() -> windows::Win32::Foundation::BOOL {
    windows::Win32::Foundation::BOOL(0)
}

fn pintar<H: ManejadorApp + 'static>(hwnd: HWND, c: &mut Caixa<H>) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetClientRect(hwnd, &mut r);
        let (pw, ph) = ((r.right - r.left).max(1) as u32, (r.bottom - r.top).max(1) as u32);
        c.escala = escala_atual(hwnd, c.escala);
        if c.rt.is_none() {
            c.rt = desenho::criar_rt(hwnd, pw, ph);
            dwm::aplicar_backdrop(hwnd, dwm::Backdrop::Acrilico, c.ajustes.escuro, true);
        }
        let Some(rt) = c.rt.as_ref() else { return };
        rt.BeginDraw();
        let _ = rt.Clear(Some(&desenho::cor((0.0, 0.0, 0.0, 0.0))));
        let esc = c.escala;
        let identidade = Matrix3x2 { M11: esc, M12: 0.0, M21: 0.0, M22: esc, M31: 0.0, M32: 0.0 };
        let _ = rt.SetTransform(&identidade);
        let dip_w = pw as f32 / esc;
        let dip_h = ph as f32 / esc;
        let pal = c.ajustes.tema.paleta(c.ajustes.escuro);
        desenho::desenhar_vidro(rt, Retangulo::novo(0.0, 0.0, dip_w, dip_h), pal.raio_janela, &pal, c.ajustes.vidro_contorno, None, Some(&c.luz), c.ajustes.escuro);
        desenhar_titulo(rt, c, dip_w);
        // content transform: translate below the title strip
        let cont = Matrix3x2 { M11: esc, M12: 0.0, M21: 0.0, M22: esc, M31: 0.0, M32: TITULO_ALTURA * esc };
        let _ = rt.SetTransform(&cont);
        let mut d = Desenho {
            hwnd,
            rt,
            tema: c.ajustes.tema,
            escuro: c.ajustes.escuro,
            paleta: pal,
            ajustes: &c.ajustes,
            largura: dip_w,
            altura: (dip_h - TITULO_ALTURA).max(0.0),
            luz: Some(c.luz),
        };
        c.h.desenhar(&mut d);
        let _ = rt.SetTransform(&Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 });
        if rt.EndDraw(None, None).is_err() {
            c.rt = None;
        }
    }
}

fn desenhar_titulo(rt: &ID2D1HwndRenderTarget, c: &Caixa<impl ManejadorApp>, dip_w: f32) {
    let cores = [(1.0f32, 0.37f32, 0.34f32, 1.0f32), (1.0, 0.74, 0.18, 1.0), (0.16, 0.78, 0.28, 1.0)];
    let simbolos = ["×", "−", "+"];
    for (i, cx) in [20.0f32, 40.0, 60.0].iter().enumerate() {
        desenho::desenhar_circulo(rt, *cx, 19.0, 6.0, cores[i]);
        if c.hover_botao == (i + 1) as u8 {
            desenho::desenhar_texto_linha(rt, simbolos[i], cx - 6.0, 19.0, 12.0, 11.0, true, (0.0, 0.0, 0.0, 0.55), desenho::Alinhar::Centro);
        }
    }
    desenho::desenhar_texto_linha(rt, &c.titulo, 70.0, 19.0, dip_w - 140.0, 13.0, true, c.ajustes.tema.paleta(c.ajustes.escuro).texto, desenho::Alinhar::Centro);
}

/// Run the message loop for a small app. [classe] should be unique per app.
pub fn rodar<H: ManejadorApp + 'static>(titulo: &str, classe: &str, largura_dip: f32, altura_dip: f32, h: H) -> i32 {
    let ajustes = Ajustes::carregar();
    let escala0 = (((unsafe { GetDpiForSystem() }.max(96)) as f32) / 96.0).clamp(0.5, 4.0);
    let caixa = Box::new(Caixa::<H> {
        h,
        rt: None,
        escala: escala0,
        titulo: titulo.to_string(),
        ajustes,
        arrastando: None,
        redim: None,
        hover_botao: 0,
        luz: MolaLuz::nova(),
        ultimo_tick: tique(),
    });
    let ptr = Box::into_raw(caixa) as *mut c_void;

    unsafe {
        let nome_classe: Vec<u16> = classe.encode_utf16().chain([0]).collect();
        let nome_titulo: Vec<u16> = titulo.encode_utf16().chain([0]).collect();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: windows::Win32::UI::WindowsAndMessaging::CS_DBLCLKS,
            lpfnWndProc: Some(proc::<H>),
            cbClsExtra: 0,
            cbWndExtra: 0,
            hInstance: HINSTANCE_FALSO(),
            hIcon: Default::default(),
            hCursor: LoadCursorFALSO(),
            hbrBackground: Default::default(),
            lpszMenuName: PCWSTR::null(),
            lpszClassName: PCWSTR(nome_classe.as_ptr()),
            hIconSm: Default::default(),
        };
        let _ = RegisterClassExW(&wc);
        let w = (largura_dip * escala0) as i32;
        let hh = (altura_dip * escala0) as i32;
        let estilo = WINDOW_STYLE(
            windows::Win32::UI::WindowsAndMessaging::WS_POPUP.0
                | windows::Win32::UI::WindowsAndMessaging::WS_CLIPSIBLINGS.0
                | windows::Win32::UI::WindowsAndMessaging::WS_VISIBLE.0,
        );
        let est = WINDOW_EX_STYLE(windows::Win32::UI::WindowsAndMessaging::WS_EX_APPWINDOW.0);
        let hwnd = CreateWindowExW(est, PCWSTR(nome_classe.as_ptr()), PCWSTR(nome_titulo.as_ptr()), estilo, 100, 80, w, hh, None, None, HINSTANCE_FALSO(), Some(ptr));
        let Ok(hwnd) = hwnd else {
            drop(Box::from_raw(ptr as *mut Caixa<H>));
            return 1;
        };
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = windows::Win32::UI::WindowsAndMessaging::SetForegroundWindow(hwnd);
        let _ = windows::Win32::UI::Input::KeyboardAndMouse::SetFocus(hwnd);
        let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        msg.wParam.0 as i32
    }
}

fn HINSTANCE_FALSO() -> windows::Win32::Foundation::HINSTANCE {
    unsafe { std::mem::transmute(windows::Win32::System::LibraryLoader::GetModuleHandleW(None).unwrap_or_default()) }
}
fn LoadCursorFALSO() -> windows::Win32::UI::WindowsAndMessaging::HCURSOR {
    unsafe {
        windows::Win32::UI::WindowsAndMessaging::LoadCursorW(None, windows::Win32::UI::WindowsAndMessaging::IDC_ARROW).unwrap_or_default()
    }
}

pub fn _tema_padrao() -> Tema {
    Tema::Tahoe
}
