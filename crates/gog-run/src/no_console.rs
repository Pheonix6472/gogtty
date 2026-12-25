//! Windows has no virtual consoles. These types take the place of the ones that
//! draw and read the mouse there, and nobody can create them.

pub mod framebuffer {
    use std::convert::Infallible;

    use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};

    pub struct Framebuffer {
        pub width: u32,
        pub height: u32,
        never: Infallible,
    }

    impl Framebuffer {
        pub fn open(_tty: &str) -> Option<Self> {
            None
        }

        pub fn visible(&self) -> bool {
            match self.never {}
        }

        pub fn origin(&self) -> (u32, u32) {
            match self.never {}
        }

        pub fn row(
            &self,
            _origin: (u32, u32),
            _x: u32,
            _y: u32,
            _pixels: impl Iterator<Item = [u8; 3]>,
            _buffer: &mut Vec<u8>,
        ) -> std::io::Result<()> {
            match self.never {}
        }
    }

    pub fn watch(_tty: &str) -> UnboundedReceiver<()> {
        unbounded_channel().1
    }
}

pub mod mouse {
    use std::convert::Infallible;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Change {
        Moved,
        Left,
        Right,
        WheelUp,
        WheelDown,
    }

    pub struct Mouse {
        pub speed: i32,
        never: Infallible,
    }

    impl Mouse {
        pub fn open(_tty: &str) -> Option<Self> {
            None
        }

        pub fn cell(&self) -> (u16, u16) {
            match self.never {}
        }

        pub fn visible(&self) -> bool {
            match self.never {}
        }

        pub async fn next(&mut self, _width: u16, _height: u16) -> Change {
            match self.never {}
        }
    }
}
