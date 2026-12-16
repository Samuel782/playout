//! Mostrare solo una parte di una pagina, a tutto schermo e nitida.
//!
//! Non si ritagliano i frame catturati (si ingrandirebbero i pixel): si cambia la pagina.
//! Un `transform` sul documento porta il rettangolo scelto a riempire la finestra, e un
//! `clip-path` taglia tutto il resto. WebKit ridisegna il testo alla dimensione finale.
//! Fuori dal rettangolo (se le proporzioni sono diverse) si vede lo sfondo della webview.
//!
//! Per un elemento il rettangolo si rilegge quando la pagina cambia (osservatori e un
//! controllo ogni mezzo secondo): una tabella che cresce o un blocco che si sposta restano
//! inquadrati. Se il selettore non trova niente, la pagina resta intera.

use playout_core::section::Section;

/// Lo script da eseguire all'inizio di ogni documento della webview.
pub fn script(section: &Section) -> String {
    // JSON è anche una costante JavaScript valida.
    let config = serde_json::to_string(section).expect("la sezione si scrive");
    format!("(() => {{ const section = {config};\n{BODY}\n}})();")
}

const BODY: &str = r#"
const root = document.documentElement;
let timer = 0;

function target() {
  if (section.kind === 'rect') return { x: section.x, y: section.y, w: section.w, h: section.h };
  let el = null;
  try { el = document.querySelector(section.selector); } catch (e) { return null; }
  if (!el) return null;
  // Si misura sulla pagina com'è, senza la nostra trasformazione (nello stesso passo:
  // la finestra non ridisegna in mezzo).
  reset();
  const r = el.getBoundingClientRect();
  return { x: r.left + scrollX, y: r.top + scrollY, w: r.width, h: r.height };
}

function reset() {
  root.style.transform = '';
  root.style.clipPath = '';
}

function apply() {
  timer = 0;
  const t = target();
  if (!t || !(t.w >= 1) || !(t.h >= 1)) { reset(); return; }
  scrollTo(0, 0);
  const W = innerWidth, H = innerHeight;
  const s = Math.min(W / t.w, H / t.h);
  const dx = (W - t.w * s) / 2 - t.x * s;
  const dy = (H - t.h * s) / 2 - t.y * s;
  // Fuori dalla sezione (o dalle proporzioni) si vede nero.
  root.style.background = '#000';
  document.body.style.background = '#000';
  root.style.overflow = 'hidden';
  root.style.transformOrigin = '0 0';
  root.style.transform = `translate(${dx}px, ${dy}px) scale(${s})`;
  root.style.clipPath = `polygon(${t.x}px ${t.y}px, ${t.x + t.w}px ${t.y}px, ${t.x + t.w}px ${t.y + t.h}px, ${t.x}px ${t.y + t.h}px)`;
}

function schedule() {
  if (!timer) timer = requestAnimationFrame(apply);
}

function start() {
  apply();
  if (typeof ResizeObserver === 'function') new ResizeObserver(schedule).observe(root);
  new MutationObserver(schedule).observe(root, { childList: true, subtree: true });
  addEventListener('resize', schedule);
  addEventListener('load', schedule);
  if (section.kind === 'element') setInterval(schedule, 500);
}

if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start);
else start();
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lo_script_porta_la_sezione() {
        let s = script(&Section::Element {
            selector: "#a \"b\"".into(),
        });
        assert!(s.contains(r##""selector":"#a \"b\"""##), "{s}");
        let r = script(&Section::Rect {
            x: 1.0,
            y: 2.0,
            w: 3.0,
            h: 4.0,
        });
        assert!(
            r.contains(r#""kind":"rect""#) && r.contains(r#""w":3.0"#),
            "{r}"
        );
    }
}
