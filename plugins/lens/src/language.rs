use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Language {
    Rust,
    TypeScript,
    Python,
}

impl Language {
    pub fn for_path(path: &Path) -> Result<Self, String> {
        match path.extension().and_then(|s| s.to_str()) {
            Some("rs") => Ok(Self::Rust),
            Some("ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs") => {
                Ok(Self::TypeScript)
            }
            Some("py" | "pyi") => Ok(Self::Python),
            _ => Err("Lens supports Rust, TypeScript/JavaScript, and Python files.".into()),
        }
    }

    pub fn server(self) -> &'static str {
        match self {
            Self::Rust => "rust-analyzer",
            Self::TypeScript => "typescript-language-server",
            Self::Python => "pyright-langserver",
        }
    }

    pub fn document_id(self, path: &Path) -> &'static str {
        match (self, path.extension().and_then(|s| s.to_str())) {
            (Self::Rust, _) => "rust",
            (Self::Python, _) => "python",
            (_, Some("tsx")) => "typescriptreact",
            (_, Some("jsx")) => "javascriptreact",
            (_, Some("js" | "mjs" | "cjs")) => "javascript",
            _ => "typescript",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selects_real_servers_and_document_modes() {
        for (path, language, id) in [
            ("src/main.rs", Language::Rust, "rust"),
            ("app.tsx", Language::TypeScript, "typescriptreact"),
            ("app.jsx", Language::TypeScript, "javascriptreact"),
            ("types.pyi", Language::Python, "python"),
        ] {
            assert_eq!(Language::for_path(Path::new(path)).unwrap(), language);
            assert_eq!(language.document_id(Path::new(path)), id);
        }
        assert!(Language::for_path(Path::new("README.md")).is_err());
        assert_eq!(Language::Rust.server(), "rust-analyzer");
        assert_eq!(Language::TypeScript.server(), "typescript-language-server");
        assert_eq!(Language::Python.server(), "pyright-langserver");
    }
}
