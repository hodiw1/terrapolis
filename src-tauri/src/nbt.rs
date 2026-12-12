//! Мінімальний NBT (Named Binary Tag) — формат `servers.dat` (без стиснення) і `level.dat` (gzip).
//! Читання й запис без сторонніх бінарників: лише те, що потрібно лаунчеру, але без втрат —
//! невідомі поля зберігаються як є й записуються назад байт у байт за значенням.

use std::io::{Read, Write};

use crate::error::{fail, Result};

/// Глибина вкладення (захист від зациклених / зловмисних файлів).
const MAX_DEPTH: usize = 64;
/// Найбільший масив чи список, який ми погодимося виділити.
const MAX_LEN: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub enum Tag {
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    Float(f32),
    Double(f64),
    ByteArray(Vec<i8>),
    String(String),
    /// (тип елементів, елементи). Порожній список зберігає свій тип (зазвичай 0 = End).
    List(u8, Vec<Tag>),
    /// Порядок полів зберігається — файл після запису виглядає так само, як до нього.
    Compound(Vec<(String, Tag)>),
    IntArray(Vec<i32>),
    LongArray(Vec<i64>),
}

impl Tag {
    pub fn id(&self) -> u8 {
        match self {
            Tag::Byte(_) => 1,
            Tag::Short(_) => 2,
            Tag::Int(_) => 3,
            Tag::Long(_) => 4,
            Tag::Float(_) => 5,
            Tag::Double(_) => 6,
            Tag::ByteArray(_) => 7,
            Tag::String(_) => 8,
            Tag::List(..) => 9,
            Tag::Compound(_) => 10,
            Tag::IntArray(_) => 11,
            Tag::LongArray(_) => 12,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Tag> {
        match self {
            Tag::Compound(fields) => fields.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    /// Задає поле складеного тегу (замінює наявне на тому ж місці або додає в кінець).
    pub fn set(&mut self, key: &str, value: Tag) {
        if let Tag::Compound(fields) = self {
            match fields.iter_mut().find(|(k, _)| k == key) {
                Some(slot) => slot.1 = value,
                None => fields.push((key.to_string(), value)),
            }
        }
    }

    pub fn remove(&mut self, key: &str) {
        if let Tag::Compound(fields) = self {
            fields.retain(|(k, _)| k != key);
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Tag::String(s) => Some(s),
            _ => None,
        }
    }

    /// Будь-яке ціле значення (Byte/Short/Int/Long) як i64.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Tag::Byte(v) => Some(*v as i64),
            Tag::Short(v) => Some(*v as i64),
            Tag::Int(v) => Some(*v as i64),
            Tag::Long(v) => Some(*v),
            _ => None,
        }
    }
}

// ───────────────────────────── читання ─────────────────────────────

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        if n > self.data.len().saturating_sub(self.pos) {
            return fail("NBT: unexpected end of file");
        }
        let slice = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    fn i16(&mut self) -> Result<i16> {
        Ok(i16::from_be_bytes(self.take(2)?.try_into().unwrap()))
    }

    fn i32(&mut self) -> Result<i32> {
        Ok(i32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }

    fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }

    fn len(&mut self) -> Result<usize> {
        let n = self.i32()?;
        if n < 0 || n as usize > MAX_LEN {
            return fail("NBT: invalid length");
        }
        Ok(n as usize)
    }

    fn string(&mut self) -> Result<String> {
        let n = self.i16()? as u16 as usize;
        // Modified UTF-8 Java: для звичайного тексту збігається з UTF-8.
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }

    fn payload(&mut self, id: u8, depth: usize) -> Result<Tag> {
        if depth > MAX_DEPTH {
            return fail("NBT: nesting is too deep");
        }
        Ok(match id {
            1 => Tag::Byte(self.u8()? as i8),
            2 => Tag::Short(self.i16()?),
            3 => Tag::Int(self.i32()?),
            4 => Tag::Long(self.i64()?),
            5 => Tag::Float(f32::from_bits(self.i32()? as u32)),
            6 => Tag::Double(f64::from_bits(self.i64()? as u64)),
            7 => {
                let n = self.len()?;
                Tag::ByteArray(self.take(n)?.iter().map(|b| *b as i8).collect())
            }
            8 => Tag::String(self.string()?),
            9 => {
                let kind = self.u8()?;
                let n = self.len()?;
                if kind == 0 && n > 0 {
                    return fail("NBT: list of End tags");
                }
                let mut items = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    items.push(self.payload(kind, depth + 1)?);
                }
                Tag::List(kind, items)
            }
            10 => {
                let mut fields = Vec::new();
                loop {
                    let kind = self.u8()?;
                    if kind == 0 {
                        break;
                    }
                    let name = self.string()?;
                    let value = self.payload(kind, depth + 1)?;
                    fields.push((name, value));
                }
                Tag::Compound(fields)
            }
            11 => {
                let n = self.len()?;
                let mut out = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    out.push(self.i32()?);
                }
                Tag::IntArray(out)
            }
            12 => {
                let n = self.len()?;
                let mut out = Vec::with_capacity(n.min(4096));
                for _ in 0..n {
                    out.push(self.i64()?);
                }
                Tag::LongArray(out)
            }
            _ => return fail("NBT: unknown tag type"),
        })
    }
}

