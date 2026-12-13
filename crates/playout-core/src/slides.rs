//! Una sorgente di pagine per il motore: chi la implementa sa leggere il file (PDF), il
//! motore riceve solo frame.

use anyhow::Result;

/// Pagine di un deck, disegnate a richiesta.
pub trait Slides: Send {
    fn pages(&self) -> usize;

    /// La pagina `page` (da 0) in RGBA opaco, `width`×`height`: la pagina sta al centro,
    /// intera, con bande nere se le proporzioni sono diverse.
    fn render(&mut self, page: usize, width: u32, height: u32) -> Result<Vec<u8>>;
}
