//! Una parte di una pagina web da mostrare al posto della pagina intera.

use serde::{Deserialize, Serialize};

/// Cosa mostrare di una pagina: un blocco, o un rettangolo, scalato a tutto schermo.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ts_rs::TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum Section {
    /// Un elemento della pagina, per selettore CSS. Regge se la pagina si sposta un po'.
    Element { selector: String },
    /// Un rettangolo, in punti CSS di una pagina impaginata alla larghezza dell'uscita.
    Rect { x: f64, y: f64, w: f64, h: f64 },
}

impl Section {
    /// Una sezione che si può applicare: selettore non vuoto, rettangolo con area.
    pub fn check(&self) -> anyhow::Result<()> {
        match self {
            Section::Element { selector } if selector.trim().is_empty() => {
                anyhow::bail!("selettore vuoto")
            }
            Section::Rect { x, y, w, h }
                if ![*x, *y, *w, *h].iter().all(|v| v.is_finite())
                    || *w < 1.0
                    || *h < 1.0
                    || *x < 0.0
                    || *y < 0.0 =>
            {
                anyhow::bail!("rettangolo non valido")
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn controlli() {
        assert!(
            Section::Element {
                selector: "#a".into()
            }
            .check()
            .is_ok()
        );
        assert!(
            Section::Element {
                selector: "  ".into()
            }
            .check()
            .is_err()
        );
        assert!(
            Section::Rect {
                x: 0.0,
                y: 10.0,
                w: 100.0,
                h: 50.0
            }
            .check()
            .is_ok()
        );
        assert!(
            Section::Rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 50.0
            }
            .check()
            .is_err()
        );
        assert!(
            Section::Rect {
                x: -1.0,
                y: 0.0,
                w: 10.0,
                h: 10.0
            }
            .check()
            .is_err()
        );
        assert!(
            Section::Rect {
                x: f64::NAN,
                y: 0.0,
                w: 10.0,
                h: 10.0
            }
            .check()
            .is_err()
        );
    }

    #[test]
    fn json() {
        let s: Section =
            serde_json::from_str(r##"{"kind":"element","selector":"#grafico"}"##).unwrap();
        assert_eq!(
            s,
            Section::Element {
                selector: "#grafico".into()
            }
        );
        let r: Section =
            serde_json::from_str(r#"{"kind":"rect","x":0,"y":5,"w":10,"h":20}"#).unwrap();
        assert_eq!(
            r,
            Section::Rect {
                x: 0.0,
                y: 5.0,
                w: 10.0,
                h: 20.0
            }
        );
    }
}