/// Кореневий тег файлу: (ім'я, значення). Корінь завжди складений.
pub fn read(data: &[u8]) -> Result<(String, Tag)> {
    let mut reader = Reader { data, pos: 0 };
    let kind = reader.u8()?;
    if kind != 10 {
        return fail("NBT: root is not a compound");
    }
    let name = reader.string()?;
    let tag = reader.payload(kind, 0)?;
    Ok((name, tag))
}

/// Читає NBT, розпаковуючи gzip, якщо файл стиснутий (`level.dat`).
pub fn read_any(data: &[u8]) -> Result<(String, Tag)> {
    if data.starts_with(&[0x1f, 0x8b]) {
        let mut out = Vec::new();
        flate2::read::GzDecoder::new(data)
            .take((MAX_LEN * 4) as u64)
            .read_to_end(&mut out)?;
        read(&out)
    } else {
        read(data)
    }
}

// ───────────────────────────── запис ─────────────────────────────

fn put_string(out: &mut Vec<u8>, value: &str) {
    let bytes = value.as_bytes();
    let n = bytes.len().min(u16::MAX as usize);
    out.extend_from_slice(&(n as u16).to_be_bytes());
    out.extend_from_slice(&bytes[..n]);
}

fn put_payload(out: &mut Vec<u8>, tag: &Tag) {
    match tag {
        Tag::Byte(v) => out.push(*v as u8),
        Tag::Short(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Int(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Long(v) => out.extend_from_slice(&v.to_be_bytes()),
        Tag::Float(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        Tag::Double(v) => out.extend_from_slice(&v.to_bits().to_be_bytes()),
        Tag::ByteArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            out.extend(v.iter().map(|b| *b as u8));
        }
        Tag::String(v) => put_string(out, v),
        Tag::List(kind, items) => {
            let kind = items.first().map(Tag::id).unwrap_or(*kind);
            out.push(kind);
            out.extend_from_slice(&(items.len() as i32).to_be_bytes());
            for item in items {
                put_payload(out, item);
            }
        }
        Tag::Compound(fields) => {
            for (name, value) in fields {
                out.push(value.id());
                put_string(out, name);
                put_payload(out, value);
            }
            out.push(0);
        }
        Tag::IntArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for x in v {
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
        Tag::LongArray(v) => {
            out.extend_from_slice(&(v.len() as i32).to_be_bytes());
            for x in v {
                out.extend_from_slice(&x.to_be_bytes());
            }
        }
    }
}

/// Нестиснений NBT-файл (як `servers.dat`).
pub fn write(name: &str, root: &Tag) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(root.id());
    put_string(&mut out, name);
    put_payload(&mut out, root);
    out
}

/// Стиснений gzip NBT-файл (як `level.dat`).
#[allow(dead_code)]
pub fn write_gzip(name: &str, root: &Tag) -> Result<Vec<u8>> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(&write(name, root))?;
    Ok(encoder.finish()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Tag {
        Tag::Compound(vec![
            ("name".into(), Tag::String("Привіт, світ".into())),
            ("byte".into(), Tag::Byte(-3)),
            ("long".into(), Tag::Long(1_700_000_000_000)),
            ("double".into(), Tag::Double(0.5)),
            ("ints".into(), Tag::IntArray(vec![1, -2, 3])),
            ("empty".into(), Tag::List(0, vec![])),
            (
                "list".into(),
                Tag::List(10, vec![Tag::Compound(vec![("ip".into(), Tag::String("mc.example.org".into()))])]),
            ),
        ])
    }

    #[test]
    fn roundtrip_plain_and_gzip() {
        let root = sample();
        let bytes = write("", &root);
        assert_eq!(read(&bytes).unwrap(), (String::new(), root.clone()));
        let gz = write_gzip("", &root).unwrap();
        assert_eq!(&gz[..2], &[0x1f, 0x8b]);
        assert_eq!(read_any(&gz).unwrap().1, root);
        // Повторний запис дає ті самі байти (порядок полів зберігається).
        assert_eq!(write("", &read(&bytes).unwrap().1), bytes);
    }

    #[test]
    fn truncated_and_hostile_files_are_rejected() {
        let bytes = write("", &sample());
        assert!(read(&bytes[..bytes.len() - 3]).is_err());
        assert!(read(&[]).is_err());
        assert!(read(&[8, 0, 0]).is_err());
        // Список з мільярдом елементів не виділяє пам'ять наперед.
        let hostile = [10u8, 0, 0, 9, 0, 1, b'x', 1, 0x7f, 0xff, 0xff, 0xff];
        assert!(read(&hostile).is_err());
    }

    #[test]
    fn set_get_remove() {
        let mut root = sample();
        root.set("name", Tag::String("x".into()));
        root.set("new", Tag::Int(7));
        assert_eq!(root.get("name").and_then(Tag::as_str), Some("x"));
        assert_eq!(root.get("new").and_then(Tag::as_i64), Some(7));
        root.remove("new");
        assert!(root.get("new").is_none());
    }
}
