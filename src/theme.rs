use ratatui::style::Color;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeId {
    PlutoBlue,
    WolkyenEmber,
    TerminalMatrix,
    SakuraViolet,
    NordFrost,
}

impl Default for ThemeId {
    fn default() -> Self {
        Self::PlutoBlue
    }
}

impl ThemeId {
    pub const ALL: &[Self] = &[
        Self::PlutoBlue,
        Self::WolkyenEmber,
        Self::TerminalMatrix,
        Self::SakuraViolet,
        Self::NordFrost,
    ];

    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::PlutoBlue => "pluto-blue",
            Self::WolkyenEmber => "wolkyen-ember",
            Self::TerminalMatrix => "terminal-matrix",
            Self::SakuraViolet => "sakura-violet",
            Self::NordFrost => "nord-frost",
        }
    }

    pub fn display(self) -> &'static str {
        match self {
            Self::PlutoBlue => "Pluto Blue",
            Self::WolkyenEmber => "Wolkyen Ember",
            Self::TerminalMatrix => "Terminal Matrix",
            Self::SakuraViolet => "Sakura Violet",
            Self::NordFrost => "Nord Frost",
        }
    }

    pub fn parse(input: &str) -> Option<Self> {
        match input.trim().to_ascii_lowercase().as_str() {
            "pluto-blue" | "pluto blue" | "pluto" | "blue" => Some(Self::PlutoBlue),
            "wolkyen-ember" | "wolkyen ember" | "ember" | "amber" | "orange" => {
                Some(Self::WolkyenEmber)
            }
            "terminal-matrix" | "terminal matrix" | "matrix" | "emerald" | "green" => {
                Some(Self::TerminalMatrix)
            }
            "sakura-violet" | "sakura violet" | "sakura" | "violet" | "lavender" | "purple" => {
                Some(Self::SakuraViolet)
            }
            "nord-frost" | "nord frost" | "nord" | "frost" | "ice" => Some(Self::NordFrost),
            _ => None,
        }
    }

    pub fn step(self, dir: i32) -> Self {
        let idx = Self::ALL.iter().position(|&t| t == self).unwrap_or(0) as i32;
        let len = Self::ALL.len() as i32;
        Self::ALL[(idx + dir).rem_euclid(len) as usize]
    }

    pub fn palette(self) -> ThemePalette {
        match self {
            // Exact original palette used by PlutoChat CLI
            Self::PlutoBlue => ThemePalette {
                accent: Color::LightBlue,
                primary: Color::Blue,
                secondary: Color::Cyan,
                muted: Color::DarkGray,
                subtle: Color::Gray,
                ok: Color::Green,
                warn: Color::Yellow,
                ultrafast: Color::Magenta,
                danger: Color::Red,
            },
            Self::WolkyenEmber => ThemePalette {
                accent: Color::Rgb(255, 166, 77),
                primary: Color::Rgb(234, 118, 45),
                secondary: Color::Rgb(255, 214, 138),
                muted: Color::Rgb(128, 108, 96),
                subtle: Color::Rgb(204, 186, 174),
                ok: Color::Rgb(134, 212, 138),
                warn: Color::Rgb(255, 200, 87),
                ultrafast: Color::Rgb(210, 130, 255),
                danger: Color::Rgb(240, 100, 100),
            },
            Self::TerminalMatrix => ThemePalette {
                accent: Color::Rgb(74, 246, 140),
                primary: Color::Rgb(34, 197, 94),
                secondary: Color::Rgb(110, 231, 183),
                muted: Color::Rgb(76, 112, 92),
                subtle: Color::Rgb(166, 208, 182),
                ok: Color::Rgb(134, 239, 172),
                warn: Color::Rgb(250, 204, 21),
                ultrafast: Color::Rgb(192, 132, 252),
                danger: Color::Rgb(248, 113, 113),
            },
            Self::SakuraViolet => ThemePalette {
                accent: Color::Rgb(216, 180, 254),
                primary: Color::Rgb(168, 85, 247),
                secondary: Color::Rgb(244, 114, 182),
                muted: Color::Rgb(126, 112, 145),
                subtle: Color::Rgb(203, 192, 218),
                ok: Color::Rgb(134, 239, 172),
                warn: Color::Rgb(253, 224, 71),
                ultrafast: Color::Rgb(232, 121, 249),
                danger: Color::Rgb(251, 113, 133),
            },
            Self::NordFrost => ThemePalette {
                accent: Color::Rgb(136, 192, 208),
                primary: Color::Rgb(129, 161, 193),
                secondary: Color::Rgb(143, 188, 187),
                muted: Color::Rgb(97, 110, 136),
                subtle: Color::Rgb(216, 222, 233),
                ok: Color::Rgb(163, 190, 140),
                warn: Color::Rgb(235, 203, 139),
                ultrafast: Color::Rgb(180, 142, 173),
                danger: Color::Rgb(191, 97, 106),
            },
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ThemePalette {
    pub accent: Color,
    pub primary: Color,
    pub secondary: Color,
    pub muted: Color,
    pub subtle: Color,
    pub ok: Color,
    pub warn: Color,
    pub ultrafast: Color,
    pub danger: Color,
}
