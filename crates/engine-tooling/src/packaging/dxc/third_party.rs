//! Licences of the code inside `dxcompiler.dll` that the release archive does not have.
//!
//! The files in `dxc/notices/` are verbatim copies from the DXC repository at the commit of
//! the pinned release tag, and from its submodules at the commits recorded there. They are
//! part of this library, so a missing file stops its build.

/// One embedded licence text.
#[derive(Clone, Copy, Debug)]
pub(super) struct ThirdPartyNotice {
    /// File name in the package.
    pub(super) file: &'static str,
    /// What the text applies to.
    pub(super) covers: &'static str,
    /// Address of the original at a fixed commit.
    pub(super) source: &'static str,
    /// The unmodified text.
    pub(super) text: &'static [u8],
}

/// Every embedded text, in the order in which `SOURCE.txt` lists them.
pub(super) const THIRD_PARTY: &[ThirdPartyNotice] = &[
    ThirdPartyNotice {
        file: "DirectXShaderCompiler-LICENSE.txt",
        covers: "DXC, LLVM and the third-party code in LLVM's support library",
        source: "https://github.com/microsoft/DirectXShaderCompiler/blob/b6a4228f970e6900a4caaf54e8ba95bf0d22f939/LICENSE.TXT",
        text: include_bytes!("notices/DirectXShaderCompiler-LICENSE.txt"),
    },
    ThirdPartyNotice {
        file: "DirectXShaderCompiler-ThirdPartyNotices.txt",
        covers: "LLVM, Clang and the OpenBSD regular expressions",
        source: "https://github.com/microsoft/DirectXShaderCompiler/blob/b6a4228f970e6900a4caaf54e8ba95bf0d22f939/ThirdPartyNotices.txt",
        text: include_bytes!("notices/DirectXShaderCompiler-ThirdPartyNotices.txt"),
    },
    ThirdPartyNotice {
        file: "miniz-LICENSE.txt",
        covers: "miniz",
        source: "https://github.com/microsoft/DirectXShaderCompiler/blob/b6a4228f970e6900a4caaf54e8ba95bf0d22f939/lib/DxilCompression/LICENSE.TXT",
        text: include_bytes!("notices/miniz-LICENSE.txt"),
    },
    ThirdPartyNotice {
        file: "miniz-zip-NOTICE.txt",
        covers: "the zip part of miniz, which names one more author",
        source: "https://github.com/microsoft/DirectXShaderCompiler/blob/b6a4228f970e6900a4caaf54e8ba95bf0d22f939/lib/DxilCompression/miniz.c#L2952-L2977",
        text: include_bytes!("notices/miniz-zip-NOTICE.txt"),
    },
    ThirdPartyNotice {
        file: "HLSL-headers-LICENSE.txt",
        covers: "the HLSL headers embedded in the library",
        source: "https://github.com/microsoft/DirectXShaderCompiler/blob/b6a4228f970e6900a4caaf54e8ba95bf0d22f939/tools/clang/lib/Headers/hlsl/LICENSE.txt",
        text: include_bytes!("notices/HLSL-headers-LICENSE.txt"),
    },
    ThirdPartyNotice {
        file: "SPIRV-Tools-LICENSE.txt",
        covers: "SPIRV-Tools",
        source: "https://github.com/KhronosGroup/SPIRV-Tools/blob/340b4c41f92610d914abbf3754ba2354856a580f/LICENSE",
        text: include_bytes!("notices/SPIRV-Tools-LICENSE.txt"),
    },
    ThirdPartyNotice {
        file: "SPIRV-Headers-LICENSE.txt",
        covers: "SPIRV-Headers",
        source: "https://github.com/KhronosGroup/SPIRV-Headers/blob/fb1379425b16e58dcbdda7be0f8604a7f5cdce78/LICENSE",
        text: include_bytes!("notices/SPIRV-Headers-LICENSE.txt"),
    },
    ThirdPartyNotice {
        file: "DirectX-Headers-LICENSE.txt",
        covers: "DirectX-Headers",
        source: "https://github.com/microsoft/DirectX-Headers/blob/980971e835876dc0cde415e8f9bc646e64667bf7/LICENSE",
        text: include_bytes!("notices/DirectX-Headers-LICENSE.txt"),
    },
];

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    /// SHA-256 of each original. Update a value only together with a new copy of the text.
    const ORIGINALS: [(&str, &str); 8] = [
        (
            "DirectXShaderCompiler-LICENSE.txt",
            "27a49e35d1da96eba18fba54bc882667ff0ff8c0254f16f2b6e165d605ba7df8",
        ),
        (
            "DirectXShaderCompiler-ThirdPartyNotices.txt",
            "19512a5d0a015ef16d167272c164da49a604614a786206212a80ad486ed0be6d",
        ),
        (
            "miniz-LICENSE.txt",
            "6f20fa7672b00e2e975c291df737cf227addf3ad32e36fef3fe0f416e4664d3d",
        ),
        (
            "miniz-zip-NOTICE.txt",
            "a36628ca9c3da0bb36456aa8b2eca5af647c63423423943acac3e99ee08f82d7",
        ),
        (
            "HLSL-headers-LICENSE.txt",
            "eb425408dc2905e3506310bfdc33fdf00c1dfc2f2f01de95fb01809b29765be2",
        ),
        (
            "SPIRV-Tools-LICENSE.txt",
            "7d52847928f607914a1218a7afd40d8d0fe1570dcf094205c276c8aa52d5a816",
        ),
        (
            "SPIRV-Headers-LICENSE.txt",
            "ea43b1de38a6f90c488800d66dec1ed671e68cda530266bc96951fb5b6307613",
        ),
        (
            "DirectX-Headers-LICENSE.txt",
            "903df5512f7d02609fed0c780a9b704f5a3eeb6e4d84ebe42a29845c81899a3c",
        ),
    ];

    #[test]
    fn every_text_is_the_unmodified_original() {
        let found: Vec<(&str, String)> = THIRD_PARTY
            .iter()
            .map(|notice| (notice.file, format!("{:x}", Sha256::digest(notice.text))))
            .collect();
        let expected: Vec<(&str, String)> = ORIGINALS
            .iter()
            .map(|(file, sha256)| (*file, (*sha256).to_owned()))
            .collect();
        assert_eq!(found, expected);
    }

    #[test]
    fn every_source_is_an_address_at_a_full_commit() {
        for notice in THIRD_PARTY {
            let (_, rest) = notice.source.split_once("/blob/").unwrap();
            let (commit, path) = rest.split_once('/').unwrap();
            assert!(
                commit.len() == 40 && commit.bytes().all(|byte| byte.is_ascii_hexdigit()),
                "{}",
                notice.source
            );
            assert!(!path.is_empty(), "{}", notice.source);
        }
    }
}
