//! Incrusta icono y manifiesto generando a mano un objeto COFF con la sección `.rsrc`.
//! Así no hace falta `rc.exe` (SDK de Windows) ni `windres`.
use std::{env, fs, path::Path};

const MANIFEST: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
<assemblyIdentity type="win32" name="LocalCompanion" version="1.0.0.0"/>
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
    // Disposición: raíz | directorios de tipo | directorios de idioma | entradas de datos | datos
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
        o.extend(3u16.to_le_bytes()); // IMAGE_REL_AMD64_ADDR32NB
    }
    o.extend(b".rsrc\0\0\0");
    o.extend(0u32.to_le_bytes());
    o.extend(1u16.to_le_bytes());
    o.extend(0u16.to_le_bytes());
    o.extend([3u8, 0]);
    o.extend(4u32.to_le_bytes());
    o
}
