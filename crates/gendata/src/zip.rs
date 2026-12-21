//! Just enough of the zip format to read files out of a Minecraft server jar: the central
//! directory, stored and deflated entries. No zip64, no encryption (jars use neither).

use std::io::Read;

/// One file in the archive.
pub struct Entry {
    pub name: String,
    method: u16,
    compressed: usize,
    size: usize,
    local_header: usize,
}

/// A zip archive held in memory.
pub struct Archive<'a> {
    data: &'a [u8],
    pub entries: Vec<Entry>,
}

fn u16_at(d: &[u8], at: usize) -> Result<u16, String> {
    d.get(at..at + 2)
        .map(|b| u16::from_le_bytes([b[0], b[1]]))
        .ok_or_else(|| "truncated zip".to_string())
}

fn u32_at(d: &[u8], at: usize) -> Result<usize, String> {
    d.get(at..at + 4)
        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
        .ok_or_else(|| "truncated zip".to_string())
}

const EOCD: u32 = 0x0605_4b50;
const CENTRAL: u32 = 0x0201_4b50;
const LOCAL: u32 = 0x0403_4b50;

impl<'a> Archive<'a> {
    pub fn parse(data: &'a [u8]) -> Result<Archive<'a>, String> {
        // End of central directory: 22 bytes plus a comment of up to 64 KiB, at the end.
        let min = data.len().saturating_sub(22 + 0xffff);
        let eocd = (min..=data.len().saturating_sub(22))
            .rev()
            .find(|&i| u32_at(data, i).ok() == Some(EOCD as usize))
            .ok_or("not a zip file (no end of central directory)")?;
        let count = u16_at(data, eocd + 10)? as usize;
        let mut at = u32_at(data, eocd + 16)?;
        let mut entries = Vec::with_capacity(count);
        for _ in 0..count {
            if u32_at(data, at)? != CENTRAL as usize {
                return Err(format!("bad central directory entry at {at}"));
            }
            let method = u16_at(data, at + 10)?;
            let compressed = u32_at(data, at + 20)?;
            let size = u32_at(data, at + 24)?;
            let name_len = u16_at(data, at + 28)? as usize;
            let extra_len = u16_at(data, at + 30)? as usize;
            let comment_len = u16_at(data, at + 32)? as usize;
            let local_header = u32_at(data, at + 42)?;
            let name = data
                .get(at + 46..at + 46 + name_len)
                .ok_or("truncated zip")?;
            entries.push(Entry {
                name: String::from_utf8_lossy(name).into_owned(),
                method,
                compressed,
                size,
                local_header,
            });
            at += 46 + name_len + extra_len + comment_len;
        }
        Ok(Archive { data, entries })
    }

    /// The contents of the file `name`.
    pub fn read(&self, name: &str) -> Result<Vec<u8>, String> {
        let e = self
            .entries
            .iter()
            .find(|e| e.name == name)
            .ok_or_else(|| format!("{name} is not in the archive"))?;
        let h = e.local_header;
        if u32_at(self.data, h)? != LOCAL as usize {
            return Err(format!("{name}: bad local header"));
        }
        let start =
            h + 30 + u16_at(self.data, h + 26)? as usize + u16_at(self.data, h + 28)? as usize;
        let raw = self
            .data
            .get(start..start + e.compressed)
            .ok_or_else(|| format!("{name}: truncated"))?;
        let out = match e.method {
            0 => raw.to_vec(),
            8 => {
                let mut out = Vec::with_capacity(e.size);
                flate2::read::DeflateDecoder::new(raw)
                    .read_to_end(&mut out)
                    .map_err(|err| format!("{name}: {err}"))?;
                out
            }
            m => return Err(format!("{name}: unsupported compression method {m}")),
        };
        if out.len() != e.size {
            return Err(format!("{name}: {} bytes, expected {}", out.len(), e.size));
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    /// A two-entry zip (one stored, one deflated) built by hand.
    fn sample() -> Vec<u8> {
        let files: [(&str, &[u8], bool); 2] = [
            ("a.txt", b"hello", false),
            ("dir/b.json", b"{\"k\": \"vvvvvvvvvvvvvvvvvvvv\"}", true),
        ];
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, content, deflate) in files {
            let data = if deflate {
                let mut e = flate2::write::DeflateEncoder::new(Vec::new(), Default::default());
                e.write_all(content).unwrap();
                e.finish().unwrap()
            } else {
                content.to_vec()
            };
            let method: u16 = if deflate { 8 } else { 0 };
            let offset = out.len() as u32;
            out.extend_from_slice(&LOCAL.to_le_bytes());
            out.extend_from_slice(&[20, 0, 0, 0]);
            out.extend_from_slice(&method.to_le_bytes());
            out.extend_from_slice(&[0; 8]); // time, date, crc (not checked)
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(content.len() as u32).to_le_bytes());
            out.extend_from_slice(&(name.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes());
            out.extend_from_slice(name.as_bytes());
            out.extend_from_slice(&data);
            central.extend_from_slice(&CENTRAL.to_le_bytes());
            central.extend_from_slice(&[20, 0, 20, 0, 0, 0]);
            central.extend_from_slice(&method.to_le_bytes());
            central.extend_from_slice(&[0; 8]);
            central.extend_from_slice(&(data.len() as u32).to_le_bytes());
            central.extend_from_slice(&(content.len() as u32).to_le_bytes());
            central.extend_from_slice(&(name.len() as u16).to_le_bytes());
            central.extend_from_slice(&[0; 12]);
            central.extend_from_slice(&offset.to_le_bytes());
            central.extend_from_slice(name.as_bytes());
        }
        let cd_offset = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&EOCD.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&2u16.to_le_bytes());
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn reads_stored_and_deflated_entries() {
        let z = sample();
        let a = Archive::parse(&z).unwrap();
        let names: Vec<&str> = a.entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["a.txt", "dir/b.json"]);
        assert_eq!(a.read("a.txt").unwrap(), b"hello");
        assert_eq!(
            a.read("dir/b.json").unwrap(),
            b"{\"k\": \"vvvvvvvvvvvvvvvvvvvv\"}"
        );
        assert!(a.read("missing").is_err());
        assert!(Archive::parse(b"not a zip").is_err());
    }
}
