//! Finding the SubjectPublicKeyInfo in an X.509 certificate, without parsing anything else.

struct Tlv<'a> {
    tag: u8,
    content: &'a [u8],
    whole: &'a [u8],
    rest: &'a [u8],
}

fn read(input: &[u8]) -> Option<Tlv<'_>> {
    let tag = *input.first()?;
    if tag & 0x1f == 0x1f {
        // High tag numbers do not occur in the fields walked here.
        return None;
    }
    let first = *input.get(1)?;
    let (length, header) = if first < 0x80 {
        (usize::from(first), 2)
    } else {
        let count = usize::from(first & 0x7f);
        if count == 0 || count > 4 {
            return None;
        }
        let bytes = input.get(2..2 + count)?;
        let length = bytes
            .iter()
            .fold(0usize, |acc, byte| (acc << 8) | usize::from(*byte));
        (length, 2 + count)
    };
    let end = header.checked_add(length)?;
    Some(Tlv {
        tag,
        content: input.get(header..end)?,
        whole: input.get(..end)?,
        rest: input.get(end..)?,
    })
}

/// The DER bytes of the certificate's `SubjectPublicKeyInfo` (tag and length included), or
/// `None` when the certificate is not shaped like an X.509 certificate.
pub fn spki_of_certificate(certificate: &[u8]) -> Option<&[u8]> {
    let outer = read(certificate)?;
    if outer.tag != 0x30 || !outer.rest.is_empty() {
        return None;
    }
    let tbs = read(outer.content)?;
    if tbs.tag != 0x30 {
        return None;
    }
    let mut field = read(tbs.content)?;
    if field.tag == 0xA0 {
        // The explicit version, then the serial number.
        field = read(field.rest)?;
    }
    if field.tag != 0x02 {
        return None;
    }
    // Signature algorithm, issuer, validity, subject.
    let mut rest = field.rest;
    for _ in 0..4 {
        let skipped = read(rest)?;
        if skipped.tag != 0x30 {
            return None;
        }
        rest = skipped.rest;
    }
    let spki = read(rest)?;
    (spki.tag == 0x30).then_some(spki.whole)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tlv(tag: u8, content: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if content.len() < 0x80 {
            out.push(content.len() as u8);
        } else {
            out.extend([0x82, (content.len() >> 8) as u8, content.len() as u8]);
        }
        out.extend(content);
        out
    }

    fn certificate(with_version: bool, spki: &[u8]) -> Vec<u8> {
        let mut tbs = Vec::new();
        if with_version {
            tbs.extend(tlv(0xA0, &tlv(0x02, &[2])));
        }
        tbs.extend(tlv(0x02, &[1]));
        for _ in 0..4 {
            tbs.extend(tlv(0x30, &[0x05, 0x00]));
        }
        tbs.extend(spki);
        let mut body = tlv(0x30, &tbs);
        body.extend(tlv(0x30, &[]));
        body.extend(tlv(0x03, &[0, 1, 2]));
        tlv(0x30, &body)
    }

    #[test]
    fn finds_the_key_info_with_and_without_a_version() {
        let spki = tlv(0x30, &[7; 200]);
        for with_version in [true, false] {
            let der = certificate(with_version, &spki);
            assert_eq!(spki_of_certificate(&der), Some(spki.as_slice()));
        }
    }

    #[test]
    fn refuses_what_is_not_a_certificate() {
        assert_eq!(spki_of_certificate(&[]), None);
        assert_eq!(spki_of_certificate(b"GET / HTTP/1.1"), None);
        let spki = tlv(0x30, &[7; 4]);
        let mut der = certificate(true, &spki);
        der.pop();
        assert_eq!(spki_of_certificate(&der), None);
        der = certificate(true, &spki);
        der.push(0);
        assert_eq!(spki_of_certificate(&der), None);
    }
}
