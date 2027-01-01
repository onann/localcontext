use std::{env, fs, path::Path};

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<assemblyIdentity type="win32" name="LocalContext" version="1.0.0.0"/>
<dependency><dependentAssembly><assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/></dependentAssembly></dependency>
<compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1"><application><supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/></application></compatibility>
<application xmlns="urn:schemas-microsoft-com:asm.v3"><windowsSettings>
<dpiAwareness xmlns="http://schemas.microsoft.com/SMI/2016/WindowsSettings">PerMonitorV2</dpiAwareness>
</windowsSettings></application>
</assembly>"#;

fn u16le(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32le(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");

    // (tipo, id, datos), ordenado por tipo e id como exige el formato.
    let ico = fs::read("assets/icon.ico").expect("assets/icon.ico");
    let count = u16le(&ico, 4) as usize;
    let mut res: Vec<(u32, u32, Vec<u8>)> = Vec::new();
    let mut group = ico[..6].to_vec();
    for i in 0..count {
        let e = 6 + i * 16;
        let (size, off) = (u32le(&ico, e + 8) as usize, u32le(&ico, e + 12) as usize);
        res.push((3, i as u32 + 1, ico[off..off + size].to_vec()));
        group.extend(&ico[e..e + 12]);
        group.extend((i as u16 + 1).to_le_bytes());
    }
    res.push((14, 1, group));
    res.push((16, 1, version_info()));
    res.push((24, 1, MANIFEST.as_bytes().to_vec()));

    let out = Path::new(&env::var("OUT_DIR").unwrap()).join("resources.o");
    fs::write(&out, coff(&res)).unwrap();
    println!("cargo:rustc-link-arg-bins={}", out.display());
}

fn coff(res: &[(u32, u32, Vec<u8>)]) -> Vec<u8> {
    let mut types: Vec<(u32, Vec<usize>)> = Vec::new();
    for (i, r) in res.iter().enumerate() {
        match types.last_mut() {
            Some(t) if t.0 == r.0 => t.1.push(i),
            _ => types.push((r.0, vec![i])),
        }
    }
    let root = 16 + 8 * types.len();
    let type_dirs: usize = types.iter().map(|t| 16 + 8 * t.1.len()).sum();
    let lang_base = root + type_dirs;
    let entry_base = lang_base + 24 * res.len();
    let mut data_off = entry_base + 16 * res.len();

    let dir = |n: usize| {
        let mut d = vec![0u8; 14];
        d.extend((n as u16).to_le_bytes());
        d
    };
    let mut s = dir(types.len());
    let mut off = root;
    for (ty, ids) in &types {
        s.extend(ty.to_le_bytes());
        s.extend((off as u32 | 0x8000_0000).to_le_bytes());
        off += 16 + 8 * ids.len();
    }
    for (_, ids) in &types {
        s.extend(dir(ids.len()));
        for &i in ids {
            s.extend(res[i].1.to_le_bytes());
            s.extend(((lang_base + 24 * i) as u32 | 0x8000_0000).to_le_bytes());
        }
    }
    for i in 0..res.len() {
        s.extend(dir(1));
        s.extend(1033u32.to_le_bytes());
        s.extend(((entry_base + 16 * i) as u32).to_le_bytes());
    }
    let mut relocs = Vec::new();
    for r in res {
        relocs.push(s.len() as u32);
        s.extend((data_off as u32).to_le_bytes());
        s.extend((r.2.len() as u32).to_le_bytes());
        s.extend([0u8; 8]);
        data_off += r.2.len().next_multiple_of(8);
    }
    for r in res {
        s.extend(&r.2);
        s.resize(s.len().next_multiple_of(8), 0);
    }

    let raw = 60u32;
    let rel = raw + s.len() as u32;
    let sym = rel + 10 * relocs.len() as u32;
    let mut o = Vec::new();
    o.extend(0x8664u16.to_le_bytes());
    o.extend(1u16.to_le_bytes());
    o.extend(0u32.to_le_bytes());
    o.extend(sym.to_le_bytes());
    o.extend(1u32.to_le_bytes());
    o.extend([0u8; 4]);
    o.extend(b".rsrc\0\0\0");
    o.extend([0u8; 8]);
    for v in [s.len() as u32, raw, rel, 0] {
        o.extend(v.to_le_bytes());
    }
    o.extend((relocs.len() as u16).to_le_bytes());
    o.extend(0u16.to_le_bytes());
    o.extend(0x4000_0040u32.to_le_bytes());
    o.extend(s);
    for r in relocs {
        o.extend(r.to_le_bytes());
        o.extend(0u32.to_le_bytes());
        o.extend(3u16.to_le_bytes());
    }
    o.extend(b".rsrc\0\0\0");
    o.extend(0u32.to_le_bytes());
    o.extend(1u16.to_le_bytes());
    o.extend(0u16.to_le_bytes());
    o.extend([3u8, 0]);
    o.extend(4u32.to_le_bytes());
    o
}

/// Versión numérica de `CARGO_PKG_VERSION` en cuatro componentes, con los
/// huecos rellenados con 0 (p. ej. "0.1.0" -> (0, 1, 0, 0)).
fn version_parts() -> (u16, u16, u16, u16) {
    let mut parts = [0u16; 4];
    for (i, p) in env::var("CARGO_PKG_VERSION")
        .unwrap_or_default()
        .split('.')
        .take(4)
        .enumerate()
    {
        parts[i] = p.parse().unwrap_or(0);
    }
    (parts[0], parts[1], parts[2], parts[3])
}

/// Valor de cadena: UTF-16 con terminador nulo, incluido en
/// `wValueLength`, igual que escribe `rc.exe`.
fn utf16_nul(s: &str) -> Vec<u8> {
    let mut v: Vec<u8> = s.encode_utf16().flat_map(|c| c.to_le_bytes()).collect();
    v.extend(0u16.to_le_bytes());
    v
}

/// Rellena `b` hasta el siguiente múltiplo de 4 bytes.
fn align4(b: &mut Vec<u8>) {
    while b.len() % 4 != 0 {
        b.push(0);
    }
}

/// Nodo VS_VERSIONINFO: cabecera, clave UTF-16, valor y subnodos, todo
/// alineado a 4 bytes. `value_len` es el wValueLength ya interpretado
/// (en caracteres para texto, en bytes para el bloque fijo).
fn version_node(key: &str, ty: u16, value_len: u16, value: &[u8], children: &[Vec<u8>]) -> Vec<u8> {
    let mut b = Vec::new();
    b.extend(0u16.to_le_bytes()); // wLength, se rellena al final
    b.extend(value_len.to_le_bytes());
    b.extend(ty.to_le_bytes());
    b.extend(utf16_nul(key));
    align4(&mut b);
    b.extend(value);
    align4(&mut b);
    for child in children {
        align4(&mut b);
        b.extend(child);
    }
    let len = b.len() as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    b
}

fn version_info() -> Vec<u8> {
    let (a, b, c, d) = version_parts();
    let ms = ((a as u32) << 16) | b as u32;
    let ls = ((c as u32) << 16) | d as u32;
    let text = format!("{a}.{b}.{c}.{d}");
    let mut fixed = Vec::new();
    for v in [
        0xFEEF_04BD, // dwSignature
        0x0001_0000, // dwStrucVersion
        ms,          // dwFileVersionMS
        ls,          // dwFileVersionLS
        ms,          // dwProductVersionMS
        ls,          // dwProductVersionLS
        0x3F,        // dwFileFlagsMask
        0,           // dwFileFlags
        0x0004_0004, // dwOS: VOS__PLATFORM_WINDOWS | VOS_NT_WINDOWS32
        1,           // dwFileType: VFT_APP
        0,           // dwSubtype
        0,           // dwDateMS
        0,           // dwDateLS
    ] {
        fixed.extend(v.to_le_bytes());
    }
    let strings: [(&str, String); 8] = [
        ("CompanyName", "LocalContext contributors".into()),
        ("FileDescription", "LocalContext".into()),
        ("FileVersion", text.clone()),
        ("InternalName", "localcontext".into()),
        ("LegalCopyright", "Copyright (c) 2026 LocalContext contributors".into()),
        ("OriginalFilename", "localcontext.exe".into()),
        ("ProductName", "LocalContext".into()),
        ("ProductVersion", text),
    ];
    let entries: Vec<Vec<u8>> = strings
        .iter()
        .map(|(k, v)| {
            version_node(
                k,
                1,
                (v.encode_utf16().count() + 1) as u16,
                &utf16_nul(v),
                &[],
            )
        })
        .collect();
    // Idioma en-US (0x0409), juego de caracteres Unicode (0x04b0).
    let table = version_node("040904B0", 1, 0, &[], &entries);
    let string_file_info = version_node("StringFileInfo", 1, 0, &[], &[table]);
    // Traducción: idioma y juego de caracteres como dos u16 (4 bytes en
    // total, 09 04 B0 04), no como dos u32.
    let mut translation = Vec::new();
    translation.extend(0x0409u16.to_le_bytes());
    translation.extend(0x04b0u16.to_le_bytes());
    let var = version_node("Translation", 0, 4, &translation, &[]);
    let var_file_info = version_node("VarFileInfo", 1, 0, &[], &[var]);
    version_node(
        "VS_VERSION_INFO",
        0,
        fixed.len() as u16,
        &fixed,
        &[string_file_info, var_file_info],
    )
}
